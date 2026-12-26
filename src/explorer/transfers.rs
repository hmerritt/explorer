//! One scheduler per GPUI application. Only the UI thread grants volume reservations.
#[cfg(not(windows))]
use super::filesystem::path_volume_key as transfer_volume_key;
#[cfg(windows)]
use super::filesystem::transfer_volume_key;
use super::filesystem::{
    ConflictChoice, FileOperationError, FileOperationJob, FileOperationKind, FileOperationSummary,
    PreparedFileOperation, execute_scheduled_operation,
};
use super::{dialog::TransferWindow, filesystem::FileOperationProgress, view::ExplorerView};
use futures::{
    channel::oneshot,
    future::{Either, select},
};
use gpui::{App, Context, Entity, Global, WindowHandle};
use std::{
    cell::{Cell, RefCell},
    collections::HashSet,
    path::PathBuf,
    rc::Rc,
    sync::{
        Arc, Condvar, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

const TRANSFER_WINDOW_DELAY: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Phase {
    Identifying,
    Waiting,
    Running,
    Conflict,
    Pausing,
    Saving,
    Paused,
    Checking,
    Finished,
}

#[derive(Default)]
struct Queue {
    next_id: u64,
    jobs: Vec<Rc<Transfer>>,
    window: Option<WindowHandle<TransferWindow>>,
    idle_on_quit: Option<oneshot::Sender<()>>,
}
impl Global for Queue {}

// Closing the last browser can request a native quit before a job has a window.
pub(crate) fn wait_for_transfers_on_quit(cx: &mut App) -> Option<oneshot::Receiver<()>> {
    if !cx.windows().is_empty() || cx.try_global::<Queue>()?.jobs.is_empty() {
        return None;
    }
    let (tx, rx) = oneshot::channel();
    cx.global_mut::<Queue>().idle_on_quit = Some(tx);
    Some(rx)
}

#[derive(Default, Debug)]
struct Volumes {
    keys: HashSet<String>,
    unknown: bool,
}
impl Volumes {
    fn identify(paths: Vec<PathBuf>) -> Self {
        let mut volumes = Self::default();
        // Reuse the parent probe for regular Windows files. Unix allows
        // bind mounts of individual files, so inspect those paths directly.
        let mut seen = HashSet::new();
        for path in paths {
            if super::media::is_media(&path) {
                continue;
            }
            #[cfg(not(windows))]
            let probe = &path;
            #[cfg(windows)]
            let probe = if path.is_file() && !path.is_symlink() {
                path.parent().unwrap_or(&path)
            } else {
                &path
            };
            if !seen.insert(probe.to_owned()) {
                continue;
            }
            match transfer_volume_key(probe) {
                Some(key) => {
                    volumes.keys.insert(key);
                }
                None => volumes.unknown = true,
            }
        }
        volumes.unknown |= volumes.keys.is_empty();
        volumes
    }
    fn overlaps(&self, other: &Self) -> bool {
        self.unknown || other.unknown || !self.keys.is_disjoint(&other.keys)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct FileStamp {
    kind: std::fs::FileType,
    length: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    inode: u64,
}
pub(super) fn file_stamp(path: &std::path::Path) -> Result<FileStamp, std::io::ErrorKind> {
    let meta = std::fs::symlink_metadata(path).map_err(|e| e.kind())?;
    Ok(FileStamp {
        kind: meta.file_type(),
        length: meta.len(),
        modified: meta.modified().ok(),
        #[cfg(unix)]
        inode: std::os::unix::fs::MetadataExt::ino(&meta),
    })
}

type Snapshot = Vec<(PathBuf, Result<FileStamp, std::io::ErrorKind>)>;

pub(super) struct Transfer {
    pub(super) id: u64,
    pub(super) owner: Entity<ExplorerView>,
    pub(super) title: &'static str,
    pub(super) label: String,
    pub(super) phase: Cell<Phase>,
    volumes: RefCell<Volumes>,
    start: RefCell<Option<oneshot::Sender<()>>>,
    diagnostics: RefCell<Option<super::archive_diagnostics::ArchiveDiagnostics>>,
    pub(super) progress: Arc<Mutex<Option<FileOperationProgress>>>,
    pub(super) items: Arc<Mutex<Option<(usize, usize, String)>>>,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) terminate: Arc<AtomicBool>,
    pub(super) pause: Arc<Pause>,
    watch: RefCell<Vec<PathBuf>>,
    snapshot: RefCell<Snapshot>,
    changed: Cell<bool>,
    pub(super) pausable: Cell<bool>,
    pub(super) cancellable: Cell<bool>,
}
impl ExplorerView {
    pub(super) fn enqueue_transfer(
        &mut self,
        title: &'static str,
        sources: &[PathBuf],
        destination: Option<&std::path::Path>,
        cx: &mut Context<Self>,
        start: impl FnOnce(Rc<Transfer>, &mut ExplorerView, &mut Context<ExplorerView>) + 'static,
    ) -> Rc<Transfer> {
        let mut paths = sources.to_vec();
        if let Some(dest) = destination {
            paths.push(dest.to_owned());
        }
        let name = sources
            .first()
            .and_then(|p| super::media::display_name(p))
            .or_else(|| {
                sources
                    .first()
                    .and_then(|p| p.file_name())
                    .map(|s| s.to_string_lossy().into_owned())
            })
            .unwrap_or_default();
        let label = if sources.len() > 1 {
            format!("{} items", sources.len())
        } else {
            name
        };
        let label = match destination {
            Some(path) => format!("{label} → {}", path.display()),
            None => label,
        };
        let owner = cx.entity();
        let (send, recv) = oneshot::channel();
        let q = cx.default_global::<Queue>();
        q.next_id += 1;
        let job = Rc::new(Transfer {
            id: q.next_id,
            owner,
            title,
            label,
            phase: Cell::new(Phase::Identifying),
            volumes: RefCell::default(),
            start: RefCell::new(Some(send)),
            diagnostics: Default::default(),
            progress: Default::default(),
            items: Default::default(),
            cancel: Default::default(),
            terminate: Default::default(),
            pause: Default::default(),
            watch: RefCell::default(),
            snapshot: RefCell::default(),
            changed: Cell::new(false),
            pausable: Cell::new(false),
            cancellable: Cell::new(true),
        });
        q.jobs.push(job.clone());
        self.transfer_count += 1;
        self.clear_operation_notice();
        if let Some(handle) = q.window {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |list, _, cx| list.refresh(cx));
            });
        }
        let queued = job.clone();
        cx.spawn(async move |this, cx| {
            let volumes = cx
                .background_executor()
                .spawn(async move { Volumes::identify(paths) })
                .await;
            if job.phase.get() == Phase::Finished {
                return;
            }
            job.volumes.replace(volumes);
            job.phase.set(Phase::Waiting);
            let _ = cx.update(schedule);
            if recv.await.is_err() {
                return;
            }
            let _ = this.update(cx, |view, cx| {
                if job.cancel.load(Ordering::Relaxed) {
                    job.finish(view, cx);
                } else {
                    start(job, view, cx);
                }
            });
        })
        .detach();
        cx.notify();
        queued
    }
}

impl Transfer {
    /// Start timing at worker dispatch, after scheduling and any conflict decisions.
    pub(super) async fn with_progress<T>(
        &self,
        cx: &gpui::AsyncApp,
        work: impl Future<Output = T>,
    ) -> T {
        if cx
            .read_global::<Queue, _>(|q, _| q.window.is_some())
            .unwrap_or(false)
        {
            self.mark_dialog_visible();
            return work.await;
        }

        let delay = cx.background_executor().timer(TRANSFER_WINDOW_DELAY);
        // Poll the worker first so a busy UI thread never shows an already finished job.
        match select(std::pin::pin!(work), delay).await {
            Either::Left((result, _)) => result,
            Either::Right(((), work)) => {
                let _ = cx.update(|cx| self.show(cx));
                work.await
            }
        }
    }

    fn mark_dialog_visible(&self) {
        if let Some(d) = self.diagnostics.borrow().as_ref() {
            d.mark_progress_dialog_visible();
        }
    }

    async fn prepare_local(
        &self,
        prepare: impl Fn() -> Result<PreparedFileOperation, String> + Send + Sync + 'static,
        cx: &mut gpui::AsyncApp,
    ) -> Result<(FileOperationJob, ConflictChoice), FileOperationError> {
        let prepare = Arc::new(prepare);
        let mut answer = None;
        loop {
            let next = prepare.clone();
            let (prepared, stamps) = cx
                .background_executor()
                .spawn(async move {
                    let prepared = next();
                    let stamps = match &prepared {
                        Ok(PreparedFileOperation::Conflicts(batch)) => batch
                            .conflicts
                            .iter()
                            .map(|c| file_stamp(&c.destination))
                            .collect::<Vec<_>>(),
                        _ => Vec::new(),
                    };
                    (prepared, stamps)
                })
                .await;
            if self.cancel.load(Ordering::Acquire) {
                return Err(FileOperationError::Cancelled);
            }
            let batch = match prepared.map_err(FileOperationError::Failed)? {
                PreparedFileOperation::Ready(job) => return Ok((job, ConflictChoice::Replace)),
                PreparedFileOperation::Conflicts(batch) => batch,
            };
            // Only apply a previous decision if both the conflict set and the
            // destination files are still the ones the user saw.
            if let Some((conflicts, previous, choice)) = answer.take()
                && conflicts == batch.conflicts
                && stamps == previous
            {
                return Ok((batch.into_job(), choice));
            }
            self.phase.set(Phase::Conflict);
            let conflicts = batch.conflicts.clone();
            let diagnostics = batch.archive_diagnostics();
            if let Some(d) = &diagnostics {
                d.mark_conflict_wait_started();
            }
            let rx = self
                .owner
                .downgrade()
                .update(cx, |view, cx| super::dialog::ask_conflict(view, batch, cx))
                .map_err(|_| FileOperationError::Cancelled)?
                .map_err(FileOperationError::Failed)?;
            let choice = rx.await.map_err(|_| FileOperationError::Cancelled)?;
            if let Some(d) = diagnostics {
                d.mark_conflict_wait_finished();
            }
            self.phase.set(Phase::Running);
            answer = Some((conflicts, stamps, choice));
        }
    }

    pub(super) async fn run_local(
        &self,
        prepare: impl Fn() -> Result<PreparedFileOperation, String> + Send + Sync + 'static,
        verify: Option<bool>,
        cx: &mut gpui::AsyncApp,
    ) -> Result<FileOperationSummary, FileOperationError> {
        let (mut job, choice) = self.prepare_local(prepare, cx).await?;
        if let Some(verify) = verify {
            job.set_copy_verify(verify);
        }
        self.diagnostics.replace(job.archive_diagnostics());
        let progress = self.progress.clone();
        *progress.lock().unwrap() = Some(job.initial_progress());
        self.watch.replace(job.resume_paths());
        self.pausable.set(job.kind != FileOperationKind::Extract);
        self.cancellable.set(job.kind != FileOperationKind::Extract);
        let cancel = self.cancel.clone();
        let terminate = self.terminate.clone();
        let pause = self.pause.clone();
        let run = move || {
            execute_scheduled_operation(job, choice, cancel, terminate, &pause, |p| {
                *progress.lock().unwrap() = Some(p);
            })
        };
        // The test executor drives jobs deterministically. In the app a parked
        // copy must never occupy the GPUI pool needed to run its successor.
        #[cfg(test)]
        let result = self
            .with_progress(cx, cx.background_executor().spawn(async move { run() }))
            .await;
        #[cfg(not(test))]
        let result = {
            let (tx, rx) = oneshot::channel();
            std::thread::Builder::new()
                .name("explorer-operation".into())
                .spawn(move || {
                    let _ = tx.send(run());
                })
                .map_err(|e| FileOperationError::Failed(e.to_string()))?;
            self.with_progress(cx, rx).await.map_err(|_| {
                FileOperationError::Failed("File worker stopped unexpectedly.".into())
            })?
        };
        if self.changed.get() {
            return Err(FileOperationError::Failed(
                "A file changed while the operation was paused. Start the operation again.".into(),
            ));
        }
        result
    }

    pub(super) fn jobs(cx: &App) -> Vec<Rc<Self>> {
        cx.try_global::<Queue>()
            .map(|q| q.jobs.clone())
            .unwrap_or_default()
    }
    fn show(&self, cx: &mut App) {
        if self.phase.get() == Phase::Finished || cx.global::<Queue>().window.is_some() {
            return;
        }
        let placement = self.owner.read(cx).dialog_placement;
        match TransferWindow::open(placement, cx) {
            Ok(handle) => {
                let q = cx.global_mut::<Queue>();
                q.window = Some(handle);
                for job in &q.jobs {
                    job.mark_dialog_visible();
                }
            }
            Err(error) => {
                for job in Self::jobs(cx) {
                    job.owner.update(cx, |view, cx| {
                        view.set_error_notice(format!("Failed to open transfer window: {error}"));
                        cx.notify()
                    });
                }
            }
        }
    }
    pub(super) fn finish(&self, view: &mut ExplorerView, cx: &mut Context<ExplorerView>) {
        if self.phase.replace(Phase::Finished) == Phase::Finished {
            return;
        }
        self.start.borrow_mut().take();
        view.transfer_count -= 1;
        let q = cx.global_mut::<Queue>();
        q.jobs.retain(|j| j.id != self.id);
        if q.jobs.is_empty() {
            if let Some(tx) = q.idle_on_quit.take() {
                let _ = tx.send(());
            }
            if let Some(handle) = q.window.take() {
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, w, _| w.remove_window());
                });
            }
        }
        schedule(cx);
        cx.notify();
    }
    pub(super) fn request_cancel(&self, terminate: bool, cx: &mut App) {
        if self.phase.get() == Phase::Finished
            || !self.cancellable.get()
            || self.phase.get() == Phase::Conflict
        {
            return;
        }
        if let Some(d) = self.diagnostics.borrow().as_ref() {
            d.mark_cancel_requested();
        }
        if terminate {
            self.terminate.store(true, Ordering::Release);
        }
        self.cancel.store(true, Ordering::Release);
        if self.start.borrow().is_some() {
            self.owner.update(cx, |view, cx| self.finish(view, cx));
        } else if matches!(self.phase.get(), Phase::Paused | Phase::Pausing) {
            // Cleanup can write files too. Reacquire the volumes before unblocking workers.
            self.resume(cx);
        }
    }
    pub(super) fn request_pause(&self) {
        if self.phase.get() == Phase::Running && self.pausable.get() {
            self.pause.request();
            self.phase.set(Phase::Pausing);
        }
    }
    pub(super) fn resume(&self, cx: &mut App) {
        match self.phase.get() {
            Phase::Pausing => {
                self.phase.set(Phase::Running);
                self.pause.release();
            }
            Phase::Paused => {
                self.phase.set(Phase::Waiting);
                schedule(cx);
            }
            _ => {}
        }
    }
    pub(super) fn poll(cx: &mut App) {
        let mut changed = false;
        for job in Self::jobs(cx) {
            if job.phase.get() == Phase::Pausing && job.pause.stopped() {
                let paths = job.watch.take();
                if paths.is_empty() {
                    job.phase.set(Phase::Paused);
                    changed = true;
                } else {
                    job.phase.set(Phase::Saving);
                    cx.spawn(async move |cx| {
                        let snapshot = cx
                            .background_executor()
                            .spawn(async move {
                                paths
                                    .into_iter()
                                    .map(|p| {
                                        let stamp = file_stamp(&p);
                                        (p, stamp)
                                    })
                                    .collect::<Snapshot>()
                            })
                            .await;
                        if job.phase.get() != Phase::Saving {
                            return;
                        }
                        job.snapshot.replace(snapshot);
                        job.phase.set(if job.cancel.load(Ordering::Acquire) {
                            Phase::Waiting
                        } else {
                            Phase::Paused
                        });
                        let _ = cx.update(schedule);
                    })
                    .detach();
                }
            }
        }
        if changed {
            schedule(cx);
        }
    }
}

fn schedule(cx: &mut App) {
    let jobs = Transfer::jobs(cx);
    for job in &jobs {
        // Preserve submission order even when a later volume lookup finishes first.
        if job.phase.get() == Phase::Identifying {
            break;
        }
        if job.phase.get() != Phase::Waiting {
            continue;
        }
        if jobs.iter().any(|other| {
            matches!(
                other.phase.get(),
                Phase::Running | Phase::Conflict | Phase::Pausing | Phase::Saving | Phase::Checking
            ) && other.volumes.borrow().overlaps(&job.volumes.borrow())
        }) {
            continue;
        }
        job.phase.set(Phase::Running);
        if let Some(start) = job.start.borrow_mut().take() {
            let _ = start.send(());
        } else if job.snapshot.borrow().is_empty() {
            job.pause.release();
        } else {
            let snapshot = job.snapshot.take();
            let job = job.clone();
            job.phase.set(Phase::Checking);
            cx.spawn(async move |cx| {
                let (changed, paths) = cx
                    .background_executor()
                    .spawn(async move { check_snapshot(snapshot) })
                    .await;
                job.watch.replace(paths);
                if changed {
                    job.changed.set(true);
                    job.cancel.store(true, Ordering::Release);
                    job.terminate.store(false, Ordering::Release);
                }
                job.phase.set(Phase::Running);
                job.pause.release();
            })
            .detach();
        }
    }
}

fn check_snapshot(snapshot: Snapshot) -> (bool, Vec<PathBuf>) {
    let changed = snapshot.iter().any(|(p, before)| file_stamp(p) != *before);
    (changed, snapshot.into_iter().map(|(p, _)| p).collect())
}

// A progress callback on the coordinator is insufficient: every parallel file worker
// must be parked before another operation can use its volumes.
#[derive(Default, Debug)]
pub(super) struct Pause {
    state: Mutex<PauseState>,
    wake: Condvar,
}
#[derive(Default, Debug)]
struct PauseState {
    requested: bool,
    active: usize,
}
impl Pause {
    fn request(&self) {
        self.state.lock().unwrap().requested = true;
    }
    fn stopped(&self) -> bool {
        let s = self.state.lock().unwrap();
        s.requested && s.active == 0
    }
    fn release(&self) {
        self.state.lock().unwrap().requested = false;
        self.wake.notify_all();
    }
    pub(super) fn try_enter(&self) -> Option<Worker<'_>> {
        let mut s = self.state.lock().unwrap();
        if s.requested {
            return None;
        }
        s.active += 1;
        Some(Worker(self))
    }
    pub(super) fn enter(&self) -> Worker<'_> {
        let mut state = self
            .wake
            .wait_while(self.state.lock().unwrap(), |s| s.requested)
            .unwrap();
        state.active += 1;
        Worker(self)
    }
}
pub(super) struct Worker<'a>(&'a Pause);
impl Worker<'_> {
    pub(super) fn sibling(&self) -> Worker<'_> {
        self.0.enter()
    }
    pub(super) fn checkpoint(&self) {
        let mut s = self.0.state.lock().unwrap();
        if s.requested {
            s.active -= 1;
            s = self.0.wake.wait_while(s, |s| s.requested).unwrap();
            s.active += 1;
        }
    }
}
impl Drop for Worker<'_> {
    fn drop(&mut self) {
        self.0.state.lock().unwrap().active -= 1;
    }
}

#[cfg(test)]
mod tests {
    use super::super::{
        filesystem::set_test_path_volume_key,
        test_support::{TempDir, test_view_entity_at_path},
    };
    use super::*;
    use gpui::AppContext;

    #[test]
    fn new_destination_uses_the_volume_of_its_existing_parent() {
        let dir = TempDir::new();
        let parent = Volumes::identify(vec![dir.path().to_owned()]);
        let child = Volumes::identify(vec![dir.path().join("missing").join("output.txt")]);
        assert!(!parent.unknown && !child.unknown);
        assert_eq!(parent.keys, child.keys);
    }

    #[gpui::test]
    fn shared_window_schedules_all_volumes_across_panes(cx: &mut gpui::TestAppContext) {
        let dir = TempDir::new();
        let root = dir.path();
        let _keys =
            ["A", "B", "C", "D", "E"].map(|k| set_test_path_volume_key(&root.join(k), Some(k)));
        let (first, cx) = test_view_entity_at_path(cx, root.to_owned());
        let second = cx.update(|_, app| app.new(|_| ExplorerView::new(root.to_owned())));
        let submit = |v: &Entity<ExplorerView>, from: &str, to: &str, app: &mut App| {
            v.update(app, |v, cx| {
                v.enqueue_transfer(
                    "Copying",
                    &[root.join(from)],
                    Some(&root.join(to)),
                    cx,
                    |job, _, cx| {
                        job.pausable.set(true);
                        cx.spawn(async move |_, cx| {
                            let work = cx.background_executor().timer(Duration::from_secs(1));
                            job.with_progress(cx, work).await;
                        })
                        .detach();
                    },
                )
            })
        };
        let (ab, ac, de, cb) = cx.update(|_, app| {
            (
                submit(&first, "A", "B", app),
                submit(&second, "A", "C", app),
                submit(&first, "D", "E", app),
                submit(&second, "C", "B", app),
            )
        });
        cx.executor().advance_clock(TRANSFER_WINDOW_DELAY);
        cx.update(|_, app| {
            assert_eq!(
                app.windows()
                    .iter()
                    .filter(|w| w.downcast::<TransferWindow>().is_some())
                    .count(),
                1
            );
            assert_eq!(ab.phase.get(), Phase::Running);
            assert_eq!(ac.phase.get(), Phase::Waiting);
            assert_eq!(de.phase.get(), Phase::Running);
            assert_eq!(cb.phase.get(), Phase::Waiting);
            ab.phase.set(Phase::Conflict);
            schedule(app);
            assert_eq!(ac.phase.get(), Phase::Waiting);
            ab.phase.set(Phase::Running);
            let worker = ab.pause.enter();
            ab.request_pause();
            Transfer::poll(app);
            assert_eq!(ac.phase.get(), Phase::Waiting);
            drop(worker);
            Transfer::poll(app);
            assert_eq!(ab.phase.get(), Phase::Paused);
            assert_eq!(ac.phase.get(), Phase::Running);
            ab.resume(app);
            assert_eq!(ab.phase.get(), Phase::Waiting);
            cb.request_cancel(false, app);
            assert_eq!(cb.phase.get(), Phase::Finished);
            ac.owner.update(app, |view, cx| ac.finish(view, cx));
            assert_eq!(ab.phase.get(), Phase::Running);
            assert_eq!(de.phase.get(), Phase::Running);
            assert_eq!(first.read(app).transfer_count, 2);
            for job in [ab, de] {
                job.owner.update(app, |view, cx| job.finish(view, cx));
            }
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            assert!(Transfer::jobs(app).is_empty());
            assert!(
                !app.windows()
                    .iter()
                    .any(|w| w.downcast::<TransferWindow>().is_some())
            );
        });
    }

    #[gpui::test]
    fn finished_job_cannot_open_progress_for_its_successor(cx: &mut gpui::TestAppContext) {
        let root = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, root.path().to_owned());
        let start = |app: &mut App, duration| {
            view.update(app, |view, cx| {
                view.enqueue_transfer(
                    "Deleting",
                    &[root.path().to_owned()],
                    None,
                    cx,
                    move |job, _, cx| {
                        cx.spawn(async move |this, cx| {
                            let work = cx.background_executor().timer(duration);
                            job.with_progress(cx, work).await;
                            this.update(cx, |view, cx| job.finish(view, cx)).unwrap();
                        })
                        .detach();
                    },
                )
            })
        };
        let (first, second) = cx.update(|_, app| {
            (
                start(app, Duration::from_millis(70)),
                start(app, Duration::from_millis(80)),
            )
        });
        cx.executor().advance_clock(TRANSFER_WINDOW_DELAY);
        cx.update(|_, app| {
            assert_eq!(first.phase.get(), Phase::Finished);
            assert_eq!(second.phase.get(), Phase::Running);
            assert_eq!(app.windows().len(), 1);
        });
        cx.executor().advance_clock(TRANSFER_WINDOW_DELAY);
        cx.update(|_, app| {
            assert!(Transfer::jobs(app).is_empty());
            assert_eq!(app.windows().len(), 1);
        });
    }

    #[gpui::test]
    fn queued_copy_survives_closing_its_last_browsing_window(cx: &mut gpui::TestAppContext) {
        use super::super::filesystem::prepare_copy_paths_to_directory_for_paste;
        use std::fs;
        let root = TempDir::new();
        let dest = root.path().join("destination");
        fs::create_dir(&dest).unwrap();
        let src = root.path().join("sample.txt");
        fs::write(&src, b"sample").unwrap();
        let first = {
            let (view, window) = test_view_entity_at_path(cx, root.path().to_owned());
            let first = window.update(|_, app| {
                view.update(app, |view, cx| {
                    let first = view.enqueue_transfer(
                        "Copying",
                        std::slice::from_ref(&src),
                        None,
                        cx,
                        |_, _, _| {},
                    );
                    view.queue_file_operation(
                        "Copying",
                        vec![src],
                        dest.clone(),
                        prepare_copy_paths_to_directory_for_paste,
                        cx,
                    );
                    first
                })
            });
            window.run_until_parked();
            window.update(|window, _| window.remove_window());
            first
        };
        cx.run_until_parked();
        let mut idle = cx.update(|app| {
            assert!(app.windows().is_empty());
            let idle = wait_for_transfers_on_quit(app).unwrap();
            assert_eq!(Transfer::jobs(app)[1].phase.get(), Phase::Waiting);
            first.owner.update(app, |v, cx| first.finish(v, cx));
            idle
        });
        assert_eq!(idle.try_recv().unwrap(), None);
        drop(first);
        cx.run_until_parked();
        assert_eq!(idle.try_recv().unwrap(), Some(()));
        assert_eq!(fs::read(dest.join("sample.txt")).unwrap(), b"sample");
        cx.update(|app| assert!(app.windows().is_empty()));
    }

    #[test]
    fn no_volume_release_until_all_copy_workers_are_parked() {
        use std::{
            thread,
            time::{Duration, Instant},
        };
        let pause = Pause::default();
        let first = pause.enter();
        let second = pause.enter();
        pause.request();
        thread::scope(|scope| {
            let parked = scope.spawn(move || first.checkpoint());
            assert!(!pause.stopped());
            drop(second);
            let deadline = Instant::now() + Duration::from_secs(3);
            while !pause.stopped() && Instant::now() < deadline {
                thread::yield_now();
            }
            let stopped = pause.stopped();
            let blocked = pause.try_enter().is_none();
            pause.release();
            parked.join().unwrap();
            assert!(stopped && blocked);
        });
    }

    #[test]
    fn actual_copy_waits_at_a_pause_and_resumes_with_the_same_worker() {
        use super::super::filesystem::prepare_copy_paths_to_directory_for_paste;
        use std::{
            fs, thread,
            time::{Duration, Instant},
        };
        let tmp = TempDir::new();
        let src = tmp.path().join("source");
        let dst = tmp.path().join("out");
        fs::create_dir(&dst).unwrap();
        fs::write(&src, vec![9u8; 1024 * 1024]).unwrap();
        let PreparedFileOperation::Ready(job) =
            prepare_copy_paths_to_directory_for_paste(std::slice::from_ref(&src), &dst).unwrap()
        else {
            panic!("unexpected conflict")
        };
        let pause = Pause::default();
        let mut first = true;
        thread::scope(|scope| {
            let handle = scope.spawn(|| {
                execute_scheduled_operation(
                    job,
                    ConflictChoice::Replace,
                    Default::default(),
                    Default::default(),
                    &pause,
                    |_| {
                        if first {
                            pause.request();
                            first = false;
                        }
                    },
                )
            });
            let deadline = Instant::now() + Duration::from_secs(5);
            while !pause.stopped() && !handle.is_finished() && Instant::now() < deadline {
                thread::yield_now();
            }
            let paused = pause.stopped() && !dst.join("source").exists();
            pause.release();
            let result = handle.join().unwrap();
            assert!(paused);
            assert!(result.is_ok());
        });
        assert_eq!(
            fs::read(&src).unwrap(),
            fs::read(dst.join("source")).unwrap()
        );
    }

    #[test]
    fn resume_rechecks_both_sources_and_destinations() {
        let dir = TempDir::new();
        let path = dir.path().join("report.txt");
        let absent = file_stamp(&path);
        std::fs::write(&path, b"new").unwrap();
        assert!(check_snapshot(vec![(path.clone(), absent)]).0);
        let before = file_stamp(&path);
        assert!(!check_snapshot(vec![(path.clone(), before.clone())]).0);
        std::fs::write(&path, b"modified").unwrap();
        assert!(check_snapshot(vec![(path, before)]).0);
    }

    #[test]
    fn unknown_volume_never_bypasses_a_reservation() {
        let unknown = Volumes::identify(vec![]);
        let local = Volumes {
            keys: HashSet::from(["A".to_string()]),
            unknown: false,
        };
        assert!(unknown.overlaps(&local) && local.overlaps(&unknown));
    }
}
