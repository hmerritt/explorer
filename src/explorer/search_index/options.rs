use super::*;
use crate::explorer::{
    RenameCancel, RenameCommit,
    icons::{drive_icon, folder_icon_sized, nav_icon_font},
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
    expanded_scan: Option<(u64, bool)>,
    rows: ScrollHandle,
    // Scrolls the editor in split view, or the full page when stacked.
    body: ScrollHandle,
}

pub(in crate::explorer) fn open(parent: &Window, cx: &mut App) {
    let Some(service) = cx.try_global::<SearchIndexService>() else {
        return;
    };
    if let Some(handle) = service.window
        && handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
    {
        return;
    }
    let mut options = WindowOptions {
        window_bounds: Some(WindowBounds::centered(size(px(860.), px(660.)), cx)),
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
            if let Some(path) = state
                .build
                .as_ref()
                .or(state.check.as_ref())
                .map(|p| p.root.clone())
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
        if self.expanded_scan != scan_key(state) {
            self.expanded_scan = None;
        }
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

const BACKGROUND: u32 = 0xf3f3f3;
const SURFACE: u32 = 0xffffff;
const BORDER: u32 = 0xe1e1e1;
const TEXT: u32 = 0x1a1a1a;
const MUTED: u32 = 0x616161;
const ACCENT: u32 = 0x0067c0;
const SELECTED: u32 = 0xe5f1fb;
const HEALTHY: u32 = 0x0f7b0f;
const WARNING: u32 = 0x925400;
const ERROR: u32 = 0xb32628;

const CHECK_MARK: &str = "\u{E73E}";
const INSET: f32 = 20.;
const SIDEBAR: f32 = 300.;
const BREAKPOINT: f32 = 740.;

fn scan_key(state: &Snapshot) -> Option<(u64, bool)> {
    state
        .build
        .as_ref()
        .map(|p| (p.id, false))
        .or_else(|| state.check.as_ref().map(|p| (p.id, true)))
}

fn column() -> gpui::Div {
    div().flex().flex_col().min_w(px(0.))
}

fn line() -> gpui::Div {
    div().flex().items_center().min_w(px(0.)).gap(px(8.))
}

fn group() -> gpui::Div {
    column()
        .flex_none()
        .bg(rgb(SURFACE))
        .rounded(px(8.))
        .border_1()
        .border_color(rgb(BORDER))
}

fn secondary() -> gpui::Div {
    div()
        .text_size(px(12.))
        .line_height(px(16.))
        .text_color(rgb(MUTED))
}

fn title() -> gpui::Div {
    div()
        .text_size(px(18.))
        .line_height(px(24.))
        .font_weight(FontWeight::SEMIBOLD)
}

fn heading(label: impl Into<gpui::SharedString>) -> gpui::Div {
    div()
        .text_size(px(14.))
        .line_height(px(20.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(label.into())
}

fn check_box(value: Option<bool>) -> gpui::Div {
    let checked = value != Some(false);
    div()
        .flex_none()
        .size(px(18.))
        .rounded(px(4.))
        .border_1()
        .border_color(rgb(if checked { ACCENT } else { 0x757575 }))
        .bg(rgb(if checked { ACCENT } else { SURFACE }))
        .flex()
        .items_center()
        .justify_center()
        .text_color(rgb(SURFACE))
        .text_size(px(12.))
        .line_height(px(14.))
        .font(nav_icon_font())
        .when(value == Some(true), |d| d.child(CHECK_MARK))
        .when(value.is_none(), |d| {
            d.child(div().w(px(10.)).h(px(2.)).bg(rgb(SURFACE)).rounded_full())
        })
}

fn location_name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn path_label(
    id: impl Into<gpui::ElementId>,
    path: &Path,
    width: f32,
    window: &Window,
    cx: &App,
) -> gpui::Stateful<gpui::Div> {
    let text = path.display().to_string();
    let shortened = middle_ellipsized_text(
        &text,
        width,
        &crate::settings::current_app_font(cx),
        12.,
        window,
    );
    secondary()
        .id(id)
        .min_w(px(0.))
        .whitespace_nowrap()
        .overflow_hidden()
        .tooltip(explorer_tooltip(text))
        .child(shortened)
}

#[derive(Clone, Copy, PartialEq)]
enum Region {
    Footer,
    OverviewOrLocations,
    Editor,
}

struct TabTarget {
    handle: FocusHandle,
    top: std::rc::Rc<std::cell::Cell<gpui::Pixels>>,
    region: Region,
    rendered: bool,
}

impl Options {
    fn focusable(
        &self,
        id: impl Into<gpui::ElementId>,
        region: Region,
        cx: &App,
    ) -> gpui::Stateful<gpui::Div> {
        let id = id.into();
        let mut targets = self.targets.borrow_mut();
        let target = targets.entry(id.clone()).or_insert_with(|| TabTarget {
            handle: cx.focus_handle().tab_stop(true),
            top: Default::default(),
            region,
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
            .rounded(px(4.))
            .focus(|s| s.border_color(rgb(TEXT)))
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
        let stacked = window.viewport_size().width < px(BREAKPOINT);
        let (top, bottom) = if let gpui::ElementId::NamedInteger(name, i) = id
            && name == "indexed-location"
        {
            self.rows.scroll_to_item(*i as usize);
            (self.rows.bounds().top(), self.rows.bounds().bottom())
        } else {
            (target.top.get() - px(12.), target.top.get() + px(36.))
        };
        if target.region == Region::Footer || (!stacked && target.region != Region::Editor) {
            return;
        }
        let viewport = self.body.bounds();
        let mut offset = self.body.offset();
        offset.y += (viewport.top() - top).max(px(0.)) + (viewport.bottom() - bottom).min(px(0.));
        self.body.set_offset(offset);
    }

    fn button(
        &self,
        cx: &Context<Self>,
        label: &'static str,
        region: Region,
        primary: bool,
        action: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> AnyElement {
        self.focusable(label, region, cx)
            .debug_selector(move || label.into())
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .min_w(px(if region == Region::Footer { 84. } else { 64. }))
            .h(px(32.))
            .px(px(12.))
            .border_color(rgb(BORDER))
            .bg(rgb(SURFACE))
            .when(label.starts_with("Remove") || label == "Cancel all", |d| {
                d.text_color(rgb(ERROR))
            })
            .when(!primary, |d| {
                d.hover(|s| s.bg(rgb(0xf9f9f9)))
                    .active(|s| s.bg(rgb(BORDER)))
            })
            .when(primary, |d| {
                d.font_weight(FontWeight::SEMIBOLD)
                    .bg(rgb(ACCENT))
                    .border_color(rgb(ACCENT))
                    .text_color(rgb(SURFACE))
                    .hover(|s| s.bg(rgb(0x1976c6)))
                    .active(|s| s.bg(rgb(0x3184cd)))
                    .focus(|s| s.border_color(rgb(TEXT)))
            })
            .on_click(cx.listener(move |this, _: &ClickEvent, w, cx| {
                action(this, w, cx);
                cx.notify()
            }))
            .child(label)
            .into_any_element()
    }

    fn progress(
        &self,
        p: &Progress,
        queued: usize,
        checking: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let paused = p.phase == "Paused";
        let full = p.phase == "Low disk space";
        let id = p.id;
        let units = if checking { "entries checked" } else { "items" };
        let expanded = self.expanded_scan.is_some();
        let region = Region::OverviewOrLocations;
        let narrow = window.viewport_size().width < px(BREAKPOINT);
        let summary = column()
            .flex_1()
            .child(
                title()
                    .id("build-root")
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .tooltip(explorer_tooltip(p.root.display().to_string()))
                    .when(full, |s| s.text_color(rgb(WARNING)))
                    .child(format!("{} · {}", p.phase, location_name(&p.root))),
            )
            .child(secondary().child(format!("{} {units}", p.count.separate_with_commas())));
        let controls = line()
            .flex_none()
            .child(
                self.focusable("scan-details", region, cx)
                    .debug_selector(|| "scan-details".into())
                    .rounded(px(4.))
                    .px(px(4.))
                    .text_color(rgb(ACCENT))
                    .hover(|s| s.bg(rgb(BORDER)))
                    .active(|s| s.bg(rgb(0xd6d6d6)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.expanded_scan = (!expanded).then_some((id, checking));
                        cx.notify();
                    }))
                    .child(if expanded {
                        "Hide details"
                    } else {
                        "Show details"
                    }),
            )
            .child(self.button(
                cx,
                if paused { "Resume" } else { "Pause" },
                region,
                false,
                move |_, _, cx| {
                    cx.global::<SearchIndexService>()
                        .send(Command::Pause(id, !paused))
                },
            ))
            .child(
                self.button(cx, "Cancel current", region, false, move |_, _, cx| {
                    cx.global::<SearchIndexService>().send(Command::Cancel(id))
                }),
            )
            .when(queued > 0, |d| {
                d.child(self.button(cx, "Cancel all", region, false, |_, _, cx| {
                    cx.global::<SearchIndexService>().send(Command::CancelAll)
                }))
            });
        let header = if narrow { column().gap(px(8.)) } else { line() };
        let mut view = column()
            .gap(px(8.))
            .child(header.child(summary).child(controls));
        if full {
            view = view.child(
                secondary()
                    .text_color(rgb(WARNING))
                    .child("Free up disk space to continue indexing."),
            );
        } else if paused {
            // Keep the pane heights stable when pausing or resuming a scan.
            view = view.child(div().h(px(4.)).bg(rgb(BORDER)));
        } else {
            view = view.child(linear_indeterminate(
                "index-build-progress",
                LinearProgressStyle {
                    color: ACCENT,
                    track_color: 0xdbe8fa,
                    height: 4.,
                },
            ));
        }
        if expanded {
            let elapsed = p.elapsed.as_secs();
            let metrics = format!(
                "{} items/s    ·    {}m {:02}s elapsed    ·    {} skipped    ·    {} queued",
                (p.count as u64 / elapsed.max(1)).separate_with_commas(),
                elapsed / 60,
                elapsed % 60,
                p.skipped,
                queued
            );
            let stats =
                line()
                    .flex_wrap()
                    .child(secondary().child(metrics))
                    .when(checking, |row| {
                        row.child(
                            secondary()
                                .id("check-changes")
                                .debug_selector(|| "check-changes".into())
                                .child(format!(
                                    "{} changes applied",
                                    p.changes.separate_with_commas()
                                )),
                        )
                    });
            let mut details = column()
                .id("scan-stats")
                .debug_selector(|| "scan-stats".into())
                .gap(px(4.));
            if !p.current.as_os_str().is_empty() {
                let width = f32::from(window.viewport_size().width) - 2. * INSET;
                details = details.child(path_label("current-path", &p.current, width, window, cx));
            }
            view = view.child(details.child(stats));
        }
        view.into_any_element()
    }

    fn overview(
        &self,
        state: &Snapshot,
        enabled: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> gpui::Div {
        let total: i64 = state.locations.iter().map(|l| l.count).sum();
        let has = |status| state.locations.iter().any(|l| l.status == status);
        let warning = if !enabled {
            Some((
                "Indexing unavailable",
                "Open the primary Explorer window to manage indexing.",
                WARNING,
            ))
        } else if state.error.is_some() || has(Status::Failed) {
            Some((
                "Indexing needs attention",
                "Select the affected location to rescan it.",
                ERROR,
            ))
        } else if has(Status::Offline) {
            Some((
                "Location offline",
                "Reconnect the drive to search it.",
                WARNING,
            ))
        } else if has(Status::Restoring) {
            Some(("Restoring folder monitoring…", "", ACCENT))
        } else if has(Status::Stale) {
            Some((
                "Results may be outdated",
                "Select a location to refresh its index.",
                WARNING,
            ))
        } else {
            None
        };
        let mut view = column().flex_none().gap(px(8.));
        if let Some(p) = state.build.as_ref().or(state.check.as_ref()) {
            view = view.child(self.progress(
                p,
                state.queue.len() + state.checks.len(),
                state.build.is_none(),
                window,
                cx,
            ));
            if let Some((status, hint, color)) = warning {
                view = view.child(
                    secondary()
                        .text_color(rgb(color))
                        .child(format!("{status}  {hint}")),
                );
            }
        } else {
            let (status, hint, color) = warning.unwrap_or_else(|| {
                if self.drafts.iter().all(|d| d.location(state).is_none()) {
                    (
                        "Ready to index",
                        "Choose which files and folders to exclude, then start indexing.",
                        ACCENT,
                    )
                } else if self.drafts.iter().any(|d| d.changed(state)) {
                    (
                        "Changes pending",
                        "Review the exclusions before starting a scan.",
                        ACCENT,
                    )
                } else {
                    ("Indexing complete", "", HEALTHY)
                }
            });
            let badge = div()
                .id("index-status-icon")
                .debug_selector(|| "index-status-icon".into())
                .flex_none()
                .size(px(18.))
                .rounded_full()
                .bg(rgb(color))
                .flex()
                .items_center()
                .justify_center()
                .text_color(rgb(SURFACE))
                .text_size(px(12.))
                .line_height(px(16.))
                .when(color == HEALTHY, |d| d.font(nav_icon_font()))
                .child(match color {
                    HEALTHY => CHECK_MARK,
                    ERROR | WARNING => "!",
                    _ => "i",
                });
            let count = format!(
                "{} {} indexed",
                total.separate_with_commas(),
                if total == 1 { "item" } else { "items" }
            );
            let usage = format!("{} used", format_size(Some(state.bytes)));
            let summary = line()
                .whitespace_nowrap()
                .text_color(rgb(MUTED))
                .child(badge)
                .child(
                    heading(status)
                        .text_color(rgb(TEXT))
                        .id("index-status")
                        .debug_selector(|| "index-status".into()),
                )
                .child("·")
                .child(
                    div()
                        .id("index-count")
                        .debug_selector(|| "index-count".into())
                        .child(count),
                )
                .child("·")
                .child(
                    div()
                        .id("index-size")
                        .debug_selector(|| "index-size".into())
                        .child(usage),
                );
            view = view.child(summary).when(!hint.is_empty(), |d| {
                d.child(secondary().pl(px(26.)).child(hint))
            });
        }
        view.when_some(state.error.clone(), |d, e| {
            d.child(
                secondary()
                    .id("index-error")
                    .debug_selector(|| "index-error".into())
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_color(rgb(ERROR))
                    .tooltip(explorer_tooltip(e.clone()))
                    .child(e),
            )
        })
    }

    fn locations(
        &self,
        state: &Snapshot,
        stacked: bool,
        window: &Window,
        cx: &Context<Self>,
    ) -> AnyElement {
        let width = if stacked {
            f32::from(window.viewport_size().width) - 2. * INSET
        } else {
            SIDEBAR
        };
        let mut list = column()
            .id("index-locations")
            .debug_selector(|| "index-locations".into())
            .track_scroll(&self.rows)
            .overflow_y_scroll()
            .min_h(px(0.))
            .rounded(px(7.))
            .when(stacked, |d| d.flex_none().max_h(px(148.)));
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

            let color = match status.as_str() {
                "Up to date" => HEALTHY,
                "Offline" | "May be outdated" | "Low disk space" => WARNING,
                "Scan failed" => ERROR,
                "Not indexed" | "Paused" => MUTED,
                _ => ACCENT,
            };
            let icon = if d.root.parent().is_none() {
                drive_icon()
            } else {
                folder_icon_sized(20.).into_any_element()
            };
            let mut summary = secondary()
                .id(("location-summary", i))
                .flex_none()
                .max_w_full()
                .flex()
                .items_center()
                .gap(px(4.))
                .whitespace_nowrap()
                .overflow_hidden()
                .child(
                    div()
                        .id(("location-status", i))
                        .debug_selector(move || format!("location-status-{i}"))
                        .min_w(px(0.))
                        .truncate()
                        .text_color(rgb(color))
                        .child(status.clone()),
                );
            if let Some((count, bytes)) = size {
                let items = format!(
                    "{} {}",
                    count.separate_with_commas(),
                    if count == 1 { "item" } else { "items" }
                );
                let usage = format_size(Some(bytes));
                summary = summary
                    .tooltip(explorer_tooltip(format!("{status} · {items} · {usage}")))
                    .child("·")
                    .child(
                        div()
                            .id(("location-count", i))
                            .debug_selector(move || format!("location-count-{i}"))
                            .flex_none()
                            .child(items),
                    )
                    .child("·")
                    .child(
                        div()
                            .id(("location-size", i))
                            .debug_selector(move || format!("location-size-{i}"))
                            .flex_none()
                            .child(usage),
                    );
            }
            let name = line()
                .child(
                    div()
                        .id(("location-icon", i))
                        .debug_selector(move || format!("location-icon-{i}"))
                        .flex_none()
                        .w(px(20.))
                        .child(icon),
                )
                .child(
                    heading(location_name(&d.root))
                        .id(("location-title", i))
                        .debug_selector(move || format!("location-title-{i}"))
                        .min_w(px(0.))
                        .whitespace_nowrap()
                        .overflow_hidden(),
                );
            // Both detail lines can use the space under the icon. Reserve just
            // the list and row borders, row padding, checkbox and gap.
            let path_width = width - 4. - 24. - 18. - 8.;
            let contents = column()
                .flex_1()
                .gap(px(2.))
                .child(name)
                .child(
                    path_label(("location-path", i), &d.root, path_width, window, cx)
                        .debug_selector(move || format!("location-path-{i}")),
                )
                .child(summary);
            let selected = d.selected;
            list = list.child(
                self.focusable(("indexed-location", i), Region::OverviewOrLocations, cx)
                    .debug_selector(move || format!("indexed-location-{i}"))
                    .flex()
                    .flex_none()
                    .items_start()
                    .gap(px(8.))
                    .px(px(12.))
                    .py(px(8.))
                    .relative()
                    .when(selected, |row| {
                        row.bg(rgb(SELECTED)).child(
                            div()
                                .absolute()
                                .left(px(0.))
                                .top(px(8.))
                                .bottom(px(8.))
                                .w(px(3.))
                                .rounded_full()
                                .bg(rgb(ACCENT)),
                        )
                    })
                    .hover(move |s| s.bg(rgb(if selected { 0xdbeaf7 } else { BACKGROUND })))
                    .active(|s| s.bg(rgb(BORDER)))
                    .child(
                        div()
                            .id(("select-location", i))
                            .mt(px(1.))
                            .debug_selector(move || format!("select-location-{i}"))
                            .child(check_box(Some(d.selected)))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.select_row(i, true, cx);
                            })),
                    )
                    .child(contents)
                    .on_click(cx.listener(move |this, e: &ClickEvent, _, cx| {
                        let toggle = e.modifiers().control
                            || e.modifiers().platform
                            || matches!(e, ClickEvent::Keyboard(_));
                        this.select_row(i, toggle, cx);
                    })),
            );
        }
        column()
            .bg(rgb(SURFACE))
            .rounded(px(8.))
            .min_h(px(0.))
            .border_1()
            .border_color(rgb(BORDER))
            .child(list)
            .into_any_element()
    }

    fn checkbox(
        &mut self,
        label: &'static str,
        name: &'static str,
        explanation: &'static str,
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
        self.focusable(label, Region::Editor, cx)
            .debug_selector(move || label.to_owned())
            .flex()
            .items_center()
            .gap(px(12.))
            .px(px(12.))
            .py(px(8.))
            .hover(|s| s.bg(rgb(0xf9f9f9)))
            .active(|s| s.bg(rgb(BACKGROUND)))
            .child(check_box(checked))
            .child(
                column()
                    .flex_1()
                    .child(name)
                    .child(secondary().child(explanation)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.change_selected(|rules| *field(rules) = checked != Some(true));
                cx.notify()
            }))
            .into_any_element()
    }

    fn editor(&mut self, width: f32, window: &Window, cx: &mut Context<Self>) -> AnyElement {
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
                    .without_border()
                })
            })
            .clone();
        let selected: Vec<_> = self.drafts.iter().filter(|d| d.selected).collect();
        let count = selected.len();
        let mut folders = group().p(px(12.)).gap(px(8.));
        if let [d] = selected.as_slice() {
            let root = d.root.clone();
            folders = folders.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(heading("Excluded folders"))
                    .child(self.button(
                        cx,
                        "Add folder…",
                        Region::Editor,
                        false,
                        move |this, _, cx| this.choose(Some(root.clone()), None, cx),
                    )),
            );
            if d.rules.excluded.is_empty() {
                folders = folders.child(
                    secondary().child("All subfolders are included unless a rule excludes them."),
                );
            }
            for (i, path) in d.rules.excluded.iter().enumerate() {
                let root = d.root.clone();
                let old = path.clone();
                let remove = old.clone();
                folders = folders.child(
                    line()
                        .child(folder_icon_sized(16.))
                        .child(
                            path_label(("folder", i), &path.0, width - 172., window, cx)
                                .flex_1()
                                .text_color(rgb(TEXT)),
                        )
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
            folders = folders
                .child(heading("Excluded folders"))
                .child(secondary().child("Select one location to change its excluded subfolders."));
        }
        let mut patterns = std::collections::BTreeMap::new();
        for d in selected {
            for p in &d.rules.patterns {
                *patterns.entry(p.clone()).or_insert(0usize) += 1;
            }
        }
        let hidden = group()
            .child(self.checkbox(
                "Exclude hidden files and folders",
                "Hidden files and folders",
                "Skip items marked hidden by the file system.",
                |r| &mut r.hidden,
                cx,
            ))
            .child(div().h(px(1.)).mx(px(12.)).bg(rgb(BORDER)))
            .child(self.checkbox(
                "Exclude dotfiles and dot-directories",
                "Dotfiles and dot-folders",
                "Skip names that start with a period, such as .git.",
                |r| &mut r.dotfiles,
                cx,
            ));
        let mut editor = group().gap(px(8.)).p(px(12.))
            .child(heading("Exclusion patterns"))
            .child(secondary().child("Use *.log for files, node_modules/ for folders, or **/build/*.tmp for paths relative to each location."));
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
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .tooltip(explorer_tooltip(pattern.clone()))
                            .child(pattern.clone()),
                    )
                    .when(n < count, |row| {
                        row.child(
                            secondary()
                                .id(("pattern-scope", i))
                                .debug_selector(move || format!("pattern-scope-{i}"))
                                .child(format!("{n} of {count} locations")),
                        )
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
        let patterns = editor
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w(px(0.))
                            .relative()
                            .h(px(32.))
                            .bg(rgb(SURFACE))
                            .rounded(px(4.))
                            .overflow_hidden()
                            .border_1()
                            .border_color(rgb(BORDER))
                            .pt(px(1.))
                            .child(input.clone())
                            .child(
                                div()
                                    .absolute()
                                    .bottom(px(0.))
                                    .left(px(0.))
                                    .right(px(0.))
                                    .h(px(1.))
                                    .bg(rgb(0x868686))
                                    .when(
                                        input.read(cx).focus_handle(cx).is_focused(window),
                                        |d| d.h(px(2.)).bg(rgb(ACCENT)),
                                    ),
                            ),
                    )
                    .child(self.button(
                        cx,
                        if self.pattern.editing.is_some() {
                            "Save"
                        } else {
                            "Add"
                        },
                        Region::Editor,
                        false,
                        |this, _, cx| this.save_pattern(cx),
                    ))
                    .when(self.pattern.editing.is_some(), |row| {
                        row.child(self.button(
                            cx,
                            "Cancel edit",
                            Region::Editor,
                            false,
                            |this, _, _| this.pattern = PatternEdit::default(),
                        ))
                    }),
            )
            .when_some(self.pattern.error.clone(), |d, error| {
                d.child(
                    secondary()
                        .id("pattern-error")
                        .debug_selector(|| "pattern-error".into())
                        .text_color(rgb(ERROR))
                        .child(error),
                )
            });
        column()
            .flex_none()
            .gap(px(12.))
            .child(
                column()
                    .gap(px(8.))
                    .child(heading("Exclusions"))
                    .child(hidden),
            )
            .child(folders)
            .child(patterns)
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
        self.focusable((id, i), Region::Editor, cx)
            .debug_selector(move || format!("{id}-{i}"))
            .px(px(4.))
            .py(px(2.))
            .flex_none()
            .text_color(rgb(if label == "Remove" { ERROR } else { ACCENT }))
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
            .child(self.button(
                cx,
                "Add location…",
                Region::OverviewOrLocations,
                false,
                |this, _, cx| this.choose(None, None, cx),
            ));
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
                    Region::OverviewOrLocations,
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
                    Region::OverviewOrLocations,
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
        let width = f32::from(window.viewport_size().width);
        let stacked = width < BREAKPOINT;
        let mut scroll = column()
            .id("index-options-scroll")
            .debug_selector(|| "index-options-scroll".into())
            .track_scroll(&self.body)
            .overflow_y_scroll()
            .flex_1()
            .min_h(px(0.))
            .p(px(INSET))
            .when(stacked, |d| d.pt(px(12.)))
            .gap(px(16.));
        let body = if self.drafts.is_empty() {
            scroll = scroll.items_center().justify_center();
            if !enabled || state.error.is_some() {
                scroll = scroll.child(self.overview(state, enabled, window, cx));
            }
            if enabled {
                scroll = scroll.child(column().id("index-empty").debug_selector(|| "index-empty".into())
                    .flex_none().items_center().gap(px(12.)).max_w(px(360.)).text_center()
                    .child(folder_icon_sized(48.))
                    .child(title().child("Search folders faster"))
                    .child(div().text_color(rgb(MUTED)).child(
                        "Add a local drive or folder to search its subfolders faster. Explorer indexes file names only."
                    ))
                    .child(self.button(cx, "Add location…", Region::OverviewOrLocations, true, |this, _, cx| this.choose(None, None, cx))));
            }
            scroll.into_any_element()
        } else {
            let overview = self.overview(state, enabled, window, cx);
            let locations = column()
                .id("locations-pane")
                .debug_selector(|| "locations-pane".into())
                .flex_none()
                .min_h(px(0.))
                .gap(px(8.))
                .when(!stacked, |d| d.w(px(SIDEBAR)))
                .child(heading("Locations"))
                .child(self.locations(state, stacked, window, cx))
                .when(enabled, |d| d.child(self.location_actions(state, cx)));
            let details_width = width
                - 2. * INSET
                - if stacked {
                    0.
                } else {
                    SIDEBAR + 2. * INSET + 1.
                };
            let selected = self
                .drafts
                .iter()
                .filter(|d| d.selected)
                .collect::<Vec<_>>();
            let count = selected.len();
            let mut details = column()
                // Constrain wrapping during GPUI's first layout pass so the measured
                // scroll extent matches the final editor height.
                .w(px(details_width))
                .id("exclusions-pane")
                .debug_selector(|| "exclusions-pane".into())
                .flex_none()
                .gap(px(12.));
            if let [d] = selected.as_slice() {
                details = details.child(
                    column()
                        .child(
                            title()
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .child(location_name(&d.root)),
                        )
                        .child(path_label(
                            "selection-path",
                            &d.root,
                            details_width,
                            window,
                            cx,
                        )),
                );
                if let Some(l) = d.location(state)
                    && l.record.skipped > 0
                {
                    details = details.child(secondary().text_color(rgb(WARNING)).child(format!(
                        "{} entries were skipped on the last scan.",
                        l.record.skipped
                    )));
                }
            } else if count > 1 {
                details = details.child(title().child(format!("{count} locations selected")));
            }
            if enabled {
                if let Some(error) = &self.message {
                    details =
                        details.child(secondary().text_color(rgb(ERROR)).child(error.clone()));
                }
                if primary.is_some() {
                    details = details.child(self.editor(details_width, window, cx));
                } else {
                    details = details.child(group().p(px(12.)).child(heading("Exclusions")).child(
                        secondary().child(if count == 0 {
                            "Select one or more locations to edit exclusions."
                        } else {
                            "Exclusions cannot be edited for active or queued locations."
                        }),
                    ));
                }
            }
            if stacked {
                scroll
                    .child(overview)
                    .child(locations)
                    .child(details)
                    .into_any_element()
            } else {
                column()
                    .flex_1()
                    .min_h(px(0.))
                    .child(
                        overview
                            .px(px(INSET))
                            .py(px(12.))
                            .border_b_1()
                            .border_color(rgb(BORDER)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .min_h(px(0.))
                            .child(locations.my(px(INSET)).mx(px(INSET)))
                            .child(div().flex_none().w(px(1.)).bg(rgb(BORDER)))
                            .child(
                                scroll
                                    .flex_none()
                                    .flex_basis(px(details_width + 2. * INSET))
                                    .child(details),
                            ),
                    )
                    .into_any_element()
            }
        };
        let hint = match primary {
            Some("Rebuild") => "Rebuild to apply your exclusion changes.",
            Some("Refresh") | None => "",
            Some(_) => "Scans use disk resources. Only file names are indexed.",
        };
        let footer = line()
            .flex_none()
            .bg(rgb(0xf9f9f9))
            .border_t_1()
            .border_color(rgb(BORDER))
            .px(px(INSET))
            .py(px(12.))
            .child(secondary().flex_1().min_w(px(0.)).child(hint))
            .child(self.button(cx, "Close", Region::Footer, false, Self::close))
            .when_some(primary, |d, label| {
                d.child(self.button(cx, label, Region::Footer, true, Self::submit))
            });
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
            .bg(rgb(BACKGROUND))
            .text_color(rgb(TEXT))
            .line_height(px(18.))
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
fn completed_index_summary_fits_one_row(cx: &mut gpui::TestAppContext) {
    use crate::settings::{ExplorerSettings, SettingsState};
    let (_temp, source, _monitor) = super::tests::fixture();
    let (tx, _rx) = mpsc::channel();
    let bytes = 186 * 1024 * 1024;
    cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
    cx.set_global(SearchIndexService {
        state: Snapshot {
            locations: vec![Location {
                record: source.record,
                status: Status::Ready,
                sink: None,
                count: 248_391,
                bytes,
            }],
            bytes,
            ..Default::default()
        },
        sender: Some(tx),
        window: None,
    });
    let (_view, cx) = cx.add_window_view(|_, _| Options::default());
    for (width, height) in [(860., 660.), (560., 390.)] {
        cx.simulate_resize(size(px(width), px(height)));
        cx.run_until_parked();
        let icon = cx.debug_bounds("index-status-icon").unwrap();
        assert_eq!(icon.size, size(px(18.), px(18.)));
        let mut right = icon.right();
        for id in ["index-status", "index-count", "index-size"] {
            let bounds = cx.debug_bounds(id).unwrap();
            assert!((bounds.center().y - icon.center().y).abs() <= px(1.));
            assert!(bounds.left() > right && bounds.size.width > px(0.));
            right = bounds.right();
        }
        assert!(right <= px(width - INSET));

        let row = cx.debug_bounds("indexed-location-0").unwrap();
        let checkbox = cx.debug_bounds("select-location-0").unwrap();
        let icon = cx.debug_bounds("location-icon-0").unwrap();
        let title = cx.debug_bounds("location-title-0").unwrap();
        let path = cx.debug_bounds("location-path-0").unwrap();
        let status = cx.debug_bounds("location-status-0").unwrap();
        let count = cx.debug_bounds("location-count-0").unwrap();
        let usage = cx.debug_bounds("location-size-0").unwrap();
        assert!(checkbox.right() < icon.left() && icon.right() < title.left());
        assert_eq!(icon.center().y, title.center().y);
        assert!(title.bottom() <= path.top() && path.bottom() <= status.top());
        assert_eq!(path.left(), icon.left());
        assert_eq!(status.left(), icon.left());
        assert_eq!(status.center().y, count.center().y);
        assert_eq!(status.center().y, usage.center().y);
        assert!(status.right() < count.left() && count.right() < usage.left());
        assert!(usage.right() <= row.right());
        assert!(row.size.height <= px(74.));
    }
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
            phase: "Checking",
            count: 200,
            changes: 3,
            ..Default::default()
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("check-changes").is_none());
    click(cx, "scan-details");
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

#[gpui::test]
fn responsive_locations_and_empty_state(cx: &mut gpui::TestAppContext) {
    use crate::settings::{ExplorerSettings, SettingsState};
    use gpui::AppContext;
    let (tx, rx) = mpsc::channel();
    cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
    cx.set_global(SearchIndexService {
        state: Snapshot::default(),
        sender: Some(tx),
        window: None,
    });
    let (view, cx) = cx.add_window_view(|_, _| Options::default());
    cx.simulate_resize(size(px(860.), px(660.)));
    cx.run_until_parked();
    assert!(cx.debug_bounds("index-empty").is_some());
    assert!(cx.debug_bounds("Add location…").is_some());
    assert!(cx.debug_bounds("exclusions-pane").is_none());

    cx.update_entity(&view, |v, cx| {
        let root = PathBuf::from("long-folder-name".repeat(10));
        v.add(vec![root.join("Documents"), root.join("Projects")], cx);
        v.drafts[0].rules.hidden = false;
        v.drafts[0].rules.patterns.push("*.tmp".into());
        cx.notify();
    });
    for width in [860., 740., 739., 560.] {
        cx.simulate_resize(size(px(width), px(390.)));
        cx.run_until_parked();
        let locations = cx.debug_bounds("locations-pane").unwrap();
        let editor = cx.debug_bounds("exclusions-pane").unwrap();
        if width >= 740. {
            assert_eq!(locations.size.width, px(300.));
            assert!(locations.right() < editor.left());
        } else {
            assert!(locations.bottom() < editor.top());
        }
        assert!(editor.right() <= px(width));
        assert!(cx.debug_bounds("Add folder…").is_none());
        assert!(cx.debug_bounds("pattern-scope-0").is_some());
        assert!(cx.debug_bounds("location-status-0").is_some());
        assert!(cx.debug_bounds("location-count-0").is_none());
        assert!(cx.debug_bounds("location-size-0").is_none());
        assert!(cx.debug_bounds("Start indexing").unwrap().bottom() <= px(390.));
    }
    cx.simulate_resize(size(px(860.), px(660.)));
    cx.run_until_parked();
    let add = cx.debug_bounds("Add").unwrap();
    cx.simulate_click(add.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let error = cx.debug_bounds("pattern-error").unwrap();
    let input = cx.debug_bounds("Add").unwrap();
    assert!(input.top() >= cx.debug_bounds("index-options-scroll").unwrap().top());
    assert!(error.bottom() <= cx.debug_bounds("Close").unwrap().top());
    let hidden = cx.debug_bounds("Exclude hidden files and folders").unwrap();
    cx.simulate_click(hidden.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| {
        assert!(v.drafts.iter().all(|d| d.rules.hidden))
    });
    assert!(rx.try_recv().is_err());
}

#[gpui::test]
fn scan_updates_preserve_split_view_state(cx: &mut gpui::TestAppContext) {
    use crate::settings::{ExplorerSettings, SettingsState};
    use gpui::{AppContext, Modifiers};
    let (tx, rx) = mpsc::channel();
    cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
    cx.set_global(SearchIndexService {
        state: Snapshot {
            build: Some(Progress {
                id: 77,
                phase: "Indexing",
                root: "Active".into(),
                ..Default::default()
            }),
            ..Default::default()
        },
        sender: Some(tx),
        window: None,
    });
    let (view, cx) = cx.add_window_view(|_, _| Options::default());
    cx.simulate_resize(size(px(860.), px(660.)));
    cx.update_entity(&view, |v, cx| {
        v.add(
            (0..12)
                .map(|i| PathBuf::from(format!("Documents-{i}")))
                .collect(),
            cx,
        );
        v.select_row(12, false, cx);
        v.change_selected(|r| r.patterns = (0..20).map(|i| format!("*.{i}")).collect());
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("scan-stats").is_none());
    assert!(cx.debug_bounds("index-build-progress").is_some());
    let pos = cx.debug_bounds("scan-details").unwrap().center();
    cx.simulate_click(pos, Modifiers::default());
    cx.run_until_parked();
    assert!(cx.debug_bounds("scan-stats").is_some());
    let list_offset = cx.read_entity(&view, |v, _| v.rows.offset());
    assert!(list_offset.y < px(0.));
    cx.update(|window, cx| {
        let v = view.read(cx);
        v.pattern
            .input
            .as_ref()
            .unwrap()
            .read(cx)
            .focus_handle(cx)
            .focus(window);
        v.body.scroll_to_bottom();
        window.refresh();
    });
    cx.run_until_parked();
    cx.simulate_input("*.log");
    cx.run_until_parked();
    let editor_offset = cx.read_entity(&view, |v, _| v.body.offset());
    assert!(editor_offset.y < px(0.));
    cx.update_entity(&view, |_, cx| {
        let service = cx.global_mut::<SearchIndexService>();
        let p = service.state.build.as_mut().unwrap();
        p.count = 251;
        p.phase = "Paused";
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("scan-stats").is_some());
    assert!(cx.debug_bounds("Resume").is_some());

    cx.update(|window, cx| {
        let v = view.read(cx);
        assert_eq!(v.rows.offset(), list_offset);
        assert_eq!(v.body.offset(), editor_offset);
        assert_eq!(v.selection(), [PathBuf::from("Documents-11")]);
        let input = v.pattern.input.as_ref().unwrap().read(cx);
        assert!(input.focus_handle(cx).is_focused(window));
        assert_eq!(input.content(), "*.log");
    });
    cx.update_entity(&view, |_, cx| {
        cx.global_mut::<SearchIndexService>()
            .state
            .build
            .as_mut()
            .unwrap()
            .id = 78;
        cx.notify();
    });
    cx.run_until_parked();
    cx.read_entity(&view, |v, _| assert!(v.expanded_scan.is_none()));
    assert!(rx.try_recv().is_err());
}
