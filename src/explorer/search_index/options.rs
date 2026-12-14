use super::*;
use crate::explorer::{
    RenameCancel, RenameCommit,
    properties::check_box,
    remote_dialog::DialogTextInput,
    tooltip::{explorer_tooltip, middle_ellipsized_text},
};
use crate::{
    explorer::{dialog_placement::DialogPlacement, format_size},
    loaders::{LinearProgressStyle, linear_indeterminate},
};
use gpui::{
    AnyElement, ClickEvent, Context, TitlebarOptions, Window, WindowBounds, WindowDecorations,
    WindowOptions, div, prelude::*, px, rgb, size,
};
use gpui::{
    Entity, FocusHandle, Focusable, FontWeight, KeyDownEvent, PromptButton, PromptLevel,
    ScrollHandle,
};
use thousands::Separable;

struct Draft {
    root: PathBuf,
    rules: Exclusions,
    selected: bool,
    // Cover the gap between dispatch and the worker's first snapshot.
    submitted: bool,
}

impl Draft {
    fn submitted_rules<'a>(&self, state: &'a Snapshot) -> Option<&'a Exclusions> {
        state
            .build
            .as_ref()
            .filter(|p| p.root == self.root)
            .map(|p| &p.rules)
            .or_else(|| {
                state
                    .queue
                    .iter()
                    .find(|r| r.root.0 == self.root)
                    .map(|r| &r.rules)
            })
    }

    fn location<'a>(&self, state: &'a Snapshot) -> Option<&'a Location> {
        state
            .locations
            .iter()
            .find(|l| l.record.root.0 == self.root)
    }

    fn busy(&self, state: &Snapshot) -> bool {
        self.submitted || self.submitted_rules(state).is_some()
    }

    fn changed(&self, state: &Snapshot) -> bool {
        self.location(state)
            .is_none_or(|l| l.record.rules != self.rules)
    }
}

#[derive(Default)]
struct PatternEdit {
    input: Option<Entity<DialogTextInput>>,
    editing: Option<String>,
    error: Option<String>,
}

impl PatternEdit {
    fn pending(&self, cx: &App) -> bool {
        self.editing.is_some()
            || self
                .input
                .as_ref()
                .is_some_and(|v| !v.read(cx).content().trim().is_empty())
    }
}

#[derive(Default)]
pub(super) struct Options {
    drafts: Vec<Draft>,
    pattern: PatternEdit,
    // A partially typed rule belongs to the exact set of checked locations.
    pending_patterns: std::collections::HashMap<Vec<PathBuf>, PatternEdit>,
    confirming: bool,
    removing: Option<u64>,
    message: Option<String>,
    focus: Option<FocusHandle>,
    targets: std::cell::RefCell<std::collections::HashMap<gpui::ElementId, TabTarget>>,
    rows: ScrollHandle,
    body: ScrollHandle,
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
        window_bounds: Some(WindowBounds::centered(size(px(750.), px(690.)), cx)),
        window_min_size: Some(size(px(560.), px(390.))),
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
                .or_else(|| {
                    state
                        .build
                        .as_ref()
                        .or(state.check.as_ref())
                        .map(|p| p.root.clone())
                })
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
        for d in &mut self.drafts {
            if d.submitted
                && (state.error.is_some()
                    || !d.changed(state)
                    || d.submitted_rules(state).is_some())
            {
                d.submitted = false;
            }
        }
        let mut add = |root: &PathBuf, rules: &Exclusions| {
            if !self.drafts.iter().any(|d| d.root == *root) {
                self.drafts.push(Draft {
                    root: root.clone(),
                    rules: rules.clone(),
                    selected: false,
                    submitted: false,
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

    fn init_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let focus = cx.focus_handle();
        focus.focus(window);
        self.focus = Some(focus);
        let weak = cx.weak_entity();
        window.on_window_should_close(cx, move |window, cx| {
            weak.upgrade()
                .is_none_or(|view| view.update(cx, |this, cx| this.may_close(window, cx)))
        });
    }

    fn may_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.confirming {
            return false;
        }
        let service = cx.global::<SearchIndexService>();
        let dirty = self.drafts.iter().any(|d| {
            !d.submitted
                && d.changed(&service.state)
                && d.submitted_rules(&service.state) != Some(&d.rules)
        }) || self.pattern.pending(cx)
            || !self.pending_patterns.is_empty();
        if !dirty || service.sender.is_none() {
            return true;
        }
        self.confirming = true;
        let answer = window.prompt(PromptLevel::Warning, "Discard changes to indexing options?",
            Some("Unsubmitted locations and exclusion changes will be lost. Scans already started or queued will continue."),
            &[PromptButton::cancel("Keep editing"), PromptButton::new("Discard changes")], cx);
        cx.spawn_in(window, async move |view, cx| {
            let discard = answer.await == Ok(1);
            let _ = view.update_in(cx, |this, window, _| {
                this.confirming = false;
                if discard {
                    window.remove_window();
                }
            });
        })
        .detach();
        false
    }

    fn close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.may_close(window, cx) {
            window.remove_window();
        }
    }

    fn selection(&self) -> Vec<PathBuf> {
        self.drafts
            .iter()
            .filter(|d| d.selected)
            .map(|d| d.root.clone())
            .collect()
    }

    fn change_selection(&mut self, cx: &App, change: impl FnOnce(&mut Self)) {
        let pattern = std::mem::take(&mut self.pattern);
        if pattern.pending(cx) {
            self.pending_patterns.insert(self.selection(), pattern);
        }
        self.message = None;
        change(self);
        self.pattern = self
            .pending_patterns
            .remove(&self.selection())
            .unwrap_or_default();
    }

    fn select_row(&mut self, index: usize, toggle: bool, cx: &mut Context<Self>) {
        self.change_selection(cx, |this| {
            if toggle {
                this.drafts[index].selected = !this.drafts[index].selected;
            } else {
                for (i, d) in this.drafts.iter_mut().enumerate() {
                    d.selected = i == index;
                }
            }
        });
        self.rows.scroll_to_item(index);
        cx.notify();
    }

    pub(super) fn select(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.add(vec![path], cx);
    }

    fn add(&mut self, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.sync(&cx.global::<SearchIndexService>().state);
        self.change_selection(cx, |this| {
            for d in &mut this.drafts {
                d.selected = false;
            }
            for root in paths {
                if let Some(other) = this.drafts.iter_mut().find(|d| overlaps(&root, &d.root)) {
                    if root == other.root {
                        other.selected = true;
                    } else {
                        this.message = Some(format!(
                            "{} overlaps {}. Remove one location before adding the other.",
                            root.display(),
                            other.root.display()
                        ));
                    }
                } else {
                    this.drafts.push(Draft {
                        root,
                        rules: Exclusions::new_location(),
                        selected: true,
                        submitted: false,
                    });
                }
            }
        });
        if let Some(i) = self.drafts.iter().position(|d| d.selected) {
            self.rows.scroll_to_item(i);
        }
        cx.notify();
    }

    fn remove(
        &mut self,
        root: PathBuf,
        id: Option<u64>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = id else {
            self.drop_draft(&root, cx);
            return;
        };
        self.confirming = true;
        let answer = window.prompt(PromptLevel::Warning, "Remove this index?",
            Some(&format!("{}\n\nOnly the saved index will be deleted. Your original files and folders will stay in place.", root.display())),
            &[PromptButton::cancel("Cancel"), PromptButton::new("Remove index")], cx);
        cx.spawn(async move |view, cx| {
            let remove = answer.await == Ok(1);
            let _ = view.update(cx, |this, cx| {
                this.confirming = false;
                if remove {
                    let service = cx.global::<SearchIndexService>();
                    if this.drafts.iter().any(|d| {
                        d.root == root
                            && !d.busy(&service.state)
                            && d.location(&service.state)
                                .is_some_and(|l| l.record.id == id)
                    }) {
                        service.send(Command::Remove(id));
                        this.removing = Some(id);
                        this.drop_draft(&root, cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn drop_draft(&mut self, root: &Path, cx: &App) {
        self.change_selection(cx, |this| {
            this.drafts.retain(|d| d.root != root);
            this.pending_patterns
                .retain(|roots, _| !roots.iter().any(|p| p == root));
        });
    }

    fn choose(
        &mut self,
        exclude_from: Option<PathBuf>,
        replace: Option<NativePath>,
        cx: &mut Context<Self>,
    ) {
        let prompt = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: replace.is_none(),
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
                            if let Some(old) = &replace {
                                d.rules.excluded.retain(|p| p != old);
                            }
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
            .pattern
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
            self.pattern.error = Some(e.to_string());
            self.body.scroll_to_bottom();
            return;
        }
        let old = self.pattern.editing.take();
        self.change_selected(|r| {
            if old.as_ref() == Some(&pattern) && r.patterns.contains(&pattern) {
                return;
            }
            r.patterns.retain(|p| Some(p) != old.as_ref());
            if !r.patterns.contains(&pattern) {
                r.patterns.push(pattern.clone());
            }
        });
        self.pattern.error = None;
        self.pattern
            .input
            .as_ref()
            .unwrap()
            .update(cx, |input, cx| {
                input.set_content(String::new(), false);
                cx.notify();
            });
        self.body.scroll_to_bottom();
    }

    fn primary(&self, state: &Snapshot) -> Option<&'static str> {
        let mut any = false;
        let mut new = false;
        let mut changed = false;
        for d in self.drafts.iter().filter(|d| d.selected) {
            if d.busy(state) {
                return None;
            }
            any = true;
            new |= d.location(state).is_none();
            changed |= d.changed(state);
        }
        any.then_some(if state.build.is_some() {
            "Queue selected"
        } else if new {
            "Start indexing"
        } else if changed {
            "Rebuild"
        } else {
            "Refresh"
        })
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pattern.pending(cx) {
            self.pattern.error = Some("Add or save this pattern, or clear the field first.".into());
            self.body.scroll_to_bottom();
            if let Some(input) = &self.pattern.input {
                input.read(cx).focus_handle(cx).focus(window);
            }
            return;
        }
        let service = cx.global::<SearchIndexService>();
        if self.primary(&service.state).is_none() {
            return;
        }
        self.message = None;
        for d in self.drafts.iter_mut().filter(|d| d.selected) {
            service.send(Command::Build(d.root.clone(), d.rules.clone()));
            d.submitted = true;
        }
        self.body.set_offset(gpui::point(px(0.), px(0.)));
    }
}

const BORDER: u32 = 0xd6d6d6;
const MUTED: u32 = 0x555555;
const ACCENT: u32 = 0x0067b8;

fn heading(label: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .text_size(px(14.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.into())
}

fn path_label(
    id: impl Into<gpui::ElementId>,
    path: &Path,
    reserved: f32,
    font_size: f32,
    window: &Window,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let text = path.display().to_string();
    let shortened = middle_ellipsized_text(
        &text,
        f32::from(window.viewport_size().width) - reserved,
        &crate::settings::current_app_font(cx),
        font_size,
        window,
    );
    div()
        .id(id)
        .flex_1()
        .min_w(px(0.))
        .truncate()
        .tooltip(explorer_tooltip(text))
        .child(shortened)
}

struct TabTarget {
    handle: FocusHandle,
    top: std::rc::Rc<std::cell::Cell<gpui::Pixels>>,
    rendered: bool,
}

impl Options {
    fn focusable(&self, id: impl Into<gpui::ElementId>, cx: &App) -> gpui::Stateful<gpui::Div> {
        let id = id.into();
        let mut targets = self.targets.borrow_mut();
        let target = targets.entry(id.clone()).or_insert_with(|| TabTarget {
            handle: cx.focus_handle().tab_stop(true),
            top: Default::default(),
            rendered: false,
        });
        target.rendered = true;
        let top = target.top.clone();
        div()
            .on_children_prepainted(move |bounds, _, _| {
                if let Some(first) = bounds.first() {
                    top.set(first.top());
                }
            })
            .id(id)
            .track_focus(&target.handle)
            .border_1()
            .border_color(gpui::transparent_black())
            .focus(|s| s.border_color(rgb(ACCENT)).bg(rgb(0xe5f3ff)))
    }

    // GPUI advances focus, but scrollable divs don't reveal the new tab stop automatically.
    fn reveal_focus(&self, window: &Window, cx: &App) {
        if self
            .pattern
            .input
            .as_ref()
            .is_some_and(|v| v.read(cx).focus_handle(cx).is_focused(window))
        {
            self.body.scroll_to_bottom();
            return;
        }
        let targets = self.targets.borrow();
        let Some((id, target)) = targets.iter().find(|(_, t)| t.handle.is_focused(window)) else {
            return;
        };
        if let gpui::ElementId::Name(label) = id
            && (label == "Close"
                || Some(label.as_ref()) == self.primary(&cx.global::<SearchIndexService>().state))
        {
            return;
        }
        let top = if let gpui::ElementId::NamedInteger(name, i) = id
            && name == "indexed-location"
        {
            self.rows.scroll_to_item(*i as usize);
            self.rows.bounds().top()
        } else {
            target.top.get()
        };
        let viewport = self.body.bounds();
        let mut offset = self.body.offset();
        let delta = (viewport.top() + px(12.) - top).max(px(0.))
            + (viewport.bottom() - px(32.) - top).min(px(0.));
        offset.y += delta;
        self.body.set_offset(offset);
    }

    fn button(
        &self,
        cx: &Context<Self>,
        label: &'static str,
        primary: bool,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        self.focusable(label, cx)
            .debug_selector(move || label.into())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(78.))
            .h(px(28.))
            .px(px(10.))
            .border_color(rgb(if primary { ACCENT } else { 0xc7c7c7 }))
            .bg(rgb(0xfdfdfd))
            .when(primary, |d| d.font_weight(FontWeight::SEMIBOLD))
            .hover(|s| s.bg(rgb(0xe5f3ff)).border_color(rgb(ACCENT)))
            .active(|s| s.bg(rgb(0xcce4f7)))
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                action(this, w, cx);
                cx.notify()
            }))
            .child(label)
            .into_any_element()
    }
}

impl Options {
    fn progress(
        &self,
        p: &Progress,
        queued: usize,
        checking: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let elapsed = p.elapsed.as_secs();
        let paused = p.phase == "Paused";
        let id = p.id;
        let units = if checking { "entries checked" } else { "items" };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .id("build-root")
                    .tooltip(explorer_tooltip(p.root.display().to_string()))
                    .truncate()
                    .text_color(rgb(0x003399))
                    .text_size(px(16.))
                    .child(format!(
                        "{} · {} {units} · {}",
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
            .when(!p.current.as_os_str().is_empty(), |d| {
                d.child(div().flex().child(path_label(
                    "current-path",
                    &p.current,
                    36.,
                    13.,
                    window,
                    cx,
                )))
            })
            .when(p.phase == "Low disk space", |d| {
                d.child("Free up disk space to continue indexing.")
            })
            .when(checking, |row| {
                row.child(
                    div()
                        .id("check-changes")
                        .debug_selector(|| "check-changes".into())
                        .child(format!(
                            "{} changes applied",
                            p.changes.separate_with_commas()
                        )),
                )
            })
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
                    .child(self.button(
                        cx,
                        if paused { "Resume" } else { "Pause" },
                        false,
                        move |_, _, cx| {
                            cx.global::<SearchIndexService>()
                                .send(Command::Pause(id, !paused))
                        },
                    ))
                    .child(self.button(cx, "Cancel current", false, move |_, _, cx| {
                        cx.global::<SearchIndexService>().send(Command::Cancel(id))
                    }))
                    .when(queued > 0, |d| {
                        d.child(self.button(cx, "Cancel all", false, |_, _, cx| {
                            cx.global::<SearchIndexService>().send(Command::CancelAll)
                        }))
                    }),
            )
            .into_any_element()
    }

    fn overview(
        &self,
        state: &Snapshot,
        enabled: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let total: i64 = state.locations.iter().map(|l| l.count).sum();
        let has = |status| state.locations.iter().any(|l| l.status == status);
        let health = if !enabled {
            "Indexing is unavailable here. Open the primary Explorer window."
        } else if state.error.is_some() || has(Status::Failed) {
            "Indexing needs attention. Select the affected location to rescan it."
        } else if has(Status::Offline) {
            "A location is offline. Reconnect its drive to search it."
        } else if has(Status::Restoring) {
            "Restoring folder monitoring…"
        } else if state.check.is_some() || state.build.is_some() {
            ""
        } else if has(Status::Stale) {
            "Some results may be outdated. Select a location to refresh its index."
        } else if self.drafts.is_empty() {
            "Add a local drive or folder to speed up searches in its subfolders."
        } else if self.drafts.iter().any(|d| d.changed(state)) {
            "Review the exclusions and submit the selected locations to apply your changes."
        } else {
            "Indexing complete."
        };
        div()
            .flex_none()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(px(18.))
                            .text_color(rgb(0x003399))
                            .child(format!(
                                "{} {} indexed",
                                total.separate_with_commas(),
                                if total == 1 { "item" } else { "items" }
                            )),
                    )
                    .child(
                        div()
                            .text_color(rgb(MUTED))
                            .child(format!("{} used", format_size(Some(state.bytes)))),
                    ),
            )
            .when(!health.is_empty(), |d| {
                d.child(div().text_color(rgb(MUTED)).child(health))
            })
            .when_some(state.build.as_ref().or(state.check.as_ref()), |d, p| {
                d.child(self.progress(
                    p,
                    state.queue.len() + state.checks.len(),
                    state.check.is_some(),
                    window,
                    cx,
                ))
            })
            .when_some(state.error.clone(), |d, e| {
                d.child(div().text_color(rgb(0xa4262c)).child(e))
            })
            .into_any_element()
    }

    fn columns(
        status: impl Into<gpui::SharedString>,
        items: impl Into<gpui::SharedString>,
        size: impl Into<gpui::SharedString>,
    ) -> gpui::Div {
        div()
            .flex()
            .flex_none()
            .gap_2()
            .child(div().w(px(151.)).truncate().child(status.into()))
            .child(div().w(px(94.)).truncate().text_right().child(items.into()))
            .child(div().w(px(84.)).truncate().text_right().child(size.into()))
    }

    fn locations(&self, state: &Snapshot, window: &Window, cx: &Context<Self>) -> AnyElement {
        let header = div()
            .flex()
            .items_center()
            .h(px(27.))
            .bg(rgb(0xf6f6f6))
            .px(px(9.))
            .border_b_1()
            .border_color(rgb(BORDER))
            .text_color(rgb(MUTED))
            .child(div().flex_1().pl(px(22.)).child("Location"))
            .child(Self::columns("Status", "Items", "Size"));
        let mut list = div()
            .id("index-locations")
            .debug_selector(|| "index-locations".into())
            .track_scroll(&self.rows)
            .overflow_y_scroll()
            .max_h(px(140.))
            .min_h(px(56.));
        if self.drafts.is_empty() {
            list = list.child(
                div()
                    .flex()
                    .h(px(56.))
                    .items_center()
                    .justify_center()
                    .text_color(rgb(MUTED))
                    .child("No locations added."),
            );
        }
        for (i, d) in self.drafts.iter().enumerate() {
            let location = d.location(state);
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
                } else if let Some(p) = state.check.as_ref().filter(|p| p.root == d.root) {
                    p.phase.to_owned()
                } else if location.is_some_and(|l| state.checks.contains(&l.record.id)) {
                    "Check queued".into()
                } else if d.submitted {
                    "Submitting…".into()
                } else if let Some(l) = location {
                    match l.status {
                        Status::Ready if d.changed(state) => "Changes pending",
                        Status::Ready => "Up to date",
                        Status::Restoring => "Restoring watches",
                        Status::Offline => "Offline",
                        Status::Failed => "Scan failed",
                        Status::Stale => "May be outdated",
                    }
                    .to_string()
                } else {
                    "Not indexed".into()
                };
                (status, location.map(|l| (l.count, l.bytes)))
            };
            let (items, bytes) = size.map_or_else(
                || ("—".into(), "—".into()),
                |(count, bytes)| (count.separate_with_commas(), format_size(Some(bytes))),
            );
            list = list.child(
                self.focusable(("indexed-location", i), cx)
                    .debug_selector(move || format!("indexed-location-{i}"))
                    .flex()
                    .h(px(28.))
                    .items_center()
                    .gap_2()
                    .px_2()
                    .when(d.selected, |row| row.bg(rgb(0xcce8ff)))
                    .hover(|s| s.bg(rgb(0xe5f3ff)))
                    .child(
                        div()
                            .id(("select-location", i))
                            .debug_selector(move || format!("select-location-{i}"))
                            .child(check_box(Some(d.selected)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.select_row(i, true, cx);
                            })),
                    )
                    .child(path_label(
                        ("location-path", i),
                        &d.root,
                        433.,
                        13.,
                        window,
                        cx,
                    ))
                    .child(Self::columns(status, items, bytes))
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        let toggle = e.modifiers().control
                            || e.modifiers().platform
                            || matches!(e, ClickEvent::Keyboard(_));
                        this.select_row(i, toggle, cx);
                    })),
            );
        }
        div()
            .flex_none()
            .border_1()
            .border_color(rgb(BORDER))
            .child(header)
            .child(list)
            .into_any_element()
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
        self.focusable(label, cx)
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

    fn editor(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let input = self
            .pattern
            .input
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    DialogTextInput::new(
                        String::new(),
                        "Enter an exclusion pattern",
                        false,
                        cx.focus_handle().tab_index(0).tab_stop(true),
                    )
                })
            })
            .clone();
        let selected: Vec<_> = self.drafts.iter().filter(|d| d.selected).collect();
        let count = selected.len();
        let mut folders = div().flex().flex_col().gap_1();
        if let [d] = selected.as_slice() {
            let root = d.root.clone();
            folders = folders.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(heading("Excluded folders"))
                    .child(self.button(cx, "Add folder…", false, move |this, _, cx| {
                        this.choose(Some(root.clone()), None, cx)
                    })),
            );
            if d.rules.excluded.is_empty() {
                folders = folders.child(
                    div()
                        .text_color(rgb(MUTED))
                        .child("No subfolders excluded."),
                );
            }
            for (i, path) in d.rules.excluded.iter().enumerate() {
                let root = d.root.clone();
                let old = path.clone();
                let remove = old.clone();
                folders = folders.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(path_label(("folder", i), &path.0, 160., 13., window, cx))
                        .child(self.rule_action(
                            cx,
                            "edit-folder",
                            i,
                            "Edit",
                            move |this, _, cx| {
                                this.choose(Some(root.clone()), Some(old.clone()), cx)
                            },
                        ))
                        .child(self.rule_action(
                            cx,
                            "remove-folder",
                            i,
                            "Remove",
                            move |this, _, _| {
                                this.change_selected(|r| r.excluded.retain(|p| *p != remove));
                            },
                        )),
                );
            }
        } else {
            folders = folders.child(heading("Excluded folders")).child(
                div()
                    .text_color(rgb(MUTED))
                    .child("Select one location to change its excluded subfolders."),
            );
        }
        let mut patterns = std::collections::BTreeMap::new();
        for d in selected {
            for p in &d.rules.patterns {
                *patterns.entry(p.clone()).or_insert(0usize) += 1;
            }
        }
        let mut editor = div().flex_none().flex().flex_col().gap_2()
            .child(heading("Hidden items"))
            .child(self.checkbox("Exclude hidden files and folders", |r| &mut r.hidden, cx))
            .child(self.checkbox("Exclude dotfiles and dot-directories", |r| &mut r.dotfiles, cx))
            .child(folders)
            .child(heading("Exclude patterns"))
            .child(div().text_color(rgb(MUTED)).child("Use *.log for files, node_modules/ for folders or **/build/*.tmp for relative paths."));
        for (i, (pattern, n)) in patterns.into_iter().enumerate() {
            let edit = pattern.clone();
            let text = input.clone();
            editor = editor.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id(("pattern", i))
                            .flex_1()
                            .min_w(px(0.))
                            .truncate()
                            .tooltip(explorer_tooltip(pattern.clone()))
                            .child(pattern.clone()),
                    )
                    .when(n < count, |row| {
                        row.child(format!("{n} of {count} locations"))
                    })
                    .child(self.rule_action(
                        cx,
                        "edit-pattern",
                        i,
                        "Edit",
                        move |this, window, cx| {
                            if this.pattern.pending(cx)
                                && this.pattern.editing.as_ref() != Some(&edit)
                            {
                                this.pattern.error =
                                    Some("Finish or cancel the current pattern first.".into());
                            } else {
                                this.pattern.editing = Some(edit.clone());
                                this.pattern.error = None;
                                text.update(cx, |v, cx| {
                                    v.set_content(edit.clone(), true);
                                    cx.notify();
                                });
                            }
                            this.body.scroll_to_bottom();
                            text.read(cx).focus_handle(cx).focus(window);
                        },
                    ))
                    .child(self.rule_action(
                        cx,
                        "remove-pattern",
                        i,
                        "Remove",
                        move |this, _, _| {
                            this.change_selected(|r| r.patterns.retain(|p| p != &pattern));
                            if this.pattern.editing.as_ref() == Some(&pattern) {
                                this.pattern = PatternEdit::default();
                            }
                        },
                    )),
            );
        }
        editor
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .border_1()
                            .border_color(gpui::transparent_black())
                            .when(input.read(cx).focus_handle(cx).is_focused(window), |d| {
                                d.border_color(rgb(ACCENT))
                            })
                            .child(input),
                    )
                    .child(self.button(
                        cx,
                        if self.pattern.editing.is_some() {
                            "Save"
                        } else {
                            "Add"
                        },
                        false,
                        |this, _, cx| this.save_pattern(cx),
                    ))
                    .when(self.pattern.editing.is_some(), |row| {
                        row.child(self.button(cx, "Cancel edit", false, |this, _, _| {
                            this.pattern = PatternEdit::default()
                        }))
                    }),
            )
            .when_some(self.pattern.error.clone(), |d, error| {
                d.child(div().text_color(rgb(0xa4262c)).child(error))
            })
            .into_any_element()
    }
}

impl Options {
    fn rule_action(
        &self,
        cx: &Context<Self>,
        id: &'static str,
        i: usize,
        label: &'static str,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        self.focusable((id, i), cx)
            .debug_selector(move || format!("{id}-{i}"))
            .px_1()
            .text_color(rgb(ACCENT))
            .hover(|s| s.underline())
            .child(label)
            .on_click(cx.listener(move |this, _, window, cx| {
                action(this, window, cx);
                cx.notify();
            }))
            .into_any_element()
    }

    fn location_actions(&self, state: &Snapshot, cx: &Context<Self>) -> AnyElement {
        let mut actions = div()
            .flex()
            .flex_none()
            .flex_wrap()
            .gap_2()
            .child(self.button(cx, "Add location…", false, |this, _, cx| {
                this.choose(None, None, cx)
            }));
        let selected = self
            .drafts
            .iter()
            .filter(|d| d.selected)
            .collect::<Vec<_>>();
        if let [d] = selected.as_slice() {
            let saved = d.location(state).map(|l| l.record.id);
            let queued = state
                .queue
                .iter()
                .find(|r| r.root.0 == d.root)
                .map(|r| r.id)
                .or_else(|| saved.filter(|id| state.checks.contains(id)));
            if let Some(id) = queued {
                actions = actions.child(self.button(
                    cx,
                    "Remove from queue",
                    false,
                    move |_, _, cx| cx.global::<SearchIndexService>().send(Command::Dequeue(id)),
                ));
            }
            if !d.busy(state) {
                let root = d.root.clone();
                let id = saved;
                actions = actions.child(self.button(
                    cx,
                    if id.is_some() {
                        "Remove index"
                    } else {
                        "Remove location"
                    },
                    false,
                    move |this, window, cx| this.remove(root.clone(), id, window, cx),
                ));
            }
        }
        actions.into_any_element()
    }

    fn key_down(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "tab" => {
                if event.keystroke.modifiers.shift {
                    window.focus_prev();
                } else {
                    window.focus_next();
                }
                self.reveal_focus(window, cx);
            }
            "escape" => self.escape(window, cx),
            "enter"
                if self
                    .pattern
                    .input
                    .as_ref()
                    .is_some_and(|v| v.read(cx).focus_handle(cx).is_focused(window)) =>
            {
                self.save_pattern(cx);
                cx.notify();
            }
            _ => return,
        }
        cx.stop_propagation();
    }

    fn escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.pattern.pending(cx)
            && self
                .pattern
                .input
                .as_ref()
                .is_some_and(|v| v.read(cx).focus_handle(cx).is_focused(window))
        {
            self.pattern = PatternEdit::default();
            cx.notify();
        } else {
            self.close(window, cx);
        }
    }
}

impl Render for Options {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.focus.is_none() {
            self.init_focus(window, cx);
        }
        let service = cx.global::<SearchIndexService>();
        let enabled = service.sender.is_some();
        let state = &service.state;
        self.sync(state);
        let primary = enabled.then(|| self.primary(state)).flatten();
        let mut body = div()
            .id("index-options-scroll")
            .track_scroll(&self.body)
            .overflow_y_scroll()
            .flex_1()
            .min_h(px(0.))
            .p_4()
            .flex()
            .flex_col()
            .gap_2()
            .child(self.overview(state, enabled, window, cx))
            .child(heading("Indexed locations").mt_1())
            .child(self.locations(state, window, cx));
        let selected = self
            .drafts
            .iter()
            .filter(|d| d.selected)
            .collect::<Vec<_>>();
        let count = selected.len();
        if enabled {
            body = body.child(self.location_actions(state, cx));
            if let Some(error) = &self.message {
                body = body.child(
                    div()
                        .flex_none()
                        .text_color(rgb(0xa4262c))
                        .child(error.clone()),
                );
            }
            if primary.is_some() {
                let mut title = div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mt_1()
                    .pt_2()
                    .border_t_1()
                    .border_color(rgb(BORDER))
                    .text_color(rgb(0x003399))
                    .text_size(px(15.));
                if let [d] = selected.as_slice() {
                    title = title.child("Exclusions for").child(path_label(
                        "selection-path",
                        &d.root,
                        138.,
                        15.,
                        window,
                        cx,
                    ));
                    if let Some(l) = d.location(state)
                        && l.record.skipped > 0
                    {
                        body = body.child(format!(
                            "{} entries were skipped on the last scan.",
                            l.record.skipped
                        ));
                    }
                } else {
                    title = title.child(format!("Exclusions for {count} selected locations"));
                }
                body = body.child(title).child(self.editor(window, cx));
            } else if !self.drafts.is_empty() {
                body = body.child(
                    div()
                        .flex_none()
                        .text_color(rgb(MUTED))
                        .child(if count == 0 {
                            "Select one or more locations to edit exclusions."
                        } else {
                            "Exclusions cannot be edited for active or queued locations."
                        }),
                );
            }
        }
        let hint = match primary {
            Some("Rebuild") => "Rebuild to apply your exclusion changes.",
            Some("Refresh") => "Rescan with the saved exclusions.",
            Some(_) => "Scans use disk resources. Only filenames are indexed.",
            None => "",
        };
        let footer = div()
            .flex_none()
            .flex()
            .items_center()
            .gap_2()
            .border_t_1()
            .border_color(rgb(BORDER))
            .bg(rgb(0xf5f5f5))
            .px_4()
            .py_3()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .text_size(px(12.))
                    .text_color(rgb(MUTED))
                    .child(hint),
            )
            .when_some(primary, |d, label| {
                d.child(self.button(cx, label, true, Self::submit))
            })
            .child(self.button(cx, "Close", false, Self::close));
        // Removing a location or starting a scan can remove the focused control.
        // Return focus to the dialog so Tab and Escape still reach it.
        let focus = self.focus.as_ref().unwrap();
        self.targets.get_mut().retain(|_, target| {
            let keep = std::mem::take(&mut target.rendered);
            if !keep && target.handle.is_focused(window) {
                focus.focus(window);
            }
            keep
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(rgb(0xffffff))
            .text_color(rgb(0x202020))
            .text_size(px(13.))
            .font(crate::settings::current_app_font(cx))
            .track_focus(focus)
            .tab_group()
            .on_key_down(cx.listener(Self::key_down))
            .on_action(cx.listener(|this, _: &RenameCommit, _, cx| {
                if this.pattern.input.is_some() {
                    this.save_pattern(cx);
                    cx.notify();
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &RenameCancel, window, cx| {
                this.escape(window, cx);
                cx.stop_propagation();
            }))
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
            v.pattern.input.as_ref().unwrap().update(cx, |input, cx| {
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
    cx.read_entity(&view, |v, _| assert!(v.pattern.error.is_some()));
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

#[gpui::test]
fn actions_and_confirmations_follow_the_selected_drafts(cx: &mut gpui::TestAppContext) {
    use crate::settings::{ExplorerSettings, SettingsState};
    use gpui::{AppContext, Modifiers};
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("saved");
    fs::create_dir(&root).unwrap();
    let record = prepare(
        &temp.path().join("cache"),
        &Registry::default(),
        root.clone(),
        Exclusions::new_location(),
    )
    .unwrap();
    let id = record.id;
    let (tx, rx) = mpsc::channel();
    cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
    cx.set_global(SearchIndexService {
        state: Snapshot {
            locations: vec![Location {
                record,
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
    let (view, cx) = cx.add_window_view(|_, _| Options::default());
    cx.update_entity(&view, |v, cx| v.select(root.clone(), cx));
    cx.run_until_parked();
    let click = |cx: &mut gpui::VisualTestContext, label: &'static str| {
        let pos = cx
            .debug_bounds(label)
            .unwrap_or_else(|| panic!("missing {label}"))
            .center();
        cx.simulate_click(pos, Modifiers::default());
        cx.run_until_parked();
    };
    assert!(cx.debug_bounds("Refresh").is_some());
    cx.update_entity(&view, |_, cx| {
        let state = &mut cx.global_mut::<SearchIndexService>().state;
        state.check = Some(Progress {
            id: 99,
            root: root.clone(),
            phase: "Checking for changes",
            count: 200,
            changes: 3,
            ..Default::default()
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("check-changes").is_some());
    assert!(cx.debug_bounds("Refresh").is_some());
    click(cx, "Pause");
    assert!(matches!(rx.try_recv(), Ok(Command::Pause(99, true))));
    click(cx, "Cancel current");
    assert!(matches!(rx.try_recv(), Ok(Command::Cancel(99))));
    cx.update_entity(&view, |_, cx| {
        let state = &mut cx.global_mut::<SearchIndexService>().state;
        state.check = None;
        state.queue_check(id);
        cx.notify();
    });
    cx.run_until_parked();
    click(cx, "Remove from queue");
    assert!(matches!(rx.try_recv(), Ok(Command::Dequeue(job)) if job == id));
    click(cx, "Exclude hidden files and folders");
    assert!(cx.debug_bounds("Rebuild").is_some());
    cx.update_entity(&view, |v, cx| {
        v.pattern
            .input
            .as_ref()
            .unwrap()
            .update(cx, |input, _| input.set_content("*.txt".into(), false));
        v.select(temp.path().join("new"), cx);
    });
    cx.run_until_parked();
    let pos = cx.debug_bounds("indexed-location-0").unwrap().center();
    cx.simulate_click(
        pos,
        Modifiers {
            control: true,
            ..Default::default()
        },
    );
    cx.run_until_parked();
    assert!(cx.debug_bounds("Start indexing").is_some());
    cx.read_entity(&view, |v, _| assert_eq!(v.selection().len(), 2));
    click(cx, "indexed-location-0");
    cx.read_entity(&view, |v, cx| {
        assert_eq!(
            v.pattern.input.as_ref().unwrap().read(cx).content(),
            "*.txt"
        )
    });
    click(cx, "Add");
    click(cx, "Close");
    assert!(cx.has_pending_prompt());
    cx.simulate_prompt_answer("Keep editing");
    cx.run_until_parked();
    assert!(!cx.simulate_close());
    cx.simulate_prompt_answer("Keep editing");
    cx.run_until_parked();
    click(cx, "Remove index");
    assert!(cx.pending_prompt().unwrap().1.contains("original files"));
    cx.simulate_prompt_answer("Cancel");
    cx.run_until_parked();
    assert!(rx.try_recv().is_err());
    click(cx, "Rebuild");
    let Command::Build(path, rules) = rx.try_recv().unwrap() else {
        panic!()
    };
    assert_eq!(path, root);
    assert_eq!(rules.patterns, ["*.txt"]);
    assert!(!rules.hidden);
    cx.update_entity(&view, |v, cx| {
        let state = &mut cx.global_mut::<SearchIndexService>().state;
        state.checks.clear();
        state.build = Some(Progress {
            id,
            root: root.clone(),
            phase: "Indexing",
            rules: rules.clone(),
            ..Default::default()
        });
        v.select_row(1, false, cx);
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("Queue selected").is_some());
    click(cx, "Remove location");
    cx.simulate_keystrokes("escape");
    assert!(cx.windows().is_empty());
    assert!(!cx.has_pending_prompt());
    assert!(rx.try_recv().is_err());
}

#[gpui::test]
fn keyboard_reveals_rows_and_patterns_at_minimum_size(cx: &mut gpui::TestAppContext) {
    use crate::settings::{ExplorerSettings, SettingsState};
    use gpui::{AppContext, KeyBinding};
    cx.update(|cx| {
        cx.bind_keys([
            KeyBinding::new("enter", RenameCommit, Some("ExplorerRenameInput")),
            KeyBinding::new("escape", RenameCancel, Some("ExplorerRenameInput")),
        ])
    });
    let (tx, rx) = mpsc::channel();
    cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
    cx.set_global(SearchIndexService {
        state: Snapshot::default(),
        sender: Some(tx),
        window: None,
    });
    let (view, cx) = cx.add_window_view(|_, _| Options::default());
    cx.simulate_resize(size(px(560.), px(390.)));
    cx.update_entity(&view, |v, cx| {
        v.add(
            (0..10)
                .map(|i| PathBuf::from(format!("long-location-{}-{i}", "abc".repeat(40))))
                .collect(),
            cx,
        );
        v.select_row(0, false, cx);
        v.change_selected(|r| r.patterns = (0..12).map(|i| format!("*.{i}")).collect());
    });
    cx.run_until_parked();
    let footer = cx.debug_bounds("Close").unwrap();
    assert!(footer.bottom() <= px(390.));
    for _ in 0..10 {
        cx.simulate_keystrokes("tab");
    }
    let row = cx.debug_bounds("indexed-location-9").unwrap();
    let list = cx.debug_bounds("index-locations").unwrap();
    assert!(
        row.top() >= list.top() && row.bottom() <= list.bottom(),
        "{row:?} {list:?}"
    );
    cx.simulate_keystrokes("shift-tab tab");
    let input_focused = |cx: &mut gpui::VisualTestContext| {
        cx.update(|window, cx| {
            view.read(cx)
                .pattern
                .input
                .as_ref()
                .unwrap()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window)
        })
    };
    for _ in 0..35 {
        cx.simulate_keystrokes("tab");
        if input_focused(cx) {
            break;
        }
    }
    assert!(input_focused(cx));
    assert!(cx.debug_bounds("Add").unwrap().bottom() <= footer.top());
    cx.simulate_input("*.log");
    cx.simulate_keystrokes("enter");
    cx.read_entity(&view, |v, _| {
        assert!(v.drafts[0].rules.patterns.contains(&"*.log".to_string()))
    });
    assert_eq!(cx.debug_bounds("Close").unwrap(), footer);
    assert!(rx.try_recv().is_err());
}
