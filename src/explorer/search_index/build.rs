use super::monitor::Monitor;
use super::*;
use crate::explorer::{filesystem, sidebar_group_view::query_drive_capacity};
use rusqlite::Connection;
use std::sync::atomic::AtomicUsize;

const BATCH: i64 = 4096;
const RESERVE: u64 = 64 * 1024 * 1024;

#[derive(Default)]
pub(super) struct Control {
    pub pause: AtomicBool,
    pub cancel: AtomicBool,
    pub progress: Mutex<Progress>,
}
#[derive(Clone, Default)]
pub(super) struct Progress {
    pub id: u64,
    pub rules: Exclusions,
    pub root: PathBuf,
    pub current: PathBuf,
    pub count: i64,
    pub skipped: usize,
    pub changes: u64,
    pub indexed: i64,
    pub bytes: u64,
    pub elapsed: Duration,
    pub phase: &'static str,
}
pub(super) fn room(cache: &Path) -> bool {
    query_drive_capacity(cache).is_none_or(|s| s.available_bytes > RESERVE)
}
impl Control {
    fn check(&self, cache: &Path, database: &Path, phase: &'static str) -> Result<()> {
        loop {
            if self.cancel.load(Ordering::Relaxed) {
                return Err("Indexing cancelled".into());
            }
            let bytes = database_size(database);
            let paused = self.pause.load(Ordering::Relaxed);
            let full = !room(cache);
            {
                let mut p = self.progress.lock().unwrap();
                p.bytes = bytes;
                p.phase = if full {
                    "Low disk space"
                } else if paused {
                    "Paused"
                } else {
                    phase
                };
            }
            if !paused && !full {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

pub(super) struct Rules {
    record: Record,
    cache: PathBuf,
    matcher: Arc<filters::Matcher>,
    #[cfg(unix)]
    mounts: std::collections::HashSet<PathBuf>,
}
impl Rules {
    pub(super) fn new(record: &Record, cache: &Path, monitor: &Monitor) -> Result<Self> {
        Ok(Self {
            record: record.clone(),
            matcher: monitor.sink.matcher.clone(),
            cache: cache.to_owned(),
            #[cfg(unix)]
            mounts: filesystem::index_mount_points()?,
        })
    }
    pub(super) fn flags(&self, path: &Path, dir: bool) -> Result<Option<i64>> {
        self.classify(path, dir, None)
    }

    pub(super) fn entry_flags(&self, entry: &fs::DirEntry) -> Result<Option<i64>> {
        self.classify(&entry.path(), entry.file_type()?.is_dir(), Some(entry))
    }

    fn classify(
        &self,
        path: &Path,
        dir: bool,
        _entry: Option<&fs::DirEntry>,
    ) -> Result<Option<i64>> {
        let name = path.file_name().ok_or("Missing filename")?;
        if (dir && filesystem::path_is_same_or_descendant(path, &self.cache))
            || self.record.excluded(path)
            || filesystem::is_always_hidden_entry(name, path)
        {
            return Ok(None);
        }
        let mut flags = if name.as_encoded_bytes().starts_with(b".") {
            db::DOT
        } else {
            0
        };
        let rules = &self.record.rules;
        if (rules.dotfiles && flags & db::DOT != 0)
            || (!rules.patterns.is_empty()
                && self
                    .matcher
                    .matches(path.strip_prefix(&self.record.root.0)?, dir))
        {
            return Ok(None);
        }
        #[cfg(unix)]
        if dir && self.mounts.contains(path) {
            return Ok(None);
        }
        #[cfg(any(windows, target_os = "macos"))]
        {
            // Windows directory enumeration already returned the attributes.
            let meta = match _entry {
                Some(entry) => entry.metadata()?,
                None => fs::symlink_metadata(path)?,
            };
            if filesystem::should_hide_entry_with_metadata(
                name,
                path,
                filesystem::EntryVisibility::new(true, false),
                &meta,
            ) {
                if rules.hidden {
                    return Ok(None);
                }
                flags |= db::HIDDEN
            }
            #[cfg(windows)]
            if dir && crate::explorer::entry::is_filesystem_directory_link(&meta) {
                return Ok(Some(flags));
            }
        }
        if dir {
            flags |= db::DIR
        }
        Ok(Some(flags))
    }
}

pub(super) fn build(record: &Record, cache: &Path, control: Arc<Control>) -> Result<Arc<Monitor>> {
    use jwalk::{Parallelism, WalkDirGeneric};
    let started = Instant::now();
    let root = &record.root.0;
    record.verify()?;
    let database = record.path(cache);
    control.check(cache, &database, "Preparing")?;
    fs::read_dir(root)?;
    let monitor = Arc::new(Monitor::start(record, cache)?);
    let mut c = db::create(&database)?;
    let rules = Rules::new(record, cache, &monitor)?;
    let watch = monitor.clone();
    let skipped = Arc::new(AtomicUsize::new(0));
    let errors = skipped.clone();
    let work = control.clone();
    let threads = std::thread::available_parallelism()
        .map_or(4, usize::from)
        .min(16);
    // jwalk's parallel iterator has an unbounded reorder buffer. Keep DFS
    // ordering on one producer, parallelize metadata within directories, and
    // cap read-ahead while SQLite is merging FTS segments or the user pauses.
    use rayon::prelude::*;
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(threads)
        .build()?;
    let walker = WalkDirGeneric::<((), i64)>::new(root)
        .parallelism(Parallelism::Serial)
        .skip_hidden(false)
        .follow_links(false)
        .sort(false)
        .min_depth(1)
        .process_read_dir(move |_, _, _, children| {
            if work.cancel.load(Ordering::Relaxed) {
                children.clear();
                return;
            }
            let classify = |child: &mut jwalk::Result<jwalk::DirEntry<((), i64)>>| {
                let Ok(entry) = child else { return };
                if entry.depth() == 0 {
                    return;
                }
                if work.cancel.load(Ordering::Relaxed) {
                    entry.client_state = -1;
                    return;
                }
                let path = entry.path();
                match rules.flags(&path, entry.file_type().is_dir()) {
                    Ok(Some(flags)) => {
                        if flags & db::DIR == 0 {
                            entry.read_children = None
                        } else {
                            watch.directory(&path)
                        }
                        entry.client_state = flags;
                    }
                    Ok(None) => entry.client_state = -1,
                    Err(_) => {
                        errors.fetch_add(1, Ordering::Relaxed);
                        entry.client_state = -1;
                    }
                }
            };
            if children.len() >= 64 {
                pool.install(|| children.par_iter_mut().for_each(classify));
            } else {
                children.iter_mut().for_each(classify)
            }
            children.retain(|child| !matches!(child, Ok(entry) if entry.client_state < 0));
        });
    let (send, batches) = std::sync::mpsc::sync_channel(4);
    let producer = std::thread::spawn(move || {
        let mut batch = Vec::with_capacity(1024);
        let mut tick = Instant::now();
        for entry in walker {
            batch.push(entry);
            if batch.len() >= 1024 || tick.elapsed() >= Duration::from_millis(100) {
                if send.send(batch).is_err() {
                    return;
                }
                batch = Vec::with_capacity(1024);
                tick = Instant::now();
            }
        }
        let _ = send.send(batch);
    });
    let mut counter = db::Counter::default();
    let mut stack = vec![0];
    let mut tx = c.transaction()?;
    let mut tick = Instant::now();
    for entry in batches.into_iter().flatten() {
        let Ok(entry) = entry else {
            skipped.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        if control.cancel.load(Ordering::Relaxed) {
            return Err("Indexing cancelled".into());
        }
        if entry
            .read_children
            .as_ref()
            .is_some_and(|children| children.error().is_some())
        {
            skipped.fetch_add(1, Ordering::Relaxed);
        }
        while stack.len() > entry.depth() {
            db::finish_directory(&tx, stack.pop().unwrap(), counter.seq)?;
        }
        if stack.len() != entry.depth() {
            return Err("Directory changed during indexing".into());
        }
        let id = counter.insert(
            &tx,
            *stack.last().unwrap(),
            entry.file_name(),
            entry.client_state,
        )?;
        if entry.client_state & db::DIR != 0 {
            stack.push(id)
        }
        if counter.count % BATCH == 0 || tick.elapsed() >= Duration::from_millis(200) {
            tx.commit()?;
            {
                let mut p = control.progress.lock().unwrap();
                p.count = counter.count;
                p.current = entry.parent_path.to_path_buf();
                p.elapsed = started.elapsed();
                p.skipped = skipped.load(Ordering::Relaxed);
            }
            control.check(cache, &database, "Indexing")?;
            tx = c.transaction()?;
            tick = Instant::now();
        }
    }
    producer.join().map_err(|_| "Index enumeration failed")?;
    for dir in stack.into_iter().skip(1) {
        db::finish_directory(&tx, dir, counter.seq)?
    }
    counter.save(&tx)?;
    tx.execute("UPDATE state SET base=seq", [])?;
    tx.commit()?;
    {
        let mut p = control.progress.lock().unwrap();
        p.count = counter.count;
        p.skipped = skipped.load(Ordering::Relaxed);
        p.elapsed = started.elapsed();
    }
    control.check(cache, &database, "Applying changes")?;
    update(&mut c, record, cache, &monitor)?;
    record.verify()?;
    c.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_checkpoint(TRUNCATE);")?;
    control.check(cache, &database, "Finishing")?;
    Ok(monitor)
}

// Reconcile event paths with the filesystem. A moved-in directory needs its
// children enumerated, but an attribute change must not rescan the subtree.
pub(super) fn update(
    c: &mut Connection,
    record: &Record,
    cache: &Path,
    monitor: &Monitor,
) -> Result<Option<(i64, u64)>> {
    update_paths(c, record, cache, monitor, monitor.drain())
}

pub(super) fn update_paths(
    c: &mut Connection,
    record: &Record,
    cache: &Path,
    monitor: &Monitor,
    paths: Vec<PathBuf>,
) -> Result<Option<(i64, u64)>> {
    if paths.is_empty() {
        return Ok(None);
    }
    record.verify()?;
    let rules = Rules::new(record, cache, monitor)?;
    let mut queue: std::collections::VecDeque<_> = paths.into();
    let tx = c.transaction()?;
    let mut counter = db::Counter::load(&tx)?;
    let mut changes = 0;
    let mut seen = 0;
    while let Some(path) = queue.pop_front() {
        seen += 1;
        if seen > 65536 {
            monitor.lost.store(true, Ordering::Relaxed);
            break;
        }
        if path == record.root.0 || !path.starts_with(&record.root.0) {
            monitor.lost.store(true, Ordering::Relaxed);
            continue;
        }
        if path.starts_with(cache) || record.excluded(&path) {
            continue;
        }
        let Some(name) = path.file_name() else {
            continue;
        };
        let parent = path.parent().unwrap().strip_prefix(&record.root.0)?;
        let Some(pid) = db::directory(&tx, parent)? else {
            continue;
        };
        let old = db::find(&tx, pid, name)?;
        let flags = match fs::symlink_metadata(&path) {
            Ok(meta) => rules.flags(&path, meta.is_dir())?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(e.into()),
        };
        if let Some((id, prev)) = old {
            if let Some(flags) = flags
                && (prev ^ flags) & db::DIR == 0
            {
                if prev != flags {
                    changes += 1;
                    tx.execute("UPDATE entries SET flags=? WHERE id=?", [flags, id])?;
                }
                continue;
            }
            let removed = db::delete_tree(&tx, id)?;
            changes += removed as u64;
            counter.count -= removed;
        }
        if let Some(flags) = flags {
            changes += 1;
            counter.insert(&tx, pid, name, flags)?;
            if flags & db::DIR != 0 {
                monitor.directory(&path);
                for item in fs::read_dir(path)? {
                    if queue.len() >= 65536 {
                        monitor.lost.store(true, Ordering::Relaxed);
                        break;
                    }
                    queue.push_back(item?.path())
                }
            }
        }
    }
    if changes == 0 {
        return Ok(None);
    }
    counter.save(&tx)?;
    record.verify()?;
    tx.commit()?;
    Ok(Some((counter.count, changes)))
}
