use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, mpsc};

use futures::channel::oneshot;
use gpui::{App, Global};

type SaveResult = Result<(), String>;
type SaveReceipt = oneshot::Receiver<SaveResult>;
type Write = Box<dyn FnOnce(&Path) -> io::Result<()> + Send>;

struct PendingSave {
    path: PathBuf,
    write: Write,
    error_prefix: &'static str,
    receipts: Vec<oneshot::Sender<SaveResult>>,
}

#[derive(Default)]
struct Pending {
    saves: VecDeque<PendingSave>,
    flush: Vec<oneshot::Sender<()>>,
    closed: bool,
}

struct Writer {
    pending: Arc<Mutex<Pending>>,
    wake: mpsc::SyncSender<()>,
}

impl Global for Writer {}

pub(crate) fn initialize(cx: &mut App) {
    let (wake, notifications) = mpsc::sync_channel(1);
    let pending = Arc::new(Mutex::new(Pending::default()));
    let work = pending.clone();
    let worker = std::thread::Builder::new()
        .name("explorer-settings-writer".into())
        .spawn(move || {
            while notifications.recv().is_ok() {
                while let Some(save) = {
                    let mut work = work.lock().unwrap();
                    let save = work.saves.pop_front();
                    if save.is_none() && !work.flush.is_empty() {
                        work.closed = true;
                        for reply in work.flush.drain(..) {
                            let _ = reply.send(());
                        }
                    }
                    save
                } {
                    let result = (save.write)(&save.path)
                        .map_err(|error| format!("{}: {error}", save.error_prefix));
                    if let Err(error) = &result {
                        eprintln!("{error}");
                    }
                    for reply in save.receipts {
                        let _ = reply.send(result.clone());
                    }
                }
            }
        });
    if let Err(error) = worker {
        eprintln!("Unable to start Explorer settings writer: {error}");
    }
    cx.set_global(Writer { pending, wake });
}

pub(crate) fn save(
    path: PathBuf,
    error_prefix: &'static str,
    write: impl FnOnce(&Path) -> io::Result<()> + Send + 'static,
    cx: &mut App,
) -> SaveReceipt {
    let (reply, receipt) = oneshot::channel();
    #[cfg(test)]
    if !cx.has_global::<Writer>() {
        let _ = reply.send(write(&path).map_err(|error| format!("{error_prefix}: {error}")));
        return receipt;
    }
    let writer = cx.global::<Writer>();
    let mut pending = writer.pending.lock().unwrap();
    if pending.closed {
        let _ = reply.send(Err(format!("{error_prefix}: Explorer is closing")));
        return receipt;
    }
    let mut save = PendingSave {
        path,
        write: Box::new(write),
        error_prefix,
        receipts: vec![reply],
    };
    if let Some(index) = pending
        .saves
        .iter()
        .position(|previous| previous.path == save.path)
    {
        let previous = pending.saves.remove(index).unwrap();
        save.receipts.extend(previous.receipts);
    }
    pending.saves.push_back(save);
    drop(pending);
    if let Err(mpsc::TrySendError::Disconnected(_)) = writer.wake.try_send(()) {
        for save in writer.pending.lock().unwrap().saves.drain(..) {
            let message = format!("{}: settings writer is unavailable", save.error_prefix);
            eprintln!("{message}");
            for reply in save.receipts {
                let _ = reply.send(Err(message.clone()));
            }
        }
    }
    receipt
}

pub(crate) fn finish(cx: &App) -> oneshot::Receiver<()> {
    let (reply, receipt) = oneshot::channel();
    if let Some(writer) = cx.try_global::<Writer>() {
        writer.pending.lock().unwrap().flush.push(reply);
        if let Err(mpsc::TrySendError::Disconnected(_)) = writer.wake.try_send(()) {
            writer.pending.lock().unwrap().flush.clear();
        }
    }
    receipt
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[gpui::test]
    fn pending_settings_write_keeps_ui_responsive_and_coalesces_the_burst(
        cx: &mut gpui::TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("settings.json");
        let (release, gate) = mpsc::channel();
        let (started, running) = mpsc::channel();
        let first = cx.update(|cx| {
            initialize(cx);
            save(
                path.clone(),
                "save failed",
                move |path| {
                    started.send(()).unwrap();
                    gate.recv_timeout(Duration::from_secs(5)).unwrap();
                    std::fs::write(path, "first")
                },
                cx,
            )
        });
        running.recv_timeout(Duration::from_secs(5)).unwrap();
        let (older, latest, mut drained) = cx.update(|cx| {
            let older = save(
                path.clone(),
                "save failed",
                |_| {
                    panic!("superseded pending save ran");
                },
                cx,
            );
            let latest = save(
                path.clone(),
                "save failed",
                |path| std::fs::write(path, "latest"),
                cx,
            );
            (older, latest, finish(cx))
        });
        assert!(drained.try_recv().unwrap().is_none());
        release.send(()).unwrap();
        for saved in [first, older, latest] {
            futures::executor::block_on(saved).unwrap().unwrap();
        }
        futures::executor::block_on(drained).unwrap();
        assert_eq!(std::fs::read_to_string(path).unwrap(), "latest");
    }
}
