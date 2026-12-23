use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs, io,
    path::{Component, Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::SystemTime,
};

use xxhash_rust::xxh3::xxh3_64;

use crate::explorer::{
    entry::FileEntry,
    filesystem::{
        archive_path_is_supported, extract_archive_entries_to_directory, list_archive_entries,
    },
};

const ARCHIVE_CACHE_DIRECTORY: &str = "archive-materialized-v1";

#[cfg(target_os = "windows")]
fn virtual_root() -> PathBuf {
    PathBuf::from(r"\\explorer.archive\archives")
}

#[cfg(not(target_os = "windows"))]
fn virtual_root() -> PathBuf {
    PathBuf::from("/__explorer_archive__/archives")
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ArchiveFingerprint {
    len: u64,
    modified: Option<SystemTime>,
}

#[derive(Clone, Debug)]
struct ArchiveNode {
    root: PathBuf,
    parent: Option<PathBuf>,
    inner_path: PathBuf,
    name: String,
    is_directory: bool,
}

#[derive(Clone, Debug)]
struct ArchiveRoot {
    source: PathBuf,
    outer_source: PathBuf,
    display_name: String,
    nested_entry: Option<PathBuf>,
    fingerprint: Option<ArchiveFingerprint>,
    indexed: bool,
    inner_to_virtual: HashMap<PathBuf, PathBuf>,
    nodes: HashMap<PathBuf, ArchiveNode>,
}

#[derive(Default)]
struct ArchiveState {
    roots: HashMap<PathBuf, Arc<ArchiveRoot>>,
    mounts: HashMap<String, PathBuf>,
}

impl ArchiveState {
    fn root(&self, path: &Path) -> Option<&Arc<ArchiveRoot>> {
        let prefix = virtual_root();
        let id = path.strip_prefix(&prefix).ok()?.components().next()?;
        self.roots.get(&prefix.join(id))
    }

    fn node(&self, path: &Path) -> Option<&ArchiveNode> {
        self.root(path)?.nodes.get(path)
    }
}

fn state() -> &'static Mutex<ArchiveState> {
    static STATE: OnceLock<Mutex<ArchiveState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(ArchiveState::default()))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ArchiveBreadcrumbInfo {
    pub(super) physical_parent: PathBuf,
    pub(super) segments: Vec<(String, PathBuf)>,
}

pub(super) fn is_archive_path(path: &Path) -> bool {
    path.starts_with(virtual_root())
}

pub(super) fn is_dir(path: &Path) -> bool {
    node(path).is_some_and(|node| node.is_directory)
}

pub(super) fn is_file(path: &Path) -> bool {
    node(path).is_some_and(|node| !node.is_directory)
}

pub(super) fn is_archive_entry(entry: &FileEntry) -> bool {
    if is_archive_path(&entry.path) {
        !entry.is_directory_like() && archive_path_is_supported(Path::new(&entry.name))
    } else {
        entry.regular_file && archive_path_is_supported(&entry.path)
    }
}

pub(super) fn mount(path: &Path) -> Result<PathBuf, String> {
    if let Some(node) = node(path) {
        if node.is_directory || !archive_path_is_supported(Path::new(&node.name)) {
            return Err(format!("{} is not a supported archive.", node.name));
        }
        let materialized = materialize_paths(std::slice::from_ref(&path.to_path_buf()))?
            .into_iter()
            .next()
            .ok_or_else(|| format!("Could not materialize {}.", node.name))?;
        let outer_source = root_for_path(path)
            .map(|root| root.outer_source.clone())
            .unwrap_or_else(|| materialized.clone());
        return mount_source(
            materialized,
            outer_source,
            Some(path.to_path_buf()),
            node.name,
        );
    }

    if !path.is_file() || !archive_path_is_supported(path) {
        return Err(format!(
            "{} is not a supported archive.",
            display_name(path)
        ));
    }
    let source = path.to_path_buf();
    mount_source(source.clone(), source.clone(), None, display_name(&source))
}

fn mount_source(
    source: PathBuf,
    outer_source: PathBuf,
    nested_entry: Option<PathBuf>,
    display_name: String,
) -> Result<PathBuf, String> {
    let mount_key = format!(
        "{}\0{}",
        source.to_string_lossy(),
        nested_entry
            .as_deref()
            .map(Path::to_string_lossy)
            .unwrap_or_default()
    );
    let mut state = state().lock().unwrap_or_else(|error| error.into_inner());
    if let Some(root) = state.mounts.get(&mount_key) {
        return Ok(root.clone());
    }

    let id = xxh3_64(mount_key.as_bytes());
    let root_path = virtual_root().join(format!(
        "archive-{id:016x}-{}",
        safe_virtual_name(&display_name)
    ));
    let mut root = ArchiveRoot {
        source,
        outer_source,
        display_name: display_name.clone(),
        nested_entry,
        fingerprint: None,
        indexed: false,
        inner_to_virtual: HashMap::from([(PathBuf::new(), root_path.clone())]),
        nodes: HashMap::new(),
    };
    root.nodes.insert(
        root_path.clone(),
        ArchiveNode {
            root: root_path.clone(),
            parent: None,
            inner_path: PathBuf::new(),
            name: display_name,
            is_directory: true,
        },
    );
    state.roots.insert(root_path.clone(), Arc::new(root));
    state.mounts.insert(mount_key, root_path.clone());
    Ok(root_path)
}

pub(super) fn list_dir(path: &Path) -> io::Result<Vec<FileEntry>> {
    ensure_index(path).map_err(io::Error::other)?;
    let root = root_for_path(path)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "archive root not found"))?;
    let current = root
        .nodes
        .get(path)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "archive location not found"))?;
    if !current.is_directory {
        return Err(io::Error::new(
            io::ErrorKind::NotADirectory,
            "archive location is not a directory",
        ));
    }

    let mut children = root
        .nodes
        .values()
        .filter(|child| child.parent.as_deref() == Some(path))
        .map(|child| {
            FileEntry::from_provider(
                root.inner_to_virtual[&child.inner_path].clone(),
                child.name.clone(),
                child.is_directory,
                None,
                None,
            )
        })
        .collect::<Vec<_>>();
    children.shrink_to_fit();
    Ok(children)
}

fn ensure_index(path: &Path) -> Result<(), String> {
    let root_path = node(path)
        .map(|node| node.root)
        .ok_or_else(|| "Archive location not found.".to_owned())?;
    let previous = root_for_path(path).ok_or("Archive root not found.")?;
    let source = previous.source.clone();
    let fingerprint = fingerprint(&source)?;
    if previous.indexed && previous.fingerprint == Some(fingerprint) {
        return Ok(());
    }

    let listed = list_archive_entries(&source)?;
    let mut hierarchy = BTreeMap::<PathBuf, bool>::new();
    for entry in listed {
        let components = normal_components(&entry.path);
        if components.is_empty() {
            continue;
        }
        let mut current = PathBuf::new();
        for (index, component) in components.iter().enumerate() {
            current.push(component);
            let is_final = index + 1 == components.len();
            let is_directory = !is_final || entry.is_directory;
            hierarchy
                .entry(current.clone())
                .and_modify(|existing| *existing |= is_directory)
                .or_insert(is_directory);
        }
    }

    let mut nodes = HashMap::with_capacity(hierarchy.len() + 1);
    nodes.insert(root_path.clone(), previous.nodes[&root_path].clone());
    let mut inner_to_virtual = HashMap::from([(PathBuf::new(), root_path.clone())]);

    for (inner_path, is_directory) in hierarchy {
        let Some(name) = inner_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        let parent_inner = inner_path.parent().unwrap_or_else(|| Path::new(""));
        let Some(parent_virtual) = inner_to_virtual.get(parent_inner).cloned() else {
            continue;
        };
        let virtual_path = parent_virtual.join(virtual_component(&name, &inner_path));
        nodes.insert(
            virtual_path.clone(),
            ArchiveNode {
                root: root_path.clone(),
                parent: Some(parent_virtual),
                inner_path: inner_path.clone(),
                name,
                is_directory,
            },
        );
        inner_to_virtual.insert(inner_path, virtual_path.clone());
    }

    let updated = Arc::new(ArchiveRoot {
        source,
        fingerprint: Some(fingerprint),
        indexed: true,
        nodes,
        inner_to_virtual,
        outer_source: previous.outer_source.clone(),
        display_name: previous.display_name.clone(),
        nested_entry: previous.nested_entry.clone(),
    });
    // Publish a complete index. Readers can finish using the previous snapshot.
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let current = guard
        .roots
        .get_mut(&root_path)
        .ok_or("Archive closed during indexing.")?;
    if Arc::ptr_eq(current, &previous) {
        *current = updated;
    } else if current.fingerprint != Some(fingerprint) {
        return Err("Archive changed during indexing.".into());
    }
    Ok(())
}

pub(super) fn parent(path: &Path) -> Option<PathBuf> {
    let state = state().lock().unwrap_or_else(|error| error.into_inner());
    let node = state.node(path)?;
    if let Some(parent) = &node.parent {
        return Some(parent.clone());
    }
    let root = state.roots.get(&node.root)?;
    root.nested_entry
        .as_deref()
        .and_then(|entry| state.node(entry))
        .and_then(|entry| entry.parent.clone())
        .or_else(|| root.source.parent().map(Path::to_path_buf))
}

pub(super) fn exit_selection(path: &Path) -> Option<(PathBuf, PathBuf)> {
    let state = state().lock().unwrap_or_else(|error| error.into_inner());
    let node = state.node(path)?;
    if node.parent.is_some() {
        return None;
    }
    let root = state.roots.get(&node.root)?;
    if let Some(entry) = &root.nested_entry {
        let parent = state.node(entry)?.parent.clone()?;
        return Some((parent, entry.clone()));
    }
    Some((root.source.parent()?.to_path_buf(), root.source.clone()))
}

pub(super) fn display_name_for_path(path: &Path) -> Option<String> {
    node(path).map(|node| node.name)
}

pub(super) fn display_address(path: &Path) -> Option<String> {
    let info = breadcrumb_info(path)?;
    let mut address = info.physical_parent.display().to_string();
    for (label, _) in info.segments {
        if !address.ends_with(std::path::MAIN_SEPARATOR) && !address.is_empty() {
            address.push(std::path::MAIN_SEPARATOR);
        }
        address.push_str(&label);
    }
    Some(address)
}

pub(super) fn breadcrumb_info(path: &Path) -> Option<ArchiveBreadcrumbInfo> {
    let state = state().lock().unwrap_or_else(|error| error.into_inner());
    breadcrumb_info_locked(path, &state)
}

fn breadcrumb_info_locked(path: &Path, state: &ArchiveState) -> Option<ArchiveBreadcrumbInfo> {
    let node = state.node(path)?;
    let root = state.roots.get(&node.root)?;
    let mut info = if let Some(nested_entry) = &root.nested_entry {
        let nested = state.node(nested_entry)?;
        let containing = nested.parent.as_deref()?;
        let mut info = breadcrumb_info_locked(containing, state)?;
        info.segments
            .push((root.display_name.clone(), node.root.clone()));
        info
    } else {
        ArchiveBreadcrumbInfo {
            physical_parent: root.source.parent()?.to_path_buf(),
            segments: vec![(root.display_name.clone(), node.root.clone())],
        }
    };

    if !node.inner_path.as_os_str().is_empty() {
        let mut inner = PathBuf::new();
        for component in normal_components(&node.inner_path) {
            inner.push(&component);
            let target = root.inner_to_virtual.get(&inner)?.clone();
            info.segments
                .push((component.to_string_lossy().into_owned(), target));
        }
    }
    Some(info)
}

pub(super) fn materialize_for_open(path: &Path) -> io::Result<PathBuf> {
    materialize_paths(std::slice::from_ref(&path.to_path_buf()))
        .map_err(io::Error::other)?
        .into_iter()
        .next()
        .ok_or_else(|| io::Error::other("archive entry was not materialized"))
}

pub(super) fn materialize_paths(paths: &[PathBuf]) -> Result<Vec<PathBuf>, String> {
    if paths.is_empty() {
        return Ok(Vec::new());
    }
    for path in paths {
        ensure_index(path)?;
    }

    let cache = materialization_cache_dir();
    fs::create_dir_all(&cache)
        .map_err(|error| format!("Could not create archive cache: {error}"))?;
    let batch = cache.join(format!(
        "batch-{}-{}",
        std::process::id(),
        unique_materialization_id()
    ));
    fs::create_dir(&batch).map_err(|error| format!("Could not create archive cache: {error}"))?;

    let result = materialize_paths_into(paths, &batch);
    if result.is_err() {
        let _ = fs::remove_dir_all(&batch);
    }
    result
}

fn materialize_paths_into(paths: &[PathBuf], batch: &Path) -> Result<Vec<PathBuf>, String> {
    #[derive(Default)]
    struct Group {
        source: PathBuf,
        entries: HashSet<PathBuf>,
        directories: HashSet<PathBuf>,
    }

    let (groups, outputs) = {
        let mut groups = HashMap::<PathBuf, Group>::new();
        let mut outputs = Vec::with_capacity(paths.len());
        for selected_path in paths {
            let root = root_for_path(selected_path).ok_or("Archive root not found.")?;
            let selected = root
                .nodes
                .get(selected_path)
                .ok_or("Archive entry not found.")?;
            let group = groups.entry(selected.root.clone()).or_default();
            group.source = root.source.clone();
            if selected.is_directory {
                group.directories.insert(selected.inner_path.clone());
            } else {
                group.entries.insert(selected.inner_path.clone());
            }
            outputs.push(batch.join(&selected.inner_path));
            if !selected.is_directory {
                continue;
            }
            for descendant in root.nodes.values() {
                if descendant.inner_path.starts_with(&selected.inner_path) {
                    if descendant.is_directory {
                        group.directories.insert(descendant.inner_path.clone());
                    } else {
                        group.entries.insert(descendant.inner_path.clone());
                    }
                }
            }
        }
        (groups, outputs)
    };

    for group in groups.into_values() {
        for directory in &group.directories {
            fs::create_dir_all(batch.join(directory))
                .map_err(|error| format!("Could not create archive folder: {error}"))?;
        }
        let mut entries = group.entries.into_iter().collect::<Vec<_>>();
        entries.sort();
        extract_archive_entries_to_directory(&group.source, &entries, batch)?;
    }
    Ok(outputs)
}

pub(super) fn cleanup_materialization_cache() {
    let cache = materialization_cache_dir();
    let Ok(entries) = fs::read_dir(cache) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            let _ = fs::remove_dir_all(path);
        } else {
            let _ = fs::remove_file(path);
        }
    }
}

fn materialization_cache_dir() -> PathBuf {
    crate::settings::config_dir()
        .map(|directory| directory.join("cache").join(ARCHIVE_CACHE_DIRECTORY))
        .unwrap_or_else(|| std::env::temp_dir().join("explorer-archive-materialized"))
}

fn unique_materialization_id() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT_ID: AtomicU64 = AtomicU64::new(1);
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

fn root_for_path(path: &Path) -> Option<Arc<ArchiveRoot>> {
    if !is_archive_path(path) {
        return None;
    }
    state()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .root(path)
        .cloned()
}

fn node(path: &Path) -> Option<ArchiveNode> {
    root_for_path(path)?.nodes.get(path).cloned()
}

fn fingerprint(path: &Path) -> Result<ArchiveFingerprint, String> {
    let metadata = fs::metadata(path)
        .map_err(|error| format!("Could not read {}: {error}", display_name(path)))?;
    if !metadata.is_file() {
        return Err(format!("{} is no longer a file.", display_name(path)));
    }
    Ok(ArchiveFingerprint {
        len: metadata.len(),
        modified: metadata.modified().ok(),
    })
}

fn normal_components(path: &Path) -> Vec<std::ffi::OsString> {
    path.components()
        .filter_map(|component| match component {
            Component::Normal(value) => Some(value.to_os_string()),
            Component::CurDir => None,
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => None,
        })
        .collect()
}

fn virtual_component(name: &str, inner_path: &Path) -> String {
    let id = xxh3_64(inner_path.to_string_lossy().as_bytes());
    format!("entry-{id:016x}-{}", safe_virtual_name(name))
}

fn safe_virtual_name(name: &str) -> String {
    let safe = name
        .chars()
        .map(|character| {
            if matches!(
                character,
                '/' | '\\' | '\0' | '<' | '>' | ':' | '"' | '|' | '?' | '*'
            ) {
                '_'
            } else {
                character
            }
        })
        .collect::<String>();
    if safe.is_empty() {
        "archive-entry".to_owned()
    } else {
        safe
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("archive")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Cursor, Write};

    fn zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut writer = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, contents) in entries {
            writer.start_file(*name, options).unwrap();
            writer.write_all(contents).unwrap();
        }
        writer.finish().unwrap().into_inner()
    }

    fn zip_with(entries: &[(&str, &[u8])]) -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("sample.zip");
        fs::write(path, zip_bytes(entries)).unwrap();
        temp
    }

    fn deflate64_archive() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/deflate64.zip")
    }

    fn deflate64_contents() -> String {
        // The repeated marker is beyond Deflate's 32 KiB window. The fixture was
        // compressed with 7-Zip's Deflate64 encoder (ZIP method 9).
        let marker = "Start and end of the Deflate64 test file.\n";
        format!("{marker}{}{marker}", "Deflate64\n".repeat(4096))
    }

    #[test]
    fn deflate64_zip_browses_and_opens_selected_files() {
        let root = mount(&deflate64_archive()).unwrap();
        let entries = list_dir(&root).unwrap();
        assert_eq!(entries.len(), 3);
        let entry = |name: &str| entries.iter().find(|entry| entry.name == name).unwrap();
        assert!(list_dir(&entry("empty").path).unwrap().is_empty());
        let nested = list_dir(&entry("folder").path).unwrap();
        assert_eq!(nested.len(), 1);
        assert_eq!(nested[0].name, "nested.txt");

        let opened = materialize_for_open(&nested[0].path).unwrap();
        assert_eq!(fs::read_to_string(&opened).unwrap(), deflate64_contents());
        let batch = opened.parent().unwrap().parent().unwrap();
        assert!(!batch.join("plain.txt").exists());
        assert!(!batch.join("empty").exists());

        let plain = materialize_for_open(&entry("plain.txt").path).unwrap();
        assert_eq!(fs::read(plain).unwrap(), b"stored\n");
    }

    #[test]
    fn deflate64_zip_extracts_all_files_and_empty_folders() {
        use crate::explorer::filesystem::{
            ConflictChoice, PreparedFileOperation, execute_file_operation,
            prepare_extract_archives_to_directory,
        };

        let temp = tempfile::tempdir().unwrap();
        let prepared =
            prepare_extract_archives_to_directory(&[deflate64_archive()], temp.path()).unwrap();
        let PreparedFileOperation::Ready(job) = prepared else {
            panic!("unexpected conflict in an empty destination");
        };
        execute_file_operation(job, ConflictChoice::Replace).unwrap();
        let output = temp.path().join("deflate64");
        assert_eq!(
            fs::read_to_string(output.join("folder/nested.txt")).unwrap(),
            deflate64_contents()
        );
        assert_eq!(fs::read(output.join("plain.txt")).unwrap(), b"stored\n");
        assert!(output.join("empty").is_dir());
    }

    #[test]
    fn zip_rejects_rooted_and_escaping_entry_paths() {
        for name in ["/absolute.txt", r"C:\absolute.txt", "../outside.txt"] {
            let temp = zip_with(&[(name, b"invalid")]);
            let root = mount(&temp.path().join("sample.zip")).unwrap();
            let error = list_dir(&root).unwrap_err();
            assert!(error.to_string().contains("Invalid file path"), "{error}");
        }
    }

    #[test]
    fn archive_mount_lists_synthesized_folders_and_files() {
        let temp = zip_with(&[("folder/nested.txt", b"nested"), ("top.txt", b"top")]);
        let root = mount(&temp.path().join("sample.zip")).unwrap();
        let entries = list_dir(&root).unwrap();

        assert_eq!(entries.len(), 2);
        assert!(
            entries
                .iter()
                .any(|entry| entry.name == "folder" && entry.is_directory_like())
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.name == "top.txt" && !entry.is_directory_like())
        );
    }

    #[test]
    fn selected_folder_materializes_recursively() {
        let temp = zip_with(&[("folder/nested.txt", b"nested"), ("other.txt", b"other")]);
        let root = mount(&temp.path().join("sample.zip")).unwrap();
        let folder = list_dir(&root)
            .unwrap()
            .into_iter()
            .find(|entry| entry.name == "folder")
            .unwrap();
        let outputs = materialize_paths(std::slice::from_ref(&folder.path)).unwrap();

        assert_eq!(fs::read(outputs[0].join("nested.txt")).unwrap(), b"nested");
        assert!(!outputs[0].parent().unwrap().join("other.txt").exists());
    }

    #[test]
    fn multiple_selected_entries_materialize_without_unselected_files() {
        let temp = zip_with(&[
            ("first.txt", b"first"),
            ("folder/nested.txt", b"nested"),
            ("unselected.txt", b"unselected"),
        ]);
        let root = mount(&temp.path().join("sample.zip")).unwrap();
        let entries = list_dir(&root).unwrap();
        let first = entries
            .iter()
            .find(|entry| entry.name == "first.txt")
            .unwrap();
        let folder = entries.iter().find(|entry| entry.name == "folder").unwrap();

        let outputs = materialize_paths(&[first.path.clone(), folder.path.clone()]).unwrap();

        assert_eq!(fs::read(&outputs[0]).unwrap(), b"first");
        assert_eq!(fs::read(outputs[1].join("nested.txt")).unwrap(), b"nested");
        assert!(!outputs[0].parent().unwrap().join("unselected.txt").exists());
    }

    #[test]
    fn mounted_archive_locations_are_read_only() {
        let temp = zip_with(&[("file.txt", b"file")]);
        let root = mount(&temp.path().join("sample.zip")).unwrap();
        let explorer_fs = crate::explorer::explorer_fs::ExplorerFs::new();

        assert!(!explorer_fs.can_mutate(&root));
        assert_eq!(
            explorer_fs.refresh_driver(&root),
            crate::explorer::explorer_fs::ExplorerRefreshDriver::Poll
        );
        assert_eq!(
            explorer_fs
                .list_dir(
                    &root,
                    crate::explorer::filesystem::EntryVisibility::new(true, true)
                )
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn archive_root_exits_to_parent_and_selects_source() {
        let temp = zip_with(&[("file.txt", b"file")]);
        let source = temp.path().join("sample.zip");
        let root = mount(&source).unwrap();

        assert_eq!(
            exit_selection(&root),
            Some((temp.path().to_path_buf(), source))
        );
    }

    #[test]
    fn breadcrumb_uses_physical_parent_and_virtual_archive_segments() {
        let temp = zip_with(&[("folder/nested.txt", b"nested")]);
        let root = mount(&temp.path().join("sample.zip")).unwrap();
        let folder = list_dir(&root)
            .unwrap()
            .into_iter()
            .find(|entry| entry.name == "folder")
            .unwrap();
        let info = breadcrumb_info(&folder.path).unwrap();

        assert_eq!(info.physical_parent, temp.path());
        assert_eq!(
            info.segments
                .iter()
                .map(|part| part.0.as_str())
                .collect::<Vec<_>>(),
            vec!["sample.zip", "folder"]
        );
    }

    #[test]
    fn nested_archive_mounts_and_preserves_breadcrumb_chain() {
        let inner = zip_bytes(&[("inside.txt", b"inside")]);
        let temp = zip_with(&[("nested.zip", &inner)]);
        let root = mount(&temp.path().join("sample.zip")).unwrap();
        let nested = list_dir(&root)
            .unwrap()
            .into_iter()
            .find(|entry| entry.name == "nested.zip")
            .unwrap();

        let nested_root = mount(&nested.path).unwrap();
        let nested_entries = list_dir(&nested_root).unwrap();
        let info = breadcrumb_info(&nested_root).unwrap();

        assert!(
            nested_entries
                .iter()
                .any(|entry| entry.name == "inside.txt")
        );
        assert_eq!(
            info.segments
                .iter()
                .map(|part| part.0.as_str())
                .collect::<Vec<_>>(),
            vec!["sample.zip", "nested.zip"]
        );
        assert_eq!(exit_selection(&nested_root), Some((root, nested.path)));
    }

    #[test]
    fn fingerprint_uses_size_and_modified_time() {
        let temp = zip_with(&[("file.txt", b"file")]);
        let fingerprint = fingerprint(&temp.path().join("sample.zip")).unwrap();
        assert!(fingerprint.len > 0);
        assert!(fingerprint.modified.unwrap_or(std::time::UNIX_EPOCH) >= std::time::UNIX_EPOCH);
    }
}
