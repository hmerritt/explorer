use std::{
    cell::{Cell, RefCell},
    collections::{HashMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use gpui::{App, Global};
use rayon::prelude::*;

use super::size_scan::{self, Summary};

const CACHE_CAPACITY: usize = 4096;

const FOLDER_SIZE_CACHE_TTL: Duration = Duration::from_secs(10 * 60);

pub(super) struct FolderSizeCache {
    entries: RefCell<HashMap<PathBuf, CachedFolderSize>>,
    refreshed_at: Cell<Option<Instant>>,
}

impl Global for FolderSizeCache {}

#[derive(Clone, Copy)]
struct CachedFolderSize {
    size: u64,
    started_at: Instant,
    calculated_at: Instant,
}

impl FolderSizeCache {
    pub(super) fn new() -> Self {
        Self {
            entries: RefCell::new(HashMap::new()),
            refreshed_at: Cell::new(None),
        }
    }

    pub(super) fn get(&self, path: &Path) -> Option<u64> {
        self.entries
            .borrow()
            .get(path)
            .filter(|value| value.calculated_at.elapsed() < FOLDER_SIZE_CACHE_TTL)
            .map(|value| value.size)
    }

    #[cfg(test)]
    fn get_at(&self, path: &Path, now: Instant) -> Option<u64> {
        let mut entries = self.entries.borrow_mut();
        entries.retain(|_, value| {
            now.saturating_duration_since(value.calculated_at) < FOLDER_SIZE_CACHE_TTL
        });
        entries.get(path).map(|cached| cached.size)
    }

    #[cfg(test)]
    pub(super) fn insert(&self, path: PathBuf, size: u64) {
        self.insert_at(path, size, Instant::now());
    }

    #[cfg(test)]
    fn insert_at(&self, path: PathBuf, size: u64, calculated_at: Instant) {
        self.insert_batch(Path::new(""), [(path, size)], calculated_at, calculated_at);
    }

    pub(super) fn insert_batch(
        &self,
        root: &Path,
        sizes: impl IntoIterator<Item = (PathBuf, u64)>,
        started_at: Instant,
        calculated_at: Instant,
    ) {
        // The cache is shared between tabs. A view's own generation cannot
        // prevent an older scan in another tab from undoing a refresh.
        if self
            .refreshed_at
            .get()
            .is_some_and(|refresh| started_at < refresh)
        {
            return;
        }
        let mut entries = self.entries.borrow_mut();
        entries.retain(|_, v| {
            calculated_at.saturating_duration_since(v.calculated_at) < FOLDER_SIZE_CACHE_TTL
        });
        for (path, size) in sizes {
            if entries
                .get(&path)
                .is_some_and(|v| v.started_at > started_at)
            {
                continue;
            }
            entries.insert(
                path,
                CachedFolderSize {
                    size,
                    started_at,
                    calculated_at,
                },
            );
        }
        if entries.len() > CACHE_CAPACITY {
            let excess = entries.len() - CACHE_CAPACITY;
            let mut oldest: Vec<_> = entries
                .iter()
                .map(|(path, v)| ((path.parent() == Some(root), v.calculated_at), path))
                .collect();
            oldest.select_nth_unstable(excess);
            let expired: Vec<_> = oldest[..excess].iter().map(|(_, p)| (*p).clone()).collect();
            for path in expired {
                entries.remove(&path);
            }
        }
    }

    pub(super) fn invalidate(&self, root: &Path) {
        self.refreshed_at.set(Some(Instant::now()));
        self.entries
            .borrow_mut()
            .retain(|path, _| !path.starts_with(root) && !root.starts_with(path));
    }
}

pub(crate) fn initialize(cx: &mut App) {
    cx.set_global(FolderSizeCache::new());
}

pub(super) fn clear_memory(cx: &mut App) {
    if let Some(cache) = cx.try_global::<FolderSizeCache>() {
        *cache.entries.borrow_mut() = HashMap::new();
    }
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum FolderSizeError {
    Cancelled,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct RecursiveContentCounts {
    pub(super) folder_count: usize,
    pub(super) file_count: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FolderSizeCalculation {
    pub(super) path: PathBuf,
    pub(super) size: u64,
}

fn logical_size(metadata: &fs::Metadata) -> Summary {
    Summary {
        files: 1,
        size: metadata.len(),
        ..Default::default()
    }
}

fn folder_summary(
    path: &Path,
    cancel: &AtomicBool,
    child_done: impl Fn(PathBuf, u64) + Sync,
) -> Result<Summary, FolderSizeError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FolderSizeError::Cancelled);
    }
    let metadata = fs::symlink_metadata(path).map_err(|_| FolderSizeError::Unavailable)?;
    if size_scan::is_link(&metadata) || !metadata.is_dir() {
        return Ok(logical_size(&metadata));
    }
    let mut summary = size_scan::contents(
        path,
        cancel,
        |_, metadata| logical_size(metadata),
        child_done,
    );
    summary.folders += 1;
    if cancel.load(Ordering::Relaxed) {
        Err(FolderSizeError::Cancelled)
    } else if summary.incomplete {
        Err(FolderSizeError::Unavailable)
    } else {
        Ok(summary)
    }
}

pub(super) fn calculate_folder_size(
    path: &Path,
    cancel: Arc<AtomicBool>,
) -> Result<u64, FolderSizeError> {
    folder_summary(path, &cancel, |_, _| {}).map(|s| s.size)
}

pub(super) fn calculate_recursive_content_counts(
    path: &Path,
    cancel: Arc<AtomicBool>,
) -> Result<RecursiveContentCounts, FolderSizeError> {
    folder_summary(path, &cancel, |_, _| {}).map(|s| RecursiveContentCounts {
        folder_count: s.folders,
        file_count: s.files,
    })
}

pub(super) fn calculate_folder_sizes(
    root: &Path,
    targets: Vec<PathBuf>,
    cancel: Arc<AtomicBool>,
    on_calculation: impl FnMut(FolderSizeCalculation) + Send,
) -> Result<(), FolderSizeError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FolderSizeError::Cancelled);
    }

    // Start at the missing rows. Never rescan the listing or resolve a file's
    // owning row from its full path. Only completed totals cross the UI channel.
    let mut seen = HashSet::new();
    let targets: Vec<_> = targets
        .iter()
        .filter(|path| path.parent() == Some(root) && seen.insert(path.as_path()))
        .collect();
    let remaining = AtomicUsize::new(CACHE_CAPACITY.saturating_sub(targets.len()));
    let callback = Mutex::new(on_calculation);
    let publish = |path, size| {
        let mut send = callback.lock().unwrap();
        if !cancel.load(Ordering::Relaxed) {
            send(FolderSizeCalculation { path, size });
        }
    };
    let scan = |path: &PathBuf| {
        let result = folder_summary(path, &cancel, |child, size| {
            if remaining
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_ok()
            {
                publish(child, size);
            }
        });
        if let Ok(summary) = result
            && summary.folders != 0
        {
            publish(path.clone(), summary.size);
        }
    };
    if targets.len() > 1
        && let Some(pool) = size_scan::workers()
    {
        pool.install(|| targets.into_par_iter().for_each(scan));
    } else {
        targets.into_iter().for_each(scan);
    }
    if cancel.load(Ordering::Relaxed) {
        Err(FolderSizeError::Cancelled)
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::test_support::TempDir;
    use std::path::PathBuf;
    use std::time::Duration;

    #[test]
    fn folder_size_cache_returns_fresh_values_and_expires_stale_values() {
        let cache = FolderSizeCache::new();
        let path = PathBuf::from("folder");
        let now = Instant::now();

        cache.insert_at(path.clone(), 42, now);
        assert_eq!(
            cache.get_at(&path, now + FOLDER_SIZE_CACHE_TTL - Duration::from_secs(1)),
            Some(42)
        );
        assert_eq!(cache.get_at(&path, now + FOLDER_SIZE_CACHE_TTL), None);
    }

    #[test]
    fn folder_size_cache_bounds_entries_and_prunes_unvisited_expired_folders() {
        let cache = FolderSizeCache::new();
        let now = Instant::now();
        for i in 0..5000 {
            cache.insert_at(
                PathBuf::from(format!("folder-{i}")),
                i,
                now + Duration::from_millis(i),
            );
        }
        assert_eq!(cache.entries.borrow().len(), 4096);
        assert!(!cache.entries.borrow().contains_key(Path::new("folder-0")));
        cache.insert_at(
            PathBuf::from("new"),
            1,
            now + FOLDER_SIZE_CACHE_TTL + Duration::from_secs(5),
        );
        assert_eq!(cache.entries.borrow().len(), 1);
        assert_eq!(
            cache.get_at(Path::new("unvisited"), now + FOLDER_SIZE_CACHE_TTL * 3),
            None
        );
        assert!(cache.entries.borrow().is_empty());
    }

    #[test]
    fn folder_size_cache_invalidates_requested_paths_only() {
        let cache = FolderSizeCache::new();
        let first = PathBuf::from("first");
        let second = PathBuf::from("second");
        cache.insert(first.clone(), 1);
        cache.insert(second.clone(), 2);

        cache.invalidate(&first);

        assert_eq!(cache.get(&first), None);
        assert_eq!(cache.get(&second), Some(2));
    }

    #[test]
    fn refresh_invalidates_nested_totals_and_rejects_older_scans() {
        let cache = FolderSizeCache::new();
        let root = Path::new("projects");
        let folder = root.join("explorer");
        let child = folder.join("target");
        let sibling = root.join("other");
        let before = Instant::now() - Duration::from_secs(1);
        cache.insert(folder.clone(), 7);
        cache.insert(child.clone(), 5);
        cache.insert(sibling.clone(), 3);
        cache.invalidate(&folder);
        cache.insert_batch(root, [(child.clone(), 5)], before, Instant::now());
        assert_eq!(cache.get(&child), None);
        assert_eq!(cache.get(&folder), None);
        assert_eq!(cache.get(&sibling), Some(3));

        let started = Instant::now();
        let newer = started + Duration::from_millis(1);
        cache.insert_batch(root, [(folder.clone(), 10)], newer, newer);
        cache.insert_batch(root, [(folder.clone(), 8)], started, newer);
        assert_eq!(cache.get(&folder), Some(10));
    }

    #[test]
    fn cache_keeps_requested_rows_ahead_of_speculative_children() {
        let root = Path::new("root");
        let row = root.join("folder");
        let cache = FolderSizeCache::new();
        cache.insert(row.clone(), 42);
        let now = Instant::now();
        cache.insert_batch(
            root,
            (0..CACHE_CAPACITY).map(|i| (row.join(i.to_string()), 1)),
            now,
            now,
        );
        assert_eq!(cache.entries.borrow().len(), CACHE_CAPACITY);
        assert_eq!(cache.get(&row), Some(42));
    }

    #[test]
    fn folder_size_sums_nested_files() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        let nested = folder.join("nested");
        fs::create_dir(&folder).expect("create folder");
        fs::create_dir(&nested).expect("create nested folder");
        fs::write(folder.join("a.txt"), b"abc").expect("create first file");
        fs::write(nested.join("b.txt"), b"defg").expect("create second file");
        let cancel = Arc::new(AtomicBool::new(false));

        assert_eq!(calculate_folder_size(&folder, cancel), Ok(7));
    }

    #[test]
    fn recursive_content_counts_include_root_and_nested_entries() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        let nested = folder.join("nested");
        fs::create_dir(&folder).expect("create folder");
        fs::create_dir(&nested).expect("create nested folder");
        fs::write(folder.join("a.txt"), b"a").expect("create first file");
        fs::write(nested.join("b.txt"), b"b").expect("create second file");

        assert_eq!(
            calculate_recursive_content_counts(&folder, Arc::new(AtomicBool::new(false)),),
            Ok(RecursiveContentCounts {
                folder_count: 2,
                file_count: 2,
            })
        );
        assert_eq!(
            calculate_recursive_content_counts(
                &folder.join("a.txt"),
                Arc::new(AtomicBool::new(false)),
            ),
            Ok(RecursiveContentCounts {
                folder_count: 0,
                file_count: 1,
            })
        );
    }

    #[test]
    fn batched_folder_sizes_sum_multiple_visible_siblings() {
        let temp = TempDir::new();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        let nested = first.join("nested");
        fs::create_dir(&first).expect("create first folder");
        fs::create_dir(&second).expect("create second folder");
        fs::create_dir(&nested).expect("create nested folder");
        fs::write(first.join("a.txt"), b"abc").expect("create first file");
        fs::write(nested.join("b.txt"), b"defg").expect("create nested file");
        fs::write(second.join("c.txt"), b"hello").expect("create second file");
        let cancel = Arc::new(AtomicBool::new(false));

        let calculations =
            collect_folder_sizes(temp.path(), vec![first.clone(), second.clone()], cancel)
                .expect("calculate folder sizes");
        let sizes = calculation_map(calculations);

        assert_eq!(sizes.get(&first), Some(&7));
        assert_eq!(sizes.get(&second), Some(&5));
        assert_eq!(sizes.get(&nested), Some(&4));
    }

    #[test]
    fn only_requested_rows_and_their_complete_immediate_children_are_published() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        let child = folder.join("child");
        let grandchild = child.join("grandchild");
        fs::create_dir_all(&grandchild).unwrap();
        fs::create_dir(folder.join("empty")).unwrap();
        fs::write(grandchild.join("file"), b"123").unwrap();
        fs::write(folder.join("other"), b"4567").unwrap();
        let results = collect_folder_sizes(
            temp.path(),
            vec![folder.clone(), folder.clone(), temp.path().join("missing")],
            Arc::new(AtomicBool::new(false)),
        )
        .unwrap();
        assert_eq!(results.len(), 3);
        let sizes = calculation_map(results);
        assert_eq!(sizes[&folder], 7);
        assert_eq!(sizes[&child], 3);
        assert_eq!(sizes[&folder.join("empty")], 0);
    }

    #[test]
    fn cancellation_after_child_completion_never_publishes_the_parent() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        let child = folder.join("child");
        fs::create_dir_all(&child).unwrap();
        fs::write(child.join("file"), b"123").unwrap();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut paths = Vec::new();
        let result = calculate_folder_sizes(temp.path(), vec![folder], cancel.clone(), |item| {
            paths.push(item.path);
            cancel.store(true, Ordering::Relaxed);
        });
        assert_eq!(result, Err(FolderSizeError::Cancelled));
        assert_eq!(paths, [child]);
    }

    #[test]
    fn batched_folder_sizes_emit_completed_target_before_returning() {
        let temp = TempDir::new();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::create_dir(&first).expect("create first folder");
        fs::create_dir(&second).expect("create second folder");
        fs::write(first.join("a.txt"), b"a").expect("create first file");
        fs::write(second.join("b.txt"), b"b").expect("create second file");
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_from_callback = cancel.clone();
        let mut calculations = Vec::new();

        let result = calculate_folder_sizes(
            temp.path(),
            vec![first.clone(), second.clone()],
            cancel,
            |calculation| {
                calculations.push(calculation);
                cancel_from_callback.store(true, Ordering::Relaxed);
            },
        );

        assert_eq!(result, Err(FolderSizeError::Cancelled));
        assert_eq!(calculations.len(), 1);
        assert_eq!(calculations[0].size, 1);
    }

    #[test]
    fn batched_folder_sizes_ignore_root_level_non_targets() {
        let temp = TempDir::new();
        let target = temp.path().join("target");
        let other = temp.path().join("other");
        fs::create_dir(&target).expect("create target folder");
        fs::create_dir(&other).expect("create other folder");
        fs::write(target.join("target.txt"), b"abc").expect("create target file");
        fs::write(other.join("other.txt"), b"ignored").expect("create other file");
        fs::write(temp.path().join("root.txt"), b"ignored").expect("create root file");
        let cancel = Arc::new(AtomicBool::new(false));

        let calculations = collect_folder_sizes(temp.path(), vec![target.clone()], cancel)
            .expect("calculate folder sizes");
        let sizes = calculation_map(calculations);

        assert_eq!(sizes.len(), 1);
        assert_eq!(sizes.get(&target), Some(&3));
    }

    #[test]
    fn folder_size_counts_dotfiles() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        fs::create_dir(&folder).expect("create folder");
        fs::write(folder.join(".hidden"), b"abc").expect("create hidden file");
        let cancel = Arc::new(AtomicBool::new(false));

        assert_eq!(calculate_folder_size(&folder, cancel.clone()), Ok(3));
        let calculations = collect_folder_sizes(temp.path(), vec![folder.clone()], cancel)
            .expect("calculate folder sizes");
        let sizes = calculation_map(calculations);
        assert_eq!(sizes.get(&folder), Some(&3));
    }

    #[test]
    fn folder_size_stops_when_cancelled() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        fs::create_dir(&folder).expect("create folder");
        fs::write(folder.join("a.txt"), b"abc").expect("create file");
        let cancel = Arc::new(AtomicBool::new(true));

        assert_eq!(
            calculate_folder_size(&folder, cancel.clone()),
            Err(FolderSizeError::Cancelled)
        );
        assert!(matches!(
            calculate_folder_sizes(temp.path(), vec![folder], cancel, |_| {}),
            Err(FolderSizeError::Cancelled)
        ));
        assert_eq!(
            calculate_recursive_content_counts(temp.path(), Arc::new(AtomicBool::new(true)),),
            Err(FolderSizeError::Cancelled)
        );
    }

    #[test]
    fn folder_size_reports_unavailable_for_missing_path() {
        let cancel = Arc::new(AtomicBool::new(false));

        assert_eq!(
            calculate_folder_size(&PathBuf::from("missing-folder"), cancel),
            Err(FolderSizeError::Unavailable)
        );
    }

    #[test]
    fn folder_size_does_not_descend_into_directory_symlink() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        let target = temp.path().join("target");
        let link = folder.join("link");
        fs::create_dir(&folder).expect("create folder");
        fs::create_dir(&target).expect("create target");
        fs::write(target.join("inside-target.txt"), b"not counted").expect("create target file");
        if create_directory_symlink(&target, &link).is_err() {
            return;
        }
        let link_size = fs::symlink_metadata(&link)
            .expect("read link metadata")
            .len();
        let cancel = Arc::new(AtomicBool::new(false));

        assert_eq!(
            calculate_folder_size(&folder, cancel.clone()),
            Ok(link_size)
        );
        assert_eq!(
            calculate_recursive_content_counts(&folder, cancel.clone()),
            Ok(RecursiveContentCounts {
                folder_count: 1,
                file_count: 1,
            })
        );
        let calculations = collect_folder_sizes(temp.path(), vec![folder.clone()], cancel)
            .expect("calculate folder sizes");
        let sizes = calculation_map(calculations);
        assert_eq!(sizes.get(&folder), Some(&link_size));
    }

    fn collect_folder_sizes(
        root: &Path,
        targets: Vec<PathBuf>,
        cancel: Arc<AtomicBool>,
    ) -> Result<Vec<FolderSizeCalculation>, FolderSizeError> {
        let mut calculations = Vec::new();
        calculate_folder_sizes(root, targets, cancel, |calculation| {
            calculations.push(calculation);
        })?;
        Ok(calculations)
    }

    fn calculation_map(calculations: Vec<FolderSizeCalculation>) -> HashMap<PathBuf, u64> {
        calculations
            .into_iter()
            .map(|calculation| (calculation.path, calculation.size))
            .collect()
    }

    #[cfg(not(target_os = "windows"))]
    fn create_directory_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    #[cfg(target_os = "windows")]
    fn create_directory_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_dir(target, link)
    }
}
