use super::super::sorting::compare_file_names;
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
                this.refilter();
                this.table
                    .scroll
                    .scroll_to_item_strict(0, ScrollStrategy::Top);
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
        self.table.query.clear();
        self.refilter();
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

    pub fn refilter(&mut self) {
        use Filter::*;
        let t = &self.table;
        let matcher = super::super::search::SearchMatcher::new(&t.query);
        let mut visible = self.manual_order();
        let mut counts = [0; Filter::ALL.len()];
        let mut totals = [0; Filter::ALL.len()];
        visible.retain(|&i| {
            let item = &self.items[i].entry;
            let found =
                t.query.is_empty() || matcher.matches(&item.name) || matcher.matches(self.after(i));
            let included = self.checked[i];
            let issue = self.has_issue(i);
            let changed = self.after(i) != item.name;
            let row = self.displayed_rows().get(i);
            let mut show = false;
            for filter in Filter::ALL {
                let matches = match filter {
                    All => true,
                    Changed => included && !issue && changed,
                    Unchanged => included && !issue && !changed,
                    Issues => issue,
                    Empty => included && self.after(i).is_empty(),
                    Included => included,
                    Excluded => !included,
                    Files => !item.is_directory_like(),
                    Folders => item.is_directory_like(),
                    Edited => self.overrides.contains_key(&i),
                    Extensions => included && row.is_some_and(|r| r.extension.is_some()),
                    Conflicts => included && row.is_some_and(|r| r.conflict),
                    Automatic => included && row.is_some_and(|r| r.numbered_from.is_some()),
                };
                if matches {
                    totals[filter as usize] += 1;
                }
                if found && matches {
                    counts[filter as usize] += 1;
                    show |= t.filter == filter;
                }
            }
            show
        });
        if let Some((column, desc)) = t.sort {
            let name = |i: usize| match column {
                Sort::Before => self.items[i].entry.name.as_str(),
                Sort::After => self.after(i),
            };
            visible.sort_by(|&a, &b| {
                let order = compare_file_names(name(a), name(b));
                if desc { order.reverse() } else { order }
            });
        }
        if t.grouped {
            visible.sort_by_key(|&i| self.items[i].entry.path.parent());
        }
        if !visible.contains(&t.cursor) {
            let old = t.visible.iter().position(|&i| i == t.cursor).unwrap_or(0);
            self.table.cursor = visible.get(old).or(visible.last()).copied().unwrap_or(0);
        }
        if visible != self.table.visible {
            self.table.reset_range();
        }
        self.table.counts = counts;
        self.table.totals = totals;
        self.table.visible_checked = visible.iter().filter(|&&i| self.checked[i]).count();
        self.table.visible_changed = visible.iter().filter(|&&i| self.changed(i)).count();
        self.table.visible = visible;
    }

    pub fn set_filter(&mut self, filter: Filter) {
        self.table.filter = filter;
        self.refilter();
        self.table.reset_range();
        self.table.cursor = self.table.visible.first().copied().unwrap_or(0);
        self.table
            .scroll
            .scroll_to_item_strict(0, ScrollStrategy::Top);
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
                self.set_filter(f);
                return;
            }
            Refresh => {
                self.refresh_preview(cx);
                return;
            }
            Motion => {
                self.table.motion = !self.table.motion;
                self.transition = None;
                return;
            }
            Group => {
                self.table.grouped = !self.table.grouped;
                self.refilter();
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
                    self.set_filter(super::table::Filter::All);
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
            self.set_filter(Filter::Conflicts);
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
                }
                self.table.reset_range();
                self.update_preview(cx);
            }
            self.table.focus.focus(w);
            cx.notify();
        }
    }
}
