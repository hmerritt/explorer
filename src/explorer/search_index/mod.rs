#[cfg(any(feature = "benchmarks", test))]
pub(super) mod benchmark;
mod build;
mod db;
mod filters;
mod monitor;
mod options;
mod reconcile;
#[cfg(test)]
mod tests;
#[cfg(test)]
pub(super) use tests::install_test_index;

use super::{
    filesystem,
    folder_views::{
        NativePath,
        volume::{self, Volume},
    },
};
use build::{Control, Progress};
pub(super) use db::Source;
use filters::Exclusions;
use futures::StreamExt;
use gpui::{App, Global};
use monitor::Monitor;
pub(super) use options::open;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
pub(super) const PAGE: usize = 128;

#[derive(Clone, Serialize, Deserialize)]
pub(in crate::explorer) struct Record {
    id: u64,
    root: NativePath,
    #[serde(flatten)]
    rules: Exclusions,
    volume: Volume,
    skipped: usize,
}
impl Record {
    fn path(&self, cache: &Path) -> PathBuf {
        cache.join(format!("{}.sqlite", self.id))
    }
    fn verify(&self) -> Result<()> {
        if !real_directory(&self.root.0)
            || volume::for_path(&self.root.0).as_ref() != Some(&self.volume)
        {
            return Err("Location is offline or its volume changed".into());
        }
        Ok(())
    }
    fn excluded(&self, path: &Path) -> bool {
        self.rules
            .excluded
            .iter()
            .any(|p| filesystem::path_is_same_or_descendant(path, &p.0))
    }
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Registry {
    records: Vec<Record>,
}
impl Registry {
    fn save(&self, cache: &Path) -> Result<()> {
        let mut file = tempfile::NamedTempFile::new_in(cache)?;
        serde_json::to_writer(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(cache.join("locations.json"))?;
        Ok(())
    }
}
fn storage(cache: &Path) -> u64 {
    fs::read_dir(cache)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.metadata().ok())
        .map(|m| m.len())
        .sum()
}
fn database_files(path: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    ["", "-wal", "-shm", "-journal"]
        .into_iter()
        .map(move |suffix| {
            let mut name = path.as_os_str().to_owned();
            name.push(suffix);
            PathBuf::from(name)
        })
}
fn database_size(path: &Path) -> u64 {
    database_files(path)
        .filter_map(|file| fs::metadata(file).ok())
        .map(|m| m.len())
        .sum()
}
fn remove_files(path: &Path) {
    for file in database_files(path) {
        let _ = fs::remove_file(file);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Status {
    Ready,
    Stale,
    Offline,
    Failed,
    Restoring,
}

#[derive(Clone)]
struct Location {
    record: Record,
    status: Status,
    sink: Option<monitor::Sink>,
    count: i64,
    bytes: u64,
}
#[derive(Default, Clone)]
struct Snapshot {
    locations: Vec<Location>,
    build: Option<Progress>,
    check: Option<Progress>,
    checks: VecDeque<u64>,
    queue: VecDeque<Record>,
    error: Option<String>,
    bytes: u64,
    cache: PathBuf,
    revision: u64,
}
impl Snapshot {
    fn queue_build(&mut self, record: Record, checking: Option<&reconcile::Job>) {
        // A manual build replaces a check of that root. Interrupted
        // checks for other locations resume after the manual queue.
        if let Some(job) = checking {
            let interrupted = job.cancel();
            if interrupted && job.record.root != record.root {
                self.queue_check(job.record.id);
            }
        }
        if let Some(old) = self.locations.iter().find(|l| l.record.root == record.root) {
            self.checks.retain(|&id| id != old.record.id);
        }
        self.queue.push_back(record);
    }

    fn queue_check(&mut self, id: u64) {
        if !self.checks.contains(&id) {
            self.checks.push_back(id);
        }
    }
}
enum Command {
    Build(PathBuf, Exclusions),
    Pause(u64, bool),
    Cancel(u64),
    Dequeue(u64),
    CancelAll,
    Remove(u64),
    Finished(u64, std::result::Result<Arc<Monitor>, String>),
    Checked(u64, std::result::Result<(), String>),
    Failed(u64),
}

pub(super) struct SearchIndexService {
    state: Snapshot,
    sender: Option<mpsc::Sender<Command>>,
    window: Option<gpui::WindowHandle<options::Options>>,
}
impl Global for SearchIndexService {}
impl SearchIndexService {
    fn send(&self, cmd: Command) {
        if let Some(tx) = &self.sender {
            let _ = tx.send(cmd);
        }
    }
    pub(super) fn revision(&self) -> u64 {
        self.state.revision
    }
}

pub(super) fn source(
    cx: &App,
    path: &Path,
    visibility: filesystem::EntryVisibility,
) -> Option<Source> {
    let s = &cx.try_global::<SearchIndexService>()?.state;
    let l = s.locations.iter().find(|l| {
        path.starts_with(&l.record.root.0)
            && !l.record.excluded(path)
            && !l
                .sink
                .as_ref()
                .is_some_and(|s| s.excluded_by_name(path, true))
            && matches!(l.status, Status::Ready | Status::Stale | Status::Restoring)
    })?;
    Some(Source {
        record: l.record.clone(),
        database: l.record.path(&s.cache),
        sink: l.sink.clone(),
        root: path.to_owned(),
        visibility,
        stale: l.status != Status::Ready || l.record.skipped > 0,
        filtered: l
            .record
            .rules
            .excluded
            .iter()
            .any(|x| x.0.starts_with(path))
            || !l.record.rules.patterns.is_empty()
            || (l.record.rules.dotfiles && visibility.show_dotfiles)
            || (l.record.rules.hidden
                && visibility.show_hidden_attributes
                && cfg!(any(windows, target_os = "macos"))),
    })
}
pub(super) fn failed(cx: &App, src: &Source) {
    if let Some(s) = cx.try_global::<SearchIndexService>() {
        s.send(Command::Failed(src.record.id))
    }
}
pub(super) fn refresh(cx: &App, path: &Path) {
    if let Some(s) = cx.try_global::<SearchIndexService>()
        && let Some(l) = s
            .state
            .locations
            .iter()
            .find(|l| path.starts_with(&l.record.root.0))
    {
        s.send(Command::Build(
            l.record.root.0.clone(),
            l.record.rules.clone(),
        ))
    }
}

pub(crate) fn initialize(cx: &mut App, writable: bool) {
    let (tx, rx) = mpsc::channel();
    let (mut updates, mut incoming) = futures::channel::mpsc::channel(2);
    let cache = crate::settings::config_dir().map(|p| p.join("cache").join("search-index"));
    let enabled = writable && cache.is_some();
    cx.set_global(SearchIndexService {
        state: Snapshot::default(),
        sender: enabled.then(|| tx.clone()),
        window: None,
    });
    if !enabled {
        return;
    }
    let cache = cache.unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let quit = stop.clone();
    let wake = tx.clone();
    let (finished, receipt) = futures::channel::oneshot::channel();
    let mut receipt = Some(receipt);
    cx.on_app_quit(move |_| {
        quit.store(true, Ordering::Relaxed);
        let _ = wake.send(Command::CancelAll);
        let receipt = receipt.take();
        async move {
            if let Some(done) = receipt {
                let _ = done.await;
            }
        }
    })
    .detach();
    std::thread::spawn(move || {
        if let Err(e) = run(cache, tx, rx, &mut updates, stop) {
            let _ = updates.try_send(Snapshot {
                error: Some(e.to_string()),
                ..Default::default()
            });
        }
        let _ = finished.send(());
    });
    cx.spawn(async move |cx| {
        while let Some(snapshot) = incoming.next().await {
            if cx
                .update(|cx| cx.global_mut::<SearchIndexService>().state = snapshot)
                .is_err()
            {
                break;
            }
        }
    })
    .detach();
}

struct Active {
    record: Record,
    control: Arc<Control>,
}

fn real_directory(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    #[cfg(windows)]
    if crate::explorer::entry::is_filesystem_directory_link(&meta) {
        return false;
    }
    meta.is_dir()
}

fn overlaps(a: &Path, b: &Path) -> bool {
    filesystem::path_is_same_or_descendant(a, b) || filesystem::path_is_same_or_descendant(b, a)
}

fn prepare(cache: &Path, registry: &Registry, root: PathBuf, rules: Exclusions) -> Result<Record> {
    if !super::folder_views::eligible(&root)
        || super::trash::is_root(&root)
        || super::trash::is_item(&root)
        || filesystem::path_is_remote_drive(&root)
        || !real_directory(&root)
        || filesystem::path_is_wsl_unc(&root)
        || filesystem::path_is_same_or_descendant(&root, cache)
    {
        return Err("Choose a local drive or folder.".into());
    }
    if let Some(other) = registry
        .records
        .iter()
        .find(|r| root != r.root.0 && overlaps(&root, &r.root.0))
    {
        return Err(format!("Location overlaps {}.", other.root.0.display()).into());
    }
    if rules
        .excluded
        .iter()
        .any(|e| !e.0.starts_with(&root) || e.0 == root)
    {
        return Err("Exclusions must be subfolders of this location.".into());
    }
    #[cfg(target_os = "linux")]
    if filesystem::folder_view_mount(&root).is_some_and(|(_, _, kind)| {
        matches!(
            kind.as_str(),
            "proc"
                | "sysfs"
                | "devtmpfs"
                | "devpts"
                | "cgroup"
                | "cgroup2"
                | "debugfs"
                | "tracefs"
                | "securityfs"
                | "configfs"
                | "fusectl"
                | "autofs"
        )
    }) {
        return Err("Virtual filesystems cannot be indexed.".into());
    }
    let volume = volume::for_path(&root).ok_or("Cannot identify the volume for this location.")?;
    if registry
        .records
        .iter()
        .any(|r| r.root.0 == root && r.volume != volume)
    {
        return Err(
            "The volume has changed. Remove the old index before indexing its replacement.".into(),
        );
    }
    let id = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos() as u64;
    Ok(Record {
        id,
        root: NativePath(root),
        rules,
        volume,
        skipped: 0,
    })
}

fn run(
    cache: PathBuf,
    tx: mpsc::Sender<Command>,
    rx: mpsc::Receiver<Command>,
    updates: &mut futures::channel::mpsc::Sender<Snapshot>,
    stop: Arc<AtomicBool>,
) -> Result<()> {
    let mut registry: Registry = match fs::read(cache.join("locations.json")) {
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(known) => known,
            Err(e) => {
                // Never discard databases if their ownership cannot be read.
                return Err(
                    format!("Cannot read the index registry at {}. {e}", cache.display()).into(),
                );
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Registry::default(),
        Err(e) => return Err(e.into()),
    };
    // Only remove unreferenced numeric generations in our own directory.
    for file in fs::read_dir(&cache).into_iter().flatten().flatten() {
        let path = file.path();
        if path.extension().is_some_and(|x| x == "sqlite")
            && path
                .file_stem()
                .and_then(|x| x.to_str()?.parse::<u64>().ok())
                .is_some()
            && !registry.records.iter().any(|r| r.path(&cache) == path)
        {
            remove_files(&path)
        }
    }
    let mut snapshot = Snapshot {
        cache: cache.clone(),
        bytes: storage(&cache),
        ..Default::default()
    };
    let mut monitors = std::collections::HashMap::new();
    let mut active: Option<Active> = None;
    let mut checking: Option<reconcile::Job> = None;
    for record in &registry.records {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        let path = record.path(&cache);
        let mut loc = Location {
            record: record.clone(),
            status: Status::Offline,
            sink: None,
            count: 0,
            bytes: database_size(&path),
        };
        if record.verify().is_ok() {
            if let Ok(c) = db::open(&path, true)
                && let Ok(counter) = db::Counter::load(&c)
            {
                loc.count = counter.count;
                loc.status = Status::Restoring;
                snapshot.locations.push(loc.clone());
                let _ = updates.try_send(snapshot.clone());
                snapshot.locations.pop();
                let Ok(monitor) = Monitor::start(record, &cache) else {
                    loc.status = Status::Failed;
                    snapshot.locations.push(loc);
                    continue;
                };
                let monitor = Arc::new(monitor);
                #[cfg(target_os = "linux")]
                if db::restore_watches(&c, &record.root.0, &monitor, &stop).is_err() {
                    loc.status = Status::Failed;
                    snapshot.locations.push(loc);
                    continue;
                }
                loc.sink = Some(monitor.sink.clone());
                monitors.insert(record.id, monitor);
                loc.status = Status::Stale;
                snapshot.queue_check(record.id);
            } else {
                loc.status = Status::Failed
            }
        } else if let Ok(counter) = db::open(&path, false).and_then(|c| db::Counter::load(&c)) {
            // The index is local even while its source volume is absent.
            loc.count = counter.count;
        }
        snapshot.locations.push(loc);
    }
    let mut dirty = true;
    let mut last_check = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if dirty {
            if updates.is_closed() {
                break;
            }
            dirty = updates.try_send(snapshot.clone()).is_err();
        }
        let timeout = if snapshot.locations.is_empty() && active.is_none() {
            Duration::from_secs(1)
        } else {
            Duration::from_millis(200)
        };
        if let Ok(cmd) = rx.recv_timeout(timeout) {
            dirty = true;
            let result = (|| -> Result<()> {
                match cmd {
                    Command::Build(root, rules) => {
                        if let Some(other) = active
                            .iter()
                            .map(|a| &a.record)
                            .chain(snapshot.queue.iter())
                            .find(|r| overlaps(&root, &r.root.0))
                        {
                            return Err(format!(
                                "Already building or queued for {}.",
                                other.root.0.display()
                            )
                            .into());
                        }
                        if active.is_none() {
                            snapshot.error = None;
                        }
                        let record = prepare(&cache, &registry, root, rules)?;
                        fs::create_dir_all(&cache)?;
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            fs::set_permissions(&cache, fs::Permissions::from_mode(0o700))?;
                        }
                        snapshot.queue_build(record, checking.as_ref());
                    }
                    Command::Pause(id, value) => {
                        if let Some(a) = active.as_ref().filter(|a| a.record.id == id) {
                            a.control.pause.store(value, Ordering::Relaxed);
                        } else if let Some(job) = checking.as_ref().filter(|j| j.token == id) {
                            job.control.pause.store(value, Ordering::Relaxed);
                        }
                    }
                    Command::Cancel(id) => {
                        if let Some(a) = active.as_ref().filter(|a| a.record.id == id) {
                            a.control.cancel.store(true, Ordering::Relaxed)
                        } else if let Some(job) = checking.as_ref().filter(|j| j.token == id) {
                            job.cancel();
                            snapshot.checks.retain(|&id| id != job.record.id);
                        }
                    }
                    Command::Dequeue(id) => {
                        snapshot.queue.retain(|r| r.id != id);
                        snapshot.checks.retain(|&r| r != id);
                    }
                    Command::CancelAll => {
                        snapshot.queue.clear();
                        snapshot.checks.clear();
                        if let Some(job) = &checking {
                            job.cancel();
                        }
                        if let Some(a) = &active {
                            a.control.cancel.store(true, Ordering::Relaxed)
                        }
                    }
                    Command::Remove(id) => {
                        if let Some(old) = registry.records.iter().find(|r| r.id == id)
                            && active
                                .iter()
                                .map(|a| &a.record)
                                .chain(snapshot.queue.iter())
                                .any(|r| r.root == old.root)
                        {
                            return Err("Cancel the rebuild of this location first.".into());
                        }
                        let mut new = registry.clone();
                        new.records.retain(|r| r.id != id);
                        new.save(&cache)?;
                        if let Some(old) = registry.records.iter().find(|r| r.id == id) {
                            monitors.remove(&id);
                            snapshot.checks.retain(|&r| r != id);
                            if let Some(job) = checking.as_ref().filter(|j| j.record.id == id) {
                                // Close SQLite before unlinking the database on Windows.
                                job.cancel();
                            } else {
                                remove_files(&old.path(&cache));
                            }
                        }
                        registry = new;
                        snapshot.locations.retain(|l| l.record.id != id);
                        snapshot.revision += 1;
                        snapshot.error = None;
                    }
                    Command::Checked(token, result) => {
                        if checking.as_ref().is_some_and(|j| j.token == token) {
                            checking.take().unwrap().finish(
                                result,
                                &mut snapshot,
                                &mut registry,
                                &mut monitors,
                            )?;
                        }
                    }
                    Command::Failed(id) => {
                        snapshot.checks.retain(|&r| r != id);
                        if let Some(job) = checking.as_ref().filter(|j| j.record.id == id) {
                            job.cancel();
                        }
                        if let Some(l) = snapshot.locations.iter_mut().find(|l| l.record.id == id) {
                            l.status = if l.record.verify().is_err() {
                                Status::Offline
                            } else {
                                Status::Failed
                            };
                            monitors.remove(&id);
                        }
                    }
                    Command::Finished(token, outcome) => {
                        if active.as_ref().is_none_or(|a| a.record.id != token) {
                            return Ok(());
                        }
                        let Some(mut a) = active.take() else {
                            return Ok(());
                        };
                        snapshot.build = None;
                        let path = a.record.path(&cache);
                        if a.control.cancel.load(Ordering::Relaxed) {
                            remove_files(&path);
                            return Ok(());
                        }
                        let m = match outcome {
                            Ok(m) => m,
                            Err(e) => {
                                remove_files(&path);
                                return Err(format!("{} — {e}", a.record.root.0.display()).into());
                            }
                        };
                        a.record.skipped = a.control.progress.lock().unwrap().skipped;
                        let count = match db::open(&path, true).and_then(|c| db::Counter::load(&c))
                        {
                            Ok(counter) => counter.count,
                            Err(e) => {
                                remove_files(&path);
                                return Err(e);
                            }
                        };
                        let mut new = registry.clone();
                        let covered = |r: &Record| r.root == a.record.root;
                        new.records.retain(|r| !covered(r));
                        new.records.push(a.record.clone());
                        if let Err(e) = new.save(&cache) {
                            remove_files(&path);
                            return Err(e);
                        }
                        for old in registry.records.iter().filter(|r| covered(r)) {
                            monitors.remove(&old.id);
                            remove_files(&old.path(&cache));
                        }
                        registry = new;
                        snapshot.locations.retain(|l| !covered(&l.record));
                        let status = if m.lost.load(Ordering::Relaxed) || a.record.skipped > 0 {
                            Status::Stale
                        } else {
                            Status::Ready
                        };
                        let sink = Some(m.sink.clone());
                        monitors.insert(a.record.id, m);
                        snapshot.locations.push(Location {
                            record: a.record,
                            status,
                            sink,
                            count,
                            bytes: database_size(&path),
                        });
                        snapshot.revision += 1;
                    }
                }
                Ok(())
            })();
            if let Err(e) = result {
                snapshot.error = Some(e.to_string())
            }
            snapshot.bytes = storage(&cache);
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if active.is_none()
            && checking.is_none()
            && let Some(record) = snapshot.queue.pop_front()
        {
            let control = Arc::new(Control::default());
            *control.progress.lock().unwrap() = Progress {
                id: record.id,
                rules: record.rules.clone(),
                root: record.root.0.clone(),
                phase: "Preparing",
                ..Default::default()
            };
            active = Some(Active {
                record: record.clone(),
                control: control.clone(),
            });
            let cache = cache.clone();
            let done = tx.clone();
            std::thread::spawn(move || {
                let result = build::build(&record, &cache, control).map_err(|e| e.to_string());
                let _ = done.send(Command::Finished(record.id, result));
            });
        }
        if let Some(a) = &active {
            snapshot.bytes = storage(&cache);
            snapshot.build = Some(a.control.progress.lock().unwrap().clone());
            dirty = true;
        }
        let check = last_check.elapsed() > Duration::from_secs(5);
        if check {
            last_check = Instant::now()
        }
        for l in &mut snapshot.locations {
            let r = &l.record;
            if check && l.status != Status::Failed {
                if r.verify().is_err() {
                    monitors.remove(&r.id);
                    l.sink = None;
                    snapshot.checks.retain(|&id| id != r.id);
                    if let Some(job) = checking.as_ref().filter(|j| j.record.id == r.id) {
                        job.cancel();
                    }
                    if l.status != Status::Offline {
                        l.status = Status::Offline;
                        dirty = true;
                        snapshot.revision += 1
                    }
                    continue;
                }
                if l.status == Status::Offline {
                    let Ok(counter) =
                        db::open(&r.path(&cache), true).and_then(|c| db::Counter::load(&c))
                    else {
                        l.status = Status::Failed;
                        dirty = true;
                        continue;
                    };
                    l.count = counter.count;
                    l.bytes = database_size(&r.path(&cache));
                    let Ok(m) = Monitor::start(r, &cache) else {
                        l.status = Status::Failed;
                        dirty = true;
                        continue;
                    };
                    let m = Arc::new(m);
                    #[cfg(target_os = "linux")]
                    if db::open(&r.path(&cache), false)
                        .and_then(|c| db::restore_watches(&c, &r.root.0, &m, &stop))
                        .is_err()
                    {
                        l.status = Status::Failed;
                        dirty = true;
                        continue;
                    }
                    l.sink = Some(m.sink.clone());
                    monitors.insert(r.id, m);
                    if !snapshot.checks.contains(&r.id)
                        && !active.as_ref().is_some_and(|a| a.record.root == r.root)
                        && !snapshot.queue.iter().any(|q| q.root == r.root)
                    {
                        snapshot.checks.push_back(r.id);
                    }
                    l.status = Status::Stale;
                    dirty = true;
                    snapshot.revision += 1;
                }
            }
            let Some(m) = monitors.get(&r.id) else {
                continue;
            };
            if checking.as_ref().is_some_and(|job| job.record.id == r.id) {
                continue;
            }
            if m.pending() {
                let path = r.path(&cache);
                let result = (|| -> Result<Option<(i64, u64)>> {
                    if !build::room(&cache) {
                        m.drain();
                        return Err("Low disk space. Free up space and refresh the index.".into());
                    }
                    build::update(&mut db::open(&path, true)?, r, &cache, m)
                })();
                match result {
                    Ok(Some((count, _))) => {
                        l.count = count;
                        l.bytes = database_size(&path);
                        snapshot.revision += 1;
                    }
                    Ok(None) => {}
                    // On Linux a watch can report the disappearing root
                    // before the next volume poll. Retire that watch now.
                    Err(_) if r.verify().is_err() => {
                        monitors.remove(&r.id);
                        snapshot.checks.retain(|&id| id != r.id);
                        l.sink = None;
                        l.status = Status::Offline;
                        snapshot.revision += 1;
                        dirty = true;
                        continue;
                    }
                    Err(e) => {
                        snapshot.error = Some(e.to_string());
                        m.lost.store(true, Ordering::Relaxed);
                    }
                }
                snapshot.bytes = storage(&cache);
                dirty = true;
            }
            if m.lost.load(Ordering::Relaxed) && l.status == Status::Ready {
                l.status = Status::Stale;
                dirty = true;
                snapshot.revision += 1
            }
        }
        if active.is_none() && checking.is_none() && snapshot.queue.is_empty() {
            while let Some(id) = snapshot.checks.pop_front() {
                let Some(location) = snapshot
                    .locations
                    .iter()
                    .find(|l| l.record.id == id && l.status == Status::Stale)
                else {
                    continue;
                };
                let Some(monitor) = monitors.get(&id) else {
                    continue;
                };
                checking = Some(reconcile::Job::start(
                    location,
                    monitor.clone(),
                    cache.clone(),
                    tx.clone(),
                ));
                break;
            }
        }
        if let Some(job) = &checking {
            job.progress(&mut snapshot);
            snapshot.bytes = storage(&cache);
            dirty = true;
        }
    }
    if let Some(job) = checking {
        let removed = !registry.records.iter().any(|r| r.id == job.record.id);
        let path = job.record.path(&cache);
        job.shutdown();
        if removed {
            remove_files(&path);
        }
    }
    if let Some(a) = active {
        a.control.cancel.store(true, Ordering::Relaxed)
    }
    Ok(())
}
