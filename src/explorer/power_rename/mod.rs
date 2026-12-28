mod batch;
mod diff;
mod metadata;
mod rules;
mod table;
mod window;
pub(super) use batch::{Change, undo};
use table::Table;

use super::{
    dialog_placement::DialogPlacement, explorer_fs::ExplorerFs, file_commands::FileOperationUndo,
    portable_devices, remote_dialog::DialogTextInput, remote_fs, view::ExplorerView,
};
use batch::Preview;
use chrono::{Local, NaiveDateTime};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, ScrollHandle, Task, TitlebarOptions, WeakEntity,
    Window, WindowBounds, WindowDecorations, WindowOptions, prelude::*, px, size,
};
use metadata::Source;
use rules::{Case, DateSource, Placement, Rules, Scope, Substitution};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

fn folder_address(path: &Path, cx: &App) -> String {
    let slash = cx
        .global::<crate::settings::SettingsState>()
        .value
        .view
        .address_slash;
    super::address_bar::format_address_path(path.parent().unwrap(), slash)
}

fn eligible(path: &Path) -> bool {
    if portable_devices::is_portable_path(path) {
        return portable_devices::can_rename_object(path);
    }
    if remote_fs::is_remote(path) {
        return remote_fs::parent(path).is_some();
    }
    path.file_name().is_some() && ExplorerFs::new().can_mutate(path)
}

impl ExplorerView {
    pub(super) fn can_power_rename(&self) -> bool {
        !self.is_trash_view()
            && !self.is_sidebar_group_view()
            && !self.has_active_mutating_operation()
            && !self.selection.selected_indices.is_empty()
            && self
                .selection
                .selected_indices
                .iter()
                .all(|i| self.entries.get(*i).is_some_and(|e| eligible(&e.path)))
    }

    pub(super) fn open_power_rename(&mut self, parent: &mut Window, cx: &mut Context<Self>) {
        if !self.commit_active_rename_before_interaction(parent, cx) || !self.can_power_rename() {
            return;
        }
        self.cancel_pending_click_rename();
        self.finish_search_edit();
        self.cancel_address_bar_edit();
        let items = self
            .selection
            .selected_indices
            .iter()
            .map(|i| Source::new(self.entries[*i].clone()))
            .collect();
        let owner = cx.weak_entity();
        let origin = self.path.clone();
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(size(px(1010.), px(690.)), cx)),
            window_min_size: Some(size(px(560.), px(445.))),
            titlebar: Some(TitlebarOptions {
                title: Some("Power Rename".into()),
                ..Default::default()
            }),
            window_decorations: Some(WindowDecorations::Server),
            ..Default::default()
        };
        DialogPlacement::from_window(parent, cx).apply(&mut options);
        if let Err(e) = cx.open_window(options, move |_, cx| {
            cx.new(|cx| PowerRename::new(owner, origin, items, cx))
        }) {
            self.set_error_notice(format!("Could not open Power Rename: {e}"));
        }
        cx.notify();
    }
}

#[derive(Clone, Default)]
struct Form {
    disabled: [bool; 7],
    text: HashMap<&'static str, String>,
    scope: Scope,
    case: Case,
    match_case: bool,
    all: bool,
    date: Placement,
    source: DateSource,
    format: usize,
    number: Placement,
}

const FORMATS: [(&str, &str); 4] = [
    ("YYYY-MM-DD", "%Y-%m-%d"),
    ("YYYYMMDD", "%Y%m%d"),
    ("DD-MM-YYYY", "%d-%m-%Y"),
    ("YYYY-MM-DD HHmmss", "%Y-%m-%d %H%M%S"),
];

const FIELDS: &[(&str, &str, &str)] = &[
    ("pattern", "", "Match pattern"),
    ("replacement", "", "Replacement, e.g. $1"),
    ("find", "", "Text to replace"),
    ("with", "", "Replacement text"),
    ("first", "", "0"),
    ("last", "", "0"),
    ("from", "", "–"),
    ("to", "", "–"),
    ("prefix", "", "Prefix"),
    ("insert", "", "Insert text"),
    ("at", "1", "1"),
    ("suffix", "", "Suffix"),
    ("date_at", "1", "1"),
    ("date_sep", "-", "None"),
    ("num_at", "1", "1"),
    ("num_sep", "-", "None"),
    ("start", "1", "1"),
    ("step", "1", "1"),
    ("pad", "", "0"),
    ("break", "", "Off"),
];

fn numeric_field(id: &str) -> bool {
    matches!(
        id,
        "first"
            | "last"
            | "from"
            | "to"
            | "at"
            | "date_at"
            | "num_at"
            | "start"
            | "step"
            | "pad"
            | "break"
    )
}

const SECTION_FIELDS: [&[&str]; 7] = [
    &["pattern", "replacement"],
    &["find", "with"],
    &[],
    &["first", "last", "from", "to"],
    &["prefix", "insert", "at", "suffix"],
    &["date_at", "date_sep"],
    &["num_at", "num_sep", "start", "step", "pad", "break"],
];

#[derive(Debug)]
struct FieldIssue {
    field: &'static str,
    message: String,
    incomplete: bool,
}

impl FieldIssue {
    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
            incomplete: false,
        }
    }
}

impl Form {
    fn reset(&mut self, section: usize) {
        self.disabled[section] = false;
        for &(id, initial, _) in FIELDS {
            if SECTION_FIELDS[section].contains(&id) {
                self.text.insert(id, initial.into());
            }
        }
        match section {
            2 => self.case = Case::Same,
            5 => {
                self.date = Placement::Off;
                self.source = DateSource::Now;
                self.format = 0;
            }
            6 => self.number = Placement::Off,
            _ => {}
        }
    }

    fn rules(mut self) -> Result<Rules, FieldIssue> {
        // Apply defaults only to the worker's copy, keeping disabled edits intact.
        for (i, disabled) in self.disabled.into_iter().enumerate() {
            if disabled {
                self.reset(i);
            }
        }
        let text = |id: &str| self.text[id].clone();
        let number = |id: &'static str, default: usize| -> Result<usize, FieldIssue> {
            let s = self.text[id].trim();
            if s.is_empty() {
                Ok(default)
            } else if matches!(id, "first" | "last" | "to") && s.bytes().all(|b| b.is_ascii_digit())
            {
                Ok(s.parse().unwrap_or(usize::MAX))
            } else {
                s.parse()
                    .map_err(|_| FieldIssue::new(id, "Enter a whole number."))
            }
        };
        let position = |id| {
            let n = number(id, 1)?;
            if n == 0 {
                Err(FieldIssue::new(id, "Positions start at 1."))
            } else {
                Ok(n)
            }
        };
        let range = match (
            self.text["from"].trim().is_empty(),
            self.text["to"].trim().is_empty(),
        ) {
            (true, true) => None,
            (false, false) => {
                let from = position("from")?;
                let to = position("to")?;
                if to < from {
                    return Err(FieldIssue::new("to", "End must be at least From."));
                }
                Some((from, to))
            }
            (missing_start, _) => {
                return Err(FieldIssue {
                    field: if missing_start { "from" } else { "to" },
                    message: "Complete the range.".into(),
                    incomplete: true,
                });
            }
        };
        let mut r = Rules {
            scope: self.scope,
            case: self.case,
            regex: Substitution::compile(
                &self.text["pattern"],
                text("replacement"),
                false,
                self.match_case,
                self.all,
            )
            .map_err(|e| FieldIssue::new("pattern", e))?,
            literal: Substitution::compile(
                &self.text["find"],
                text("with"),
                true,
                self.match_case,
                self.all,
            )
            .map_err(|e| FieldIssue::new("find", e))?,
            first: number("first", 0)?,
            last: number("last", 0)?,
            range,
            prefix: text("prefix"),
            insert: text("insert"),
            suffix: text("suffix"),
            position: if self.text["insert"].is_empty() {
                1
            } else {
                position("at")?
            },
            date: self.date,
            source: self.source,
            date_format: FORMATS[self.format].1,
            date_separator: text("date_sep"),
            date_position: if self.date == Placement::Insert {
                position("date_at")?
            } else {
                1
            },
            number: self.number,
            number_separator: text("num_sep"),
            number_position: if self.number == Placement::Insert {
                position("num_at")?
            } else {
                1
            },
            ..Default::default()
        };
        if self.number != Placement::Off {
            r.start = self.text["start"]
                .trim()
                .parse()
                .map_err(|_| FieldIssue::new("start", "Enter a starting number."))?;
            r.increment = self.text["step"]
                .trim()
                .parse()
                .map_err(|_| FieldIssue::new("step", "Enter an increment."))?;
            r.pad = number("pad", 0)?;
            if r.pad > 255 {
                return Err(FieldIssue::new("pad", "Use at most 255 digits."));
            }
            r.break_at = number("break", 0)?;
        }
        Ok(r)
    }
}

struct PowerRename {
    owner: WeakEntity<ExplorerView>,
    origin: PathBuf,
    items: Arc<Vec<Source>>,
    multiple_folders: bool,
    checked: Vec<bool>,
    overrides: HashMap<usize, String>,
    table: Table,
    issue: Option<FieldIssue>,
    failure: Option<String>,
    partial_failure: bool,
    last_summary: String,
    last_change_count: usize,
    slow: bool,
    reveal_field: bool,
    now: NaiveDateTime,
    form: Form,
    inputs: HashMap<&'static str, Entity<DialogTextInput>>,
    focus: FocusHandle,
    controls: HashMap<&'static str, FocusHandle>,
    keyboard_focus: bool,
    editor_focus: FocusHandle,
    tab_stops: window::TabStops,
    body: ScrollHandle,
    sections: [bool; 7],
    // Only a current preview may supply changes to submit(). While recalculating
    // or correcting a rule, retain the previous display rows without its plan.
    preview: Option<Preview>,
    previous_rows: Vec<batch::Row>,
    transition: Option<(Instant, Vec<batch::Row>)>,
    error: Option<String>,
    busy: bool,
    job: Option<Task<()>>,
    initialized: bool,
}

impl PowerRename {
    fn new(
        owner: WeakEntity<ExplorerView>,
        origin: PathBuf,
        items: Vec<Source>,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut inputs = HashMap::new();
        let mut form = Form {
            all: true,
            ..Default::default()
        };
        for &(id, value, placeholder) in FIELDS {
            let input = cx.new(|cx| {
                DialogTextInput::new(
                    value.into(),
                    placeholder,
                    false,
                    cx.focus_handle().tab_stop(true),
                )
                .pass_vertical_keys(numeric_field(id))
                .without_border()
            });
            form.text.insert(id, value.into());
            cx.observe(&input, move |this: &mut Self, input, cx| {
                let value = input.read(cx).content();
                if value != this.form.text[id] && !this.busy {
                    this.form.text.insert(id, value.to_owned());
                    this.update_preview(cx);
                }
            })
            .detach();
            inputs.insert(id, input);
        }
        let multiple_folders = items
            .windows(2)
            .any(|pair| pair[0].entry.path.parent() != pair[1].entry.path.parent());
        let mut view = Self {
            owner,
            origin,
            table: Table::new(items.len(), cx),
            overrides: HashMap::new(),
            checked: vec![true; items.len()],
            issue: None,
            failure: None,
            partial_failure: false,
            last_summary: String::new(),
            last_change_count: 0,
            slow: false,
            reveal_field: false,
            items: Arc::new(items),
            multiple_folders,
            now: Local::now().naive_local(),
            form,
            inputs,
            focus: cx.focus_handle(),
            controls: HashMap::new(),
            keyboard_focus: false,
            editor_focus: cx.focus_handle(),
            tab_stops: window::TabStops::default(),
            body: ScrollHandle::new(),
            // Keep all seven rule headings in view at the default size.
            sections: [false, true, false, false, false, false, false],
            preview: None,
            previous_rows: Vec::new(),
            transition: None,
            error: None,
            busy: false,
            job: None,
            initialized: false,
        };
        view.update_preview(cx);
        view
    }

    fn update_preview(&mut self, cx: &mut Context<Self>) {
        if let Some(previous) = self.preview.take() {
            self.previous_rows = previous.rows;
        }
        self.issue = None;
        self.error = None;
        self.slow = false;
        let overrides = self.overrides.clone();
        let items = self.items.clone();
        let checked = self.checked.clone();
        let now = self.now;
        let form = self.form.clone();
        // Dropping the previous task cancels its timer. A worker already
        // reading remote metadata should also stop after its current request.
        self.job = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            let slow_target = this.clone();
            let _slow = cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(180))
                    .await;
                let _ = slow_target.update(cx, |this, cx| {
                    this.slow = true;
                    cx.notify();
                });
            });
            let active = Arc::new(());
            let worker = Arc::downgrade(&active);
            let result = cx
                .background_executor()
                .spawn(async move {
                    form.rules().map(|rules| {
                        Preview::generate(&items, &checked, &rules, now, &overrides, || {
                            worker.strong_count() == 0
                        })
                    })
                })
                .await;
            drop(active);
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(Some(preview)) => {
                        let previous = std::mem::take(&mut this.previous_rows);
                        let changed = previous
                            .iter()
                            .zip(&preview.rows)
                            .any(|(old, new)| old.name != new.name);
                        this.transition =
                            changed.then(|| (cx.background_executor().now(), previous));
                        this.last_change_count = preview.changes.len();
                        this.last_summary =
                            preview.summary(this.checked.iter().filter(|c| **c).count());
                        this.preview = Some(preview);
                        this.table.diffs.clear();
                        this.refilter();
                    }
                    Ok(None) => return,
                    Err(e) => {
                        this.error = Some(e.message.clone());
                        this.issue = Some(e);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn displayed_rows(&self) -> &[batch::Row] {
        self.preview
            .as_ref()
            .map_or(&self.previous_rows, |p| &p.rows)
    }

    fn ready(&self) -> bool {
        !self.busy
            && !self.partial_failure
            && self.table.editing.is_none()
            && self
                .preview
                .as_ref()
                .is_some_and(|p| !p.has_empty_names && p.errors == 0 && !p.changes.is_empty())
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.ready() {
            return;
        }
        let Some(owner) = self.owner.upgrade() else {
            self.error = Some("The original Explorer tab is closed.".into());
            cx.notify();
            return;
        };
        if owner.read(cx).has_active_mutating_operation() {
            self.error = Some("Wait for the current file operation to finish.".into());
            cx.notify();
            return;
        }
        owner.update(cx, |view, cx| {
            view.rename_pending = true;
            cx.notify();
        });
        self.busy = true;
        self.focus.focus(window);
        let preview = self.preview.take().unwrap();
        self.previous_rows = preview.rows;
        self.transition = None;
        self.failure = None;
        let changes = preview.changes;
        let origin = self.origin.clone();
        cx.spawn_in(window, async move |this, cx| {
            let (changes, result) = cx
                .background_executor()
                .spawn(async move {
                    let result = batch::apply(&changes);
                    (changes, result)
                })
                .await;
            let failure = result.failure;
            let partial = !result.undo.is_empty();
            let _ = cx.update(|_, cx| {
                owner.update(cx, |view, cx| {
                    view.rename_pending = false;
                    if partial {
                        let selected = result.undo.iter().map(|c| c.path.clone()).collect();
                        view.remove_cut_paths(
                            &changes.iter().map(|c| c.path.clone()).collect::<Vec<_>>(),
                        );
                        view.push_file_operation_undo(Some(FileOperationUndo::Rename(result.undo)));
                        if view.path == origin {
                            view.reload_with_entry_metadata_resolution_selecting(selected, cx);
                        }
                    } else if view.path == origin {
                        view.reload_with_entry_metadata_resolution(cx);
                    }
                    if let Some(e) = &failure {
                        view.set_error_notice(e.clone())
                    }
                    view.emit_filesystem_changed(cx);
                    cx.notify();
                })
            });
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                if let Some(message) = failure {
                    // Never repeat a partially rolled back operation using stale paths.
                    this.partial_failure = partial;
                    this.failure = Some(message);
                    if !partial {
                        this.update_preview(cx);
                    }
                    cx.notify();
                } else {
                    window.remove_window();
                }
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
pub(super) fn test_provider_rename(paths: &[PathBuf; 2], names: [&str; 2]) {
    let items: Vec<_> = paths
        .iter()
        .zip(names)
        .map(|(p, name)| {
            Source::new(super::entry::FileEntry::from_provider(
                p.clone(),
                name.into(),
                false,
                None,
                None,
            ))
        })
        .collect();
    let mut rules = Rules {
        scope: Scope::Both,
        first: 100,
        prefix: names[1].into(),
        ..Default::default()
    };
    let now = Local::now().naive_local();
    let preview = Preview::build(&items, &[true, false], &rules, now);
    assert_eq!(preview.errors, 1);
    rules.prefix = "renamed ".into();
    rules.first = 0;
    let preview = Preview::build(&items, &[true, true], &rules, now);
    assert_eq!(preview.errors, 0, "{:?}", preview.rows[0].error);
    let outcome = batch::apply(&preview.changes);
    assert_eq!(outcome.failure, None);
    assert_eq!(outcome.undo.len(), 2);
    assert_eq!(undo(&outcome.undo).unwrap(), *paths);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::{RenameCommit, RenameSelected, test_support::test_view_entity};
    use gpui::{Modifiers, MouseButton, VisualTestContext};

    fn settle(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_millis(150));
        cx.run_until_parked();
    }

    fn click(cx: &mut VisualTestContext, id: &'static str) {
        let pos = cx
            .debug_bounds(id)
            .unwrap_or_else(|| panic!("Missing {id}"))
            .center();
        cx.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
        settle(cx);
    }

    fn open_dialog(
        owner: &Entity<ExplorerView>,
        host: &mut VisualTestContext,
    ) -> VisualTestContext {
        host.update(|_, cx| cx.bind_keys(crate::app::platform_key_bindings()));
        host.update_entity(owner, |view, cx| {
            view.replace_selection_with_indices([0, 1].into());
            cx.notify();
        });
        host.run_until_parked();
        host.dispatch_action(RenameSelected);
        host.run_until_parked();
        let dialog = host
            .windows()
            .into_iter()
            .find(|h| h.downcast::<PowerRename>().is_some())
            .unwrap();
        let mut cx = VisualTestContext::from_window(dialog, host);
        settle(&mut cx);
        cx
    }

    fn press(cx: &mut VisualTestContext, key: &str) {
        cx.simulate_keystrokes(key);
        cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse(key).unwrap(),
        });
    }

    #[gpui::test]
    #[cfg(target_os = "windows")]
    fn folder_labels_match_the_explorer_separator_setting(cx: &mut gpui::TestAppContext) {
        use crate::settings::{AddressSlash, ExplorerSettings, SettingsState};
        let path = Path::new(r"C:/Users/test/Downloads\archives\a");
        for (setting, expected) in [
            (AddressSlash::Forward, "C:/Users/test/Downloads/archives"),
            (AddressSlash::Back, r"C:\Users\test\Downloads\archives"),
        ] {
            let mut settings = ExplorerSettings::default();
            settings.view.address_slash = setting;
            cx.set_global(SettingsState::for_test(settings));
            cx.update(|cx| assert_eq!(folder_address(path, cx), expected));
        }
    }

    #[gpui::test]
    fn tab_and_pointer_switch_focus_cues_and_keys_toggle_once(cx: &mut gpui::TestAppContext) {
        let (_temp, owner, host) = test_view_entity(cx, &["a", "b"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.read_entity(&dialog, |v, _| assert!(!v.keyboard_focus));
        cx.simulate_keystrokes("shift-tab");
        cx.update(|w, cx| {
            let v = dialog.read(cx);
            assert!(v.keyboard_focus && v.controls["Replace"].is_focused(w));
        });
        press(&mut cx, "enter");
        assert!(cx.debug_bounds("power-rename-find").is_none());
        press(&mut cx, "space");
        assert!(cx.debug_bounds("power-rename-find").is_some());
        click(&mut cx, "Regex");
        cx.read_entity(&dialog, |v, _| assert!(!v.keyboard_focus));
        cx.simulate_keystrokes("tab");
        cx.read_entity(&dialog, |v, _| assert!(v.keyboard_focus));
        click(&mut cx, "power-rename-pattern");
        cx.simulate_input("a");
        cx.read_entity(&dialog, |v, _| assert!(!v.keyboard_focus));
    }

    #[gpui::test]
    fn pending_and_invalid_rules_preserve_names_but_cannot_submit(cx: &mut gpui::TestAppContext) {
        let (temp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_input("a");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("first");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert!(v.ready());
            assert_eq!(v.displayed_rows()[0].name, "first.txt");
            let previous = &v.transition.as_ref().unwrap().1;
            assert_eq!(previous[0].name, "a.txt");
            assert_eq!(previous[1].name, v.displayed_rows()[1].name);
        });
        cx.simulate_input("2");
        cx.executor().advance_clock(Duration::from_millis(60));
        cx.simulate_input("3");
        cx.executor().advance_clock(Duration::from_millis(60));
        cx.dispatch_action(RenameCommit);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.displayed_rows()[0].name, "first.txt");
            assert!(!v.ready() && !v.busy);
        });
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.displayed_rows()[0].name, "first23.txt")
        });
        click(&mut cx, "Regex");
        click(&mut cx, "power-rename-pattern");
        cx.simulate_input("(");
        settle(&mut cx);
        cx.dispatch_action(RenameCommit);
        cx.read_entity(&dialog, |v, _| {
            assert!(v.error.is_some() && !v.ready() && !v.busy);
            assert_eq!(v.displayed_rows()[0].name, "first23.txt");
        });
        assert!(cx.debug_bounds("power-apply").is_none());
        cx.simulate_input("x)");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert!(v.error.is_none() && v.ready());
            assert!(v.transition.is_none());
        });
        assert!(temp.path().join("a.txt").is_file());
    }

    #[gpui::test]
    fn removal_can_leave_empty_rows_until_another_rule_supplies_text(
        cx: &mut gpui::TestAppContext,
    ) {
        let (temp, owner, host) = test_view_entity(cx, &["a", "better.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        click(&mut cx, "Remove");
        click(&mut cx, "power-rename-first");
        cx.simulate_input("2");
        settle(&mut cx);
        cx.dispatch_action(RenameCommit);
        cx.read_entity(&dialog, |v, _| {
            let preview = v.preview.as_ref().unwrap();
            assert_eq!(preview.rows[0].name, "");
            assert_eq!(preview.rows[1].name, "tter.txt");
            assert_eq!(preview.errors, 0);
            assert_eq!(preview.changes.len(), 1);
            assert!(!v.ready() && !v.busy);
        });
        assert!(temp.path().join("better.txt").is_file());
        click(&mut cx, "power-row-0");
        cx.read_entity(&dialog, |v, _| assert!(v.ready()));
        click(&mut cx, "power-row-0");
        click(&mut cx, "power-rename-first");
        cx.simulate_input("9");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.displayed_rows()[1].name, ".txt")
        });
        click(&mut cx, "both");
        cx.read_entity(&dialog, |v, _| {
            assert!(
                v.displayed_rows()
                    .iter()
                    .all(|r| r.name.is_empty() && r.error.is_none())
            );
            assert!(!v.ready());
        });
        click(&mut cx, "Remove");
        click(&mut cx, "Add");
        click(&mut cx, "power-rename-prefix");
        cx.simulate_input("New");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            let preview = v.preview.as_ref().unwrap();
            assert_eq!(preview.rows[0].name, "New");
            assert_eq!(preview.rows[1].name, "New");
            assert_eq!(preview.errors, 2); // Genuine duplicate names are still blocked.
        });
        click(&mut cx, "name");
        cx.read_entity(&dialog, |v, _| {
            assert!(v.ready());
            assert_eq!(v.displayed_rows()[0].name, "New");
            assert_eq!(v.displayed_rows()[1].name, "New.txt");
        });
    }

    #[gpui::test]
    fn tab_reveals_fields_inside_tall_sections(cx: &mut gpui::TestAppContext) {
        let (_temp, owner, host) = test_view_entity(cx, &["a", "b"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_resize(size(px(560.), px(445.)));
        cx.update_entity(&dialog, |v, cx| {
            v.sections[4] = true;
            cx.notify();
        });
        cx.run_until_parked();
        for _ in 0..12 {
            cx.simulate_keystrokes("tab");
            if cx.update(|w, cx| {
                dialog.read(cx).inputs["suffix"]
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(w)
            }) {
                break;
            }
        }
        let field = cx.debug_bounds("power-rename-suffix").unwrap();
        let body = cx.debug_bounds("power-rename-rules").unwrap();
        assert!(
            field.top() >= body.top() && field.bottom() <= body.bottom(),
            "{field:?} {body:?}"
        );
        cx.simulate_input("end");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.form.text["suffix"], "end"));
    }

    #[gpui::test]
    fn paused_rules_keep_values_and_reset_restores_defaults(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["a.txt", "aa.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_input("a");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("x");
        settle(&mut cx);
        click(&mut cx, "enable-replace");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.after(0), "a.txt");
            assert_eq!(v.form.text["with"], "x");
        });
        click(&mut cx, "enable-replace");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.after(0), "x.txt"));
        click(&mut cx, "reset-replace");
        cx.read_entity(&dialog, |v, cx| {
            assert_eq!(v.inputs["find"].read(cx).content(), "");
            assert!(!v.ready());
        });
        click(&mut cx, "Remove");
        click(&mut cx, "power-rename-first");
        press(&mut cx, "up");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert_eq!(v.form.text["first"], "1"));
        click(&mut cx, "power-rename-from");
        cx.simulate_input("1");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert!(
                v.issue
                    .as_ref()
                    .is_some_and(|e| e.field == "to" && e.incomplete)
            );
            assert!(!v.ready());
        });
        click(&mut cx, "enable-remove");
        cx.read_entity(&dialog, |v, _| assert!(v.issue.is_none()));
        click(&mut cx, "reset-all");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.form.text["first"], ""));
    }

    #[gpui::test]
    fn preview_filter_sort_and_row_navigation_keep_numbering_order(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["apple.txt", "ball.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.update_entity(&dialog, |v, cx| {
            v.form.number = Placement::Suffix;
            v.update_preview(cx);
        });
        settle(&mut cx);
        click(&mut cx, "Before");
        click(&mut cx, "Before");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.table.visible, [1, 0]);
            assert_eq!(v.after(1), "ball-2.txt");
        });
        press(&mut cx, "ctrl-f");
        cx.simulate_input("LL-2");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.table.visible, [1]);
            assert_eq!(v.preview.as_ref().unwrap().changes.len(), 2);
        });
        press(&mut cx, "enter");
        settle(&mut cx);
        press(&mut cx, "space");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.checked, [true, false]);
            assert!(v.table.visible.is_empty());
            assert!(!v.busy);
        });
        click(&mut cx, "clear-search");
        click(&mut cx, "preview-filter");
        click(&mut cx, "preview-command-1");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.visible, [0]));
        click(&mut cx, "preview-filter");
        click(&mut cx, "preview-command-0");
        press(&mut cx, "home");
        press(&mut cx, "down");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.cursor, 0));
    }

    #[gpui::test]
    fn manual_edits_are_validated_and_numbering_suggestions_are_preview_only(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        std::fs::write(tmp.path().join("b (2).txt"), "untouched").unwrap();
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        let pos = cx.debug_bounds("power-row-0").unwrap().center();
        cx.simulate_mouse_down(pos, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(pos, MouseButton::Right, Modifiers::default());
        settle(&mut cx);
        click(&mut cx, "preview-command-1");
        cx.simulate_input("b.txt");
        press(&mut cx, "enter");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.after(0), "b.txt");
            assert!(!v.ready());
            assert_eq!(v.preview.as_ref().unwrap().errors, 1);
        });
        click(&mut cx, "resolve");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.after(0), "b (3).txt");
            assert!(v.ready());
        });
        assert!(tmp.path().join("a.txt").exists());
        assert!(!tmp.path().join("b (3).txt").exists());
        click(&mut cx, "reset-all");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.after(0), "a.txt"));
    }

    #[gpui::test]
    fn failed_submission_refreshes_the_batch_and_allows_retry(cx: &mut gpui::TestAppContext) {
        let (tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_input("a");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("new");
        settle(&mut cx);
        let target = tmp.path().join("new.txt");
        std::fs::write(&target, "other").unwrap();
        click(&mut cx, "power-apply");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert!(v.failure.is_some());
            assert_eq!(v.after(0), "new.txt");
            assert!(!v.ready());
        });
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "other");
        std::fs::remove_file(target).unwrap();
        press(&mut cx, "f5");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert!(v.ready()));
    }

    #[gpui::test]
    fn preview_remains_usable_at_minimum_size_and_matches_wildcards(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["photo.jpg", "trip.png"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_resize(size(px(560.), px(445.)));
        settle(&mut cx);
        let row = cx.debug_bounds("power-row-0").unwrap();
        let footer = cx.debug_bounds("power-cancel").unwrap();
        assert!(row.bottom() < footer.top(), "{row:?} {footer:?}");
        click(&mut cx, "compact");
        assert!(cx.debug_bounds("power-row-0").unwrap().size.height < row.size.height);
        press(&mut cx, "ctrl-f");
        cx.simulate_input("*.PNG");
        settle(&mut cx);
        click(&mut cx, "power-toggle-all");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.table.visible, [1]);
            assert_eq!(v.checked, [true, false]);
        });
        click(&mut cx, "clear-search");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.visible, [0, 1]));
    }

    #[gpui::test]
    fn giant_removal_counts_and_conflict_resolution_keep_the_extension(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_tmp, owner, host) = test_view_entity(cx, &["photo.jpg", "trip.jpg"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        click(&mut cx, "Remove");
        click(&mut cx, "power-rename-first");
        cx.simulate_input("99999999999999999999999999999999");
        settle(&mut cx);
        click(&mut cx, "power-message");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.after(0), ".jpg");
            assert_eq!(v.table.visible, [0, 1]);
            assert_eq!(v.preview.as_ref().unwrap().errors, 2);
        });
        click(&mut cx, "resolve");
        cx.read_entity(&dialog, |v, _| {
            assert!(v.ready());
            assert_eq!(v.after(1), "(2).jpg");
            assert_eq!(v.table.visible, [0, 1]);
        });
    }

    #[gpui::test]
    fn multi_selection_f2_opens_preview_and_undo_restores_the_batch(cx: &mut gpui::TestAppContext) {
        let (temp, owner, host) = test_view_entity(cx, &["old-a.txt", "old-b.txt"]);
        let mut cx = open_dialog(&owner, host);
        assert!(cx.debug_bounds("power-apply").is_none());
        cx.simulate_input("old-");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("new-");
        settle(&mut cx);
        assert!(temp.path().join("old-a.txt").is_file());
        click(&mut cx, "power-apply");
        host.run_until_parked();
        assert!(temp.path().join("new-a.txt").is_file());
        assert!(temp.path().join("new-b.txt").is_file());
        host.update_entity(&owner, |view, cx| {
            assert_eq!(view.file_operation_undo_stack.len(), 1);
            view.undo_file_operation(cx);
        });
        host.run_until_parked();
        assert!(temp.path().join("old-a.txt").is_file());
        assert!(temp.path().join("old-b.txt").is_file());
    }

    #[gpui::test]
    fn toolbar_preview_blocks_conflicts_and_cancel_preserves_files(cx: &mut gpui::TestAppContext) {
        let (temp, owner, host) = test_view_entity(cx, &["cat.txt", "dog.txt"]);
        host.update_entity(&owner, |view, cx| {
            view.replace_selection_with_indices([0, 1].into());
            cx.notify();
        });
        host.run_until_parked();
        click(host, "utility-more");
        click(host, "utility-power-rename");
        host.read_entity(&owner, |view, _| assert!(view.open_utility_menu.is_none()));
        let dialog = host
            .windows()
            .into_iter()
            .find(|h| h.downcast::<PowerRename>().is_some())
            .unwrap();
        let mut cx = VisualTestContext::from_window(dialog, host);
        settle(&mut cx);
        click(&mut cx, "Regex");
        click(&mut cx, "power-rename-pattern");
        cx.simulate_input("^.+$");
        cx.simulate_keystrokes("tab");
        cx.simulate_input("pet");
        settle(&mut cx);
        assert!(cx.debug_bounds("power-apply").is_none());
        click(&mut cx, "power-row-1");
        assert!(cx.debug_bounds("power-apply").is_some());
        click(&mut cx, "power-cancel");
        assert!(temp.path().join("cat.txt").is_file());
        assert!(temp.path().join("dog.txt").is_file());
        assert!(!temp.path().join("pet.txt").exists());
    }
}
