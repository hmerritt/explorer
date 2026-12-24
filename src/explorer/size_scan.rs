use rayon::prelude::*;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct Summary {
    pub files: usize,
    pub folders: usize,
    pub size: u64,
    pub size_on_disk: u64,
    // Properties reports the readable portion. Inline sizes require a complete tree.
    pub incomplete: bool,
}

impl Summary {
    pub fn add(&mut self, other: Self) {
        self.files += other.files;
        self.folders += other.folders;
        self.size = self.size.saturating_add(other.size);
        self.size_on_disk = self.size_on_disk.saturating_add(other.size_on_disk);
        self.incomplete |= other.incomplete;
    }
}

// All windows share a fixed I/O budget. A scan with no branching needs no pool.
pub(super) fn workers() -> Option<&'static rayon::ThreadPool> {
    static POOL: OnceLock<Option<rayon::ThreadPool>> = OnceLock::new();
    POOL.get_or_init(|| {
        let threads = std::thread::available_parallelism().ok()?.get().min(12);
        if threads == 1 {
            return None;
        }
        rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("folder-size-{i}"))
            .build()
            .ok()
    })
    .as_ref()
}

/// Scan a known real directory. The caller accounts for the root itself.
/// Only completed immediate children are candidates for reuse on navigation.
pub(super) fn contents(
    root: &Path,
    cancel: &AtomicBool,
    leaf: impl Fn(&fs::DirEntry, &fs::Metadata) -> Summary + Sync,
    child_done: impl Fn(PathBuf, u64) + Sync,
) -> Summary {
    let mut children = Vec::new();
    let mut total = read_directory(root, cancel, &leaf, &mut children);
    let visit = |child: PathBuf| {
        let summary = branch(&child, cancel, &leaf, 0);
        if !summary.incomplete && !cancel.load(Ordering::Relaxed) {
            child_done(child, summary.size);
        }
        summary
    };
    total.add(sum_children(children, visit));
    total
}

fn sum_children(
    children: Vec<PathBuf>,
    visit: impl Fn(PathBuf) -> Summary + Sync + Send,
) -> Summary {
    if children.len() > 1
        && let Some(pool) = workers()
    {
        return pool.install(|| {
            children
                .into_par_iter()
                .map(visit)
                .reduce(Summary::default, |mut a, b| {
                    a.add(b);
                    a
                })
        });
    }
    let mut sum = Summary::default();
    for child in children {
        sum.add(visit(child));
    }
    sum
}

fn branch(
    root: &Path,
    cancel: &AtomicBool,
    leaf: &(impl Fn(&fs::DirEntry, &fs::Metadata) -> Summary + Sync),
    splits: usize,
) -> Summary {
    let mut pending = Vec::new();
    let mut total = read_directory(root, cancel, leaf, &mut pending);
    while !pending.is_empty() && !cancel.load(Ordering::Relaxed) {
        // Limit nested parallel splits, not filesystem depth. Walk long chains
        // and the remaining work below the split limit iteratively.
        if pending.len() > 1 && splits < 8 {
            total.add(sum_children(pending, |path| {
                branch(&path, cancel, leaf, splits + 1)
            }));
            break;
        }
        let path = pending.pop().unwrap();
        total.add(read_directory(&path, cancel, leaf, &mut pending));
    }
    total
}

fn read_directory(
    path: &Path,
    cancel: &AtomicBool,
    leaf: &impl Fn(&fs::DirEntry, &fs::Metadata) -> Summary,
    children: &mut Vec<PathBuf>,
) -> Summary {
    let mut total = Summary::default();
    if cancel.load(Ordering::Relaxed) {
        return total;
    }
    let Ok(entries) = fs::read_dir(path) else {
        total.incomplete = true;
        return total;
    };
    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(entry) = entry else {
            total.incomplete = true;
            continue;
        };
        // Unix directory listings often give us the type without a stat.
        #[cfg(unix)]
        if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            total.folders += 1;
            children.push(entry.path());
            continue;
        }
        let Ok(metadata) = entry_metadata(&entry) else {
            total.incomplete = true;
            continue;
        };
        if metadata.is_dir() && !is_link(&metadata) {
            total.folders += 1;
            children.push(entry.path());
        } else {
            total.add(leaf(&entry, &metadata));
        }
    }
    total
}

fn entry_metadata(entry: &fs::DirEntry) -> std::io::Result<fs::Metadata> {
    // On Windows the listing already includes the size and attributes.
    // Resolve reparse point metadata without following the target.
    #[cfg(windows)]
    match entry.metadata() {
        Ok(metadata) if !is_link(&metadata) => Ok(metadata),
        _ => fs::symlink_metadata(entry.path()),
    }
    #[cfg(not(windows))]
    entry.metadata()
}

pub(super) fn is_link(metadata: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        super::entry::is_filesystem_directory_link(metadata)
    }
    #[cfg(not(windows))]
    {
        metadata.file_type().is_symlink()
    }
}
