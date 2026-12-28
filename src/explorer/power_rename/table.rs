use super::super::sorting::sort_name_indices;
use super::*;
use gpui::{ClipboardItem, Pixels, Point, ScrollStrategy, UniformListScrollHandle};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum Filter {
    #[default]
    All,
    Changed,
    Unchanged,
    Issues,
    Empty,
    Included,
    Excluded,
    Files,
    Folders,
    Edited,
    Extensions,
    Conflicts,
    Automatic,
}

impl Filter {
    pub const ALL: [Filter; 13] = [
        Self::All,
        Self::Changed,
        Self::Unchanged,
        Self::Issues,
        Self::Empty,
        Self::Included,
        Self::Excluded,
        Self::Files,
        Self::Folders,
        Self::Edited,
        Self::Extensions,
        Self::Conflicts,
        Self::Automatic,
    ];
    pub fn label(self) -> &'static str {
        match self {
            Self::All => "All",
            Self::Changed => "Changed",
            Self::Unchanged => "Unchanged",
            Self::Issues => "Issues",
            Self::Empty => "Empty",
            Self::Included => "Included",
            Self::Excluded => "Excluded",
            Self::Files => "Files",
            Self::Folders => "Folders",
            Self::Edited => "Manual edits",
            Self::Extensions => "Extension changes",
            Self::Conflicts => "Conflicts",
            Self::Automatic => "Auto-numbered",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Sort {
    Before,
    After,
}

#[derive(Clone, Copy)]
pub(super) enum Command {
    Filter(Filter),
    Select(bool),
    Invert,
    Changed,
    ExcludeIssues,
    Resolve,
    ResolveShown,
    ResetAuto,
    JumpConflict(bool),
    CopyIssue(usize),
    ClearEdits,
    ClearShown,
    ResetDividers,
    Toggle(usize),
    Edit(usize),
    Reset(usize),
    CopyBefore(usize),
    CopyAfter(usize),
    CopyPath(usize),
    Location(usize),
    Move(usize, bool),
    Motion,
    Refresh,
    Group,
}

pub(super) struct Menu {
    pub trigger: FocusHandle,
    pub entries: Vec<(String, Command)>,
    pub position: Point<Pixels>,
    pub index: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Divider {
    Sidebar,
    Names,
}

pub(super) struct Table {
    pub focus: FocusHandle,
    pub search: Entity<DialogTextInput>,
    pub edit: Entity<DialogTextInput>,
    pub editing: Option<usize>,
    pub edit_check: Option<Result<batch::EditCheck, String>>,
    pub edit_job: Option<Task<()>>,
    pub query: String,
    pub filter: Filter,
    pub sort: Option<(Sort, bool)>,
    pub grouped: bool,
    // All view and numbering orders refer to the original selection indices.
    pub visible: Vec<usize>,
    pub checked_count: usize,
    pub viewport: std::ops::Range<usize>,
    pub filter_job: Option<Task<()>>,
    pub visible_checked: usize,
    pub visible_changed: usize,
    pub cursor: usize,
    pub anchor: Option<usize>,
    pub baseline: Option<Vec<bool>>,
    pub counts: [usize; Filter::ALL.len()],
    pub totals: [usize; Filter::ALL.len()],
    pub scroll: UniformListScrollHandle,
    pub menu: Option<Menu>,
    pub compact: bool,
    pub differences: bool,
    pub motion: bool,
    pub diffs: HashMap<usize, diff::Difference>,
    pub sidebar: f32,
    pub ratio: f32,
    pub drag: Option<Divider>,
    pub dragging_row: bool,
}

impl Table {
    pub fn new(count: usize, cx: &mut Context<PowerRename>) -> Self {
        let mut input = |placeholder| {
            cx.new(|cx| {
                DialogTextInput::new(
                    String::new(),
                    placeholder,
                    false,
                    cx.focus_handle().tab_stop(true),
                )
                .colors(theme::input_colors)
                .without_border()
            })
        };
        let search = input("Search names or patterns");
        let edit = input("Proposed name");
        cx.observe(&edit, |_, _, cx| cx.notify()).detach();
        cx.observe(&search, |this, input, cx| {
            let query = input.read(cx).content().to_lowercase();
            if this.table.query != query {
                this.table.query = query;
                this.request_filter(true, cx);
                cx.notify();
            }
        })
        .detach();
        Self {
            focus: cx.focus_handle().tab_stop(true),
            search,
            edit,
            editing: None,
            edit_check: None,
            edit_job: None,
            query: String::new(),
            filter: Filter::All,
            sort: None,
            grouped: false,
            visible: (0..count).collect(),
            checked_count: count,
            viewport: 0..0,
            filter_job: None,
            visible_checked: count,
            visible_changed: 0,
            cursor: 0,
            anchor: None,
            baseline: None,
            counts: [0; Filter::ALL.len()],
            totals: [0; Filter::ALL.len()],
            scroll: UniformListScrollHandle::new(),
            menu: None,
            compact: false,
            differences: false,
            motion: true,
            diffs: HashMap::new(),
            sidebar: (layout(cx).sidebar as f32).max(300.),
            ratio: (layout(cx).before_per_mille as f32 / 1000.).clamp(0.22, 0.78),
            drag: None,
            dragging_row: false,
        }
    }

    pub fn row_height(&self, multiple_folders: bool) -> f32 {
        let base = if self.compact { 36. } else { 44. };
        base + if multiple_folders { 16. } else { 0. }
    }

    pub fn reset_range(&mut self) {
        self.anchor = None;
        self.baseline = None;
    }

    pub fn reveal(&self) {
        if let Some(i) = self.visible.iter().position(|i| *i == self.cursor) {
            self.scroll.scroll_to_item(i, ScrollStrategy::Top);
        }
    }
}

impl PowerRename {
    pub fn clear_search(&mut self, cx: &mut Context<Self>) {
        if self.table.query.is_empty() {
            return;
        }
        self.table.query.clear();
        self.request_filter(true, cx);
        self.table.search.update(cx, |input, cx| {
            input.set_content(String::new(), false);
            cx.notify();
        });
    }

    pub fn after(&self, i: usize) -> &str {
        self.displayed_rows()
            .get(i)
            .map_or(&self.items[i].entry.name, |r| &r.name)
    }

    pub fn has_issue(&self, i: usize) -> bool {
        self.checked[i]
            && self
                .displayed_rows()
                .get(i)
                .is_some_and(|r| r.error.is_some() || r.name.is_empty())
    }

    pub fn changed(&self, i: usize) -> bool {
        self.checked[i] && !self.has_issue(i) && self.after(i) != self.items[i].entry.name
    }

    pub fn manual(&self) -> bool {
        self.form.number != Placement::Off
            && !self.form.disabled[6]
            && self.form.sequence.order == Order::Manual
    }

    fn manual_order(&self) -> Vec<usize> {
        let mut order = if self.manual() && self.form.sequence.manual.len() == self.items.len() {
            (*self.form.sequence.manual).clone()
        } else {
            (0..self.items.len()).collect()
        };
        if self.manual() && self.form.sequence.reverse {
            order.reverse();
        }
        order
    }

    pub fn use_preview_order(&mut self, cx: &mut Context<Self>) {
        // Only replace the visible slots so a search never drops hidden files.
        let mut order = if self.manual() {
            self.manual_order()
        } else if let Some(p) = &self.preview {
            p.order.clone()
        } else {
            // A pending sort has no trustworthy hidden slots yet.
            return;
        };
        let mut visible = vec![false; order.len()];
        for &i in &self.table.visible {
            visible[i] = true;
        }
        for (slot, i) in order
            .iter_mut()
            .filter(|slot| visible[**slot])
            .zip(&self.table.visible)
        {
            *slot = *i;
        }
        self.table.reset_range();
        self.form.sequence.manual = Arc::new(order);
        self.form.sequence.order = Order::Manual;
        self.form.sequence.reverse = false;
        self.table.sort = None;
        self.table.grouped = false;
        self.update_preview(cx);
    }

    pub fn move_number(&mut self, i: usize, down: bool, cx: &mut Context<Self>) {
        let Some(pos) = self.table.visible.iter().position(|&j| j == i) else {
            return;
        };
        let dest = if down { pos + 1 } else { pos.saturating_sub(1) };
        if dest == pos || dest >= self.table.visible.len() {
            return;
        }
        self.reorder(i, self.table.visible[dest], cx);
    }

    pub fn drop_number(&mut self, i: usize, slot: usize, cx: &mut Context<Self>) {
        let Some(src) = self.table.visible.iter().position(|&j| j == i) else {
            return;
        };
        let dest = slot.saturating_sub(usize::from(src < slot));
        if let Some(&target) = self.table.visible.get(dest) {
            self.reorder(i, target, cx);
        }
    }

    pub fn reorder(&mut self, i: usize, target: usize, cx: &mut Context<Self>) {
        let position = |id| self.table.visible.iter().position(|&n| n == id);
        let (Some(src), Some(dest)) = (position(i), position(target)) else {
            return;
        };
        if src == dest {
            return;
        }
        self.table.visible.remove(src);
        self.table.visible.insert(dest, i);
        self.table.cursor = i;
        self.use_preview_order(cx);
        self.table.reveal();
    }

    pub fn filter_spec(&self) -> FilterSpec {
        FilterSpec {
            query: self.table.query.clone(),
            filter: self.table.filter,
            sort: self.table.sort,
            grouped: self.table.grouped,
            manual: self.manual().then(|| self.form.sequence.manual.clone()),
            reverse: self.manual() && self.form.sequence.reverse,
        }
    }

    pub fn request_filter(&mut self, search: bool, cx: &mut Context<Self>) {
        if self.items.len() < 2_000 {
            self.refilter();
            self.finish_filter(search);
            return;
        }
        let spec = self.filter_spec();
        let items = self.items.clone();
        let rows = self
            .preview
            .as_ref()
            .map_or(&self.previous_rows, |p| &p.rows)
            .clone();
        let checked = self.checked.clone();
        let overrides = self.overrides.clone();
        // Replacing the task drops stale searches and their results.
        self.table.filter_job = Some(cx.spawn(async move |this, cx| {
            if search {
                cx.background_executor()
                    .timer(Duration::from_millis(65))
                    .await;
            }
            let result = cx
                .background_executor()
                .spawn(async move { spec.run(&items, &rows, &checked, &overrides) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.install_filter(result);
                this.finish_filter(search);
                cx.notify();
            });
        }));
    }

    fn finish_filter(&mut self, search: bool) {
        if search {
            self.table.cursor = self.table.visible.first().copied().unwrap_or(0);
            self.table
                .scroll
                .scroll_to_item_strict(0, ScrollStrategy::Top);
        } else {
            self.table.reveal();
        }
    }

    pub fn refilter(&mut self) {
        let result = self.filter_spec().run(
            &self.items,
            self.displayed_rows(),
            &self.checked,
            &self.overrides,
        );
        self.install_filter(result);
    }

    pub fn install_filter(&mut self, result: FilterResult) {
        self.table.filter_job = None;
        let FilterResult {
            visible,
            counts,
            totals,
            visible_checked,
            visible_changed,
        } = result;
        let t = &self.table;
        if !visible.contains(&t.cursor) {
            let old = t.visible.iter().position(|&i| i == t.cursor).unwrap_or(0);
            self.table.cursor = visible.get(old).or(visible.last()).copied().unwrap_or(0);
        }
        if visible != self.table.visible {
            self.table.reset_range();
        }
        self.table.counts = counts;
        self.table.totals = totals;
        self.table.visible_checked = visible_checked;
        self.table.visible_changed = visible_changed;
        self.table.visible = visible;
    }

    pub fn set_filter(&mut self, filter: Filter, cx: &mut Context<Self>) {
        self.table.filter = filter;
        self.table.reset_range();
        self.request_filter(true, cx);
    }

    pub fn select_row(&mut self, i: usize, extend: bool, cx: &mut Context<Self>) {
        let t = &mut self.table;
        let pos = |index| t.visible.iter().position(|&j| j == index);
        if extend && let (Some(anchor), Some(end)) = (pos(t.anchor.unwrap_or(t.cursor)), pos(i)) {
            t.anchor = Some(t.visible[anchor]);
            let baseline = t.baseline.get_or_insert_with(|| self.checked.clone());
            self.checked.clone_from(baseline);
            let value = self.checked[t.visible[anchor]];
            for &j in &t.visible[anchor.min(end)..=anchor.max(end)] {
                self.checked[j] = value;
            }
        } else {
            self.checked[i] = !self.checked[i];
            t.baseline = None;
            t.anchor = Some(i);
        }
        t.cursor = i;
        self.selection_changed = true;
        self.update_preview(cx);
    }

    pub fn menu(
        &mut self,
        trigger: FocusHandle,
        entries: Vec<(String, Command)>,
        position: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.table.menu = Some(Menu {
            trigger,
            entries,
            position,
            index: 0,
        });
        self.table.focus.focus(w);
        cx.notify();
    }

    pub fn row_menu(
        &mut self,
        i: usize,
        point: Point<Pixels>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use Command::*;
        self.table.reset_range();
        self.table.cursor = i;
        let mut entries = vec![
            (
                if self.checked[i] {
                    "Exclude from rename"
                } else {
                    "Include in rename"
                }
                .into(),
                Toggle(i),
            ),
            ("Edit proposed name…".into(), Edit(i)),
        ];
        if self.overrides.contains_key(&i) {
            entries.push(("Reset proposed name".into(), Reset(i)));
        }
        entries.extend([
            ("Copy original name".into(), CopyBefore(i)),
            ("Copy proposed name".into(), CopyAfter(i)),
            ("Copy full path".into(), CopyPath(i)),
            ("Open item location".into(), Location(i)),
        ]);
        if self.has_issue(i) {
            entries.push(("Copy issue details".into(), CopyIssue(i)));
        }
        if self.manual() {
            entries.push(("Move earlier".into(), Move(i, false)));
            entries.push(("Move later".into(), Move(i, true)));
        }
        self.menu(self.table.focus.clone(), entries, point, w, cx);
    }

    pub fn command(&mut self, action: Command, w: &mut Window, cx: &mut Context<Self>) {
        use Command::*;
        // Bulk actions must never act on the previous search results.
        if self.table.filter_job.is_some()
            && matches!(
                action,
                Select(_) | Invert | Changed | ExcludeIssues | ClearShown | ResolveShown
            )
        {
            return;
        }
        self.selection_changed |= matches!(action, Select(_) | Invert | Changed | ExcludeIssues);
        self.table.reset_range();
        if self.keyboard_focus && self.table.menu.is_some() {
            self.dismiss_menu(w);
        } else {
            self.table.menu = None;
            self.table.focus.focus(w);
        }
        cx.notify();
        match action {
            Filter(f) => {
                self.set_filter(f, cx);
                return;
            }
            Refresh => {
                self.refresh_preview(cx);
                return;
            }
            Motion => {
                if theme::reduce_motion() {
                    return;
                }
                self.table.motion = !self.table.motion;
                self.transition = None;
                return;
            }
            Group => {
                self.table.grouped = !self.table.grouped;
                self.request_filter(false, cx);
                return;
            }
            JumpConflict(back) => {
                self.jump_conflict(back, w, cx);
                return;
            }
            CopyIssue(i) => {
                let error = self
                    .displayed_rows()
                    .get(i)
                    .and_then(|r| r.error.as_deref())
                    .unwrap_or("Empty name");
                cx.write_to_clipboard(ClipboardItem::new_string(format!(
                    "{} → {}\n{error}",
                    self.items[i].entry.name,
                    self.after(i)
                )));
                return;
            }
            CopyBefore(i) | CopyAfter(i) | CopyPath(i) => {
                let entry = &self.items[i].entry;
                let value = match action {
                    CopyBefore(_) => entry.name.clone(),
                    CopyAfter(_) => self.after(i).to_owned(),
                    _ => dialog_address(&entry.path, cx),
                };
                cx.write_to_clipboard(ClipboardItem::new_string(value));
                return;
            }
            Move(i, down) => {
                self.move_number(i, down, cx);
                return;
            }
            Location(i) => {
                let path = self.items[i].entry.path.clone();
                if let Some(owner) = self.owner.upgrade()
                    && let Some(parent) = path.parent()
                {
                    owner.update(cx, |view, cx| {
                        view.navigate_to_directory_with_watcher_selecting(
                            parent.to_path_buf(),
                            super::super::navigation::HistoryMode::Record,
                            vec![path.clone()],
                            cx,
                        )
                    });
                }
                return;
            }
            Edit(i) => {
                let name = self
                    .overrides
                    .get(&i)
                    .cloned()
                    .unwrap_or_else(|| self.after(i).to_owned());
                self.table.cursor = i;
                self.table.editing = Some(i);
                self.table.edit_check = None;
                self.load_edit_check(i, cx);
                self.table.edit.update(cx, |input, cx| {
                    input.set_content(name, true);
                    input.focus_handle(cx).focus(w);
                    cx.notify();
                });
                return;
            }
            Reset(i) => {
                Arc::make_mut(&mut self.form.auto).remove(&i);
                Arc::make_mut(&mut self.overrides).remove(&i);
            }
            ClearShown => {
                let edits = Arc::make_mut(&mut self.overrides);
                for i in &self.table.visible {
                    edits.remove(i);
                }
            }
            ResetDividers => {
                self.table.sidebar = window::SIDEBAR_WIDTH;
                self.table.ratio = 0.5;
                return;
            }
            ClearEdits => Arc::make_mut(&mut self.overrides).clear(),
            Toggle(i) => {
                self.select_row(i, false, cx);
                return;
            }
            Select(value) => {
                for &i in &self.table.visible {
                    self.checked[i] = value;
                }
            }
            Invert => {
                for &i in &self.table.visible {
                    self.checked[i] = !self.checked[i];
                }
            }
            Changed => {
                for &i in &self.table.visible {
                    self.checked[i] = self.changed(i);
                }
            }
            ExcludeIssues => {
                for &i in &self.table.visible {
                    if self.has_issue(i) {
                        self.checked[i] = false;
                    }
                }
            }
            ResetAuto => self.form.auto = Arc::default(),
            Resolve | ResolveShown => {
                let Some(p) = &self.preview else { return };
                let auto = Arc::make_mut(&mut self.form.auto);
                if matches!(action, ResolveShown) {
                    auto.extend(
                        self.table
                            .visible
                            .iter()
                            .copied()
                            .filter(|&i| p.rows[i].conflict),
                    );
                } else {
                    auto.extend(
                        p.rows
                            .iter()
                            .enumerate()
                            .filter_map(|(i, r)| r.conflict.then_some(i)),
                    );
                    self.clear_search(cx);
                    self.set_filter(super::table::Filter::All, cx);
                }
            }
        }
        self.update_preview(cx);
    }

    pub fn dismiss_menu(&mut self, w: &mut Window) {
        if let Some(menu) = self.table.menu.take() {
            menu.trigger.focus(w);
        }
    }

    pub fn jump_conflict(&mut self, back: bool, w: &mut Window, cx: &mut Context<Self>) {
        let total = self.table.totals[Filter::Conflicts as usize];
        if total == 0 {
            return;
        }
        let current = self.table.cursor;
        if !self
            .table
            .visible
            .iter()
            .any(|&i| self.displayed_rows().get(i).is_some_and(|r| r.conflict))
        {
            self.clear_search(cx);
            self.table.filter = Filter::Conflicts;
            // F8 must pick its destination from the new list in this event.
            self.refilter();
        }
        let list = &self.table.visible;
        let n = list.len();
        let start = list.iter().position(|&i| i == current).unwrap_or(if back {
            0
        } else {
            n.saturating_sub(1)
        });
        let dest = (1..=n)
            .map(|step| {
                list[if back {
                    (start + n - step) % n
                } else {
                    (start + step) % n
                }]
            })
            .find(|&i| self.displayed_rows().get(i).is_some_and(|r| r.conflict));
        if let Some(i) = dest {
            self.table.reset_range();
            self.table.cursor = i;
            self.table.focus.focus(w);
            self.table.reveal();
            cx.notify();
        }
    }

    pub fn load_edit_check(&mut self, i: usize, cx: &mut Context<Self>) {
        let Some(preview) = &self.preview else {
            return;
        };
        let changes = preview.changes.clone();
        let worker = self.worker.clone();
        let items = self.items.clone();
        self.table.edit_job = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let mut cache = worker.lock().await;
                    batch::EditCheck::load(&items[i], &changes, &mut cache.snapshots)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.table.editing == Some(i) {
                    this.table.edit_check = Some(result);
                    cx.notify();
                }
            });
        }));
    }

    pub fn finish_edit(&mut self, save: bool, w: &mut Window, cx: &mut Context<Self>) {
        if let Some(i) = self.table.editing
            && save
            && batch::validate_candidate(&self.items[i], self.table.edit.read(cx).content())
                .is_err()
        {
            self.table.edit.read(cx).focus_handle(cx).focus(w);
            cx.notify();
            return;
        }
        self.table.edit_job = None;
        self.table.edit_check = None;
        if let Some(i) = self.table.editing.take() {
            if save {
                let name = self.table.edit.read(cx).content().to_owned();
                Arc::make_mut(&mut self.form.auto).remove(&i);
                Arc::make_mut(&mut self.overrides).insert(i, name);
                if !self.checked[i] {
                    self.history.record_edit(
                        &self.form,
                        &self.overrides,
                        None,
                        cx.background_executor().now(),
                        Some(i),
                    );
                    self.checked[i] = true;
                    self.selection_changed = true;
                }
                self.table.reset_range();
                self.update_preview(cx);
            }
            self.table.focus.focus(w);
            cx.notify();
        }
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct FilterSpec {
    query: String,
    filter: Filter,
    sort: Option<(Sort, bool)>,
    grouped: bool,
    manual: Option<Arc<Vec<usize>>>,
    reverse: bool,
}

pub(super) struct FilterResult {
    visible: Vec<usize>,
    counts: [usize; Filter::ALL.len()],
    totals: [usize; Filter::ALL.len()],
    visible_checked: usize,
    visible_changed: usize,
}

impl FilterSpec {
    pub fn run(
        &self,
        items: &[Source],
        rows: &[batch::Row],
        checked: &[bool],
        overrides: &HashMap<usize, String>,
    ) -> FilterResult {
        use Filter::*;
        let matcher = super::super::search::SearchMatcher::new(&self.query);
        let mut visible = if let Some(indices) = &self.manual
            && indices.len() == items.len()
        {
            (**indices).clone()
        } else {
            (0..items.len()).collect::<Vec<_>>()
        };
        if self.reverse {
            visible.reverse();
        }
        let mut counts = [0; Filter::ALL.len()];
        let mut totals = [0; Filter::ALL.len()];
        let (mut visible_checked, mut visible_changed) = (0, 0);
        let after = |i: usize| {
            rows.get(i)
                .map_or(items[i].entry.name.as_str(), |r| r.name.as_str())
        };
        visible.retain(|&i| {
            let item = &items[i].entry;
            let row = rows.get(i);
            let name = after(i);
            let included = checked[i];
            let issue = included && row.is_some_and(|r| r.error.is_some() || r.name.is_empty());
            let changed = included && !issue && name != item.name;
            let found = matcher.matches(&item.name) || (name != item.name && matcher.matches(name));
            let mut show = false;
            let mut count = |f: Filter| {
                totals[f as usize] += 1;
                if found {
                    counts[f as usize] += 1;
                    show |= f == self.filter;
                }
            };
            count(All);
            count(if included { Included } else { Excluded });
            count(if item.is_directory_like() {
                Folders
            } else {
                Files
            });
            if overrides.contains_key(&i) {
                count(Edited);
            }
            if included {
                if issue {
                    count(Issues);
                } else if changed {
                    count(Changed);
                } else {
                    count(Unchanged);
                }
                if name.is_empty() {
                    count(Empty);
                }
                if let Some(row) = row {
                    if row.extension.is_some() {
                        count(Extensions);
                    }
                    if row.conflict {
                        count(Conflicts);
                    }
                    if row.numbered_from.is_some() {
                        count(Automatic);
                    }
                }
            }
            visible_checked += usize::from(show && included);
            visible_changed += usize::from(show && changed);
            show
        });
        if let Some((column, desc)) = self.sort {
            sort_name_indices(
                &mut visible,
                |i| match column {
                    Sort::Before => items[i].entry.name.as_str(),
                    Sort::After => after(i),
                },
                desc,
            );
        }
        if self.grouped {
            visible.sort_by_key(|&i| items[i].entry.path.parent());
        }
        FilterResult {
            visible,
            counts,
            totals,
            visible_checked,
            visible_changed,
        }
    }
}

pub(super) fn animated_names(
    previous: &[batch::Row],
    next: &[batch::Row],
    visible: &[usize],
    viewport: std::ops::Range<usize>,
    checked: &[bool],
) -> HashMap<usize, String> {
    let mut result = HashMap::new();
    for pos in viewport {
        let Some(&i) = visible.get(pos) else { break };
        if checked[i]
            && let Some(old) = previous.get(i)
            && old.name != next[i].name
        {
            // Cap simultaneous grapheme diffs even in unusually tall windows.
            if result.len() == 64 {
                return HashMap::new();
            }
            result.insert(i, old.name.clone());
        }
    }
    result
}
