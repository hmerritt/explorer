mod batch;
mod metadata;
mod rules;
mod window;
pub(super) use batch::{Change, undo};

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
    time::Duration,
};

pub(super) fn eligible(path: &Path) -> bool {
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

impl Form {
    fn rules(&self) -> Result<Rules, String> {
        let text = |id: &str| self.text[id].clone();
        let number = |id: &str, label: &str, default: usize| -> Result<usize, String> {
            let s = self.text[id].trim();
            if s.is_empty() {
                Ok(default)
            } else {
                s.parse()
                    .map_err(|_| format!("{label} must be a whole number."))
            }
        };
        let position = |id: &str| -> Result<usize, String> {
            let n = number(id, "Position", 1)?;
            if n == 0 {
                Err("Positions start at 1.".into())
            } else {
                Ok(n)
            }
        };
        let range = if self.text["from"].is_empty() && self.text["to"].is_empty() {
            None
        } else {
            let from = number("from", "From", 0)?;
            let to = number("to", "To", 0)?;
            if from == 0 || to < from {
                return Err("Enter a range with 1 ≤ From ≤ To.".into());
            }
            Some((from, to))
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
            )?,
            literal: Substitution::compile(
                &self.text["find"],
                text("with"),
                true,
                self.match_case,
                self.all,
            )?,
            first: number("first", "First", 0)?,
            last: number("last", "Last", 0)?,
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
                .map_err(|_| "Enter a starting number.")?;
            r.increment = self.text["step"]
                .trim()
                .parse()
                .map_err(|_| "Enter an increment.")?;
            r.pad = number("pad", "Pad", 0)?;
            if r.pad > 255 {
                return Err("Pad cannot exceed 255 digits.".into());
            }
            r.break_at = number("break", "Break", 0)?;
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
    now: NaiveDateTime,
    form: Form,
    inputs: HashMap<&'static str, Entity<DialogTextInput>>,
    focus: FocusHandle,
    controls: HashMap<&'static str, FocusHandle>,
    body: ScrollHandle,
    sections: [bool; 7],
    preview: Option<Preview>,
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
            checked: vec![true; items.len()],
            items: Arc::new(items),
            multiple_folders,
            now: Local::now().naive_local(),
            form,
            inputs,
            focus: cx.focus_handle(),
            controls: HashMap::new(),
            body: ScrollHandle::new(),
            // Keep all seven rule headings in view at the default size.
            sections: [false, true, false, false, false, false, false],
            preview: None,
            error: None,
            busy: false,
            job: None,
            initialized: false,
        };
        view.update_preview(cx);
        view
    }

    fn update_preview(&mut self, cx: &mut Context<Self>) {
        self.preview = None;
        self.error = None;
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
            let active = Arc::new(());
            let worker = Arc::downgrade(&active);
            let result = cx
                .background_executor()
                .spawn(async move {
                    form.rules().map(|rules| {
                        Preview::generate(&items, &checked, &rules, now, || {
                            worker.strong_count() == 0
                        })
                    })
                })
                .await;
            drop(active);
            let _ = this.update(cx, |this, cx| {
                match result {
                    Ok(p) => this.preview = p,
                    Err(e) => this.error = Some(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn ready(&self) -> bool {
        !self.busy
            && self
                .preview
                .as_ref()
                .is_some_and(|p| p.errors == 0 && !p.changes.is_empty())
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
        let changes = self.preview.take().unwrap().changes;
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
                    this.error = Some(message);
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
    use crate::explorer::{RenameSelected, test_support::test_view_entity};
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

    #[gpui::test]
    fn multi_selection_f2_opens_preview_and_undo_restores_the_batch(cx: &mut gpui::TestAppContext) {
        let (temp, owner, host) = test_view_entity(cx, &["old-a.txt", "old-b.txt"]);
        host.update_entity(&owner, |view, cx| {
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
