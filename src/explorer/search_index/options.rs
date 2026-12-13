use super::*;
use crate::explorer::{properties::check_box, remote_dialog::DialogTextInput};
use crate::{
    explorer::{dialog_placement::DialogPlacement, format_size},
    loaders::{LinearProgressStyle, linear_indeterminate},
};
use gpui::{
    AnyElement, ClickEvent, Context, TitlebarOptions, Window, WindowBounds, WindowDecorations,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui::{Entity, Focusable};
use thousands::Separable;

struct Draft {
    root: PathBuf,
    rules: Exclusions,
    selected: bool,
}

#[derive(Default)]
pub(super) struct Options {
    drafts: Vec<Draft>,
    input: Option<Entity<DialogTextInput>>,
    editing: Option<String>,
    pattern_error: Option<String>,
    confirm_remove: bool,
    removing: Option<u64>,
    message: Option<String>,
}
pub(in crate::explorer) fn open(path: Option<PathBuf>, parent: &Window, cx: &mut App) {
    let Some(service) = cx.try_global::<SearchIndexService>() else {
        return;
    };
    if let Some(handle) = service.window
        && handle
            .update(cx, |options, window, cx| {
                if let Some(path) = path.clone() {
                    options.select(path, cx)
                }
                window.activate_window();
            })
            .is_ok()
    {
        return;
    }
    let mut options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(700.), px(640.)), cx)),
        window_min_size: Some(size(px(535.), px(365.))),
        titlebar: Some(TitlebarOptions {
            title: Some("Indexing Options".into()),
            ..Default::default()
        }),
        window_decorations: Some(WindowDecorations::Server),
        ..Default::default()
    };
    DialogPlacement::from_window(parent, cx).apply(&mut options);
    match cx.open_window(options, move |_, cx| {
        cx.new(|cx| {
            cx.observe_global::<SearchIndexService>(|_, cx| cx.notify())
                .detach();
            let mut view = Options::default();
            let state = &cx.global::<SearchIndexService>().state;
            if let Some(path) = path
                .or_else(|| state.build.as_ref().map(|p| p.root.clone()))
                .or_else(|| state.locations.first().map(|l| l.record.root.0.clone()))
            {
                view.select(path, cx)
            }
            view
        })
    }) {
        Ok(handle) => cx.global_mut::<SearchIndexService>().window = Some(handle),
        Err(e) => eprintln!("Cannot open Indexing Options: {e}"),
    }
}

impl Options {
    fn sync(&mut self, state: &Snapshot) {
        if let Some(id) = self.removing
            && (!state.locations.iter().any(|l| l.record.id == id) || state.error.is_some())
        {
            self.removing = None;
        }
        let mut add = |root: &PathBuf, rules: &Exclusions| {
            if !self.drafts.iter().any(|d| d.root == *root) {
                self.drafts.push(Draft {
                    root: root.clone(),
                    rules: rules.clone(),
                    selected: false,
                });
            }
        };
        if let Some(p) = &state.build {
            add(&p.root, &p.rules);
        }
        for r in state.queue.iter().chain(
            state
                .locations
                .iter()
                .filter(|l| Some(l.record.id) != self.removing)
                .map(|l| &l.record),
        ) {
            add(&r.root.0, &r.rules);
        }
    }

    fn reset_editor(&mut self) {
        self.confirm_remove = false;
        self.message = None;
        self.pattern_error = None;
        self.input = None;
        self.editing = None;
    }

    pub(super) fn select(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.add(vec![path], cx);
    }

    fn add(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.sync(&cx.global::<SearchIndexService>().state);
        self.reset_editor();
        for d in &mut self.drafts {
            d.selected = false;
        }
        for root in paths {
            if let Some(other) = self.drafts.iter_mut().find(|d| overlaps(&root, &d.root)) {
                if root == other.root {
                    other.selected = true;
                } else {
                    self.message = Some(format!(
                        "{} overlaps {}. Remove one location before adding the other.",
                        root.display(),
                        other.root.display()
                    ));
                }
            } else {
                self.drafts.push(Draft {
                    root,
                    rules: Exclusions::new_location(),
                    selected: true,
                });
            }
        }
        cx.notify();
    }

    fn choose(&mut self, exclude_from: Option<PathBuf>, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some(
                if exclude_from.is_some() {
                    "Exclude folders"
                } else {
                    "Choose drives or folders"
                }
                .into(),
            ),
        });
        cx.spawn(async move |view, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && !paths.is_empty()
            {
                let _ = view.update(cx, |this, cx| {
                    let Some(root) = exclude_from else {
                        return this.add(paths, cx);
                    };
                    let Some(d) = this.drafts.iter_mut().find(|d| d.root == root) else {
                        return;
                    };
                    this.message = None;
                    for path in paths {
                        if !path.starts_with(&root) || path == root {
                            this.message =
                                Some("Choose subfolders of the selected location.".into());
                        } else if !d.rules.excluded.iter().any(|p| p.0 == path) {
                            d.rules.excluded.push(NativePath(path));
                        }
                    }
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn change_selected(&mut self, mut change: impl FnMut(&mut Exclusions)) {
        for d in self.drafts.iter_mut().filter(|d| d.selected) {
            change(&mut d.rules);
        }
    }

    fn save_pattern(&mut self, cx: &mut Context<Self>) {
        let pattern = self
            .input
            .as_ref()
            .unwrap()
            .read(cx)
            .content()
            .trim()
            .to_string();
        let check = Exclusions {
            patterns: vec![pattern.clone()],
            ..Default::default()
        };
        if let Err(e) = check.compile() {
            self.pattern_error = Some(e.to_string());
            return;
        }
        let old = self.editing.take();
        self.change_selected(|r| {
            r.patterns.retain(|p| Some(p) != old.as_ref());
            if !r.patterns.contains(&pattern) {
                r.patterns.push(pattern.clone());
            }
        });
        self.reset_editor();
    }

    fn button(
        cx: &Context<Self>,
        label: &'static str,
        primary: bool,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        div()
            .id(label)
            .debug_selector(move || label.into())
            .flex_none()
            .px_3()
            .py_1()
            .border_1()
            .rounded_sm()
            .border_color(rgb(if primary { 0x0078d4 } else { 0xadadad }))
            .bg(rgb(if primary { 0x0078d4 } else { 0xf4f4f4 }))
            .text_color(rgb(if primary { 0xffffff } else { 0x202020 }))
            .hover(move |s| {
                s.bg(rgb(if primary { 0x0063b1 } else { 0xe5f3ff }))
                    .border_color(rgb(0x0078d4))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                action(this, w, cx);
                cx.notify()
            }))
            .child(label)
            .into_any_element()
    }
}

impl Options {
    fn progress(p: &Progress, queued: usize, cx: &Context<Self>) -> AnyElement {
        let elapsed = p.elapsed.as_secs();
        let paused = p.phase == "Paused";
        let id = p.id;
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .truncate()
                    .text_color(rgb(0x003399))
                    .text_size(px(16.))
                    .child(format!(
                        "{} · {} items · {}",
                        p.phase,
                        p.count.separate_with_commas(),
                        p.root.display()
                    )),
            )
            .when(!paused && p.phase != "Low disk space", |d| {
                d.child(linear_indeterminate(
                    "index-build-progress",
                    LinearProgressStyle::explorer_copy_green(),
                ))
            })
            .child(div().truncate().child(p.current.display().to_string()))
            .child(format!(
                "{} items/s    ·    {}m {:02}s elapsed    ·    {} skipped    ·    {} queued",
                (p.count as u64 / elapsed.max(1)).separate_with_commas(),
                elapsed / 60,
                elapsed % 60,
                p.skipped,
                queued
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .child(Self::button(
                        cx,
                        if paused { "Resume" } else { "Pause" },
                        false,
                        move |_, _, cx| {
                            cx.global::<SearchIndexService>()
                                .send(Command::Pause(id, !paused))
                        },
                    ))
                    .child(Self::button(
                        cx,
                        "Cancel current",
                        false,
                        move |_, _, cx| cx.global::<SearchIndexService>().send(Command::Cancel(id)),
                    ))
                    .when(queued > 0, |d| {
                        d.child(Self::button(cx, "Cancel all", false, |_, _, cx| {
                            cx.global::<SearchIndexService>().send(Command::CancelAll)
                        }))
                    }),
            )
            .into_any_element()
    }

    fn locations(&self, state: &Snapshot, cx: &Context<Self>) -> AnyElement {
        let mut list = div()
            .id("index-locations")
            .flex_none()
            .overflow_y_scroll()
            .border_1()
            .border_color(rgb(0xababab))
            .min_h(px(74.))
            .max_h(px(160.))
            .py_1();
        if self.drafts.is_empty() {
            list =
                list.child(div().p_3().text_color(rgb(0x555555)).child(
                    "Add local drives or folders to speed up searches in their subfolders.",
                ));
        }
        for (i, d) in self.drafts.iter().enumerate() {
            let location = state.locations.iter().find(|l| l.record.root.0 == d.root);
            let queued = state.queue.iter().position(|r| r.root.0 == d.root);
            let (status, size) = if let Some(p) = state.build.as_ref().filter(|p| p.root == d.root)
            {
                (
                    p.phase.to_string(),
                    Some((p.count, p.bytes + location.map_or(0, |l| l.bytes))),
                )
            } else {
                let status = if let Some(n) = queued {
                    format!("Queued ({})", n + 1)
                } else if let Some(l) = location {
                    match l.status {
                        Status::Ready => "Up to date",
                        Status::Restoring => "Restoring watches",
                        Status::Offline => "Offline",
                        Status::Failed => "Rebuild needed",
                        Status::Stale => "May be outdated",
                    }
                    .to_string()
                } else {
                    "Pending".into()
                };
                (status, location.map(|l| (l.count, l.bytes)))
            };
            list = list.child(
                div()
                    .id(("indexed-location", i))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .when(d.selected, |row| row.bg(rgb(0xcce8ff)))
                    .hover(|s| s.bg(rgb(0xe5f3ff)))
                    .child(
                        div()
                            .id(("select-location", i))
                            .debug_selector(move || format!("select-location-{i}"))
                            .child(check_box(Some(d.selected)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.reset_editor();
                                this.drafts[i].selected = !this.drafts[i].selected;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .child(d.root.display().to_string()),
                    )
                    .child(status)
                    .when_some(size, |row, (count, bytes)| {
                        row.child(format!("{} items", count.separate_with_commas()))
                            .child(format_size(Some(bytes)))
                    })
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        this.reset_editor();
                        if e.modifiers().control || e.modifiers().platform {
                            this.drafts[i].selected = !this.drafts[i].selected;
                        } else {
                            for (n, d) in this.drafts.iter_mut().enumerate() {
                                d.selected = i == n;
                            }
                        }
                        cx.notify();
                    })),
            );
        }
        list.into_any_element()
    }

    fn checkbox(
        &mut self,
        label: &'static str,
        field: fn(&mut Exclusions) -> &mut bool,
        cx: &Context<Self>,
    ) -> AnyElement {
        let mut values = self
            .drafts
            .iter_mut()
            .filter(|d| d.selected)
            .map(|d| *field(&mut d.rules));
        let first = values.next().unwrap();
        let checked = values.all(|v| v == first).then_some(first);
        div()
            .id(label)
            .debug_selector(move || label.to_owned())
            .flex()
            .items_center()
            .gap_2()
            .child(check_box(checked))
            .child(label)
            .on_click(cx.listener(move |this, _, _, cx| {
                this.change_selected(|rules| *field(rules) = checked != Some(true));
                cx.notify()
            }))
            .into_any_element()
    }

    fn editor(&mut self, cx: &mut Context<Self>) -> AnyElement {
        let input = self
            .input
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    DialogTextInput::new(
                        String::new(),
                        "node_modules/    or    *.log    or    **/build/*.tmp",
                        false,
                        cx.focus_handle(),
                    )
                })
            })
            .clone();
        let mut editor = div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.checkbox("Exclude hidden files and folders", |r| &mut r.hidden, cx))
            .child(self.checkbox(
                "Exclude dotfiles and dot-directories",
                |r| &mut r.dotfiles,
                cx,
            ));
        let selected = self
            .drafts
            .iter()
            .filter(|d| d.selected)
            .collect::<Vec<_>>();
        if let [d] = selected.as_slice() {
            for (i, path) in d.rules.excluded.iter().enumerate() {
                let path = path.clone();
                editor = editor.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .child(format!("Excluded · {}", path.0.display())),
                        )
                        .child(
                            div()
                                .id(("include-folder", i))
                                .text_color(rgb(0x0067b8))
                                .child("Include")
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.change_selected(|r| r.excluded.retain(|p| *p != path));
                                    cx.notify();
                                })),
                        ),
                );
            }
        }
        let mut patterns = std::collections::BTreeMap::new();
        for d in &selected {
            for p in &d.rules.patterns {
                *patterns.entry(p.clone()).or_insert(0usize) += 1;
            }
        }
        editor = editor.child(div().mt_1().child("Exclude patterns"));
        for (i, (pattern, n)) in patterns.into_iter().enumerate() {
            let edit = pattern.clone();
            let text = input.clone();
            editor = editor.child(
                div()
                    .flex()
                    .gap_3()
                    .child(div().flex_1().truncate().child(pattern.clone()))
                    .when(n < selected.len(), |row| {
                        row.child(format!("{n} of {} locations", selected.len()))
                    })
                    .child(
                        div()
                            .id(("edit-pattern", i))
                            .debug_selector(move || format!("edit-pattern-{i}"))
                            .text_color(rgb(0x0067b8))
                            .child("Edit")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.editing = Some(edit.clone());
                                this.pattern_error = None;
                                text.update(cx, |v, cx| {
                                    v.set_content(edit.clone(), true);
                                    cx.notify();
                                });
                                text.read(cx).focus_handle(cx).focus(window);
                                cx.notify()
                            })),
                    )
                    .child(
                        div()
                            .id(("remove-pattern", i))
                            .debug_selector(move || format!("remove-pattern-{i}"))
                            .text_color(rgb(0x0067b8))
                            .child("Remove")
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.change_selected(|r| r.patterns.retain(|p| p != &pattern));
                                if this.editing.as_ref() == Some(&pattern) {
                                    this.reset_editor();
                                }
                                cx.notify()
                            })),
                    ),
            );
        }
        editor
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(div().flex_1().min_w(px(0.)).child(input))
                    .child(Self::button(
                        cx,
                        if self.editing.is_some() {
                            "Save"
                        } else {
                            "Add"
                        },
                        false,
                        |this, _, cx| this.save_pattern(cx),
                    ))
                    .when(self.editing.is_some(), |row| {
                        row.child(Self::button(cx, "Cancel edit", false, |this, _, _| {
                            this.reset_editor()
                        }))
                    }),
            )
            .when_some(self.pattern_error.clone(), |d, error| {
                d.child(div().text_color(rgb(0xa4262c)).child(error))
            })
            .into_any_element()
    }
}

impl Render for Options {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let service = cx.global::<SearchIndexService>();
        let enabled = service.sender.is_some();
        let state = &service.state;
        self.sync(state);
        let total: i64 = state.locations.iter().map(|l| l.count).sum();
        let bytes = state.bytes;
        let mut body = div()
            .id("index-options-scroll")
            .overflow_y_scroll()
            .flex_1()
            .min_h(px(0.))
            .p_4()
            .flex()
            .flex_col()
            .gap_3();
        if !enabled {
            body = body.child(
                "Indexing is unavailable in this window. Open the primary Explorer instance.",
            );
        } else if let Some(p) = &state.build {
            body = body.child(Self::progress(p, state.queue.len(), cx));
        } else {
            body = body.child(
                div()
                    .text_size(px(18.))
                    .text_color(rgb(0x003399))
                    .child(format!("{} items indexed", total.separate_with_commas())),
            );
        }
        if let Some(error) = self.message.as_ref().or(state.error.as_ref()) {
            body = body.child(
                div()
                    .flex_none()
                    .text_color(rgb(0xa4262c))
                    .child(error.clone()),
            );
        }
        body = body.child(self.locations(state, cx));
        let selected = self
            .drafts
            .iter()
            .filter(|d| d.selected)
            .collect::<Vec<_>>();
        let count = selected.len();
        let busy = |root: &Path| {
            state.build.as_ref().is_some_and(|p| p.root == root)
                || state.queue.iter().any(|r| r.root.0 == root)
        };
        let editable = enabled && count > 0 && !selected.iter().any(|d| busy(&d.root));
        let mut start = None;
        if enabled {
            let mut controls = div()
                .flex_none()
                .flex()
                .flex_wrap()
                .gap_2()
                .child(Self::button(cx, "Add location…", false, |this, _, cx| {
                    this.choose(None, cx)
                }));
            if let [d] = selected.as_slice() {
                let root = d.root.clone();
                if let Some(r) = state.queue.iter().find(|r| r.root.0 == root) {
                    let id = r.id;
                    controls = controls.child(Self::button(
                        cx,
                        "Remove from queue",
                        false,
                        move |_, _, cx| {
                            cx.global::<SearchIndexService>().send(Command::Dequeue(id))
                        },
                    ));
                } else if editable {
                    let path = root.clone();
                    controls = controls.child(Self::button(
                        cx,
                        "Exclude folder…",
                        false,
                        move |this, _, cx| this.choose(Some(path.clone()), cx),
                    ));
                    let location = state.locations.iter().find(|l| l.record.root.0 == root);
                    if let Some(l) = location {
                        let path = root.clone();
                        controls =
                            controls.child(Self::button(cx, "Refresh", false, move |_, _, cx| {
                                super::refresh(cx, &path)
                            }));
                        if l.record.skipped > 0 {
                            body = body.child(format!(
                                "{} entries were skipped during enumeration.",
                                l.record.skipped
                            ));
                        }
                    }
                    let id = location.map(|l| l.record.id);
                    let label = if id.is_none() {
                        "Remove location"
                    } else if self.confirm_remove {
                        "Confirm removal"
                    } else {
                        "Remove index"
                    };
                    controls =
                        controls.child(Self::button(cx, label, false, move |this, _, cx| {
                            if let Some(id) = id {
                                if !this.confirm_remove {
                                    this.confirm_remove = true;
                                    return;
                                }
                                this.removing = Some(id);
                                cx.global::<SearchIndexService>().send(Command::Remove(id));
                            }
                            this.drafts.retain(|d| d.root != root);
                            this.reset_editor();
                        }));
                }
            }
            body = body.child(controls);
            if editable {
                let rebuilding = selected
                    .iter()
                    .any(|d| state.locations.iter().any(|l| l.record.root.0 == d.root));
                let label = if state.build.is_some() {
                    "Queue selected"
                } else if rebuilding && count == 1 {
                    "Rebuild"
                } else {
                    "Start indexing"
                };
                start = Some(Self::button(cx, label, true, |this, _, cx| {
                    if this
                        .input
                        .as_ref()
                        .is_some_and(|v| !v.read(cx).content().trim().is_empty())
                        || this.editing.is_some()
                    {
                        this.pattern_error =
                            Some("Add or save the pattern first, or clear the field.".into());
                        return;
                    }
                    this.reset_editor();
                    for d in this.drafts.iter().filter(|d| d.selected) {
                        cx.global::<SearchIndexService>()
                            .send(Command::Build(d.root.clone(), d.rules.clone()));
                    }
                }));
                body = body.child(div().flex_none().truncate().text_color(rgb(0x003399)).child(
                    if count == 1 { format!("Exclusions for {}",selected[0].root.display()) } else {format!("Apply changes to {count} selected locations")}))
                    .child(self.editor(cx))
                    .child(div().flex_none().text_color(rgb(0x555555)).child("Scanning can cause heavy disk activity. Explorer stores filenames locally. Rebuild existing indexes to apply changes."));
            } else if count > 1 {
                body = body.child("Deselect active and queued locations to edit exclusions.");
            }
        }
        let footer = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .bg(rgb(0xf0f0f0))
            .px_4()
            .py_3()
            .child(format!("{} used", format_size(Some(bytes))))
            .child(div().flex_1())
            .when_some(start, |d, button| d.child(button))
            .child(Self::button(cx, "Close", false, |_, window, _| {
                window.remove_window()
            }));
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x202020))
            .text_size(px(13.))
            .font(crate::settings::current_app_font(cx))
            .child(body)
            .child(footer)
    }
}

#[gpui::test]
fn multi_select_and_pattern_editing(cx: &mut gpui::TestAppContext) {
    use crate::settings::{ExplorerSettings, SettingsState};
    use gpui::{AppContext, Modifiers, MouseButton};
    let temp = tempfile::tempdir().unwrap();
    let a = temp.path().join("first");
    let b = temp.path().join("second");
    let (tx, rx) = mpsc::channel();
    cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
    cx.set_global(SearchIndexService {
        state: Snapshot::default(),
        sender: Some(tx),
        window: None,
    });
    let (view, cx) = cx.add_window_view(|_, _| Options::default());
    cx.update_entity(&view, |v, cx| {
        v.add(vec![a.clone(), b.clone(), a.join("sub")], cx)
    });
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| {
        assert_eq!(v.drafts.len(), 2);
        assert!(v.message.as_ref().unwrap().contains("overlaps"));
    });
    fn click(cx: &mut gpui::VisualTestContext, label: &'static str) {
        let pos = cx
            .debug_bounds(label)
            .unwrap_or_else(|| panic!("Missing {label}"))
            .center();
        cx.simulate_mouse_down(pos, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(pos, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
    }
    let enter = |cx: &mut gpui::VisualTestContext, pattern: &str| {
        cx.update_entity(&view, |v, cx| {
            v.input.as_ref().unwrap().update(cx, |input, cx| {
                input.set_content(pattern.into(), false);
                cx.notify();
            })
        });
        cx.run_until_parked();
    };
    click(cx, "Exclude hidden files and folders");
    click(cx, "select-location-1");
    click(cx, "Exclude dotfiles and dot-directories");
    click(cx, "select-location-1");
    enter(cx, "[");
    click(cx, "Add");
    cx.read_entity(&view, |v, _| assert!(v.pattern_error.is_some()));
    enter(cx, "*.log");
    click(cx, "Add");
    click(cx, "edit-pattern-0");
    enter(cx, "node_modules/");
    click(cx, "Save");
    enter(cx, "*.tmp");
    click(cx, "Add");
    click(cx, "remove-pattern-0");
    assert!(rx.try_recv().is_err());
    click(cx, "Start indexing");
    for (path, dotfiles) in [(a.clone(), false), (b.clone(), true)] {
        let Command::Build(root, rules) = rx.try_recv().unwrap() else {
            panic!()
        };
        assert_eq!(root, path);
        assert!(!rules.hidden);
        assert_eq!(rules.dotfiles, dotfiles);
        assert_eq!(rules.patterns, ["node_modules/"]);
    }

    fs::create_dir(&b).unwrap();
    let queued = prepare(
        &temp.path().join("cache"),
        &Registry::default(),
        b.clone(),
        Exclusions::new_location(),
    )
    .unwrap();
    let id = queued.id;
    cx.update_entity(&view, |v, cx| {
        let state = &mut cx.global_mut::<SearchIndexService>().state;
        state.build = Some(Progress {
            id: 42,
            root: a,
            phase: "Paused",
            ..Default::default()
        });
        state.queue.push_back(queued);
        v.select(b, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("Add location…").is_some());
    click(cx, "Resume");
    click(cx, "Remove from queue");
    click(cx, "Cancel current");
    click(cx, "Cancel all");
    assert!(matches!(rx.try_recv(), Ok(Command::Pause(42, false))));
    assert!(matches!(rx.try_recv(),Ok(Command::Dequeue(job)) if job==id));
    assert!(matches!(rx.try_recv(), Ok(Command::Cancel(42))));
    assert!(matches!(rx.try_recv(), Ok(Command::CancelAll)));
}
