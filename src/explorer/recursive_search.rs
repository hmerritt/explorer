use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use std::time::Instant;
use thousands::Separable;

macro_rules! recursive_search_timing {
    ($generation:expr, $elapsed:expr, $($message:tt)*) => {
        crate::debug_options::log_recursive_search_timing(
            $generation,
            $elapsed,
            format_args!($($message)*)
        );
    };
}

use rayon::prelude::*;

use crate::explorer::{
    entry::FileEntry,
    filesystem::{EntryVisibility, should_hide_entry, should_hide_entry_with_metadata},
};

const CANCELLATION_CHECK_INTERVAL: usize = 5120;
const PARALLEL_MATERIALIZATION_THRESHOLD: usize = 128;
const RECURSIVE_SEARCH_MAX_PARALLELISM: usize = 16;

#[derive(Default)]
pub(super) struct RecursiveSearchProgress {
    scanning: AtomicBool,
    scanned_paths: AtomicUsize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RecursiveSearchProgressSnapshot {
    Scanning(usize),
    Searching(Option<usize>),
}

impl RecursiveSearchProgress {
    pub(super) fn snapshot(&self) -> RecursiveSearchProgressSnapshot {
        let scanned_paths = self.scanned_paths.load(Ordering::Relaxed);
        if self.scanning.load(Ordering::Relaxed) {
            RecursiveSearchProgressSnapshot::Scanning(scanned_paths)
        } else {
            RecursiveSearchProgressSnapshot::Searching((scanned_paths > 0).then_some(scanned_paths))
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) struct RecursiveSearchPath {
    parent_path: Arc<Path>,
    file_name: OsString,
    normalized_name: String,
    depth: usize,
}

impl RecursiveSearchPath {
    fn path(&self) -> PathBuf {
        self.parent_path.join(&self.file_name)
    }
}

#[derive(Clone)]
pub(super) struct RecursiveSearchCache {
    pub(super) root: PathBuf,
    pub(super) visibility: EntryVisibility,
    pub(super) paths: Arc<Vec<RecursiveSearchPath>>,
}

#[derive(Clone)]
pub(super) struct RecursiveSearchOutput {
    pub(super) generation: u64,
    pub(super) root: PathBuf,
    pub(super) query: String,
    pub(super) visibility: EntryVisibility,
    pub(super) scanned_paths: Arc<Vec<RecursiveSearchPath>>,
    pub(super) entries: Vec<FileEntry>,
}

pub(super) fn recursive_search_entries(
    generation: u64,
    root: PathBuf,
    query: String,
    visibility: impl Into<EntryVisibility>,
    cached_search: Option<RecursiveSearchCache>,
    cancel: Arc<AtomicBool>,
    progress: Arc<RecursiveSearchProgress>,
) -> RecursiveSearchOutput {
    let visibility = visibility.into();
    let total_started = Instant::now();
    let cache_hit = cached_search.is_some();

    let scanned_paths = match cached_search {
        Some(cache) => {
            progress
                .scanned_paths
                .store(cache.paths.len(), Ordering::Relaxed);
            cache.paths
        }
        None => {
            let scan_started = Instant::now();
            progress.scanned_paths.store(0, Ordering::Relaxed);
            progress.scanning.store(true, Ordering::Relaxed);
            let paths = scan_recursive_paths_with_progress(
                &root,
                visibility,
                cancel.clone(),
                Some(&progress.scanned_paths),
            );
            progress.scanning.store(false, Ordering::Relaxed);
            recursive_search_timing!(
                generation,
                scan_started.elapsed(),
                "scan paths={} cancelled={}",
                paths.len().separate_with_commas(),
                cancel.load(Ordering::Relaxed)
            );
            paths
        }
    };

    let filter_started = Instant::now();
    let result_paths = if cancel.load(Ordering::Relaxed) {
        Vec::new()
    } else {
        filter_recursive_paths(&scanned_paths, &query, &cancel)
    };
    recursive_search_timing!(
        generation,
        filter_started.elapsed(),
        "filter matches={} cancelled={}",
        result_paths.len(),
        cancel.load(Ordering::Relaxed)
    );

    let result_path_count = result_paths.len();
    let materialize_started = Instant::now();
    let entries = materialize_recursive_entries(&scanned_paths, &result_paths, visibility, &cancel);
    recursive_search_timing!(
        generation,
        materialize_started.elapsed(),
        "materialize matches={result_path_count} entries={}",
        entries.len()
    );
    recursive_search_timing!(
        generation,
        total_started.elapsed(),
        "total query={query:?} cache_hit={cache_hit} paths={} matches={result_path_count} entries={} cancelled={}",
        scanned_paths.len(),
        entries.len(),
        cancel.load(Ordering::Relaxed)
    );

    RecursiveSearchOutput {
        generation,
        root,
        query,
        visibility,
        scanned_paths,
        entries,
    }
}

#[cfg(any(test, feature = "benchmarks"))]
pub(super) fn scan_recursive_paths(
    root: &Path,
    visibility: impl Into<EntryVisibility>,
    cancel: Arc<AtomicBool>,
) -> Arc<Vec<RecursiveSearchPath>> {
    scan_recursive_paths_with_progress(root, visibility.into(), cancel, None)
}

fn scan_recursive_paths_with_progress(
    root: &Path,
    visibility: EntryVisibility,
    cancel: Arc<AtomicBool>,
    progress: Option<&AtomicUsize>,
) -> Arc<Vec<RecursiveSearchPath>> {
    if cancel.load(Ordering::Relaxed)
        || root
            .file_name()
            .is_some_and(|name| should_hide_entry(name, root, visibility))
    {
        return Arc::new(Vec::new());
    }

    // A breadth-first walk keeps the previous shallow-first result order.
    // Merge each batch in directory order, independent of worker completion.
    let mut paths = Vec::new();
    let mut directories = vec![Arc::<Path>::from(root)];
    let mut depth = 1;
    let threads = recursive_search_parallelism(usize::MAX);
    let mut pool = None;
    while !directories.is_empty() {
        let mut next = Vec::new();
        let read = |parent: &Arc<Path>| {
            read_search_directory(parent, depth, visibility, &cancel, progress)
        };
        // Bound read-ahead on wide trees. A flat folder needs no worker pool.
        for batch in directories.chunks(threads * 2) {
            let results: Vec<_> = if batch.len() > 1
                && threads > 1
                && let Ok(workers) = pool.get_or_insert_with(|| {
                    rayon::ThreadPoolBuilder::new().num_threads(threads).build()
                }) {
                workers.install(|| batch.par_iter().map(read).collect())
            } else {
                batch.iter().map(read).collect()
            };
            for (entries, children) in results {
                if cancel.load(Ordering::Relaxed) {
                    return Arc::new(Vec::new());
                }
                if paths.is_empty() {
                    paths = entries;
                } else {
                    paths.extend(entries);
                }
                next.extend(children);
            }
        }
        directories = next;
        depth += 1;
    }
    Arc::new(paths)
}

fn read_search_directory(
    parent: &Arc<Path>,
    depth: usize,
    visibility: EntryVisibility,
    cancel: &AtomicBool,
    progress: Option<&AtomicUsize>,
) -> (Vec<RecursiveSearchPath>, Vec<Arc<Path>>) {
    let mut entries = Vec::new();
    let mut children = Vec::new();
    if cancel.load(Ordering::Relaxed) {
        return (entries, children);
    }
    let Ok(dir) = fs::read_dir(parent) else {
        return (entries, children);
    };
    for entry in dir.flatten() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let file_name = entry.file_name();
        let path = parent.join(&file_name);
        if hide_search_entry(&entry, &file_name, &path, visibility) {
            continue;
        }
        // DirEntry::file_type does not follow symlinks.
        if kind.is_dir() {
            children.push(Arc::from(path));
        }
        entries.push(RecursiveSearchPath {
            parent_path: parent.clone(),
            normalized_name: file_name.to_string_lossy().to_lowercase(),
            file_name,
            depth,
        });
        // Avoid contending on one counter for every file in parallel scans.
        if let Some(progress) = progress
            && entries.len().is_multiple_of(256)
        {
            progress.fetch_add(256, Ordering::Relaxed);
        }
    }
    if let Some(progress) = progress {
        progress.fetch_add(entries.len() % 256, Ordering::Relaxed);
    }
    (entries, children)
}

fn hide_search_entry(
    _entry: &fs::DirEntry,
    name: &std::ffi::OsStr,
    path: &Path,
    visibility: EntryVisibility,
) -> bool {
    // Windows supplies attributes with ordinary directory entries. Use the
    // same fallback for reparse points as the folder view.
    #[cfg(windows)]
    if !visibility.show_hidden_attributes
        && let Ok(metadata) = super::filesystem::directory_entry_link_metadata(_entry, path)
    {
        return should_hide_entry_with_metadata(name, path, visibility, &metadata);
    }
    should_hide_entry(name, path, visibility)
}

fn filter_recursive_paths(
    paths: &[RecursiveSearchPath],
    query: &str,
    cancel: &AtomicBool,
) -> Vec<usize> {
    if paths.is_empty() || query.trim().is_empty() {
        return Vec::new();
    }

    let query = query.to_lowercase();
    let mut matches = Vec::new();
    for (index, path) in paths.iter().enumerate() {
        if index % CANCELLATION_CHECK_INTERVAL == 0 && cancel.load(Ordering::Relaxed) {
            return Vec::new();
        }
        if path.normalized_name.contains(&query) {
            matches.push(index);
        }
    }

    if cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    matches.sort_unstable_by_key(|&index| (paths[index].depth, index));

    if cancel.load(Ordering::Relaxed) {
        Vec::new()
    } else {
        matches
    }
}

fn materialize_recursive_entries(
    paths: &[RecursiveSearchPath],
    result_indices: &[usize],
    visibility: impl Into<EntryVisibility>,
    cancel: &AtomicBool,
) -> Vec<FileEntry> {
    let visibility = visibility.into();
    if result_indices.is_empty() || cancel.load(Ordering::Relaxed) {
        return Vec::new();
    }

    let materialized = if result_indices.len() < PARALLEL_MATERIALIZATION_THRESHOLD {
        result_indices
            .iter()
            .filter_map(|&index| materialize_recursive_entry(&paths[index], visibility, cancel))
            .collect()
    } else {
        materialize_recursive_entries_parallel(paths, result_indices, visibility, cancel)
    };

    if cancel.load(Ordering::Relaxed) {
        Vec::new()
    } else {
        materialized
    }
}

fn materialize_recursive_entries_parallel(
    paths: &[RecursiveSearchPath],
    result_indices: &[usize],
    visibility: EntryVisibility,
    cancel: &AtomicBool,
) -> Vec<FileEntry> {
    let parallelism = recursive_search_parallelism(result_indices.len());
    if parallelism <= 1 {
        return result_indices
            .iter()
            .filter_map(|&index| materialize_recursive_entry(&paths[index], visibility, cancel))
            .collect();
    }

    match rayon::ThreadPoolBuilder::new()
        .num_threads(parallelism)
        .thread_name(|index| format!("explorer-search-{index}"))
        .build()
    {
        Ok(pool) => pool.install(|| {
            result_indices
                .par_iter()
                .map(|&index| materialize_recursive_entry(&paths[index], visibility, cancel))
                .collect::<Vec<_>>()
                .into_iter()
                .flatten()
                .collect()
        }),
        Err(_) => result_indices
            .iter()
            .filter_map(|&index| materialize_recursive_entry(&paths[index], visibility, cancel))
            .collect(),
    }
}

fn recursive_search_parallelism(work_count: usize) -> usize {
    std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(1)
        .min(work_count.max(1))
        .min(RECURSIVE_SEARCH_MAX_PARALLELISM)
}

fn materialize_recursive_entry(
    recursive_path: &RecursiveSearchPath,
    visibility: EntryVisibility,
    cancel: &AtomicBool,
) -> Option<FileEntry> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }

    let path = recursive_path.path();
    let link_metadata = fs::symlink_metadata(&path).ok()?;
    if should_hide_entry_with_metadata(&recursive_path.file_name, &path, visibility, &link_metadata)
        || cancel.load(Ordering::Relaxed)
    {
        return None;
    }

    FileEntry::from_path_with_link_metadata(path, link_metadata)
}

#[cfg(feature = "benchmarks")]
#[doc(hidden)]
pub mod benchmark_support {
    use super::*;

    pub struct ScannedPaths {
        root: PathBuf,
        visibility: EntryVisibility,
        paths: Arc<Vec<RecursiveSearchPath>>,
    }

    pub struct FilteredPaths(Vec<usize>);

    pub struct MaterializedEntries(Vec<FileEntry>);

    pub struct SearchResult(RecursiveSearchOutput);

    impl ScannedPaths {
        pub fn len(&self) -> usize {
            self.paths.len()
        }

        pub fn is_empty(&self) -> bool {
            self.paths.is_empty()
        }
    }

    impl FilteredPaths {
        pub fn len(&self) -> usize {
            self.0.len()
        }

        pub fn is_empty(&self) -> bool {
            self.0.is_empty()
        }
    }

    impl MaterializedEntries {
        pub fn len(&self) -> usize {
            self.0.len()
        }

        pub fn is_empty(&self) -> bool {
            self.0.is_empty()
        }
    }

    impl SearchResult {
        pub fn entry_count(&self) -> usize {
            self.0.entries.len()
        }

        pub fn scanned_path_count(&self) -> usize {
            self.0.scanned_paths.len()
        }
    }

    pub fn scan(root: &Path, show_hidden_files: bool) -> ScannedPaths {
        let visibility = EntryVisibility::from(show_hidden_files);
        ScannedPaths {
            root: root.to_path_buf(),
            visibility,
            paths: scan_recursive_paths(root, visibility, Arc::new(AtomicBool::new(false))),
        }
    }

    pub fn filter(paths: &ScannedPaths, query: &str) -> FilteredPaths {
        FilteredPaths(filter_recursive_paths(
            &paths.paths,
            query,
            &AtomicBool::new(false),
        ))
    }

    pub fn materialize(paths: &ScannedPaths, filtered: &FilteredPaths) -> MaterializedEntries {
        MaterializedEntries(materialize_recursive_entries(
            &paths.paths,
            &filtered.0,
            paths.visibility,
            &AtomicBool::new(false),
        ))
    }

    pub fn cancelled_materialize(paths: &ScannedPaths, filtered: &FilteredPaths) -> usize {
        materialize_recursive_entries(
            &paths.paths,
            &filtered.0,
            paths.visibility,
            &AtomicBool::new(true),
        )
        .len()
    }

    pub fn cached_search(paths: &ScannedPaths, query: &str) -> SearchResult {
        SearchResult(recursive_search_entries(
            0,
            paths.root.clone(),
            query.to_owned(),
            paths.visibility,
            Some(RecursiveSearchCache {
                root: paths.root.clone(),
                visibility: paths.visibility,
                paths: paths.paths.clone(),
            }),
            Arc::new(AtomicBool::new(false)),
            Arc::new(RecursiveSearchProgress::default()),
        ))
    }

    pub fn uncached_search(root: &Path, query: &str, show_hidden_files: bool) -> SearchResult {
        SearchResult(recursive_search_entries(
            0,
            root.to_path_buf(),
            query.to_owned(),
            EntryVisibility::from(show_hidden_files),
            None,
            Arc::new(AtomicBool::new(false)),
            Arc::new(RecursiveSearchProgress::default()),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::test_support::TempDir;
    use std::fs;

    fn recursive_paths(paths: Vec<PathBuf>) -> Arc<Vec<RecursiveSearchPath>> {
        Arc::new(
            paths
                .into_iter()
                .map(|path| {
                    let file_name = path.file_name().unwrap().to_owned();
                    let depth = path.components().count();
                    RecursiveSearchPath {
                        parent_path: Arc::from(path.parent().unwrap_or(Path::new(""))),
                        normalized_name: file_name.to_string_lossy().to_lowercase(),
                        file_name,
                        depth,
                    }
                })
                .collect::<Vec<_>>(),
        )
    }

    fn path_names(paths: &[RecursiveSearchPath]) -> Vec<String> {
        let mut names = paths
            .iter()
            .map(|path| {
                path.path()
                    .file_name()
                    .expect("file name")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        names.sort();
        names
    }

    fn filtered_paths(
        paths: &[RecursiveSearchPath],
        query: &str,
        cancel: &AtomicBool,
    ) -> Vec<PathBuf> {
        filter_recursive_paths(paths, query, cancel)
            .into_iter()
            .map(|index| paths[index].path())
            .collect()
    }

    #[test]
    fn recursive_scan_includes_nested_items() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir(&child).expect("create child");
        fs::write(temp.path().join("root.txt"), b"root").expect("create root file");
        fs::write(child.join("nested.txt"), b"nested").expect("create nested file");

        let cancel = Arc::new(AtomicBool::new(false));
        let paths = scan_recursive_paths(temp.path(), true, cancel);

        assert_eq!(path_names(&paths), vec!["child", "nested.txt", "root.txt"]);
    }

    #[test]
    fn recursive_scan_publishes_discovered_item_count() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir(&child).expect("create child");
        fs::write(temp.path().join("root.txt"), b"root").expect("create root file");
        fs::write(child.join("nested.txt"), b"nested").expect("create nested file");
        let progress = AtomicUsize::new(0);

        let paths = scan_recursive_paths_with_progress(
            temp.path(),
            true.into(),
            Arc::new(AtomicBool::new(false)),
            Some(&progress),
        );

        assert_eq!(progress.load(Ordering::Relaxed), paths.len());
        assert_eq!(progress.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn parallel_scan_keeps_sibling_order_and_counts_each_visible_path_once() {
        let temp = TempDir::new();
        // Span multiple batches and the progress update boundary.
        for i in 0..35 {
            let dir = temp.path().join(format!("shelf-{i}"));
            fs::create_dir(&dir).unwrap();
            fs::write(dir.join("ΒΗΤΑ.txt"), b"").unwrap();
            fs::write(dir.join(".hidden"), b"").unwrap();
        }
        let extra = temp.path().join("shelf-0");
        for i in 0..257 {
            fs::write(extra.join(format!("other-{i}")), b"").unwrap();
        }
        let progress = AtomicUsize::new(0);
        let cancel = Arc::new(AtomicBool::new(false));
        let paths = scan_recursive_paths_with_progress(
            temp.path(),
            false.into(),
            cancel.clone(),
            Some(&progress),
        );
        assert_eq!(paths.len(), 35 * 2 + 257);
        assert_eq!(progress.load(Ordering::Relaxed), paths.len());
        let expected = paths
            .iter()
            .filter(|entry| entry.depth == 1)
            .map(|dir| dir.path().join("ΒΗΤΑ.txt"))
            .collect::<Vec<_>>();
        assert_eq!(expected.len(), 35);
        assert_eq!(filtered_paths(&paths, "βητα", &cancel), expected);
        assert_eq!(filter_recursive_paths(&paths, "other", &cancel).len(), 257);
        assert!(filter_recursive_paths(&paths, "hidden", &cancel).is_empty());
    }

    #[cfg(windows)]
    #[test]
    fn windows_scan_checks_hidden_attributes_before_caching_or_descending() {
        use windows::{
            Win32::Storage::FileSystem::{
                FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, SetFileAttributesW,
            },
            core::PCWSTR,
        };
        let temp = TempDir::new();
        let dir = temp.path().join("private");
        let file = temp.path().join("secret.txt");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("nested.txt"), b"").unwrap();
        fs::write(&file, b"").unwrap();
        fs::write(temp.path().join(".visible"), b"").unwrap();
        let set_attributes = |attributes| {
            for path in [&file, &dir] {
                let wide = crate::os_paths::native_path_wide(path);
                unsafe { SetFileAttributesW(PCWSTR(wide.as_ptr()), attributes).unwrap() };
            }
        };
        let cancel = Arc::new(AtomicBool::new(false));
        set_attributes(FILE_ATTRIBUTE_HIDDEN);
        let filtered = scan_recursive_paths(
            temp.path(),
            EntryVisibility::new(true, false),
            cancel.clone(),
        );
        let all = scan_recursive_paths(temp.path(), true, cancel);
        set_attributes(FILE_ATTRIBUTE_NORMAL);
        assert_eq!(path_names(&filtered), [".visible"]);
        assert_eq!(
            path_names(&all),
            [".visible", "nested.txt", "private", "secret.txt"]
        );
    }

    #[test]
    fn missing_search_directory_is_skipped() {
        let temp = TempDir::new();
        let missing = temp.path().join("removed");
        let paths = scan_recursive_paths(&missing, false, Arc::new(AtomicBool::new(false)));
        assert!(paths.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_subtree_does_not_hide_its_siblings() {
        use std::os::unix::fs::PermissionsExt;

        let temp = TempDir::new();
        let blocked = temp.path().join("blocked");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("nested.txt"), b"").unwrap();
        fs::write(temp.path().join("visible.txt"), b"").unwrap();
        let original = fs::metadata(&blocked).unwrap().permissions();
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0)).unwrap();
        // Root can still read a directory with mode 000.
        let inaccessible = fs::read_dir(&blocked).is_err();
        let paths = scan_recursive_paths(temp.path(), true, Arc::new(AtomicBool::new(false)));
        fs::set_permissions(&blocked, original).unwrap();
        if inaccessible {
            assert_eq!(path_names(&paths), ["blocked", "visible.txt"]);
        } else {
            assert_eq!(path_names(&paths), ["blocked", "nested.txt", "visible.txt"]);
        }
    }

    #[test]
    fn recursive_search_progress_exposes_phase_and_retains_count() {
        let progress = RecursiveSearchProgress::default();
        assert_eq!(
            progress.snapshot(),
            RecursiveSearchProgressSnapshot::Searching(None)
        );

        progress.scanning.store(true, Ordering::Relaxed);
        assert_eq!(
            progress.snapshot(),
            RecursiveSearchProgressSnapshot::Scanning(0)
        );

        progress.scanned_paths.store(42, Ordering::Relaxed);
        assert_eq!(
            progress.snapshot(),
            RecursiveSearchProgressSnapshot::Scanning(42)
        );

        progress.scanning.store(false, Ordering::Relaxed);
        assert_eq!(
            progress.snapshot(),
            RecursiveSearchProgressSnapshot::Searching(Some(42))
        );
    }

    #[test]
    fn recursive_scan_reconstructs_exact_paths() {
        let temp = TempDir::new();
        let nested = temp.path().join("child").join("Mixed Case.txt");
        fs::create_dir(nested.parent().unwrap()).expect("create child");
        fs::write(&nested, b"nested").expect("create nested file");

        let paths = scan_recursive_paths(temp.path(), true, Arc::new(AtomicBool::new(false)));

        assert!(paths.iter().any(|path| path.path() == nested));
    }

    #[test]
    fn recursive_scan_honors_hidden_and_metadata_filtering() {
        let temp = TempDir::new();
        fs::write(temp.path().join(".hidden"), b"hidden").expect("create hidden");
        fs::write(temp.path().join(".DS_Store"), b"metadata").expect("create metadata");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible");

        let cancel = Arc::new(AtomicBool::new(false));
        let paths = scan_recursive_paths(temp.path(), false, cancel);

        assert_eq!(path_names(&paths), vec!["visible.txt"]);
    }

    #[test]
    fn recursive_scan_does_not_recurse_into_hidden_directories_when_hidden_files_are_off() {
        let temp = TempDir::new();
        let hidden = temp.path().join(".hidden-dir");
        fs::create_dir(&hidden).expect("create hidden directory");
        fs::write(hidden.join("nested.txt"), b"nested").expect("create nested file");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible");

        let cancel = Arc::new(AtomicBool::new(false));
        let paths = scan_recursive_paths(temp.path(), false, cancel);

        assert_eq!(path_names(&paths), vec!["visible.txt"]);
    }

    #[test]
    fn recursive_scan_includes_hidden_directories_when_hidden_files_are_on() {
        let temp = TempDir::new();
        let hidden = temp.path().join(".hidden-dir");
        fs::create_dir(&hidden).expect("create hidden directory");
        fs::write(hidden.join("nested.txt"), b"nested").expect("create nested file");
        fs::write(hidden.join(".DS_Store"), b"metadata").expect("create nested metadata");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible");

        let cancel = Arc::new(AtomicBool::new(false));
        let paths = scan_recursive_paths(temp.path(), true, cancel);

        assert_eq!(
            path_names(&paths),
            vec![".hidden-dir", "nested.txt", "visible.txt"]
        );
    }

    #[test]
    fn recursive_scan_shows_dot_items_without_enabling_hidden_attributes() {
        let temp = TempDir::new();
        fs::create_dir(temp.path().join(".dot-dir")).expect("create dot directory");
        fs::write(temp.path().join(".dot-file"), b"dot").expect("create dot file");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible file");

        let paths = scan_recursive_paths(
            temp.path(),
            EntryVisibility::new(true, false),
            Arc::new(AtomicBool::new(false)),
        );

        assert_eq!(
            path_names(&paths),
            vec![".dot-dir", ".dot-file", "visible.txt"]
        );
    }

    #[test]
    fn recursive_scan_honors_existing_cancellation() {
        let temp = TempDir::new();
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible");

        let cancel = Arc::new(AtomicBool::new(true));
        let paths = scan_recursive_paths(temp.path(), true, cancel);

        assert!(paths.is_empty());
    }

    #[test]
    fn filter_matches_basename_only() {
        let paths = recursive_paths(vec![
            PathBuf::from("reports").join("image.png"),
            PathBuf::from("other").join("report.txt"),
        ]);
        let cancel = AtomicBool::new(false);

        assert_eq!(
            filtered_paths(&paths, "report", &cancel),
            vec![PathBuf::from("other").join("report.txt")]
        );
    }

    #[test]
    fn filter_matches_case_insensitively() {
        let paths = recursive_paths(vec![
            PathBuf::from("reports").join("image.png"),
            PathBuf::from("other").join("Annual Report.txt"),
        ]);
        let cancel = AtomicBool::new(false);

        assert_eq!(
            filtered_paths(&paths, "REPORT", &cancel),
            vec![PathBuf::from("other").join("Annual Report.txt")]
        );
    }

    #[test]
    fn filter_treats_regex_characters_as_literal_substring_text() {
        let paths = recursive_paths(vec![
            PathBuf::from("file[1].txt"),
            PathBuf::from("file1.txt"),
            PathBuf::from("notes.txt"),
        ]);
        let cancel = AtomicBool::new(false);

        assert_eq!(
            filtered_paths(&paths, "[1]", &cancel),
            vec![PathBuf::from("file[1].txt")]
        );
    }

    #[test]
    fn filter_preserves_scan_order_for_duplicate_basenames() {
        let expected = vec![
            PathBuf::from("z").join("report.txt"),
            PathBuf::from("a").join("report.txt"),
        ];
        let paths = recursive_paths(vec![
            expected[0].clone(),
            expected[1].clone(),
            PathBuf::from("middle").join("other.txt"),
        ]);
        let cancel = AtomicBool::new(false);

        assert_eq!(filtered_paths(&paths, "report", &cancel), expected);
    }

    #[test]
    fn filter_sorts_shallow_matches_before_deep_matches() {
        let expected = vec![
            PathBuf::from("root-report.txt"),
            PathBuf::from("a").join("report.txt"),
            PathBuf::from("a").join("b").join("report.txt"),
        ];
        let paths = recursive_paths(vec![
            expected[2].clone(),
            expected[1].clone(),
            PathBuf::from("other.txt"),
            expected[0].clone(),
        ]);
        let cancel = AtomicBool::new(false);

        assert_eq!(filtered_paths(&paths, "report", &cancel), expected);
    }

    #[test]
    fn materialized_recursive_entries_follow_depth_sorted_match_order() {
        let temp = TempDir::new();
        let shallow = temp.path().join("report-root.txt");
        let middle_dir = temp.path().join("middle");
        let deep_dir = middle_dir.join("deep");
        let middle = middle_dir.join("report-middle.txt");
        let deep = deep_dir.join("report-deep.txt");
        fs::create_dir_all(&deep_dir).expect("create nested directories");
        fs::write(&shallow, b"shallow").expect("create shallow report");
        fs::write(&middle, b"middle").expect("create middle report");
        fs::write(&deep, b"deep").expect("create deep report");
        let paths = recursive_paths(vec![deep.clone(), middle.clone(), shallow.clone()]);
        let indices = filter_recursive_paths(&paths, "report", &AtomicBool::new(false));

        let entries =
            materialize_recursive_entries(&paths, &indices, true, &AtomicBool::new(false));

        assert_eq!(
            entries
                .into_iter()
                .map(|entry| entry.path)
                .collect::<Vec<_>>(),
            vec![shallow, middle, deep]
        );
    }

    #[test]
    fn filter_honors_existing_cancellation() {
        let paths = recursive_paths(vec![PathBuf::from("report.txt")]);
        let cancel = AtomicBool::new(true);

        assert!(filter_recursive_paths(&paths, "report", &cancel).is_empty());
    }

    #[test]
    fn recursive_search_reuses_shared_cached_paths() {
        let temp = TempDir::new();
        let report = temp.path().join("report.txt");
        let notes = temp.path().join("notes.txt");
        fs::write(&report, b"report").expect("create report");
        fs::write(&notes, b"notes").expect("create notes");
        let cancel = Arc::new(AtomicBool::new(false));
        let paths = recursive_paths(vec![report.clone(), notes]);
        let progress = Arc::new(RecursiveSearchProgress::default());
        let cache = RecursiveSearchCache {
            root: temp.path().to_path_buf(),
            visibility: true.into(),
            paths: paths.clone(),
        };

        let output = recursive_search_entries(
            1,
            temp.path().to_path_buf(),
            "report".to_owned(),
            true,
            Some(cache),
            cancel,
            progress.clone(),
        );

        assert!(Arc::ptr_eq(&output.scanned_paths, &paths));
        assert_eq!(output.entries.len(), 1);
        assert_eq!(output.entries[0].path, report);
        assert_eq!(
            progress.snapshot(),
            RecursiveSearchProgressSnapshot::Searching(Some(2))
        );
    }

    #[test]
    fn recursive_search_skips_missing_files_during_materialization() {
        let temp = TempDir::new();
        let existing = temp.path().join("report.txt");
        let missing = temp.path().join("report-missing.txt");
        fs::write(&existing, b"existing").expect("create existing match");
        let cancel = Arc::new(AtomicBool::new(false));
        let cached_search = RecursiveSearchCache {
            root: temp.path().to_path_buf(),
            visibility: true.into(),
            paths: recursive_paths(vec![existing.clone(), missing]),
        };

        let output = recursive_search_entries(
            1,
            temp.path().to_path_buf(),
            "report".to_owned(),
            true,
            Some(cached_search),
            cancel,
            Arc::new(RecursiveSearchProgress::default()),
        );

        assert_eq!(output.entries.len(), 1);
        assert_eq!(output.entries[0].path, existing);
    }

    #[test]
    fn materialization_hides_hidden_matches_when_hidden_files_are_off() {
        let temp = TempDir::new();
        let hidden = temp.path().join(".hidden-report.txt");
        let visible = temp.path().join("visible-report.txt");
        fs::write(&hidden, b"hidden").expect("create hidden report");
        fs::write(&visible, b"visible").expect("create visible report");
        let paths = recursive_paths(vec![hidden, visible.clone()]);
        let indices = filter_recursive_paths(&paths, "report", &AtomicBool::new(false));

        let entries =
            materialize_recursive_entries(&paths, &indices, false, &AtomicBool::new(false));

        assert_eq!(
            entries
                .into_iter()
                .map(|entry| entry.path)
                .collect::<Vec<_>>(),
            vec![visible]
        );
    }

    #[test]
    fn parallel_materialization_preserves_match_order() {
        let temp = TempDir::new();
        let expected = (0..PARALLEL_MATERIALIZATION_THRESHOLD + 8)
            .rev()
            .map(|index| temp.path().join(format!("report-{index:03}.txt")))
            .collect::<Vec<_>>();
        for path in &expected {
            fs::write(path, b"report").expect("create report");
        }
        let paths = recursive_paths(expected.clone());
        let indices = filter_recursive_paths(&paths, "report", &AtomicBool::new(false));

        let entries =
            materialize_recursive_entries(&paths, &indices, true, &AtomicBool::new(false));

        assert_eq!(
            entries
                .into_iter()
                .map(|entry| entry.path)
                .collect::<Vec<_>>(),
            expected
        );
    }

    #[test]
    fn materialization_discards_results_after_cancellation() {
        let temp = TempDir::new();
        let report = temp.path().join("report.txt");
        fs::write(&report, b"report").expect("create report");
        let paths = recursive_paths(vec![report]);
        let cancel = AtomicBool::new(true);

        assert!(materialize_recursive_entries(&paths, &[0], true, &cancel).is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn recursive_scan_does_not_recurse_into_symlinked_directories() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new();
        let real = temp.path().join("real");
        let link = temp.path().join("link");
        fs::create_dir(&real).expect("create real directory");
        fs::write(real.join("nested.txt"), b"nested").expect("create nested file");
        symlink(&real, &link).expect("create symlink");

        let cancel = Arc::new(AtomicBool::new(false));
        let paths = scan_recursive_paths(temp.path(), true, cancel);

        assert_eq!(path_names(&paths), vec!["link", "nested.txt", "real"]);
        let link_indices = filter_recursive_paths(&paths, "link", &AtomicBool::new(false));
        let entries =
            materialize_recursive_entries(&paths, &link_indices, true, &AtomicBool::new(false));
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_directory_like());
        assert_eq!(entries[0].path, link);
    }

    #[cfg(windows)]
    #[test]
    fn recursive_scan_does_not_recurse_into_symlinked_directories() {
        use std::io;
        use std::os::windows::fs::symlink_dir;

        let temp = TempDir::new();
        let real = temp.path().join("real");
        let link = temp.path().join("link");
        fs::create_dir(&real).expect("create real directory");
        fs::write(real.join("nested.txt"), b"nested").expect("create nested file");
        match symlink_dir(&real, &link) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => return,
            Err(error) => panic!("create symlink: {error}"),
        }

        let cancel = Arc::new(AtomicBool::new(false));
        let paths = scan_recursive_paths(temp.path(), true, cancel);

        assert_eq!(path_names(&paths), vec!["link", "nested.txt", "real"]);
        let link_indices = filter_recursive_paths(&paths, "link", &AtomicBool::new(false));
        let entries =
            materialize_recursive_entries(&paths, &link_indices, true, &AtomicBool::new(false));
        assert_eq!(entries.len(), 1);
        assert!(entries[0].is_directory_like());
        assert_eq!(entries[0].path, link);
    }
}
