use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use futures::{
    FutureExt, StreamExt,
    channel::{mpsc, oneshot},
};
use gpui::{Context, Task};
use notify::{RecursiveMode, Watcher};

use crate::explorer::view::ExplorerView;

const WATCH_REFRESH_DEBOUNCE: Duration = Duration::from_millis(1000);
const POLL_REFRESH_INTERVAL: Duration = Duration::from_secs(5);

pub(super) struct DirectoryWatcher {
    _stop: Option<oneshot::Sender<()>>,
    _task: Task<()>,
}

impl DirectoryWatcher {
    pub(super) fn start(
        path: PathBuf,
        generation: u64,
        cx: &mut Context<ExplorerView>,
    ) -> Option<Self> {
        let (mut events, rx) = mpsc::channel(0);
        let (ready, registered) = oneshot::channel();
        let (stop, stopped) = oneshot::channel();
        let worker_path = path.clone();
        cx.background_executor()
            .spawn(async move {
                let observed = worker_path.clone();
                let watcher =
                    notify::recommended_watcher(move |result: notify::Result<notify::Event>| {
                        if let Ok(event) = result
                            && watched_event_paths_are_relevant(&event.paths, &observed)
                        {
                            // One outstanding wakeup covers all changes before it is consumed.
                            let _ = events.try_send(Vec::new());
                        }
                    })
                    .and_then(|mut watcher| {
                        watcher.watch(&worker_path, RecursiveMode::NonRecursive)?;
                        Ok(watcher)
                    });
                if ready.send(watcher.is_ok()).is_ok() && watcher.is_ok() {
                    let _ = stopped.await;
                }
                drop(watcher);
            })
            .detach();

        let task = watch_after_registration(path, generation, registered, rx, cx);
        Some(Self {
            _stop: Some(stop),
            _task: task,
        })
    }

    pub(super) fn start_polling(
        path: PathBuf,
        generation: u64,
        cx: &mut Context<ExplorerView>,
    ) -> Option<Self> {
        let task =
            cx.spawn(async move |this, cx| poll_directory(&this, &path, generation, cx).await);
        Some(Self {
            _stop: None,
            _task: task,
        })
    }

    pub(super) fn start_portable_events(
        path: PathBuf,
        generation: u64,
        cx: &mut Context<ExplorerView>,
    ) -> Option<Self> {
        let rx = super::portable_devices::subscribe(&path, cx.background_executor())?;
        let task = cx.spawn(async move |this, cx| {
            watch_events(&this, &path, generation, rx, cx).await;
            // A listener can go away if the provider stops sending events.
            poll_directory(&this, &path, generation, cx).await;
        });
        Some(Self {
            _stop: None,
            _task: task,
        })
    }
}

fn watch_after_registration(
    path: PathBuf,
    generation: u64,
    registered: oneshot::Receiver<bool>,
    rx: impl futures::Stream<Item = Vec<PathBuf>> + Unpin + 'static,
    cx: &mut Context<ExplorerView>,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        if registered.await == Ok(true) {
            watch_events(&this, &path, generation, rx, cx).await;
        } else {
            poll_directory(&this, &path, generation, cx).await;
        }
    })
}

fn watches_current_path(view: &ExplorerView, path: &Path, generation: u64) -> bool {
    view.path() == path && view.directory_watch_generation == generation
}

async fn poll_directory(
    this: &gpui::WeakEntity<ExplorerView>,
    path: &Path,
    generation: u64,
    cx: &mut gpui::AsyncApp,
) {
    loop {
        cx.background_executor().timer(POLL_REFRESH_INTERVAL).await;
        if this
            .update(cx, |explorer, cx| {
                if watches_current_path(explorer, path, generation)
                    && ((!explorer.is_trash_view()
                        && !super::portable_devices::is_portable_path(path))
                        || (explorer.pane_visible
                            && !explorer.has_background_operation()
                            && explorer.directory_load_task.is_none()))
                {
                    explorer.reload_async_with_entry_metadata_resolution(cx);
                    cx.notify();
                }
            })
            .is_err()
        {
            break;
        }
    }
}

#[cfg(test)]
fn spawn_watcher_task(
    watched_path: PathBuf,
    generation: u64,
    rx: impl futures::Stream<Item = Vec<PathBuf>> + Unpin + 'static,
    cx: &mut Context<ExplorerView>,
) -> Task<()> {
    cx.spawn(async move |this, cx| watch_events(&this, &watched_path, generation, rx, cx).await)
}

async fn watch_events(
    this: &gpui::WeakEntity<ExplorerView>,
    watched_path: &Path,
    generation: u64,
    mut rx: impl futures::Stream<Item = Vec<PathBuf>> + Unpin + 'static,
    cx: &mut gpui::AsyncApp,
) {
    loop {
        let Some(paths) = rx.next().await else {
            break;
        };
        if !watched_event_paths_are_relevant(&paths, watched_path) {
            continue;
        }

        let mut remaining = 64;
        'debounce: loop {
            let debounce = cx
                .background_executor()
                .timer(WATCH_REFRESH_DEBOUNCE)
                .fuse();
            futures::pin_mut!(debounce);

            loop {
                futures::select! {
                    paths = rx.next().fuse() => {
                        let Some(paths) = paths else {
                            return;
                        };
                        remaining -= 1;
                        if remaining == 0 {
                            cx.background_executor().timer(Duration::from_millis(1)).await;
                            remaining = 64;
                        }
                        if watched_event_paths_are_relevant(&paths, watched_path) {
                            continue 'debounce;
                        }
                    }
                    _ = debounce => break 'debounce,
                }
            }
        }

        if super::portable_devices::is_portable_path(watched_path) {
            // A notification often arrives before the command's own reload.
            // Don't replace the in-flight selection or inline rename.
            loop {
                let Ok(Some(busy)) = this.update(cx, |view, _| {
                    watches_current_path(view, watched_path, generation).then(|| {
                        view.has_active_mutating_operation()
                            || view.directory_load_task.is_some()
                            || view.active_rename.is_some()
                    })
                }) else {
                    return;
                };
                if !busy {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
        }

        let should_continue = this
            .update(cx, |explorer, cx| {
                if watches_current_path(explorer, watched_path, generation) {
                    explorer.reload_async_with_entry_metadata_resolution(cx);
                    cx.notify();
                }
            })
            .is_ok();

        if !should_continue {
            break;
        }
    }
}

fn watched_event_paths_are_relevant(paths: &[PathBuf], watched_path: &Path) -> bool {
    paths.is_empty()
        || paths
            .iter()
            .any(|path| watched_event_is_relevant(path, watched_path))
}

pub(super) fn watched_event_is_relevant(event_path: &Path, watched_path: &Path) -> bool {
    if event_path == watched_path {
        return true;
    }

    event_path.parent() == Some(watched_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    use crate::explorer::{
        context_menu::ContextMenuState,
        test_support::{TempDir, test_view_entity_at_path},
        view::ExplorerContentBranch,
    };
    use futures::channel::mpsc::UnboundedSender;
    use gpui::{AppContext, Entity};

    #[test]
    fn watched_event_accepts_current_directory_itself() {
        let watched = PathBuf::from("/folder");

        assert!(watched_event_is_relevant(&watched, &watched));
    }

    #[test]
    fn watched_event_accepts_direct_children_only() {
        let watched = PathBuf::from("/folder");

        assert!(watched_event_is_relevant(
            &watched.join("file.txt"),
            &watched
        ));
        assert!(!watched_event_is_relevant(
            &watched.join("child").join("nested.txt"),
            &watched
        ));
        assert!(!watched_event_is_relevant(
            &PathBuf::from("/other/file.txt"),
            &watched
        ));
    }

    #[test]
    fn watched_event_paths_accept_empty_batches() {
        let watched = PathBuf::from("/folder");

        assert!(watched_event_paths_are_relevant(&[], &watched));
    }

    #[gpui::test]
    fn watcher_storm_yields_and_refreshes_once(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_owned();
        fs::write(path.join("old"), b"old").unwrap();
        let (view, cx) = test_view_entity_at_path(cx, path.clone());
        let tx = install_test_watcher(cx, &view, path.clone());
        let initial = cx.read_entity(&view, |v, _| v.directory_load_generation);
        fs::write(path.join("new"), b"new").unwrap();
        for _ in 0..1024 {
            send_watcher_paths(&tx, Vec::new());
        }
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |v, _| {
                v.select_all_entries();
                assert_eq!(v.selection.selected_indices.len(), 1);
            })
        });
        for _ in 0..18 {
            cx.executor().advance_clock(Duration::from_millis(1));
            cx.run_until_parked();
        }
        assert!(!view_has_entry(cx, &view, "new"));
        cx.executor().advance_clock(WATCH_REFRESH_DEBOUNCE);
        cx.run_until_parked();
        assert!(view_has_entry(cx, &view, "new"));
        cx.read_entity(&view, |v, _| {
            assert_eq!(v.directory_load_generation, initial + 1)
        });
    }

    #[gpui::test]
    fn watcher_refreshes_after_debounce(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        fs::write(temp.path().join("existing.txt"), b"file").unwrap();
        let watched_path = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, watched_path.clone());
        let tx = install_test_watcher(cx, &view, watched_path.clone());

        fs::write(watched_path.join("new.txt"), b"new").unwrap();
        send_watcher_paths(&tx, vec![watched_path.join("new.txt")]);
        cx.run_until_parked();
        assert!(!view_has_entry(cx, &view, "new.txt"));

        cx.executor().advance_clock(Duration::from_millis(999));
        cx.run_until_parked();
        assert!(!view_has_entry(cx, &view, "new.txt"));

        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert!(view_has_entry(cx, &view, "new.txt"));
    }

    #[gpui::test]
    fn watcher_refresh_preserves_open_context_menu(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        fs::write(temp.path().join("existing.txt"), b"file").unwrap();
        let watched_path = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, watched_path.clone());
        let tx = install_test_watcher(cx, &view, watched_path.clone());

        cx.update(|_, app| {
            view.update(app, |view, _| {
                view.context_menu = Some(ContextMenuState::new(
                    gpui::point(gpui::px(20.0), gpui::px(20.0)),
                    Vec::new(),
                ));
            });
        });

        fs::write(watched_path.join("new.txt"), b"new").unwrap();
        send_watcher_paths(&tx, vec![watched_path.join("new.txt")]);
        cx.run_until_parked();
        cx.executor().advance_clock(WATCH_REFRESH_DEBOUNCE);
        cx.run_until_parked();

        assert!(view_has_entry(cx, &view, "new.txt"));
        cx.read_entity(&view, |view, _| {
            assert!(view.context_menu.is_some());
        });
    }

    #[gpui::test]
    fn manual_refresh_closes_open_context_menu(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        fs::write(temp.path().join("existing.txt"), b"file").unwrap();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.context_menu = Some(ContextMenuState::new(
                    gpui::point(gpui::px(20.0), gpui::px(20.0)),
                    Vec::new(),
                ));
                view.refresh_with_entry_metadata_resolution(cx);
                assert!(view.context_menu.is_none());
                assert_eq!(view.content_branch(), ExplorerContentBranch::List);
                assert!(
                    view.entries
                        .iter()
                        .any(|entry| entry.name == "existing.txt")
                );
            });
        });
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert!(view.context_menu.is_none());
        });
    }

    #[gpui::test]
    fn watcher_restarts_debounce_for_relevant_events(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        fs::write(temp.path().join("existing.txt"), b"file").unwrap();
        let watched_path = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, watched_path.clone());
        let tx = install_test_watcher(cx, &view, watched_path.clone());

        fs::write(watched_path.join("first.txt"), b"first").unwrap();
        send_watcher_paths(&tx, vec![watched_path.join("first.txt")]);
        cx.run_until_parked();

        cx.executor().advance_clock(Duration::from_millis(900));
        cx.run_until_parked();
        fs::write(watched_path.join("second.txt"), b"second").unwrap();
        send_watcher_paths(&tx, vec![watched_path.join("second.txt")]);
        cx.run_until_parked();

        cx.executor().advance_clock(Duration::from_millis(999));
        cx.run_until_parked();
        assert!(!view_has_entry(cx, &view, "first.txt"));
        assert!(!view_has_entry(cx, &view, "second.txt"));

        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();
        assert!(view_has_entry(cx, &view, "first.txt"));
        assert!(view_has_entry(cx, &view, "second.txt"));
    }

    #[gpui::test]
    fn watcher_ignores_irrelevant_events_for_debounce(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        fs::write(temp.path().join("existing.txt"), b"file").unwrap();
        let nested_dir = temp.path().join("child");
        fs::create_dir(&nested_dir).unwrap();
        fs::write(nested_dir.join("nested.txt"), b"nested").unwrap();
        let watched_path = temp.path().to_path_buf();
        let nested_path = nested_dir.join("nested.txt");
        let (view, cx) = test_view_entity_at_path(cx, watched_path.clone());
        let tx = install_test_watcher(cx, &view, watched_path.clone());

        fs::write(watched_path.join("new.txt"), b"new").unwrap();
        send_watcher_paths(&tx, vec![nested_path.clone()]);
        cx.run_until_parked();
        cx.executor().advance_clock(WATCH_REFRESH_DEBOUNCE);
        cx.run_until_parked();
        assert!(!view_has_entry(cx, &view, "new.txt"));

        send_watcher_paths(&tx, vec![watched_path.join("new.txt")]);
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(900));
        cx.run_until_parked();
        send_watcher_paths(&tx, vec![nested_path]);
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert!(view_has_entry(cx, &view, "new.txt"));
    }

    #[gpui::test]
    fn blocked_registration_allows_ui_actions_and_failure_falls_back_to_polling(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, path.clone());
        let (ready, registered) = oneshot::channel();
        let (_events, rx) = mpsc::unbounded();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.directory_watcher = Some(DirectoryWatcher {
                    _stop: None,
                    _task: watch_after_registration(
                        path.clone(),
                        view.directory_watch_generation,
                        registered,
                        rx,
                        cx,
                    ),
                });
            })
        });
        cx.run_until_parked();

        fs::write(path.join("recent.txt"), b"data").unwrap();
        cx.update(|_, app| view.update(app, |view, _| view.set_info_notice("Still responsive")));
        cx.read_entity(&view, |view, _| assert!(view.operation_notice.is_some()));
        assert!(!view_has_entry(cx, &view, "recent.txt"));

        ready.send(false).unwrap();
        cx.run_until_parked();
        cx.executor().advance_clock(POLL_REFRESH_INTERVAL);
        cx.run_until_parked();
        assert!(view_has_entry(cx, &view, "recent.txt"));
    }

    #[gpui::test]
    fn superseded_watcher_cannot_refresh_the_same_path(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, path.clone());
        let tx = install_test_watcher(cx, &view, path.clone());
        fs::write(path.join("stale.txt"), b"data").unwrap();
        cx.update(|_, app| view.update(app, |view, _| view.directory_watch_generation += 1));
        send_watcher_paths(&tx, vec![path.join("stale.txt")]);
        cx.run_until_parked();
        cx.executor().advance_clock(WATCH_REFRESH_DEBOUNCE);
        cx.run_until_parked();
        assert!(!view_has_entry(cx, &view, "stale.txt"));
    }

    fn install_test_watcher(
        cx: &mut gpui::VisualTestContext,
        view: &Entity<ExplorerView>,
        watched_path: PathBuf,
    ) -> UnboundedSender<Vec<PathBuf>> {
        let (tx, rx) = mpsc::unbounded();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.directory_watcher = Some(DirectoryWatcher {
                    _stop: None,
                    _task: spawn_watcher_task(
                        watched_path,
                        view.directory_watch_generation,
                        rx,
                        cx,
                    ),
                });
            });
        });
        cx.run_until_parked();
        tx
    }

    fn send_watcher_paths(tx: &UnboundedSender<Vec<PathBuf>>, paths: Vec<PathBuf>) {
        tx.unbounded_send(paths).unwrap();
    }

    fn view_has_entry(
        cx: &mut gpui::VisualTestContext,
        view: &Entity<ExplorerView>,
        name: &str,
    ) -> bool {
        cx.read_entity(view, |view, _| {
            view.entries.iter().any(|entry| entry.name == name)
        })
    }
}
