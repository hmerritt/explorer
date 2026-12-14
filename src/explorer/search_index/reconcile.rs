//! Catch up a saved index in place. This is the sole writer for its location
//! until the service receives Checked. Readers keep their own WAL snapshots.
use super::*;
use rusqlite::{Connection, OptionalExtension, params};
use std::{collections::HashSet, ffi::OsString};

const BATCH: usize = 1024;
const MEMORY_IDS: usize = 128 * 1024;

// Match exact native names, including case-only renames on insensitive volumes.
// Spill IDs to a private SQLite temp table for exceptionally wide directories.
#[derive(Default)]
struct Seen {
    ids: HashSet<i64>,
    spilled: bool,
}

struct Edit {
    name: OsString,
    flags: i64,
    old: Option<(i64, i64)>,
}

impl Seen {
    fn flush(&mut self, c: &mut Connection) -> Result<()> {
        if self.ids.len() < MEMORY_IDS {
            return Ok(());
        }
        let tx = c.transaction()?;
        if !self.spilled {
            tx.execute_batch(
                "CREATE TEMP TABLE IF NOT EXISTS seen(id INTEGER PRIMARY KEY); DELETE FROM seen;",
            )?;
            self.spilled = true;
        }
        {
            let mut insert = tx.prepare("INSERT OR IGNORE INTO seen VALUES(?)")?;
            for id in self.ids.drain() {
                insert.execute([id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    fn contains(&self, c: &Connection, id: i64) -> Result<bool> {
        Ok(self.ids.contains(&id)
            || (self.spilled
                && c.prepare_cached("SELECT 1 FROM seen WHERE id=?")?
                    .exists([id])?))
    }
}

pub(super) fn run(
    record: &Record,
    cache: &Path,
    monitor: &Monitor,
    control: &Control,
) -> Result<()> {
    let mut worker = Worker::open(record, cache, monitor, control)?;
    worker.checkpoint(true)?;
    worker.walk()?;
    worker.checkpoint(true)?;
    while monitor.pending() {
        worker.checkpoint(true)?;
    }
    record.verify()?;
    worker.publish();
    Ok(())
}

struct Worker<'a> {
    record: &'a Record,
    cache: &'a Path,
    monitor: &'a Monitor,
    control: &'a Control,
    rules: build::Rules,
    conn: Connection,
    counter: db::Counter,
    has_room: fn(&Path) -> bool,
    start: Instant,
    tick: Instant,
    progress: Progress,
    // Live events take precedence over a directory iterator opened earlier.
    live_names: HashSet<Vec<u8>>,
}

impl<'a> Worker<'a> {
    fn open(
        record: &'a Record,
        cache: &'a Path,
        monitor: &'a Monitor,
        control: &'a Control,
    ) -> Result<Self> {
        record.verify()?;
        let conn = db::open(&record.path(cache), true)?;
        conn.execute_batch("PRAGMA temp_store=FILE; PRAGMA temp.cache_size=-2048;")?;
        let counter = db::Counter::load(&conn)?;
        Ok(Self {
            record,
            cache,
            monitor,
            control,
            rules: build::Rules::new(record, cache, monitor)?,
            conn,
            counter,
            has_room: build::room,
            start: Instant::now(),
            tick: Instant::now(),
            progress: control.progress.lock().unwrap().clone(),
            live_names: HashSet::new(),
        })
    }

    fn publish(&mut self) {
        self.progress.elapsed = self.start.elapsed();
        self.progress.indexed = self.counter.count;
        *self.control.progress.lock().unwrap() = self.progress.clone();
    }

    fn writable(&self) -> Result<()> {
        if self.control.cancel.load(Ordering::Relaxed) {
            return Err("Check cancelled".into());
        }
        if !(self.has_room)(self.cache) {
            return Err("Low disk space. Free up space and refresh the index.".into());
        }
        self.record.verify()
    }

    fn checkpoint(&mut self, force: bool) -> Result<()> {
        if !force
            && !self.control.cancel.load(Ordering::Relaxed)
            && !self.control.pause.load(Ordering::Relaxed)
            && self.tick.elapsed() < Duration::from_millis(100)
        {
            return Ok(());
        }
        loop {
            self.writable()?;
            if self.monitor.pending() {
                let paths = self.monitor.drain();
                for path in &paths {
                    if path.parent() == Some(&self.progress.current)
                        && let Some(name) = path.file_name()
                    {
                        self.live_names.insert(db::encode(name));
                    }
                }
                if let Some((_, changes)) = build::update_paths(
                    &mut self.conn,
                    self.record,
                    self.cache,
                    self.monitor,
                    paths,
                )? {
                    self.counter = db::Counter::load(&self.conn)?;
                    self.progress.changes += changes;
                }
                if self.live_names.len() >= MEMORY_IDS {
                    return Err("Too many concurrent changes. Refresh the index.".into());
                }
            }
            let paused = self.control.pause.load(Ordering::Relaxed);
            self.progress.phase = if paused {
                "Paused"
            } else {
                "Checking for changes"
            };
            self.publish();
            self.tick = Instant::now();
            if !paused {
                return Ok(());
            }
            std::thread::park_timeout(Duration::from_millis(100));
        }
    }

    // The stack holds a cursor per ancestor, never a list of the whole tree.
    // Discover child directories after applying the parent's changes.
    fn walk(&mut self) -> Result<()> {
        let mut dir = self.record.root.0.clone();
        let mut stack = Vec::new();
        let mut parent = 0;
        loop {
            self.progress.current = dir.clone();
            self.checkpoint(false)?;
            if self.scan(&dir, parent)? {
                stack.push((parent, Vec::<u8>::new()));
            } else {
                dir.pop();
            }
            loop {
                let Some((id, after)) = stack.last_mut() else {
                    return Ok(());
                };
                let child = self
                    .conn
                    .prepare_cached(
                        "SELECT id,name FROM entries
                     WHERE parent=? AND name>? AND flags&1!=0 ORDER BY name LIMIT 1",
                    )?
                    .query_row(params![*id, &*after], |row| {
                        Ok((row.get(0)?, row.get::<_, Vec<u8>>(1)?))
                    })
                    .optional()?;
                if let Some((next, name)) = child {
                    dir.push(db::decode(name.clone())?);
                    *after = name;
                    parent = next;
                    break;
                }
                stack.pop();
                dir.pop();
            }
        }
    }

    fn valid_parent(&self, dir: &Path, id: i64) -> Result<bool> {
        let relative = dir.strip_prefix(&self.record.root.0)?;
        let mut path = self.record.root.0.clone();
        for name in relative {
            path.push(name);
            if !real_directory(&path)
                || !matches!(self.rules.flags(&path, true), Ok(Some(flags)) if flags & db::DIR != 0)
            {
                return Ok(false);
            }
        }
        Ok(db::directory(&self.conn, relative)? == Some(id))
    }

    fn scan(&mut self, dir: &Path, parent: i64) -> Result<bool> {
        self.live_names.clear();
        if !self.valid_parent(dir, parent)? {
            self.progress.skipped += 1;
            return Ok(false);
        }
        let Ok(entries) = fs::read_dir(dir) else {
            self.progress.skipped += 1;
            return Ok(false);
        };
        self.compare(dir, parent, entries)
    }

    fn compare(
        &mut self,
        dir: &Path,
        parent: i64,
        mut entries: impl Iterator<Item = std::io::Result<fs::DirEntry>>,
    ) -> Result<bool> {
        let watermark = self.counter.seq;
        let previous: i64 = self
            .conn
            .prepare_cached("SELECT count(*) FROM entries WHERE parent=?")?
            .query_row([parent], |r| r.get(0))?;
        let mut seen = Seen::default();
        let mut complete = true;
        loop {
            // Share a read snapshot for name lookups within this batch.
            let read = self.conn.unchecked_transaction()?;
            let mut edits = Vec::new();
            let mut n = 0;
            for item in entries.by_ref().take(BATCH) {
                n += 1;
                self.progress.count += 1;
                let classified = (|| -> Result<_> {
                    let entry = item?;
                    let flags = self.rules.entry_flags(&entry)?;
                    Ok((entry.file_name(), flags))
                })();
                let Ok((name, flags)) = classified else {
                    complete = false;
                    self.progress.skipped += 1;
                    continue;
                };
                let Some(flags) = flags else {
                    continue;
                };
                if !self.live_names.is_empty() && self.live_names.contains(&db::encode(&name)) {
                    continue;
                }
                let old = db::find(&read, parent, &name)?;
                if let Some((id, prev)) = old {
                    if id & db::MASK <= watermark {
                        seen.ids.insert(id);
                    }
                    if flags == prev {
                        continue;
                    }
                }
                if flags & db::DIR != 0 {
                    self.monitor.directory(&dir.join(&name));
                }
                edits.push(Edit { name, flags, old });
            }
            read.commit()?;
            if !edits.is_empty() {
                if !self.valid_parent(dir, parent)? {
                    self.progress.skipped += 1;
                    return Ok(false);
                }
                self.apply(dir, parent, edits)?;
            }
            seen.flush(&mut self.conn)?;
            self.checkpoint(false)?;
            if n < BATCH {
                break;
            }
        }
        // An iterator/metadata error is not evidence of deletion. Neither are
        // entries inserted by live monitoring after this scan began.
        if !self.valid_parent(dir, parent)? {
            self.progress.skipped += 1;
            return Ok(false);
        }
        // A unique match for every original ID proves there are no missing
        // children, even when new paths arrived during this directory scan.
        if complete && (seen.spilled || previous != seen.ids.len() as i64) {
            self.remove_missing(dir, parent, watermark, &seen)?;
        }
        Ok(true)
    }

    fn apply(&mut self, dir: &Path, parent: i64, mut edits: Vec<Edit>) -> Result<()> {
        let mut replaced = false;
        for edit in &mut edits {
            if let Some((id, prev)) = edit.old
                && (prev ^ edit.flags) & db::DIR != 0
                && !self.live_names.contains(&db::encode(&edit.name))
            {
                self.remove_tree(id)?;
                if self.live_names.contains(&db::encode(&edit.name)) {
                    self.monitor.sink.send(dir.join(&edit.name));
                }
                edit.old = None;
                replaced = true;
            }
        }
        // Deleting a subtree can yield to the watcher. Don't recreate an
        // obsolete path or insert children under a parent it already removed.
        if replaced && !self.valid_parent(dir, parent)? {
            self.progress.skipped += 1;
            return Ok(());
        }
        self.writable()?;
        let tx = self.conn.transaction()?;
        let mut changes = 0;
        for Edit { name, flags, old } in edits {
            if replaced
                && (self.live_names.contains(&db::encode(&name))
                    || db::find(&tx, parent, &name)? != old)
            {
                continue;
            }
            if let Some((id, _)) = old {
                tx.prepare_cached("UPDATE entries SET flags=? WHERE id=?")?
                    .execute([flags, id])?;
            } else {
                self.counter.insert(&tx, parent, &name, flags)?;
            }
            changes += 1;
        }
        self.counter.save(&tx)?;
        self.record.verify()?;
        tx.commit()?;
        self.progress.changes += changes;
        Ok(())
    }

    fn remove_missing(
        &mut self,
        dir: &Path,
        parent: i64,
        watermark: i64,
        seen: &Seen,
    ) -> Result<()> {
        let mut after = Vec::<u8>::new();
        loop {
            let rows = self.conn.prepare_cached(
                "SELECT id,name,flags FROM entries WHERE parent=? AND name>? ORDER BY name LIMIT ?",
            )?.query_map(params![parent, after, BATCH as i64], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?, row.get::<_, i64>(2)?))
            })?.collect::<rusqlite::Result<Vec<_>>>()?;
            let n = rows.len();
            let mut removed = Vec::new();
            for (id, name, flags) in rows {
                after = name;
                if id & db::MASK > watermark
                    || seen.contains(&self.conn, id)?
                    || self.live_names.contains(&after)
                {
                    continue;
                }
                if flags & db::DIR != 0 {
                    if !removed.is_empty() {
                        self.delete(&removed)?;
                        removed.clear();
                    }
                    self.remove_tree(id)?;
                    if self.live_names.contains(&after) {
                        self.monitor.sink.send(dir.join(db::decode(after.clone())?));
                    }
                } else {
                    removed.push(id);
                }
            }
            if !removed.is_empty() {
                self.delete(&removed)?;
            }
            if n < BATCH {
                break;
            }
            self.checkpoint(false)?;
            if !self.valid_parent(dir, parent)? {
                self.progress.skipped += 1;
                break;
            }
        }
        Ok(())
    }

    // Delete children before parents, committing only bounded batches. Even a
    // cancelled deletion leaves every remaining entry reachable.
    fn remove_tree(&mut self, id: i64) -> Result<()> {
        let mut stack = vec![id];
        while let Some(&dir) = stack.last() {
            let children = self
                .conn
                .prepare_cached("SELECT id,flags FROM entries WHERE parent=? LIMIT ?")?
                .query_map(params![dir, BATCH as i64], |r| {
                    Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut leaves = Vec::new();
            if children.is_empty() {
                stack.pop();
                leaves.push(dir);
            } else {
                for (child, flags) in children {
                    if flags & db::DIR != 0 {
                        stack.push(child);
                    } else {
                        leaves.push(child);
                    }
                }
            }
            if !leaves.is_empty() {
                self.delete(&leaves)?;
            }
            self.checkpoint(false)?;
        }
        Ok(())
    }

    fn delete(&mut self, ids: &[i64]) -> Result<()> {
        self.writable()?;
        let tx = self.conn.transaction()?;
        let mut removed = 0;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM entries WHERE id=?")?;
            for id in ids {
                removed += stmt.execute([id])? as i64;
            }
        }
        self.counter.count -= removed;
        self.counter.save(&tx)?;
        self.record.verify()?;
        tx.commit()?;
        self.progress.changes += removed as u64;
        self.publish();
        Ok(())
    }
}

// A job token is distinct from the saved database generation. The same
// generation can be checked repeatedly across disconnects.
pub(super) struct Job {
    pub token: u64,
    pub record: Record,
    pub control: Arc<Control>,
    monitor: Arc<Monitor>,
    thread: std::thread::JoinHandle<()>,
}

impl Job {
    pub fn start(
        location: &Location,
        monitor: Arc<Monitor>,
        cache: PathBuf,
        tx: mpsc::Sender<Command>,
    ) -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let token = NEXT.fetch_add(1, Ordering::Relaxed);
        let record = location.record.clone();
        let control = Arc::new(Control::default());
        *control.progress.lock().unwrap() = Progress {
            id: token,
            phase: "Checking for changes",
            root: record.root.0.clone(),
            indexed: location.count,
            ..Default::default()
        };
        let thread = std::thread::spawn({
            let record = record.clone();
            let monitor = monitor.clone();
            let control = control.clone();
            move || {
                let result = run(&record, &cache, &monitor, &control).map_err(|e| e.to_string());
                let _ = tx.send(Command::Checked(token, result));
            }
        });
        Self {
            token,
            record,
            monitor,
            control,
            thread,
        }
    }

    pub fn cancel(&self) -> bool {
        let was_cancelled = self.control.cancel.swap(true, Ordering::Relaxed);
        self.thread.thread().unpark();
        !was_cancelled
    }

    pub fn shutdown(self) {
        self.cancel();
        let _ = self.thread.join();
    }

    pub fn progress(&self, s: &mut Snapshot) {
        let progress = self.control.progress.lock().unwrap().clone();
        if let Some(l) = s
            .locations
            .iter_mut()
            .find(|l| l.record.id == self.record.id)
        {
            if l.status != Status::Stale {
                s.check = None;
                return;
            }
            if s.check
                .as_ref()
                .is_some_and(|p| p.changes != progress.changes)
            {
                s.revision += 1;
            }
            l.count = progress.indexed;
            l.bytes = database_size(&self.record.path(&s.cache));
            s.check = Some(progress);
        } else {
            s.check = None;
        }
    }

    pub fn finish(
        self,
        result: std::result::Result<(), String>,
        s: &mut Snapshot,
        registry: &mut Registry,
        monitors: &mut std::collections::HashMap<u64, Arc<Monitor>>,
    ) -> Result<()> {
        let _ = self.thread.join();
        s.check = None;
        let id = self.record.id;
        let path = self.record.path(&s.cache);
        let Some(l) = s.locations.iter_mut().find(|l| l.record.id == id) else {
            remove_files(&path);
            return Ok(());
        };
        if !monitors
            .get(&id)
            .is_some_and(|m| Arc::ptr_eq(m, &self.monitor))
        {
            return Ok(());
        }
        s.revision += 1;
        if self.record.verify().is_err() {
            monitors.remove(&id);
            l.sink = None;
            l.status = Status::Offline;
            s.checks.retain(|&r| r != id);
            return Ok(());
        }
        l.status = Status::Stale;
        l.bytes = database_size(&path);
        l.count = db::Counter::load(&db::open(&path, false)?)?.count;
        if self.control.cancel.load(Ordering::Relaxed) {
            return Ok(());
        }
        if let Err(error) = result {
            return Err(format!("{} — {error}", self.record.root.0.display()).into());
        }
        let skipped = self.control.progress.lock().unwrap().skipped;
        let lost = self.monitor.lost.load(Ordering::Relaxed);
        if skipped != l.record.skipped && (skipped > 0 || !lost) {
            let mut updated = registry.clone();
            let saved = updated
                .records
                .iter_mut()
                .find(|r| r.id == id)
                .ok_or("Missing index record")?;
            saved.skipped = skipped;
            updated.save(&s.cache)?;
            *registry = updated;
            l.record.skipped = skipped;
        }
        if !lost && skipped == 0 {
            l.status = Status::Ready;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::fixture;
    use super::*;

    #[test]
    fn watcher_wins_over_older_directory_listing() {
        let (_tmp, s, monitor) = fixture();
        let cache = s.database.parent().unwrap();
        let control = Control::default();
        let mut w = Worker::open(&s.record, cache, &monitor, &control).unwrap();
        w.progress.current = s.root.clone();
        let file = s.root.join("needle");
        let saved = db::find(&w.conn, 0, "needle".as_ref()).unwrap().unwrap();
        let listing = fs::read_dir(&s.root)
            .unwrap()
            .filter(|item| item.as_ref().is_ok_and(|entry| entry.path() != file));
        monitor.sink.send(file.clone());
        w.checkpoint(true).unwrap();
        w.compare(&s.root, 0, listing).unwrap();
        assert_eq!(
            db::find(&w.conn, 0, "needle".as_ref()).unwrap(),
            Some(saved)
        );
    }

    #[test]
    fn removed_location_ignores_late_completion_and_releases_database() {
        let (_tmp, s, monitor) = fixture();
        let mut state = Snapshot {
            cache: s.database.parent().unwrap().to_owned(),
            ..Default::default()
        };
        let (tx, rx) = mpsc::channel();
        let location = Location {
            record: s.record.clone(),
            status: Status::Stale,
            sink: Some(monitor.sink.clone()),
            count: 0,
            bytes: 0,
        };
        let job = Job::start(&location, monitor, state.cache.clone(), tx);
        job.cancel();
        let Command::Checked(token, result) = rx.recv_timeout(Duration::from_secs(10)).unwrap()
        else {
            panic!()
        };
        assert_eq!(token, job.token);
        job.finish(
            result,
            &mut state,
            &mut Registry::default(),
            &mut Default::default(),
        )
        .unwrap();
        assert!(state.locations.is_empty() && state.check.is_none());
        assert!(!s.database.exists());
        assert!(s.root.join("needle").is_file());
    }

    #[test]
    fn interrupted_directory_and_low_space_preserve_saved_children() {
        let (_tmp, s, m) = fixture();
        let cache = s.database.parent().unwrap();
        let control = Control::default();
        let mut w = Worker::open(&s.record, cache, &m, &control).unwrap();
        let initial = w.counter.count;
        w.compare(
            &s.root,
            0,
            std::iter::once(Err(std::io::ErrorKind::PermissionDenied.into())),
        )
        .unwrap();
        assert_eq!(w.progress.skipped, 1);
        assert_eq!(w.counter.count, initial);
        w.has_room = |_| false;
        assert!(
            w.compare(&s.root, 0, std::iter::empty())
                .unwrap_err()
                .to_string()
                .contains("disk space")
        );
        assert_eq!(db::Counter::load(&w.conn).unwrap().count, initial);
        assert!(
            db::directory(&w.conn, Path::new("a/deep"))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn spill_uses_temporary_ids_without_changing_the_database() {
        let mut conn = Connection::open_in_memory().unwrap();
        let mut seen = Seen::default();
        seen.ids.extend(1..=MEMORY_IDS as i64);
        seen.flush(&mut conn).unwrap();
        assert!(seen.ids.is_empty());
        assert!(seen.contains(&conn, 1).unwrap());
        assert!(!seen.contains(&conn, 0).unwrap());
        assert_eq!(
            conn.query_row("SELECT count(*) FROM main.sqlite_master", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn manual_priority_cancellation_and_lost_watchers_keep_checks_stale() {
        let (_tmp, s, m) = fixture();
        let cache = s.database.parent().unwrap().to_owned();
        let mut state = Snapshot {
            cache: cache.clone(),
            locations: vec![Location {
                record: s.record.clone(),
                status: Status::Stale,
                sink: Some(m.sink.clone()),
                count: 0,
                bytes: 0,
            }],
            ..Default::default()
        };
        let mut registry = Registry {
            records: vec![s.record.clone()],
        };
        let id = s.record.id;
        let mut monitors = std::collections::HashMap::from([(id, m.clone())]);
        let (tx, rx) = mpsc::channel();
        let start =
            |s: &Snapshot| Job::start(&s.locations[0], m.clone(), cache.clone(), tx.clone());
        let finish = |job: Job, state: &mut Snapshot, registry: &mut Registry, monitors: &mut _| {
            let Command::Checked(token, result) = rx.recv_timeout(Duration::from_secs(10)).unwrap()
            else {
                panic!()
            };
            assert_eq!(job.token, token);
            job.finish(result, state, registry, monitors).unwrap();
            assert!(state.locations[0].status == Status::Stale);
        };
        let job = start(&state);
        let token = job.token;
        let mut other = s.record.clone();
        other.root = NativePath(s.root.with_file_name("other"));
        state.queue_build(other.clone(), Some(&job));
        state.queue_check(id);
        assert_eq!(state.checks, [id]);
        assert!(job.control.cancel.load(Ordering::Relaxed));
        state.queue_build(s.record.clone(), Some(&job));
        assert!(state.checks.is_empty());
        finish(job, &mut state, &mut registry, &mut monitors);
        state.queue.clear();
        let job = start(&state);
        assert_ne!(job.token, token);
        job.cancel();
        state.queue_build(other, Some(&job));
        assert!(state.checks.is_empty());
        finish(job, &mut state, &mut registry, &mut monitors);
        m.lost.store(true, Ordering::Relaxed);
        let job = start(&state);
        finish(job, &mut state, &mut registry, &mut monitors);
        let job = start(&state);
        job.shutdown();
        assert!(s.database.exists());
    }
}
