use super::*;
use gpui::{Modifiers, TestAppContext};

fn row(pid: u32, created: u64) -> Row {
    Row {
        id: Identity { pid, created },
        name: "Code.exe".to_owned(),
        user: None,
        files: [PathBuf::from(format!(r"C:\Reports\{pid}.txt"))].into(),
        can_end: true,
    }
}

fn results() -> Results {
    Results {
        rows: vec![row(41, 1), row(42, 2), row(43, 3)],
        partial: false,
    }
}

fn test_window(window: &mut Window, cx: &mut Context<Locksmith>) -> Locksmith {
    let mut view = Locksmith::new(vec![PathBuf::from(r"C:\Reports")], false, cx);
    view.focus.focus(window);
    view.show_results(results(), None);
    view
}

#[gpui::test]
fn keyboard_and_context_menu_share_one_process(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(test_window);
    cx.read_entity(&view, |v, _| assert!(v.end_target().is_none()));
    cx.simulate_keystrokes("down down");
    cx.read_entity(&view, |v, _| {
        assert_eq!(v.end_target(), Some(row(42, 2).id));
        assert_eq!(v.selected_row().unwrap().files, row(42, 2).files);
    });
    let pos = cx.debug_bounds("locksmith-row-43").unwrap().center();
    cx.simulate_mouse_down(pos, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(pos, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("locksmith-menu-end").is_some());
    cx.read_entity(&view, |v, _| {
        assert_eq!(v.end_target(), Some(row(43, 3).id))
    });
    cx.simulate_keystrokes("escape up");
    cx.read_entity(&view, |v, _| {
        assert!(v.menu.is_none());
        assert_eq!(v.end_target(), Some(row(42, 2).id));
    });
    let first = cx.debug_bounds("locksmith-row-41").unwrap().center();
    cx.simulate_click(first, Modifiers::default());
    cx.read_entity(&view, |v, _| {
        assert_eq!(v.end_target(), Some(row(41, 1).id))
    });
    cx.simulate_keystrokes("tab");
    cx.update(|w, app| assert!(!view.read(app).focus.is_focused(w)));
    cx.simulate_keystrokes("shift-tab");
    cx.update(|w, app| assert!(view.read(app).focus.is_focused(w)));
}

#[gpui::test]
fn lists_fit_and_scroll_independently(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(test_window);
    view.update(cx, |v, cx| {
        v.results.rows.extend((44..70).map(|pid| row(pid, 1)));
        v.results.rows[0]
            .files
            .extend((0..30).map(|i| PathBuf::from(format!(r"C:\Reports\Report {i}.txt"))));
        v.select(Some(v.results.rows[0].id));
        cx.notify();
    });
    for (width, height) in [(650., 460.), (480., 310.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        let admin = cx.debug_bounds("locksmith-admin").unwrap();
        assert!(admin.right() <= px(width));
        cx.read_entity(&view, |v, _| {
            let processes = v.scroll.0.borrow();
            let files = v.files_scroll.0.borrow();
            assert!(processes.base_handle.bounds().size.height >= px(3. * ROW_HEIGHT));
            assert!(files.base_handle.bounds().size.height >= px(2. * FILE_HEIGHT));
            assert!(processes.base_handle.max_offset().height > px(0.));
            assert!(files.base_handle.max_offset().height > px(0.));
        });
    }
    view.update(cx, |v, cx| {
        v.files_scroll.scroll_to_item(20, ScrollStrategy::Top);
        cx.notify();
    });
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| {
        assert!(v.files_scroll.0.borrow().base_handle.offset().y < px(0.));
        assert_eq!(v.scroll.0.borrow().base_handle.offset().y, px(0.));
    });
    cx.simulate_keystrokes("end");
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| {
        assert_eq!(v.selected.unwrap().pid, 69);
        assert_eq!(v.files_scroll.0.borrow().base_handle.offset().y, px(0.));
        assert!(v.scroll.0.borrow().base_handle.offset().y < px(0.));
    });
}

#[gpui::test]
fn refresh_and_exit_never_retarget_an_action(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(test_window);
    view.update(cx, |v, _| {
        let id = row(42, 2).id;
        let mut reordered = results();
        reordered.rows.rotate_left(1);
        v.show_results(reordered, Some(id));
        assert_eq!(v.end_target(), Some(id));
        v.menu = Some(Default::default());
        v.remove_processes(|other| other.pid == 41);
        assert_eq!(v.end_target(), Some(id));
        v.remove_processes(|other| other == id);
        assert!(v.menu.is_none());
        assert!(v.selected_row().is_none());
        assert!(v.end_target().is_none());
        let mut reused = results();
        reused.rows[1].id.created += 1;
        v.show_results(reused, Some(id));
        assert!(v.selected.is_none());
        v.show_results(results(), Some(id));
        v.busy = Some(Work::Elevate);
        assert!(v.end_target().is_none());
        v.busy = None;
        v.results.rows[1].can_end = false;
        assert!(v.end_target().is_none());
        assert!(v.selected_row().is_some());
    });
}

#[gpui::test]
fn distinguishes_empty_partial_and_failed_scans(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(test_window);
    view.update(cx, |v, _| {
        v.show_results(Results::default(), None);
        assert_eq!(v.empty_message(), "No matching processes found");
        v.results.partial = true;
        assert!(v.empty_message().contains("couldn’t be checked"));
        v.results.partial = false;
        v.busy = Some(Work::Scan);
        assert_eq!(v.empty_message(), "Checking open files…");
        v.busy = None;
        v.error = Some("Access denied".to_owned());
        assert_eq!(v.empty_message(), "Scan unavailable");
    });
}
