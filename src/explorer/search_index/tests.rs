use super::filesystem::EntryVisibility;
use super::*;
use crate::explorer::recursive_search::{RecursiveSearchProgress, recursive_search_entries};
use crate::explorer::search::IndexNotice;

pub(super) fn fixture() -> (tempfile::TempDir, Source, Arc<Monitor>) {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let cache = temp.path().join("cache");
    fs::create_dir(&cache).unwrap();
    for dir in ["a/deep", "b/deep", ".secret", "skip"] {
        fs::create_dir_all(root.join(dir)).unwrap();
    }
    for file in [
        "a/deep/Needle.txt",
        "b/deep/needle.txt",
        ".secret/needle",
        "needle",
        "skip/needle",
        "a/needle",
        "a/ĞÜŞ[ab]",
        "a/test-aaaa",
        "a/abc AND def",
    ] {
        fs::write(root.join(file), b"").unwrap();
    }
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        fs::write(
            root.join(std::ffi::OsString::from_vec(b"invalid-\xff".to_vec())),
            b"",
        )
        .unwrap();
    }
    let record = prepare(
        &cache,
        &Registry::default(),
        root.clone(),
        Exclusions {
            excluded: vec![NativePath(root.join("skip"))],
            ..Default::default()
        },
    )
    .unwrap();
    let monitor = build::build(&record, &cache, Arc::default()).unwrap();
    let src = Source {
        sink: Some(monitor.sink.clone()),
        database: record.path(&cache),
        record,
        root,
        visibility: EntryVisibility::new(false, false),
        stale: false,
        filtered: false,
    };
    (temp, src, monitor)
}

fn paths(s: &Source, q: &str) -> Vec<PathBuf> {
    let mut paths = vec![];
    let ids = s
        .search(q, Arc::default(), |page| {
            paths = page.into_iter().map(|e| e.path).collect()
        })
        .unwrap();
    assert_eq!(ids.len(), paths.len());
    paths
}

pub(in crate::explorer) fn install_test_index(
    cx: &mut gpui::TestAppContext,
) -> (tempfile::TempDir, PathBuf) {
    let (temp, source, _monitor) = fixture();
    cx.set_global(SearchIndexService {
        state: Snapshot {
            cache: source.database.parent().unwrap().to_owned(),
            locations: vec![Location {
                record: source.record,
                status: Status::Ready,
                sink: None,
                count: 0,
                bytes: 0,
            }],
            ..Default::default()
        },
        sender: None,
        window: None,
    });
    (temp, source.root)
}

#[gpui::test]
fn index_exclusions_menu_works_with_no_matches_and_reruns_the_query(cx: &mut gpui::TestAppContext) {
    use crate::explorer::test_support::test_view_entity_at_path;
    use gpui::{AppContext, Modifiers, point, px, size};

    cx.update(|app| app.bind_keys(crate::app::platform_key_bindings()));
    let (_temp, root) = install_test_index(cx);
    fs::write(root.join("skip/only-live.txt"), b"").unwrap();
    let (view, cx) = test_view_entity_at_path(cx, root.clone());
    cx.simulate_resize(size(px(320.), px(360.)));
    cx.update(|window, app| {
        view.update(app, |v, cx| {
            v.start_search_edit(window, cx);
            v.search.recursive_enabled = true;
            v.search.content = "only-live".into();
            v.refresh_search_after_external_change(cx);
            cx.notify();
        });
    });
    cx.run_until_parked();
    let pending_trigger = cx.debug_bounds("index-status").unwrap();
    let progress = cx.debug_bounds("recursive-search-linear-progress").unwrap();
    assert_eq!(
        progress.bottom(),
        cx.debug_bounds("explorer-status-bar").unwrap().top()
    );
    cx.executor().advance_clock(Duration::from_millis(31));
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| {
        assert_eq!(v.index_summary().unwrap().total, Some(0))
    });
    let bar = cx.debug_bounds("explorer-status-bar").unwrap();
    let results = cx.debug_bounds("explorer-scroll").unwrap();
    let trigger = cx.debug_bounds("index-status").unwrap();
    // The count stays at zero, with no extra status text while the query runs.
    assert_eq!(pending_trigger.left(), trigger.left());
    assert!(trigger.right() <= bar.right());
    assert_eq!(results.bottom(), bar.top());
    assert!(cx.debug_bounds("index-refresh").is_none());
    assert!(cx.debug_bounds("search-live").is_none());

    // GPUI retains old debug bounds across frames. Check dismissal on the view.
    let toggle = |cx: &mut gpui::VisualTestContext, open| {
        cx.simulate_click(trigger.center(), Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |v, _| assert_eq!(v.search.index_menu_open, open));
    };
    toggle(cx, true);
    let menu = cx.debug_bounds("index-status-menu").unwrap();
    assert!(
        menu.bottom() <= bar.top() && menu.left() >= px(0.) && menu.right() <= px(320.),
        "{menu:?} {bar:?}"
    );
    assert_eq!(cx.debug_bounds("explorer-status-bar"), Some(bar));
    assert_eq!(cx.debug_bounds("explorer-scroll"), Some(results));
    cx.simulate_keystrokes("escape");
    cx.read_entity(&view, |v, _| {
        assert!(!v.search.index_menu_open);
        assert_eq!(v.search_query(), "only-live");
    });

    toggle(cx, true);
    toggle(cx, false);
    toggle(cx, true);
    cx.simulate_click(
        point(bar.left() + px(8.), bar.center().y),
        Modifiers::default(),
    );
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| assert!(!v.search.index_menu_open));
    toggle(cx, true);
    let live = cx.debug_bounds("search-live").unwrap();
    cx.simulate_click(live.center(), Modifiers::default());
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| {
        assert!(!v.search.index_menu_open);
        assert!(v.index_summary().is_none());
    });
    cx.executor().advance_clock(Duration::from_millis(201));
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| {
        assert_eq!(v.search_query(), "only-live");
        assert_eq!(v.entries.len(), 1);
        assert_eq!(v.entries[0].path, root.join("skip/only-live.txt"));
    });
}

#[gpui::test]
fn incomplete_index_actions_are_only_in_the_indexed_menu(cx: &mut gpui::TestAppContext) {
    use crate::explorer::test_support::test_view_entity_at_path;
    use gpui::{AppContext, Modifiers};

    let (_temp, root) = install_test_index(cx);
    let (tx, rx) = mpsc::channel();
    cx.update(|app| app.global_mut::<SearchIndexService>().sender = Some(tx));
    let (view, cx) = test_view_entity_at_path(cx, root.clone());
    for (status, skipped, filtered) in [
        (Status::Ready, 0, false),
        (Status::Stale, 0, false),
        (Status::Restoring, 0, true),
        (Status::Ready, 1, true),
    ] {
        let incomplete = status != Status::Ready || skipped > 0;
        cx.update_entity(&view, |v, cx| {
            let location = &mut cx.global_mut::<SearchIndexService>().state.locations[0];
            location.status = status;
            location.record.skipped = skipped;
            location.record.rules.excluded = if filtered {
                vec![NativePath(root.join("skip"))]
            } else {
                vec![]
            };
            v.search.recursive_enabled = true;
            v.search.content = "needle".into();
            v.refresh_search_after_external_change(cx);
            assert_eq!(
                v.index_summary().unwrap().notice,
                incomplete.then_some(IndexNotice::Incomplete)
            );
            cx.notify();
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(31));
        cx.run_until_parked();
        let results = cx.debug_bounds("explorer-scroll").unwrap();
        assert_eq!(
            results.bottom(),
            cx.debug_bounds("explorer-status-bar").unwrap().top()
        );
        if !incomplete {
            assert!(cx.debug_bounds("index-status").is_none());
            continue;
        }
        let trigger = cx.debug_bounds("index-status").unwrap();
        cx.simulate_click(trigger.center(), Modifiers::default());
        let menu = cx.debug_bounds("index-status-menu").unwrap();
        let refresh = cx.debug_bounds("index-refresh").unwrap();
        let live = cx.debug_bounds("search-live").unwrap();
        assert!(menu.contains(&refresh.center()) && menu.contains(&live.center()));
        cx.simulate_click(refresh.center(), Modifiers::default());
        assert!(matches!(rx.try_recv(), Ok(Command::Build(path, _)) if path == root));
        cx.read_entity(&view, |v, _| assert!(!v.search.index_menu_open));
    }
}

#[test]
fn matches_live_search_and_prunes_subtrees() {
    let (_tmp, mut s, _monitor) = fixture();
    for show in [true, false] {
        s.visibility = show.into();
        for query in [
            "ee",
            "Needle",
            "ĞÜŞ",
            "[ab]",
            "aaaa",
            "abc AND",
            "le.t",
            "invalid-",
            "no such file",
            "   ",
        ] {
            let mut actual = paths(&s, query);
            assert!(
                actual
                    .windows(2)
                    .all(|pair| pair[0].components().count() <= pair[1].components().count())
            );
            let live = recursive_search_entries(
                1,
                s.root.clone(),
                query.into(),
                show,
                None,
                Arc::default(),
                Arc::new(RecursiveSearchProgress::default()),
            );
            let mut expected = live
                .entries
                .into_iter()
                .map(|e| e.path)
                .filter(|p| !s.record.excluded(p))
                .collect::<Vec<_>>();
            actual.sort();
            expected.sort();
            assert_eq!(actual, expected, "{query}");
        }
    }
    s.root.push("a");
    assert_eq!(
        paths(&s, "needle"),
        vec![s.root.join("needle"), s.root.join("deep/Needle.txt")]
    );
}

#[test]
fn live_changes_and_reopened_database() {
    let (_temp, mut s, m) = fixture();
    let cache = s.database.parent().unwrap().to_owned();
    let mut c = db::open(&s.database, true).unwrap();
    let old = s.root.join("a/deep");
    let new = s.root.join("a/moved");
    fs::rename(&old, &new).unwrap();
    for _ in 0..50 {
        std::thread::sleep(Duration::from_millis(60));
        build::update(&mut c, &s.record, &cache, &m).unwrap();
        if paths(&s, "needle").contains(&new.join("Needle.txt")) {
            break;
        }
    }
    s.root.push("a");
    assert_eq!(
        paths(&s, "needle"),
        vec![s.root.join("needle"), new.join("Needle.txt")]
    );
    assert!(db::directory(&c, Path::new("a/deep")).unwrap().is_none());
    fs::remove_file(new.join("Needle.txt")).unwrap();
    assert_eq!(paths(&s, "needle"), vec![s.root.join("needle")]);
}

#[test]
fn cancellation_preserves_previous_generation() {
    let (_temp, s, _m) = fixture();
    let control = Arc::new(Control::default());
    control.cancel.store(true, Ordering::Relaxed);
    let cache = s.database.parent().unwrap();
    assert!(build::build(&s.record, cache, control).is_err());
    assert_eq!(paths(&s, "needle").len(), 4);
    assert!(
        prepare(
            cache,
            &Registry {
                records: vec![s.record.clone()],
            },
            s.root.join("a"),
            Exclusions::default()
        )
        .is_err()
    );
}

#[gpui::test]
fn indexed_view_pages_and_selects_all(cx: &mut gpui::TestAppContext) {
    use crate::explorer::{search::Demand, test_support::test_view_entity_at_path};
    use gpui::AppContext;
    let (_temp, mut s, old_monitor) = fixture();
    drop(old_monitor);
    let cache = s.database.parent().unwrap().to_owned();
    for i in 0..1200 {
        fs::write(s.root.join(format!("paged-{i}.txt")), b"").unwrap()
    }
    s.record.id += 1;
    let m = build::build(&s.record, &cache, Arc::default()).unwrap();
    cx.set_global(SearchIndexService {
        state: Snapshot {
            cache,
            locations: vec![Location {
                record: s.record.clone(),
                status: Status::Ready,
                sink: Some(m.sink.clone()),
                count: 1200,
                bytes: 0,
            }],
            ..Default::default()
        },
        sender: None,
        window: None,
    });
    let (view, cx) = test_view_entity_at_path(cx, s.root.clone());
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            v.search.recursive_enabled = true;
            v.search.content = "paged-".into();
            v.refresh_search_after_external_change(cx);
        })
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_millis(31));
    cx.run_until_parked();
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            let index = v.index_summary().unwrap();
            assert_eq!(index.total, Some(1200));
            assert_eq!(index.notice, Some(IndexNotice::Exclusions));
            assert!(!index.loading);
            assert_eq!(v.entries.len(), PAGE);
            assert!(v.request_index_rows(Demand::More, cx));
        })
    });
    cx.run_until_parked();
    cx.update_entity(&view, |v, cx| {
        assert_eq!(v.entries.len(), PAGE * 2);
        assert!(v.request_index_rows(Demand::End, cx));
    });
    cx.run_until_parked();
    cx.update(|_, app| {
        view.update(app, |v, cx| {
            assert_eq!(v.selected_paths().len(), 1);
            assert_eq!(v.index_summary().unwrap().total, Some(1200));
            assert!(v.request_index_rows(Demand::SelectAll, cx));
        })
    });
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| {
        assert_eq!(v.entries.len(), 1200);
        assert_eq!(v.selected_paths().len(), 1200);
    });
}

#[test]
fn paused_build_can_be_cancelled_and_does_not_publish() {
    let (_tmp, s, _m) = fixture();
    let cache = s.database.parent().unwrap().to_owned();
    let mut record = s.record.clone();
    record.id += 1;
    let control = Arc::new(Control::default());
    control.pause.store(true, Ordering::Relaxed);
    let thread_control = control.clone();
    let task = std::thread::spawn(move || build::build(&record, &cache, thread_control).is_err());
    for _ in 0..100 {
        if control.progress.lock().unwrap().phase == "Paused" {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    control.cancel.store(true, Ordering::Relaxed);
    assert!(task.join().unwrap());
    assert_eq!(control.progress.lock().unwrap().phase, "Paused");
    assert_eq!(paths(&s, "needle").len(), 4);
}

#[test]
fn opt_in_publish_restart_and_remove() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("index");
    let root = temp.path().join("root");
    fs::create_dir(&root).unwrap();
    fs::write(root.join("report.txt"), b"").unwrap();
    let mut first_id = None;
    for restart in [false, true] {
        let (tx, rx) = mpsc::channel();
        let (mut updates, mut states) = futures::channel::mpsc::channel(16);
        let stop = Arc::new(AtomicBool::new(false));
        let thread = std::thread::spawn({
            let stop = stop.clone();
            let tx = tx.clone();
            let cache = cache.clone();
            move || run(cache, tx, rx, &mut updates, stop).unwrap()
        });
        let mut wait = |condition: fn(&Snapshot) -> bool| {
            for _ in 0..500 {
                if let Ok(s) = states.try_recv() {
                    assert!(s.error.is_none(), "{:?}", s.error);
                    if condition(&s) {
                        return s;
                    }
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            panic!("Timed out waiting for index state")
        };
        if !restart {
            wait(|s| s.locations.is_empty());
            assert!(!cache.exists());
            tx.send(Command::Build(root.clone(), Exclusions::default()))
                .unwrap();
            let ready = wait(|s| {
                s.locations
                    .first()
                    .is_some_and(|l| l.status == Status::Ready)
            });
            assert_eq!(ready.locations[0].count, 1);
            first_id = Some(ready.locations[0].record.id);
        } else {
            let stale = wait(|s| {
                s.locations
                    .first()
                    .is_some_and(|l| l.status == Status::Stale)
            });
            assert!(stale.build.is_none());
            assert_eq!(Some(stale.locations[0].record.id), first_id);
            let index = stale.locations[0].record.path(&cache);
            assert!(index.exists());
            tx.send(Command::Remove(first_id.unwrap())).unwrap();
            wait(|s| s.locations.is_empty());
            assert!(root.join("report.txt").exists());
        }
        stop.store(true, Ordering::Relaxed);
        thread.join().unwrap();
        if restart {
            // An active check closes its writer before the file can be unlinked.
            assert!(!cache.join(format!("{}.sqlite", first_id.unwrap())).exists());
        }
    }
}

#[cfg(unix)]
#[test]
fn never_follows_directory_symlinks() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("root");
    let cache = root.join("cache");
    fs::create_dir_all(&cache).unwrap();
    fs::write(cache.join("secret.db"), b"").unwrap();
    std::os::unix::fs::symlink(temp.path(), root.join("loop")).unwrap();
    let record = prepare(
        &cache,
        &Registry::default(),
        root.clone(),
        Exclusions::default(),
    )
    .unwrap();
    let _m = build::build(&record, &cache, Arc::default()).unwrap();
    let c = db::open(&record.path(&cache), false).unwrap();
    assert_eq!(db::Counter::load(&c).unwrap().count, 1);
}

#[gpui::test]
fn indexing_options_open_from_view_but_not_the_status_bar(cx: &mut gpui::TestAppContext) {
    use crate::explorer::test_support::test_view_entity_at_path;
    use gpui::{AppContext, Modifiers, point, px};
    let (_temp, source, _monitor) = fixture();
    let (tx, rx) = mpsc::channel();
    cx.set_global(SearchIndexService {
        state: Snapshot {
            locations: vec![Location {
                record: source.record.clone(),
                status: Status::Ready,
                sink: None,
                count: 1,
                bytes: 100,
            }],
            ..Default::default()
        },
        sender: Some(tx),
        window: None,
    });
    let (view, cx) = test_view_entity_at_path(cx, source.root.clone());
    for status in [
        Status::Restoring,
        Status::Stale,
        Status::Ready,
        Status::Offline,
        Status::Failed,
    ] {
        cx.update_entity(&view, |_, cx| {
            cx.global_mut::<SearchIndexService>().state.locations[0].status = status;
            let search = super::source(cx, &source.root, true.into());
            assert_eq!(
                search.map(|s| s.stale),
                match status {
                    Status::Restoring | Status::Stale => Some(true),
                    Status::Ready => Some(false),
                    Status::Offline | Status::Failed => None,
                }
            );
            cx.notify();
        });
        cx.run_until_parked();
        let bar = cx.debug_bounds("explorer-status-bar").unwrap();
        cx.simulate_click(
            point(bar.right() - px(25.), bar.center().y),
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.update(|_, cx| assert!(cx.global::<SearchIndexService>().window.is_none()));
    }
    for id in ["utility-view", "utility-index-options"] {
        let pos = cx.debug_bounds(id).unwrap().center();
        cx.simulate_click(pos, Modifiers::default());
        cx.run_until_parked();
    }
    cx.update(|_, cx| assert!(cx.global::<SearchIndexService>().window.is_some()));
    assert!(rx.try_recv().is_err());
}

#[gpui::test]
fn options_requires_explicit_start(cx: &mut gpui::TestAppContext) {
    use crate::settings::{ExplorerSettings, SettingsState};
    use gpui::{AppContext, Modifiers, MouseButton};
    let temp = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel();
    cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
    cx.set_global(SearchIndexService {
        state: Snapshot::default(),
        sender: Some(tx),
        window: None,
    });
    let (view, cx) = cx.add_window_view(|_, _| options::Options::default());
    cx.run_until_parked();
    assert!(rx.try_recv().is_err());
    assert!(cx.debug_bounds("Start indexing").is_none());
    cx.update_entity(&view, |v, cx| v.select(temp.path().to_owned(), cx));
    cx.run_until_parked();
    assert!(rx.try_recv().is_err());
    let pos = cx.debug_bounds("Start indexing").unwrap().center();
    cx.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
    cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
    cx.run_until_parked();
    assert!(
        matches!(rx.try_recv(), Ok(Command::Build(path, excluded)) if path == temp.path() && excluded == Exclusions::new_location())
    );
}

#[test]
fn patterns_match_names_relative_paths_and_directories() {
    let rules = Exclusions {
        patterns: [
            "node_modules/",
            "*.log",
            "**/build/*.tmp",
            "projects/cache/**",
            "target",
        ]
        .map(str::to_string)
        .into(),
        ..Default::default()
    };
    let matcher = rules.compile().unwrap();
    for (path, dir, expected) in [
        ("node_modules", false, false),
        ("app/NODE_MODULES", true, true),
        ("app/test.log", false, true),
        ("app/test.log.bak", false, false),
        ("build/data.tmp", false, true),
        ("x/y/build/data.tmp", false, true),
        ("build/x/data.tmp", false, false),
        ("projects/cache/x/y", false, true),
        ("nested/projects/cache/x", false, false),
        ("x/target", false, true),
        ("target", true, true),
        ("targets", true, false),
    ] {
        assert_eq!(matcher.matches(Path::new(path), dir), expected, "{path}");
    }
    for invalid in ["", "[bad", "/root", "../outside", "a//b"] {
        assert!(
            Exclusions {
                patterns: vec![invalid.into()],
                ..Default::default()
            }
            .compile()
            .is_err()
        );
    }
}

#[test]
fn filters_prune_initial_scan_and_moved_subtrees() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let root = temp.path().join("root");
    fs::create_dir(&cache).unwrap();
    for d in [
        "app/node_modules/pkg",
        "app/build",
        "app/.cache",
        "node_modules",
        "app/deep",
    ] {
        fs::create_dir_all(root.join(d)).unwrap();
        fs::write(root.join(d).join("test.txt"), []).unwrap();
    }
    fs::write(root.join("app/build/data.tmp"), []).unwrap();
    fs::write(root.join("app/text.log"), []).unwrap();
    let rules = Exclusions {
        patterns: vec![
            "node_modules/".into(),
            "*.log".into(),
            "**/build/*.tmp".into(),
        ],
        ..Exclusions::new_location()
    };
    let record = prepare(&cache, &Registry::default(), root.clone(), rules).unwrap();
    let m = build::build(&record, &cache, Arc::default()).unwrap();
    let mut c = db::open(&record.path(&cache), true).unwrap();
    assert_eq!(db::Counter::load(&c).unwrap().count, 5);
    for d in ["node_modules", "app/node_modules", "app/.cache"] {
        assert!(db::directory(&c, Path::new(d)).unwrap().is_none());
    }
    let old = root.join("app/deep");
    let excluded = root.join("app/build/node_modules");
    fs::rename(&old, &excluded).unwrap();
    m.sink.send(old.clone());
    m.sink.send(excluded.clone());
    m.sink.send(excluded.join("test.txt"));
    build::update(&mut c, &record, &cache, &m).unwrap();
    assert_eq!(db::Counter::load(&c).unwrap().count, 3);
    fs::write(excluded.join("new.log"), []).unwrap();
    fs::rename(&excluded, &old).unwrap();
    m.sink.send(excluded);
    m.sink.send(old);
    build::update(&mut c, &record, &cache, &m).unwrap();
    assert_eq!(db::Counter::load(&c).unwrap().count, 5);
    assert!(db::directory(&c, Path::new("app/deep")).unwrap().is_some());
}

#[cfg(windows)]
fn set_hidden(path: &Path, hidden: bool) {
    use std::os::windows::{ffi::OsStrExt, fs::MetadataExt};
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_HIDDEN, SetFileAttributesW};
    let flags = fs::metadata(path).unwrap().file_attributes();
    let flags = if hidden {
        flags | FILE_ATTRIBUTE_HIDDEN
    } else {
        flags & !FILE_ATTRIBUTE_HIDDEN
    };
    let name = path
        .as_os_str()
        .encode_wide()
        .chain([0])
        .collect::<Vec<_>>();
    // SAFETY: the terminated filename remains alive for this synchronous call.
    assert_ne!(unsafe { SetFileAttributesW(name.as_ptr(), flags) }, 0);
}
#[cfg(target_os = "macos")]
fn set_hidden(path: &Path, hidden: bool) {
    assert!(
        std::process::Command::new("chflags")
            .arg(if hidden { "hidden" } else { "nohidden" })
            .arg(path)
            .status()
            .unwrap()
            .success()
    );
}

#[test]
fn dotfiles_and_hidden_attributes_are_independent() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let root = temp.path().join("root");
    fs::create_dir(&cache).unwrap();
    for folder in ["hidden", ".dot"] {
        fs::create_dir_all(root.join(folder)).unwrap();
        fs::write(root.join(folder).join("file"), []).unwrap();
    }
    fs::write(root.join(".file"), []).unwrap();
    for hidden in [false, true] {
        for dotfiles in [false, true] {
            #[cfg(any(windows, target_os = "macos"))]
            set_hidden(&root.join("hidden"), true);
            let rules = Exclusions {
                hidden,
                dotfiles,
                ..Default::default()
            };
            let r = prepare(&cache, &Registry::default(), root.clone(), rules).unwrap();
            let m = build::build(&r, &cache, Arc::default()).unwrap();
            let mut c = db::open(&r.path(&cache), true).unwrap();
            let visible = if dotfiles { 0 } else { 3 };
            let has_hidden = cfg!(any(windows, target_os = "macos")) && hidden;
            assert_eq!(
                db::Counter::load(&c).unwrap().count,
                visible + if has_hidden { 0 } else { 2 }
            );
            #[cfg(any(windows, target_os = "macos"))]
            for flag in [false, true] {
                set_hidden(&root.join("hidden"), flag);
                m.sink.send(root.join("hidden"));
                build::update(&mut c, &r, &cache, &m).unwrap();
                assert_eq!(
                    db::Counter::load(&c).unwrap().count,
                    visible + if flag && hidden { 0 } else { 2 }
                );
            }
            m.sink.send(root.join(".file"));
            build::update(&mut c, &r, &cache, &m).unwrap();
            assert_eq!(
                db::Counter::load(&c).unwrap().count,
                visible + if has_hidden { 0 } else { 2 }
            );
        }
    }
}

#[test]
fn legacy_registry_preserves_coverage_and_drops_quota() {
    let (_temp, s, _m) = fixture();
    let mut legacy = serde_json::json!({"limit":1, "records":[s.record]});
    for key in ["dotfiles", "hidden", "patterns"] {
        legacy["records"][0].as_object_mut().unwrap().remove(key);
    }
    let mut registry: Registry = serde_json::from_value(legacy).unwrap();
    assert!(registry.records[0].rules == s.record.rules);
    assert!(
        prepare(
            s.database.parent().unwrap(),
            &registry,
            s.root.parent().unwrap().to_owned(),
            Exclusions::default()
        )
        .is_err()
    );
    registry.records[0].rules.hidden = true;
    registry.records[0]
        .rules
        .patterns
        .push("node_modules".into());
    let serialized = serde_json::to_value(&registry).unwrap();
    assert!(serialized.get("limit").is_none());
    let restored: Registry = serde_json::from_value(serialized).unwrap();
    assert!(restored.records[0].rules == registry.records[0].rules);
}

#[gpui::test]
fn stale_warning_is_specific_to_current_search(cx: &mut gpui::TestAppContext) {
    let (_tmp, s, m) = fixture();
    let mut other = s.record.clone();
    other.root.0 = s.root.with_file_name("other");
    let loc = |record, status| Location {
        record,
        status,
        sink: Some(m.sink.clone()),
        count: 0,
        bytes: 0,
    };
    cx.set_global(SearchIndexService {
        state: Snapshot {
            locations: vec![
                loc(s.record.clone(), Status::Stale),
                loc(other.clone(), Status::Ready),
            ],
            ..Default::default()
        },
        window: None,
        sender: None,
    });
    cx.update(|cx| {
        let stale = source(cx, &s.root, false.into()).unwrap();
        assert!(stale.stale);
        let fresh = source(cx, &other.root.0, false.into()).unwrap();
        assert!(!fresh.stale);
        assert!(source(cx, &s.root.join("skip"), false.into()).is_none());
    });
}

#[test]
fn sequential_builds_cancel_and_recover_without_replacing_good_indexes() {
    let temp = tempfile::tempdir().unwrap();
    let cache = temp.path().join("cache");
    let [cancelled, a, b, c] =
        ["cancelled", "one", "two", "three"].map(|name| temp.path().join(name));
    for root in [&cancelled, &a, &b, &c] {
        fs::create_dir(root).unwrap();
        fs::write(root.join("a.log"), []).unwrap();
    }
    let (tx, rx) = mpsc::channel();
    let (mut updates, mut states) = futures::channel::mpsc::channel(64);
    let stop = Arc::new(AtomicBool::new(false));
    let submit = |root: &Path, pattern: &str| {
        let rules = Exclusions {
            patterns: vec![pattern.to_string()],
            ..Exclusions::new_location()
        };
        tx.send(Command::Build(root.to_owned(), rules)).unwrap();
    };
    // Preload the channel so even a tiny first scan cannot finish before cancellation.
    submit(&cancelled, "*.tmp");
    submit(&b, "*.tmp");
    tx.send(Command::CancelAll).unwrap();
    submit(&b, "*.log");
    submit(&a, "[");
    submit(&c, "*.tmp");
    let thread = std::thread::spawn({
        let tx = tx.clone();
        let stop = stop.clone();
        let cache = cache.clone();
        move || run(cache, tx, rx, &mut updates, stop).unwrap()
    });
    let mut wait = |predicate: &dyn Fn(&Snapshot) -> bool| {
        for _ in 0..500 {
            while let Ok(s) = states.try_recv() {
                if predicate(&s) {
                    return s;
                }
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("Timed out waiting for queue");
    };
    let queued = wait(&|s| s.queue.len() == 3);
    assert_eq!(queued.build.as_ref().unwrap().root, cancelled);
    assert_eq!(
        queued.queue.iter().map(|r| &r.root.0).collect::<Vec<_>>(),
        [&b, &a, &c]
    );
    let ready = wait(&|s| s.build.is_none() && s.locations.len() == 2);
    assert!(
        ready
            .error
            .as_ref()
            .unwrap()
            .contains(&a.display().to_string())
    );
    assert_eq!(ready.locations[0].record.root.0, b);
    assert_eq!(ready.locations[0].count, 0);
    assert_eq!(ready.locations[1].record.root.0, c);
    assert_eq!(ready.locations[1].count, 1);
    assert_eq!(ready.bytes, storage(&cache));
    for l in &ready.locations {
        assert_eq!(l.bytes, database_size(&l.record.path(&cache)));
        assert!(l.bytes > 0);
    }
    let old = ready.locations[0].record.clone();
    submit(&b, "[");
    let rebuilding = wait(&|s| s.build.as_ref().is_some_and(|p| p.root == b));
    assert_eq!(rebuilding.locations[0].record.id, old.id);
    let failed = wait(&|s| s.build.is_none() && s.error.is_some());
    assert_eq!(failed.locations[0].record.id, old.id);
    assert!(old.path(&cache).exists());
    stop.store(true, Ordering::Relaxed);
    thread.join().unwrap();
}
// Changes made after dropping the old monitor must be discovered by the walk,
// even when no filesystem events are delivered to the new monitor.
#[test]
fn reconcile_offline_changes_preserves_ids_and_scoped_search() {
    let (_tmp, mut s, watch) = fixture();
    drop(watch);
    let cache = s.database.parent().unwrap();
    let conn = db::open(&s.database, false).unwrap();
    let stable = db::directory(&conn, Path::new("a")).unwrap().unwrap();
    let version = || {
        conn.query_row("PRAGMA data_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    let before = version();
    let check = || {
        let monitor = Monitor::start(&s.record, cache).unwrap();
        let control = Control::default();
        reconcile::run(&s.record, cache, &monitor, &control).unwrap();
        let p = control.progress.lock().unwrap().clone();
        assert_eq!(p.skipped, 0);
        assert_eq!(
            p.indexed,
            conn.query_row("SELECT count(*) FROM entries", [], |r| r.get::<_, i64>(0))
                .unwrap()
        );
        p.changes
    };
    assert_eq!(check(), 0);
    assert_eq!(version(), before);
    fs::rename(s.root.join("a/deep"), s.root.join("b/moved")).unwrap();
    fs::rename(s.root.join("needle"), s.root.join("now-renamed")).unwrap();
    fs::remove_file(s.root.join("a/needle")).unwrap();
    fs::create_dir_all(s.root.join("a/needle/new")).unwrap();
    fs::write(s.root.join("a/needle/new/created"), []).unwrap();
    fs::remove_dir_all(s.root.join("b/deep")).unwrap();
    fs::write(s.root.join("b/deep"), []).unwrap();
    fs::write(s.root.join("skip/not-in-index"), []).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        fs::write(
            s.root
                .join(std::ffi::OsString::from_vec(b"new-\xff".to_vec())),
            [],
        )
        .unwrap();
        std::os::unix::fs::symlink(s.root.join("b"), s.root.join("alias")).unwrap();
    }
    assert!(check() > 0);
    assert_eq!(check(), 0);
    assert_eq!(db::directory(&conn, Path::new("a")).unwrap(), Some(stable));
    assert!(db::directory(&conn, Path::new("a/deep")).unwrap().is_none());
    assert!(db::directory(&conn, Path::new("b/deep")).unwrap().is_none());
    assert!(db::directory(&conn, Path::new("skip")).unwrap().is_none());
    assert_eq!(paths(&s, "renamed"), [s.root.join("now-renamed")]);
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        assert!(
            db::find(&conn, 0, std::ffi::OsStr::from_bytes(b"new-\xff"))
                .unwrap()
                .is_some()
        );
        assert!(db::directory(&conn, Path::new("alias")).unwrap().is_none());
    }
    s.root.push("a");
    assert_eq!(paths(&s, "created"), [s.root.join("needle/new/created")]);
    s.root.pop();
    s.root.push("b");
    assert_eq!(paths(&s, "needle"), [s.root.join("moved/Needle.txt")]);
}

#[test]
fn reconcile_uses_saved_filters_and_rejects_a_replacement_volume() {
    let (_tmp, mut s, old) = fixture();
    drop(old);
    let cache = s.database.parent().unwrap();
    s.record.rules.dotfiles = true;
    s.record.rules.hidden = true;
    s.record.rules.patterns = vec!["*.log".into(), "obj/".into()];
    fs::create_dir_all(s.root.join("a/obj")).unwrap();
    fs::write(s.root.join("a/obj/file"), []).unwrap();
    fs::write(s.root.join("a/event.LOG"), []).unwrap();
    #[cfg(any(windows, target_os = "macos"))]
    {
        fs::write(s.root.join("secret"), []).unwrap();
        set_hidden(&s.root.join("secret"), true);
    }
    let m = Monitor::start(&s.record, cache).unwrap();
    let c = db::open(&s.database, false).unwrap();
    let control = Control::default();
    reconcile::run(&s.record, cache, &m, &control).unwrap();
    assert!(db::directory(&c, Path::new("a/obj")).unwrap().is_none());
    assert!(db::directory(&c, Path::new(".secret")).unwrap().is_none());
    assert!(db::find(&c, 0, "secret".as_ref()).unwrap().is_none());
    let a = db::directory(&c, Path::new("a")).unwrap().unwrap();
    assert!(db::find(&c, a, "event.LOG".as_ref()).unwrap().is_none());
    let mut volume = serde_json::to_value(&s.record.volume).unwrap();
    volume["source"] = serde_json::to_value(NativePath(PathBuf::from("replacement"))).unwrap();
    s.record.volume = serde_json::from_value(volume).unwrap();
    fs::remove_file(s.root.join("needle")).unwrap();
    assert!(reconcile::run(&s.record, cache, &m, &control).is_err());
    assert!(db::find(&c, 0, "needle".as_ref()).unwrap().is_some());
}

#[test]
fn paused_check_keeps_live_updates_and_search_working_until_cancel() {
    let (_tmp, s, monitor) = fixture();
    let cache = s.database.parent().unwrap();
    let control = Control::default();
    control.pause.store(true, Ordering::Relaxed);
    std::thread::scope(|scope| {
        let check = scope.spawn(|| reconcile::run(&s.record, cache, &monitor, &control));
        let path = s.root.join("concurrent");
        fs::write(&path, []).unwrap();
        monitor.sink.send(path.clone());
        let mut observed = false;
        for _ in 0..150 {
            if control.progress.lock().unwrap().phase == "Paused"
                && paths(&s, "concurrent") == [path.clone()]
            {
                observed = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        control.cancel.store(true, Ordering::Relaxed);
        assert!(check.join().unwrap().is_err());
        assert!(observed);
        assert_eq!(paths(&s, "concurrent"), [path]);
    });
}

#[test]
fn resumed_check_completes_the_walk() {
    let (_tmp, s, old) = fixture();
    drop(old);
    let cache = s.database.parent().unwrap();
    fs::write(s.root.join("offline"), []).unwrap();
    let monitor = Monitor::start(&s.record, cache).unwrap();
    let control = Control::default();
    control.pause.store(true, Ordering::Relaxed);
    std::thread::scope(|scope| {
        let task = scope.spawn(|| reconcile::run(&s.record, cache, &monitor, &control));
        for _ in 0..150 {
            if control.progress.lock().unwrap().phase == "Paused" {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let paused = control.progress.lock().unwrap().clone();
        control.pause.store(false, Ordering::Relaxed);
        task.join().unwrap().unwrap();
        assert_eq!(paused.phase, "Paused");
        assert_eq!(paused.count, 0);
        assert_eq!(control.progress.lock().unwrap().changes, 1);
        assert_eq!(paths(&s, "offline"), [s.root.join("offline")]);
    });
}

#[test]
fn startup_and_reconnection_reconcile_once_and_clear_skipped_entries() {
    let (temp, mut s, monitor) = fixture();
    drop(monitor);
    let cache = s.database.parent().unwrap().to_owned();
    s.record.skipped = 7;
    Registry {
        records: vec![s.record.clone()],
    }
    .save(&cache)
    .unwrap();
    fs::write(s.root.join("before-start"), []).unwrap();
    let (tx, rx) = mpsc::channel();
    let (mut updates, mut states) = futures::channel::mpsc::channel(64);
    let stop = Arc::new(AtomicBool::new(false));
    let handle = std::thread::spawn({
        let cache = cache.clone();
        let stop = stop.clone();
        let tx = tx.clone();
        move || run(cache, tx, rx, &mut updates, stop).unwrap()
    });
    let mut wait = |status: Status| {
        let start = Instant::now();
        loop {
            while let Ok(snapshot) = states.try_recv() {
                assert!(snapshot.error.is_none(), "{:?}", snapshot.error);
                if let Some(l) = snapshot.locations.first()
                    && l.status == status
                    && snapshot.check.is_none()
                {
                    assert_eq!(l.record.id, s.record.id);
                    assert!(snapshot.build.is_none() && snapshot.checks.is_empty());
                    return l.count;
                }
            }
            assert!(
                start.elapsed() < Duration::from_secs(15),
                "location did not reach expected state"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let before = wait(Status::Ready);
    assert_eq!(paths(&s, "before-start").len(), 1);
    let saved: Registry =
        serde_json::from_slice(&fs::read(cache.join("locations.json")).unwrap()).unwrap();
    assert_eq!(saved.records[0].skipped, 0);
    let unplugged = temp.path().join("unplugged");
    fs::rename(&s.root, &unplugged).unwrap();
    assert_eq!(wait(Status::Offline), before);
    fs::write(unplugged.join("while-offline"), []).unwrap();
    fs::rename(unplugged, &s.root).unwrap();
    assert_eq!(wait(Status::Ready), before + 1);
    assert_eq!(paths(&s, "while-offline").len(), 1);
    stop.store(true, Ordering::Relaxed);
    handle.join().unwrap();
}
