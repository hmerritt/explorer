mod access;
mod batch;
mod diff;
mod history;
mod metadata;
mod progress;
#[cfg(test)]
mod rule_tests;
mod rules;
mod sequence;
mod table;
mod text_rules;
mod theme;
mod tokens;
mod window;
pub(super) use batch::{Change, undo};
use sequence::{Order, Restart, Sequence, Style};
use table::Table;
use text_rules::{Anchor, Boundary, Cleanup, Cut, Occurrence, Removal};
use tokens::Fallback;

use super::{
    dialog_placement::DialogPlacement, explorer_fs::ExplorerFs, file_commands::FileOperationUndo,
    portable_devices, remote_dialog::DialogTextInput, remote_fs, view::ExplorerView,
};
use crate::settings::{PowerRenameLayout, SettingsState};
use batch::Preview;

fn layout(cx: &App) -> PowerRenameLayout {
    cx.global::<SettingsState>()
        .value
        .view
        .power_rename_layout
        .unwrap_or(PowerRenameLayout {
            width: 1010,
            height: 690,
            sidebar: window::SIDEBAR_WIDTH as u32,
            before_per_mille: 500,
        })
}

use chrono::{Local, NaiveDateTime};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, ScrollHandle, Task, TitlebarOptions, WeakEntity,
    Window, WindowBounds, WindowDecorations, WindowOptions, prelude::*, px, size,
};
use metadata::Source;
use rules::{Case, DateSource, Placement, Rules, Scope, Substitution};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

fn dialog_address(path: &Path, cx: &App) -> String {
    let settings = &cx.global::<crate::settings::SettingsState>().value;
    super::address_bar::format_address_path(path, crate::settings::settings_address_slash(settings))
}

fn folder_address(path: &Path, cx: &App) -> String {
    dialog_address(path.parent().unwrap(), cx)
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
        let saved = layout(cx);
        let mut dimensions = size(px(saved.width as f32), px(saved.height as f32));
        let screen = parent.display(cx).map(|d| d.bounds());
        if let Some(bounds) = screen {
            dimensions.width = dimensions.width.min(bounds.size.width);
            dimensions.height = dimensions.height.min(bounds.size.height - px(48.));
        }
        dimensions.width = dimensions.width.max(px(560.));
        dimensions.height = dimensions.height.max(px(445.));
        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::centered(dimensions, cx)),
            window_min_size: Some(size(px(560.), px(445.))),
            show: cfg!(test) || cfg!(target_os = "linux"),
            titlebar: Some(TitlebarOptions {
                title: Some("Power Rename".into()),
                ..Default::default()
            }),
            window_decorations: Some(WindowDecorations::Server),
            ..Default::default()
        };
        DialogPlacement::from_window(parent, cx).apply(&mut options);
        if let (Some(screen), Some(WindowBounds::Windowed(b))) =
            (screen, &mut options.window_bounds)
        {
            b.origin.x = b
                .origin
                .x
                .min(screen.right() - b.size.width)
                .max(screen.left());
            b.origin.y = b
                .origin
                .y
                .min(screen.bottom() - b.size.height - px(48.))
                .max(screen.top());
        }
        match cx.open_window(options, move |window, cx| {
            cx.new(|cx| {
                let dialog = PowerRename::new(owner, origin, items, cx);
                #[cfg(not(test))]
                let dialog = {
                    let mut dialog = dialog;
                    dialog.connect_access(window, cx);
                    dialog
                };
                #[cfg(test)]
                let _ = window;
                dialog
            })
        }) {
            Ok(handle) => {
                let _ = handle.update(cx, |_, w, _| w.activate_window());
            }
            Err(e) => self.set_error_notice(format!("Could not open Power Rename: {e}")),
        }
        cx.notify();
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
struct Form {
    // Opted-in rows follow the rules. Only explicit edits freeze a name.
    auto: Arc<HashSet<usize>>,
    removal: Removal,
    cleanup: Cleanup,
    acronyms: bool,
    boundary: Boundary,
    occurrence: Occurrence,
    anchor: Anchor,
    fallback: Fallback,
    utc: bool,
    fixed: bool,
    sequence: Sequence,
    disabled: [bool; 8],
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

const FORMATS: [(&str, &str); 8] = [
    ("YYYY-MM-DD", "%Y-%m-%d"),
    ("YYYYMMDD", "%Y%m%d"),
    ("DD-MM-YYYY", "%d-%m-%Y"),
    ("YYYY-MM-DD HHmmss", "%Y-%m-%d %H%M%S"),
    ("YYYY", "%Y"),
    ("HHmmss", "%H%M%S"),
    ("DD MMM YYYY", "%d %b %Y"),
    ("Custom", ""),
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
    ("break", "", "1"),
    ("left", "", "Delimiter"),
    ("right", "", "End delimiter"),
    ("marker", "", "Match text"),
    ("nth", "1", "1"),
    ("custom_format", "YYYY-MM-DD", "YYYY-MM-DD"),
    ("fixed_date", "", "YYYY-MM-DD HH:mm:ss"),
];

fn numeric_field(id: &str) -> bool {
    matches!(
        id,
        "first"
            | "nth"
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

const SECTION_FIELDS: [&[&str]; 8] = [
    &["pattern", "replacement"],
    &["find", "with", "nth"],
    &[],
    &["first", "last", "from", "to", "left", "right"],
    &["prefix", "insert", "at", "suffix", "marker"],
    &["date_at", "date_sep", "custom_format", "fixed_date"],
    &["num_at", "num_sep", "start", "step", "pad", "break"],
    &[],
];

#[derive(Debug)]
struct FieldIssue {
    field: &'static str,
    message: String,
    incomplete: bool,
    span: Option<std::ops::Range<usize>>,
}

impl FieldIssue {
    fn pattern(text: &str, reason: String) -> Self {
        // Use the parser's UTF-8 offsets, not the caret columns of its
        // pretty-printed error (which can differ for Unicode input).
        let mut issue = Self::new("pattern", reason);
        if let Err(error) = regex_syntax::Parser::new().parse(text) {
            let span = match &error {
                regex_syntax::Error::Parse(e) => e.span(),
                regex_syntax::Error::Translate(e) => e.span(),
                _ => return issue,
            };
            let start = span.start.offset;
            let mut range = start..span.end.offset;
            if range.is_empty() {
                if let Some(next) = text[start..].chars().next() {
                    range.end += next.len_utf8();
                } else if let Some(last) = text[..start].chars().next_back() {
                    range.start -= last.len_utf8();
                }
            }
            let character = text[..range.start].chars().count() + 1;
            issue.message = format!("Character {character} · {}", issue.message);
            issue.span = Some(range);
        }
        issue
    }

    fn new(field: &'static str, message: impl Into<String>) -> Self {
        Self {
            field,
            message: message.into(),
            incomplete: false,
            span: None,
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
            1 => {
                self.occurrence = Occurrence::Global;
                self.boundary = Boundary::Anywhere;
            }
            2 => {
                self.case = Case::Same;
                self.acronyms = false;
            }
            3 => self.removal = Removal::default(),
            4 => self.anchor = Anchor::Position,
            5 => {
                self.date = Placement::Off;
                self.source = DateSource::Now;
                self.format = 0;
                self.fixed = false;
                self.utc = false;
                self.fallback = Fallback::Error;
            }
            6 => {
                self.number = Placement::Off;
                self.sequence = Sequence::default();
            }
            7 => self.cleanup = Cleanup::default(),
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
        // Ignore the hidden range and delimiter fields while removing the entire scope.
        if self.removal.all {
            self.reset(3);
            self.removal.all = true;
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
                    span: None,
                });
            }
        };
        let required = |id: &'static str| {
            if self.text[id].is_empty() {
                Err(FieldIssue::new(id, "Enter a delimiter."))
            } else {
                Ok(())
            }
        };
        if self.removal.cut != Cut::Off {
            required("left")?;
        }
        if self.removal.cut == Cut::Between {
            required("right")?;
        }
        if matches!(self.anchor, Anchor::Before | Anchor::After) && !self.text["insert"].is_empty()
        {
            required("marker")?;
        }
        let mut r = Rules {
            auto: self.auto.clone(),
            removal: self.removal,
            cleanup: self.cleanup,
            acronyms: self.acronyms,
            anchor: self.anchor,
            marker: text("marker"),
            left: text("left"),
            right: text("right"),
            fallback: self.fallback,
            utc: self.date != Placement::Off && self.utc,
            sequence: if self.number == Placement::Off {
                Sequence::default()
            } else {
                self.sequence.clone()
            },
            scope: self.scope,
            case: self.case,
            regex: Substitution::compile(
                &self.text["pattern"],
                text("replacement"),
                false,
                self.match_case,
                self.all,
            )
            .map_err(|e| FieldIssue::pattern(&self.text["pattern"], e))?,
            literal: Substitution::compile_with_boundary(
                &self.text["find"],
                text("with"),
                true,
                self.match_case,
                self.all,
                self.boundary,
            )
            .map_err(|e| FieldIssue::new("find", e))?,
            first: number("first", 0)?,
            last: number("last", 0)?,
            range,
            prefix: text("prefix"),
            insert: text("insert"),
            suffix: text("suffix"),
            position: if self.text["insert"].is_empty()
                || matches!(self.anchor, Anchor::Before | Anchor::After)
            {
                1
            } else {
                position("at")?
            },
            date: self.date,
            source: self.source,
            date_format: if self.date != Placement::Off && self.format == FORMATS.len() - 1 {
                tokens::date_format(&self.text["custom_format"])
                    .map_err(|message| FieldIssue::new("custom_format", message))?
            } else {
                FORMATS[self.format].1.to_owned()
            },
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
        if let Some(rule) = &mut r.literal {
            rule.occurrence = self.occurrence;
            if self.occurrence == Occurrence::Nth {
                rule.nth = position("nth")?;
            }
        }
        if self.date != Placement::Off && self.fixed {
            let value = self.text["fixed_date"].trim();
            r.fixed = Some(
                NaiveDateTime::parse_from_str(value, "%Y-%m-%d %H:%M:%S")
                    .or_else(|_| {
                        chrono::NaiveDate::parse_from_str(value, "%Y-%m-%d")
                            .map(|d| d.and_time(chrono::NaiveTime::MIN))
                    })
                    .map_err(|_| {
                        FieldIssue::new("fixed_date", "Use YYYY-MM-DD or YYYY-MM-DD HH:mm:ss.")
                    })?,
            );
        }
        if self.number != Placement::Off {
            for (field, message) in [
                ("start", "Enter a starting number."),
                ("step", "Enter an increment."),
            ] {
                if self.text[field].trim().is_empty()
                    || matches!(self.text[field].trim(), "-" | "+")
                {
                    return Err(FieldIssue {
                        field,
                        message: message.into(),
                        span: None,
                        incomplete: true,
                    });
                }
            }
            r.start = self.text["start"]
                .trim()
                .parse()
                .map_err(|_| FieldIssue::new("start", "Enter a starting number."))?;
            r.increment = self.text["step"]
                .trim()
                .parse()
                .map_err(|_| FieldIssue::new("step", "Enter an increment."))?;
            if !self.sequence.auto_pad && self.sequence.style == Style::Digits {
                r.pad = number("pad", 0)?;
            }
            if r.pad > 255 {
                return Err(FieldIssue::new("pad", "Use at most 255 digits."));
            }
            if self.sequence.restart == Restart::Character {
                r.break_at = position("break")?;
            }
        }
        Ok(r)
    }
}

#[derive(Default)]
struct PreviewWorker {
    selection: std::sync::Weak<Vec<Source>>,
    snapshots: batch::Snapshots,
    text: batch::TextCache,
}

struct PowerRename {
    access: access::Access,
    owner: WeakEntity<ExplorerView>,
    origin: PathBuf,
    items: Arc<Vec<Source>>,
    worker: Arc<futures::lock::Mutex<PreviewWorker>>,
    multiple_folders: bool,
    checked: Vec<bool>,
    overrides: Arc<HashMap<usize, String>>,
    history: history::History,
    extras: [bool; 12],
    token_target: &'static str,
    table: Table,
    issue: Option<FieldIssue>,
    failure: Option<batch::Report>,
    show_report: bool,
    partial_failure: bool,
    retry_plan: Option<Vec<batch::Change>>,
    last_change_count: usize,
    preview_progress: Option<usize>,
    // Request focus reveal after layout. An expanding group also reveals its first fields.
    reveal_field: Option<bool>,
    now: NaiveDateTime,
    form: Form,
    inputs: HashMap<&'static str, Entity<DialogTextInput>>,
    focus: FocusHandle,
    controls: HashMap<&'static str, FocusHandle>,
    keyboard_focus: bool,
    editor_focus: FocusHandle,
    tab_stops: window::TabStops,
    body: ScrollHandle,
    scroll_drag: Option<(window::scroll::Pane, f32)>,
    sections: [bool; 8],
    // Only a current preview may supply changes to submit(). While recalculating
    // or correcting a rule, retain the previous display rows without its plan.
    preview: Option<Preview>,
    previous_rows: Arc<Vec<batch::Row>>,
    refresh_pending: bool,
    selection_changed: bool,
    previous_feedback: text_rules::Feedback,
    last_extension_notice: Option<String>,
    transition: Option<(Instant, HashMap<usize, String>)>,
    error: Option<String>,
    operation: Option<Arc<progress::Operation>>,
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
                .text_styler(match id {
                    "pattern" => Some(window::pattern_runs),
                    "prefix" | "suffix" | "insert" => Some(window::token_runs),
                    _ => None,
                })
                .pass_vertical_keys(numeric_field(id))
                .colors(theme::input_colors)
                .without_border()
            });
            form.text.insert(id, value.into());
            cx.observe(&input, move |this: &mut Self, input, cx| {
                let value = input.read(cx).content();
                if value != this.form.text[id] && this.operation.is_none() {
                    this.form.text.insert(id, value.to_owned());
                    this.history.record(
                        &this.form,
                        &this.overrides,
                        Some(id),
                        cx.background_executor().now(),
                    );
                    this.update_preview(cx);
                }
            })
            .detach();
            inputs.insert(id, input);
        }
        let multiple_folders = items
            .windows(2)
            .any(|pair| pair[0].entry.path.parent() != pair[1].entry.path.parent());
        // Start pinning local identities immediately, independently of rule
        // validity and the preview debounce. Provider requests remain lazy.
        let items = Arc::new(items);
        let selected = items.clone();
        cx.background_executor()
            .spawn(async move {
                for source in selected.iter() {
                    if Arc::strong_count(&selected) == 1 {
                        break;
                    }
                    source.pin_local();
                }
            })
            .detach();
        let mut view = Self {
            access: Default::default(),
            owner,
            origin,
            table: Table::new(items.len(), cx),
            overrides: Arc::default(),
            history: history::History::new(&form),
            extras: [false; 12],
            token_target: "prefix",
            checked: vec![true; items.len()],
            issue: None,
            failure: None,
            show_report: false,
            partial_failure: false,
            retry_plan: None,
            last_change_count: 0,
            preview_progress: None,
            reveal_field: None,
            items,
            worker: Arc::default(),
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
            scroll_drag: None,
            sections: [false, true, false, false, false, false, false, false],
            preview: None,
            previous_rows: Arc::default(),
            refresh_pending: false,
            selection_changed: false,
            previous_feedback: Default::default(),
            last_extension_notice: None,
            transition: None,
            error: None,
            operation: None,
            job: None,
            initialized: false,
        };
        view.update_preview(cx);
        view
    }

    fn save_layout(&self, w: &Window, cx: &mut App) {
        let mut saved = layout(cx);
        if !w.is_maximized() && !w.is_fullscreen() {
            let size = w.viewport_size();
            saved.width = f32::from(size.width).round() as u32;
            saved.height = f32::from(size.height).round() as u32;
        }
        saved.sidebar = self.table.sidebar.round() as u32;
        saved.before_per_mille = (self.table.ratio * 1000.).round() as u32;
        if saved != layout(cx) {
            crate::settings::set_power_rename_layout(saved, cx);
        }
    }

    fn close(&self, w: &mut Window, cx: &mut App) {
        self.save_layout(w, cx);
        w.remove_window();
    }

    fn refresh_preview(&mut self, cx: &mut Context<Self>) {
        if self.operation.is_some() || self.partial_failure {
            return;
        }
        self.refresh_pending = true;
        self.now = Local::now().naive_local();
        self.update_preview(cx);
    }

    fn update_preview(&mut self, cx: &mut Context<Self>) {
        // The fallback picker excludes the primary date source.
        if self.form.fallback == Fallback::Use(self.form.source) {
            self.form.fallback = Fallback::Error;
        }
        self.history.record(
            &self.form,
            &self.overrides,
            None,
            cx.background_executor().now(),
        );
        if let Some(previous) = self.preview.take() {
            self.previous_rows = previous.rows;
            self.previous_feedback = previous.feedback;
        }
        let selection_changed = std::mem::take(&mut self.selection_changed);
        if selection_changed {
            self.table.checked_count = self.checked.iter().filter(|&&c| c).count();
            self.table.visible_checked = self
                .table
                .visible
                .iter()
                .filter(|&&i| self.checked[i])
                .count();
            self.transition = None;
        }
        if self.issue.take().is_some_and(|issue| issue.span.is_some()) {
            self.inputs["pattern"].update(cx, |input, cx| input.set_diagnostic(None, cx));
        }
        self.error = None;
        self.preview_progress = None;
        let overrides = self.overrides.clone();
        let items = self.items.clone();
        let refresh = self.refresh_pending;
        let filter = self.filter_spec();
        let preview_worker = self.worker.clone();
        let checked = self.checked.clone();
        let now = self.now;
        let form = self.form.clone();
        // Dropping the previous task cancels its timer. A worker already
        // reading remote metadata should also stop after its current request.
        self.job = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(100))
                .await;
            use std::sync::atomic::{AtomicUsize, Ordering};
            let processed = Arc::new(AtomicUsize::new(0));
            let count = processed.clone();
            let slow_target = this.clone();
            let _slow = cx.spawn(async move |cx| {
                cx.background_executor()
                    .timer(Duration::from_millis(180))
                    .await;
                loop {
                    let done = count.load(Ordering::Relaxed);
                    if slow_target
                        .update(cx, |this, cx| {
                            if this.preview_progress != Some(done) {
                                this.preview_progress = Some(done);
                                cx.notify();
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                }
            });
            let active = Arc::new(());
            let worker = Arc::downgrade(&active);
            let result = cx
                .background_executor()
                .spawn(async move {
                    // Serialize preview I/O. A superseded worker yields after its
                    // current request, and queued obsolete workers never read.
                    let mut cache = preview_worker.lock().await;
                    if worker.strong_count() == 0 {
                        return Ok(None);
                    }
                    // F5 replaces the metadata sources. Invalidate their listings
                    // under the same lock, even if the refresh itself was superseded.
                    let items = if refresh {
                        Arc::new(items.iter().map(Source::refreshed).collect())
                    } else {
                        items
                    };
                    let selection = Arc::downgrade(&items);
                    if !cache.selection.ptr_eq(&selection) {
                        cache.selection = selection;
                        cache.snapshots = batch::Snapshots::default();
                        cache.text = Default::default();
                    }
                    let PreviewWorker {
                        text, snapshots, ..
                    } = &mut *cache;
                    let base = (items.len() >= 128).then(|| text.for_rules(&form, &overrides));
                    form.rules().map(|rules| {
                        Preview::generate_cached(
                            &items,
                            &checked,
                            &rules,
                            now,
                            &overrides,
                            batch::PreviewRun {
                                snapshots,
                                text: base,
                                progress: &|n| processed.store(n, Ordering::Relaxed),
                            },
                            || worker.strong_count() == 0,
                        )
                        .map(|preview| {
                            let filtered = filter.run(&items, &preview.rows, &checked, &overrides);
                            (preview, items, filter, filtered)
                        })
                    })
                })
                .await;
            drop(active);
            let _ = this.update(cx, |this, cx| {
                this.preview_progress = None;
                match result {
                    Ok(Some((preview, items, filter, filtered))) => {
                        this.items = items;
                        this.refresh_pending = false;
                        let previous = std::mem::take(&mut this.previous_rows);
                        this.table.diffs.retain(|&i, _| {
                            previous
                                .get(i)
                                .is_some_and(|row| row.name == preview.rows[i].name)
                        });
                        // Retain only the old names needed for this viewport, never the batch.
                        let old = if this.motion() && !selection_changed {
                            table::animated_names(
                                &previous,
                                &preview.rows,
                                &this.table.visible,
                                this.table.viewport.clone(),
                                &this.checked,
                            )
                        } else {
                            HashMap::new()
                        };
                        this.transition =
                            (!old.is_empty()).then(|| (cx.background_executor().now(), old));
                        this.last_change_count = preview.changes.len();
                        this.last_extension_notice
                            .clone_from(&preview.extension_notice);
                        this.preview = Some(preview);
                        if let Some(i) = this.table.editing {
                            this.load_edit_check(i, cx);
                        }
                        if this.filter_spec() == filter {
                            this.install_filter(filtered);
                        } else {
                            this.request_filter(true, cx);
                        }
                    }
                    Ok(None) => return,
                    Err(e) => {
                        if let Some(span) = e.span.clone() {
                            this.inputs["pattern"]
                                .update(cx, |input, cx| input.set_diagnostic(Some(span), cx));
                        }
                        this.error = Some(e.message.clone());
                        this.issue = Some(e);
                        this.request_filter(false, cx);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn loading_message(&self) -> String {
        let total = self.table.checked_count;
        match self.preview_progress {
            Some(n) if n < total => format!("Reading metadata and applying rules · {n} of {total}"),
            Some(_) => "Checking proposed names…".into(),
            None => "Updating preview…".into(),
        }
    }

    fn feedback(&self) -> &text_rules::Feedback {
        self.preview
            .as_ref()
            .map_or(&self.previous_feedback, |p| &p.feedback)
    }

    fn displayed_rows(&self) -> &[batch::Row] {
        self.preview
            .as_ref()
            .map_or(&self.previous_rows, |p| &p.rows)
    }

    fn ready(&self) -> bool {
        self.operation.is_none()
            && !self.partial_failure
            && self.table.filter_job.is_none()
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
        self.focus.focus(window);
        self.table.menu = None;
        self.table.drag = None;
        self.show_report = false;
        let preview = self.preview.take().unwrap();
        self.previous_rows = preview.rows;
        self.previous_feedback = preview.feedback;
        self.transition = None;
        self.failure = None;
        self.retry_plan = None;
        let changes = preview.changes;
        let origin = self.origin.clone();
        let operation = Arc::new(progress::Operation::new(changes.len()));
        self.operation = Some(operation.clone());
        // A single shared snapshot prevents a large batch from flooding the
        // event queue. Fast operations complete before the first progress tick.
        let progress = Arc::downgrade(&operation);
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            while progress.strong_count() > 0 {
                if this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let (changes, result, failure) = cx
                .background_executor()
                .spawn(async move {
                    let result = batch::apply_monitored(&changes, &operation, |_| Ok(()));
                    let report = result.report(&changes);
                    (changes, result, report)
                })
                .await;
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
                    if let Some(report) = &failure {
                        if report.cancelled && !partial {
                            view.set_info_notice(report.summary.clone());
                        } else {
                            view.set_error_notice(format!(
                                "{} · {}",
                                report.summary, report.message
                            ));
                        }
                    } else if changes.len() >= 100 {
                        view.set_success_notice(format!(
                            "Renamed {} items. Use Undo to restore their names.",
                            changes.len()
                        ));
                    }
                    view.emit_filesystem_changed(cx);
                    cx.notify();
                })
            });
            let _ = this.update_in(cx, |this, window, cx| {
                this.operation = None;
                if let Some(message) = failure {
                    // Never repeat a partially rolled back operation using stale paths.
                    this.partial_failure = partial;
                    this.retry_plan = (!partial && !message.cancelled).then_some(changes);
                    this.failure = Some(message);
                    if !partial {
                        this.refresh_preview(cx);
                    }
                    cx.notify();
                } else {
                    this.access.completed(changes.len(), window);
                    this.close(window, cx);
                }
            });
        })
        .detach();
        cx.notify();
    }
}

#[cfg(test)]
pub(super) fn test_provider_photo(path: PathBuf, size: u64) {
    let source = Source::new(super::entry::FileEntry::from_provider(
        path,
        "image.png".into(),
        false,
        Some(size),
        None,
    ));
    assert_eq!(
        source
            .checked_date(DateSource::Taken, NaiveDateTime::default(), false, &|| {
                false
            })
            .unwrap(),
        None
    );
    assert_eq!(source.dimensions(), Some((24, 12)));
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
    let mut outcome = batch::apply(&preview.changes);
    assert_eq!(outcome.failure, None);
    assert_eq!(outcome.undo.len(), 2);
    assert_eq!(undo(&mut outcome.undo).unwrap(), *paths);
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
        open_count(owner, host, 2)
    }

    fn open_count(
        owner: &Entity<ExplorerView>,
        host: &mut VisualTestContext,
        count: usize,
    ) -> VisualTestContext {
        host.update(|_, cx| cx.bind_keys(crate::app::platform_key_bindings()));
        host.update_entity(owner, |view, cx| {
            view.replace_selection_with_indices((0..count).collect());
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
    #[cfg(not(target_os = "windows"))]
    fn displayed_and_copied_paths_keep_native_separators(cx: &mut gpui::TestAppContext) {
        use crate::settings::{ExplorerSettings, SettingsState};
        cx.set_global(SettingsState::for_test(ExplorerSettings::default()));
        let path = Path::new(r"/home/alex/archive/letter\test.txt");
        cx.update(|cx| {
            assert_eq!(folder_address(path, cx), "/home/alex/archive");
            assert_eq!(
                dialog_address(path, cx),
                r"/home/alex/archive/letter\test.txt"
            );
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
    fn large_search_replaces_stale_queries_without_changing_hidden_inclusion(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        // Virtual rows keep this interaction test independent of disk speed.
        cx.update_entity(&dialog, |v, cx| {
            v.items = Arc::new(
                (0..2500)
                    .map(|i| {
                        Source::new(super::super::entry::FileEntry::test(
                            &format!("photo{i}.txt"),
                            false,
                            None,
                            None,
                        ))
                    })
                    .collect(),
            );
            v.checked = vec![true; v.items.len()];
            v.selection_changed = true;
            v.update_preview(cx);
        });
        settle(&mut cx);
        press(&mut cx, "ctrl-f");
        cx.simulate_input("photo");
        cx.executor().advance_clock(Duration::from_millis(30));
        cx.simulate_input("247.");
        cx.update(|w, cx| {
            dialog.update(cx, |v, cx| {
                assert!(v.table.filter_job.is_some());
                v.command(table::Command::Select(false), w, cx);
                assert!(v.checked.iter().all(|&x| x));
            })
        });
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.table.visible, [247]);
            assert!(v.table.filter_job.is_none());
        });
        click(&mut cx, "power-toggle-all");
        cx.read_entity(&dialog, |v, _| {
            assert!(!v.checked[247]);
            assert_eq!(v.table.checked_count, 2499);
            assert!(v.transition.is_none());
        });
    }

    #[gpui::test]
    fn accessible_controls_follow_focus_validation_and_modal_scope(cx: &mut gpui::TestAppContext) {
        use accesskit::{Action, ActionData, ActionRequest, Live, NodeId, Toggled, TreeId};
        let (_temp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        let request = |target_node, action, data| ActionRequest {
            action,
            target_tree: TreeId::ROOT,
            target_node,
            data,
        };
        let find = |v: &PowerRename, name: &str| {
            let tree = v.access.tree.as_ref().unwrap();
            tree.nodes
                .iter()
                .find(|(_, n)| n.label() == Some(name))
                .unwrap_or_else(|| panic!("missing {name}"))
                .clone()
        };
        let section = cx.read_entity(&dialog, |v, _| {
            let tree = v.access.tree.as_ref().unwrap();
            assert_eq!(
                tree.nodes
                    .iter()
                    .map(|(id, _)| id)
                    .collect::<HashSet<_>>()
                    .len(),
                tree.nodes.len()
            );
            let (id, section) = find(v, "Regex");
            assert_eq!(section.is_expanded(), Some(false));
            assert!(section.bounds().is_some());
            assert_eq!(
                find(v, "Include all shown items").1.toggled(),
                Some(Toggled::True)
            );
            assert!(tree.nodes.iter().any(|(node, _)| node.0 >= 100_000));
            id
        });
        press(&mut cx, "f1");
        settle(&mut cx);
        assert!(cx.debug_bounds("keyboard-help").is_some());
        press(&mut cx, "f1");
        cx.update(|w, cx| {
            dialog.update(cx, |v, cx| {
                v.access_action(request(section, Action::Click, None), w, cx)
            })
        });
        settle(&mut cx);
        let pattern = cx.read_entity(&dialog, |v, _| {
            assert_eq!(find(v, "Regex").1.is_expanded(), Some(true));
            find(v, "Match").0
        });
        cx.update(|w, cx| {
            dialog.update(cx, |v, cx| {
                v.access_action(
                    request(
                        pattern,
                        Action::SetValue,
                        Some(ActionData::Value("(".into())),
                    ),
                    w,
                    cx,
                )
            })
        });
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            let tree = v.access.tree.as_ref().unwrap();
            assert_eq!(tree.focus, pattern);
            assert_eq!(find(v, "Match").1.invalid(), Some(accesskit::Invalid::True));
            let status = &tree
                .nodes
                .iter()
                .find(|(id, _)| *id == NodeId(2))
                .unwrap()
                .1;
            assert_eq!(status.live(), Some(Live::Assertive));
            assert!(status.label().unwrap().contains("Character"));
        });
        cx.update(|w, cx| dialog.update(cx, |v, cx| v.command(table::Command::Edit(0), w, cx)));
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert!(
                v.access
                    .tree
                    .as_ref()
                    .unwrap()
                    .nodes
                    .iter()
                    .all(|(id, _)| *id != section)
            );
            assert_eq!(find(v, "Proposed name for a.txt").1.value(), Some("a.txt"));
        });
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
            assert_eq!(previous[&0], "a.txt");
            assert!(!previous.contains_key(&1));
        });
        cx.simulate_input("2");
        cx.executor().advance_clock(Duration::from_millis(60));
        cx.simulate_input("3");
        cx.executor().advance_clock(Duration::from_millis(60));
        cx.dispatch_action(RenameCommit);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.displayed_rows()[0].name, "first.txt");
            assert!(!v.ready() && v.operation.is_none());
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
            assert!(v.error.is_some() && !v.ready() && v.operation.is_none());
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
            assert!(!v.ready() && v.operation.is_none());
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
    fn initial_rules_fit_and_match_options_follow_both_fields(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_resize(size(px(1010.), px(690.)));
        settle(&mut cx);
        let body = cx.debug_bounds("power-rename-rules").unwrap();
        let first = cx.debug_bounds("Regex").unwrap();
        let last = cx.debug_bounds("Numbering").unwrap();
        assert!(
            first.top() >= body.top() && last.bottom() <= body.bottom(),
            "{first:?} {last:?} {body:?}"
        );
        assert!(
            cx.debug_bounds("Match options").unwrap().bottom()
                <= cx.debug_bounds("power-rename-with").unwrap().top()
        );
        cx.simulate_keystrokes("tab");
        cx.update(|w, cx| {
            assert!(
                dialog.read(cx).inputs["with"]
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(w)
            )
        });
        cx.simulate_keystrokes("tab");
        cx.update(|w, cx| assert!(dialog.read(cx).controls["Match options"].is_focused(w)));
        press(&mut cx, "enter");
        assert!(cx.debug_bounds("occ-last").is_some());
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
            assert!(v.operation.is_none());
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
    fn manual_history_restores_auto_inclusion_and_history_focus(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        click(&mut cx, "power-row-0");
        press(&mut cx, "f2");
        cx.simulate_input("new.txt");
        press(&mut cx, "enter");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.after(0), "new.txt");
            assert_eq!(v.checked, [true, true]);
        });
        click(&mut cx, "power-row-1");
        click(&mut cx, "undo-rule");
        cx.update(|w, cx| {
            let v = dialog.read(cx);
            assert_eq!(v.checked, [false, false]);
            assert!(v.overrides.is_empty());
            assert!(v.controls["redo-rule"].is_focused(w));
        });
        press(&mut cx, "enter");
        settle(&mut cx);
        cx.update(|w, cx| {
            let v = dialog.read(cx);
            assert_eq!(v.checked, [true, false]);
            assert!(v.controls["undo-rule"].is_focused(w));
            assert_eq!(v.table.counts[table::Filter::Edited as usize], 1);
        });
        click(&mut cx, "summary-edited");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.visible, [0]));
        click(&mut cx, "manual-name-0");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.editing, Some(0)));
        click(&mut cx, "edit-reset");
        cx.read_entity(&dialog, |v, _| {
            assert!(v.overrides.is_empty());
            assert_eq!(v.after(0), "a.txt");
            assert!(v.checked[0]);
        });
    }

    #[gpui::test]
    fn shift_ranges_shrink_reverse_and_restore_mixed_states(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["a", "b", "c", "d", "e"]);
        let mut cx = open_count(&owner, host, 5);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        click(&mut cx, "power-row-3");
        click(&mut cx, "power-row-1");
        press(&mut cx, "shift-end");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.checked, [true, false, false, false, false])
        });
        press(&mut cx, "shift-up");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.checked, [true, false, false, false, true])
        });
        press(&mut cx, "shift-home");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.checked, [false, false, true, false, true])
        });
        press(&mut cx, "end");
        press(&mut cx, "shift-home");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert_eq!(v.checked, [true; 5]));
    }

    #[gpui::test]
    fn natural_sort_filtered_order_and_manual_drop_preserve_hidden_slots(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_tmp, owner, host) = test_view_entity(cx, &["a2.png", "a10.png", "b.txt", "c.png"]);
        let mut cx = open_count(&owner, host, 4);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.update_entity(&dialog, |v, cx| {
            v.form.number = Placement::Suffix;
            v.form.sequence.order = Order::Name;
            v.form.sequence.reverse = true;
            v.update_preview(cx);
        });
        settle(&mut cx);
        click(&mut cx, "Before");
        press(&mut cx, "ctrl-f");
        cx.simulate_input("*.png");
        settle(&mut cx);
        cx.update_entity(&dialog, |v, cx| {
            assert_eq!(v.table.visible, [0, 1, 3]);
            assert_eq!(v.table.counts[table::Filter::Changed as usize], 3);
            assert_eq!(v.table.totals[table::Filter::Changed as usize], 4);
            assert_eq!(v.preview.as_ref().unwrap().order, [3, 2, 1, 0]);
            v.use_preview_order(cx);
        });
        settle(&mut cx);
        cx.update_entity(&dialog, |v, cx| {
            assert_eq!(*v.form.sequence.manual, [0, 2, 1, 3]);
            v.drop_number(0, 3, cx);
        });
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(*v.form.sequence.manual, [1, 2, 3, 0])
        });
        click(&mut cx, "show-all");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.visible, [1, 2, 3, 0]));
        let grip = cx.debug_bounds("number-grip-0").unwrap().center();
        let first = cx.debug_bounds("power-row-1").unwrap();
        let dest = gpui::point(grip.x, first.top() + px(5.));
        cx.simulate_mouse_move(grip, None, Modifiers::default());
        cx.simulate_mouse_down(grip, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(
            grip - gpui::point(px(0.), px(10.)),
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_move(dest, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_mouse_up(dest, MouseButton::Left, Modifiers::default());
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.table.visible, [0, 1, 2, 3]);
            assert_eq!(v.checked, [true; 4]);
        });
        press(&mut cx, "alt-down");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.visible, [1, 0, 2, 3]));
    }

    #[gpui::test]
    fn opening_pins_sources_before_the_first_rule_and_f5_keeps_the_original(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        let a = tmp.path().join("a.txt");
        std::fs::rename(&a, tmp.path().join("old.txt")).unwrap();
        std::fs::write(&a, "file").unwrap();
        cx.update_entity(&dialog, |v, cx| {
            v.form.text.insert("prefix", "copy-".into());
            v.sync_inputs(cx);
        });
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            let p = v.preview.as_ref().unwrap();
            if p.errors == 0 {
                assert!(batch::apply(&p.changes).failure.is_some());
            }
        });
        press(&mut cx, "f5");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert!(!v.ready());
            assert!(v.has_issue(0));
        });
        assert!(a.is_file() && tmp.path().join("b.txt").is_file());
    }

    #[gpui::test]
    fn scrollbars_appear_for_overflow_and_layout_survives_close(cx: &mut gpui::TestAppContext) {
        let names = (0..32).map(|i| format!("file{i}.txt")).collect::<Vec<_>>();
        let (_tmp, owner, host) =
            test_view_entity(cx, &names.iter().map(String::as_str).collect::<Vec<_>>());
        let mut cx = open_count(&owner, host, names.len());
        cx.simulate_resize(size(px(970.), px(550.)));
        settle(&mut cx);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.update_entity(&dialog, |v, cx| {
            v.sections.fill(true);
            v.table.sidebar = 340.;
            v.table.ratio = 0.4;
            cx.notify();
        });
        settle(&mut cx);
        assert!(cx.debug_bounds("rules-scrollbar").is_some());
        assert!(cx.debug_bounds("preview-scrollbar").is_some());
        let bar = cx.debug_bounds("rules-scrollbar").unwrap();
        let start = gpui::point(bar.center().x, bar.top() + px(24.));
        let end = bar.center();
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert!(v.body.offset().y < px(-30.));
            assert!(v.scroll_drag.is_none());
        });
        click(&mut cx, "preview-scrollbar");
        cx.read_entity(&dialog, |v, _| {
            assert!(v.table.scroll.0.borrow().base_handle.offset().y < px(0.))
        });
        click(&mut cx, "power-cancel");
        let mut reopened = open_dialog(&owner, host);
        reopened.update(|w, cx| {
            let v = w.root::<PowerRename>().unwrap().unwrap();
            let table = &v.read(cx).table;
            assert_eq!(table.sidebar, 340.);
            assert_eq!(table.ratio, 0.4);
            assert_eq!(layout(cx).width, 970);
            assert_eq!(layout(cx).height, 550);
        });
        assert!(reopened.debug_bounds("preview-scrollbar").is_none());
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
    fn live_edit_validation_blocks_invalid_names_and_warns_on_extension_changes(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.update(|w, cx| dialog.update(cx, |v, cx| v.command(table::Command::Edit(0), w, cx)));
        settle(&mut cx);
        cx.simulate_input("bad:name");
        settle(&mut cx);
        assert!(cx.debug_bounds("edit-disabled").is_some());
        assert!(cx.debug_bounds("edit-save").is_none());
        press(&mut cx, "enter");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.table.editing, Some(0));
            assert!(v.overrides.is_empty());
            let check = v.table.edit_check.as_ref().unwrap().as_ref().unwrap();
            assert!(check.conflict("b.txt").is_some());
            assert!(check.conflict("a.txt").is_none());
        });
        let select_all = if cfg!(target_os = "macos") {
            "cmd-a"
        } else {
            "ctrl-a"
        };
        press(&mut cx, select_all);
        cx.simulate_input("different.png");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, cx| {
            assert_eq!(v.table.edit.read(cx).content(), "different.png");
        });
        click(&mut cx, "edit-save");
        assert!(cx.debug_bounds("extension-notice").is_some());
        click(&mut cx, "extension-notice");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.table.visible, [0]);
            assert_eq!(v.after(0), "different.png");
            assert!(v.ready());
        });
        assert!(tmp.path().join("a.txt").is_file());
        click(&mut cx, "extension-notice");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.visible, [0, 1]));
    }

    #[gpui::test]
    fn enter_advances_find_menu_escape_restores_focus_and_conflicts_wrap(
        cx: &mut gpui::TestAppContext,
    ) {
        let (tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_input("a");
        settle(&mut cx);
        press(&mut cx, "enter");
        settle(&mut cx);
        cx.update(|w, cx| {
            assert!(
                dialog.read(cx).inputs["with"]
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(w)
            )
        });
        assert!(tmp.path().join("a.txt").is_file());
        click(&mut cx, "preview-filter");
        press(&mut cx, "escape");
        settle(&mut cx);
        cx.update(|w, cx| assert!(dialog.read(cx).controls["preview-filter"].is_focused(w)));
        press(&mut cx, "enter");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert!(v.table.menu.is_some()));
        press(&mut cx, "enter");
        settle(&mut cx);
        cx.update(|w, cx| {
            let v = dialog.read(cx);
            assert!(v.table.menu.is_none());
            assert!(v.controls["preview-filter"].is_focused(w));
        });
        cx.update_entity(&dialog, |v, cx| {
            v.form.removal.all = true;
            v.form.text.insert("prefix", "Photo".into());
            v.sync_inputs(cx);
        });
        settle(&mut cx);
        press(&mut cx, "f8");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.cursor, 1));
        press(&mut cx, "shift-f8");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert_eq!(v.table.cursor, 0));
        click(&mut cx, "resolve");
        cx.read_entity(&dialog, |v, _| {
            assert!(v.ready());
            assert_eq!(v.after(1), "Photo (2).txt");
            assert!(v.overrides.is_empty());
            assert_eq!(v.table.totals[table::Filter::Automatic as usize], 1);
        });
        click(&mut cx, "undo-rule");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.preview.as_ref().unwrap().errors, 2)
        });
        click(&mut cx, "redo-rule");
        cx.read_entity(&dialog, |v, _| assert!(v.ready()));
    }

    #[gpui::test]
    fn explicit_shortcut_applies_from_find_without_advancing(cx: &mut gpui::TestAppContext) {
        let (tmp, owner, host) = test_view_entity(cx, &["img_a.txt", "img_b.txt"]);
        let mut cx = open_dialog(&owner, host);
        cx.simulate_input("img_");
        settle(&mut cx);
        // Submission closes the window on key down.
        cx.simulate_keystrokes(if cfg!(target_os = "macos") {
            "cmd-enter"
        } else {
            "ctrl-enter"
        });
        settle(&mut cx);
        assert!(tmp.path().join("a.txt").is_file());
        assert!(tmp.path().join("b.txt").is_file());
    }

    #[gpui::test]
    fn capture_and_token_buttons_insert_at_the_remembered_caret(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_resize(size(px(1080.), px(1480.)));
        settle(&mut cx);
        click(&mut cx, "Regex");
        click(&mut cx, "power-rename-pattern");
        cx.simulate_input("(a)");
        settle(&mut cx);
        press(&mut cx, "enter");
        cx.simulate_input("xy");
        press(&mut cx, "left");
        settle(&mut cx);
        click(&mut cx, "capture-1");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.after(0), "xay.txt"));
        click(&mut cx, "Regex");
        click(&mut cx, "Add");
        click(&mut cx, "power-rename-suffix");
        cx.simulate_input("AB");
        press(&mut cx, "left");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert_eq!(v.token_target, "suffix"));
        click(&mut cx, "Insert a token");
        click(&mut cx, "{index}");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.form.text["suffix"], "A{index}B")
        });
    }

    #[gpui::test]
    fn progress_keeps_preview_visible_and_blocks_edits_until_rollback(
        cx: &mut gpui::TestAppContext,
    ) {
        use progress::{Operation, Stage};
        let (_tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_input("a");
        settle(&mut cx);
        let op = Arc::new(Operation::since(
            20,
            Instant::now() - Duration::from_secs(4),
        ));
        op.update(Stage::Preparing, 5, 10, "a.txt");
        cx.update(|w, cx| {
            dialog.update(cx, |v, cx| {
                v.focus.focus(w);
                v.operation = Some(op.clone());
                cx.notify();
            })
        });
        settle(&mut cx);
        assert!(cx.debug_bounds("rename-progress").is_some());
        assert!(cx.debug_bounds("temporary-moves").is_some());
        assert!(cx.debug_bounds("cancel-operation").is_some());
        assert!(cx.debug_bounds("power-row-0").is_some());
        click(&mut cx, "reset-all");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.form.text["find"], "a"));
        press(&mut cx, "tab");
        cx.update(|w, cx| assert!(dialog.read(cx).controls["cancel-operation"].is_focused(w)));
        press(&mut cx, "escape");
        assert!(op.cancelled());
        op.update(Stage::Restoring, 0, 5, "a.txt");
        cx.update_entity(&dialog, |_, cx| cx.notify());
        settle(&mut cx);
        assert!(cx.debug_bounds("cancel-operation").is_none());
        assert!(cx.debug_bounds("rename-progress").is_some());
    }

    #[gpui::test]
    fn preview_motion_toggle_preserves_persistent_differences(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        click(&mut cx, "differences");
        cx.update(|w, cx| dialog.update(cx, |v, cx| v.command(table::Command::Motion, w, cx)));
        click(&mut cx, "power-rename-find");
        cx.simulate_input("a");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| {
            assert!(v.transition.is_none() && v.table.differences);
            assert_eq!(v.after(0), ".txt");
            assert_eq!(v.table.diffs[&0].before, vec![0..1]);
        });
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
        click(&mut cx, "view-report");
        cx.read_entity(&dialog, |v, _| {
            assert!(v.show_report);
            let report = v.failure.as_ref().unwrap();
            assert!(report.summary.contains("No moves recorded"));
            assert!(report.details.join("\n").contains("already exists"));
        });
        click(&mut cx, "view-report");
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
        click(&mut cx, "compact");
        click(&mut cx, "extension");
        cx.update_entity(&dialog, |v, cx| {
            v.form.text.insert("find", "jpg".into());
            v.sync_inputs(cx);
        });
        settle(&mut cx);
        let warning = cx.debug_bounds("extension-notice").unwrap();
        let row = cx.debug_bounds("power-row-0").unwrap();
        assert!(
            warning.bottom() <= row.top() && row.bottom() < footer.top(),
            "{warning:?} {row:?} {footer:?}"
        );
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
    fn rule_history_groups_typing_and_restores_paused_and_reset_rules(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_tmp, owner, host) = test_view_entity(cx, &["IMG_1.txt", "IMG_2.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_input("IMG");
        settle(&mut cx);
        cx.simulate_input("_");
        settle(&mut cx);
        click(&mut cx, "undo-rule");
        cx.read_entity(&dialog, |v, cx| {
            assert_eq!(v.form.text["find"], "");
            assert_eq!(v.inputs["find"].read(cx).content(), "");
        });
        click(&mut cx, "redo-rule");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.after(0), "1.txt"));
        click(&mut cx, "enable-replace");
        click(&mut cx, "reset-all");
        click(&mut cx, "undo-rule");
        cx.read_entity(&dialog, |v, _| assert!(v.form.disabled[1]));
        press(&mut cx, "ctrl-z");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert_eq!(v.after(1), "2.txt"));
        press(&mut cx, "ctrl-y");
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert_eq!(v.after(1), "IMG_2.txt"));
    }

    #[gpui::test]
    fn token_picker_and_cleanup_apply_in_card_order(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["IMG_01.png", "IMG_02.png"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_resize(size(px(1100.), px(1400.)));
        settle(&mut cx);
        click(&mut cx, "Clean up");
        click(&mut cx, "clean-underscores");
        click(&mut cx, "clean-zeroes");
        click(&mut cx, "Add");
        click(&mut cx, "Insert a token");
        click(&mut cx, "target-suffix");
        click(&mut cx, "{index:000}");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.form.text["suffix"], "{index:000}");
            assert_eq!(v.after(0), "IMG 1001.png");
        });
        click(&mut cx, "enable-clean");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.after(0), "IMG_01001.png"));
    }

    #[gpui::test]
    fn manual_numbering_can_follow_preview_and_undo_reordering(cx: &mut gpui::TestAppContext) {
        let (_tmp, owner, host) = test_view_entity(cx, &["apple.txt", "ball.txt"]);
        let mut cx = open_dialog(&owner, host);
        let dialog = cx.update(|w, _| w.root::<PowerRename>().unwrap().unwrap());
        cx.simulate_resize(size(px(1100.), px(1450.)));
        settle(&mut cx);
        click(&mut cx, "Numbering");
        click(&mut cx, "num-suffix");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.feedback().numbers, ["1", "2"]));
        assert!(cx.debug_bounds("number-example").unwrap().size.width > px(180.));
        click(&mut cx, "Before");
        click(&mut cx, "Before");
        click(&mut cx, "Numbering order");
        click(&mut cx, "use-preview");
        cx.read_entity(&dialog, |v, _| {
            assert_eq!(v.table.visible, [1, 0]);
            assert_eq!(v.after(0), "apple-2.txt");
        });
        cx.update_entity(&dialog, |v, cx| v.reorder(0, 1, cx));
        settle(&mut cx);
        cx.read_entity(&dialog, |v, _| assert_eq!(v.after(0), "apple-1.txt"));
        click(&mut cx, "undo-rule");
        cx.read_entity(&dialog, |v, _| assert_eq!(v.after(1), "ball-1.txt"));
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
