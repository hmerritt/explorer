use super::*;
use crate::explorer::{
    search_index::{self, PAGE, SearchIndexService, Source},
    selection::SelectionEdge,
};
use futures::channel::oneshot;

#[derive(Clone, Copy, PartialEq)]
pub(in crate::explorer) enum Demand {
    More,
    Previous,
    Home,
    ExtendHome,
    Sort,
    SelectAll,
    End,
    ExtendEnd,
}

pub(super) struct IndexedResults {
    source: Source,
    ids: Option<Arc<Vec<i64>>>,
    start: usize,
    next: usize,
    grid_shift: isize,
    pending: Option<Demand>,
    loading: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::explorer) enum IndexNotice {
    Exclusions,
    Incomplete,
}

pub(in crate::explorer) struct IndexSummary {
    pub total: Option<usize>,
    pub loading: bool,
    pub notice: Option<IndexNotice>,
}

impl IndexedResults {
    fn satisfied(&self, demand: Demand) -> bool {
        let Some(ids) = &self.ids else { return false };
        match demand {
            Demand::More | Demand::End => self.next >= ids.len(),
            Demand::Previous | Demand::Home => self.start == 0,
            _ => self.start == 0 && self.next >= ids.len(),
        }
    }
}

impl ExplorerView {
    pub(in crate::explorer) fn observe_index(&self, cx: &mut Context<Self>) {
        if let Some(service) = cx.try_global::<SearchIndexService>() {
            let mut revision = service.revision();
            cx.observe_global::<SearchIndexService>(move |view, cx| {
                let latest = cx.global::<SearchIndexService>().revision();
                if revision != latest {
                    revision = latest;
                    // Do not disrupt an operation on selected rows, or restart a
                    // broad query for each event while its IDs are being read.
                    if view
                        .search
                        .indexed
                        .as_ref()
                        .is_some_and(|s| s.ids.is_some() && !s.loading)
                        && view.selection.selected_indices.is_empty()
                        && !view.has_background_operation()
                        && view.entries.len() <= PAGE
                        && view.recursive_file_sort_override.is_none()
                    {
                        view.refresh_search_rows(cx);
                    }
                }
                cx.notify()
            })
            .detach();
        }
    }

    pub(in crate::explorer) fn index_summary(&self) -> Option<IndexSummary> {
        let results = self.search.indexed.as_ref()?;
        let total = results
            .ids
            .as_ref()
            .map(|ids| ids.len().saturating_sub(results.next) + results.start + self.entries.len());
        Some(IndexSummary {
            total,
            loading: results.loading,
            notice: if results.source.stale {
                Some(IndexNotice::Incomplete)
            } else if results.source.filtered {
                Some(IndexNotice::Exclusions)
            } else {
                None
            },
        })
    }

    pub(in crate::explorer) fn search_live(&mut self, cx: &mut Context<Self>) {
        self.search.recursive_cache = None;
        self.search.force_live = true;
        self.schedule_recursive_search(cx);
        cx.notify();
    }

    fn current_index_query(&self, generation: u64) -> bool {
        self.search.recursive_generation == generation
            && self.search.recursive_enabled
            && self.search.indexed.as_ref().is_some_and(|r| {
                r.source.root == self.path && r.source.visibility == self.entry_visibility()
            })
    }

    pub(super) fn start_index_query(&mut self, source: Source, cx: &mut Context<Self>) {
        let generation = self.search.recursive_generation;
        let query = self.search.content.clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.search.recursive_cancel = Some(cancel.clone());
        self.search.recursive_cache = None;
        self.search.indexed = Some(IndexedResults {
            source: source.clone(),
            ids: None,
            start: 0,
            next: 0,
            grid_shift: 0,
            pending: None,
            loading: false,
        });
        self.search.recursive_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(30))
                .await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let (first, rx) = oneshot::channel();
            let worker = source.clone();
            let task = cx.background_executor().spawn(async move {
                worker.search(&query, cancel, |entries| {
                    let _ = first.send(entries);
                })
            });
            if let Ok(entries) = rx.await {
                let _ = this.update(cx, |view, cx| {
                    if !view.current_index_query(generation) {
                        return;
                    }
                    view.search.recursive_status = RecursiveSearchStatus::Idle;
                    view.entries = entries;
                    view.filter_pending_deleted_entries();
                    view.invalidate_visible_entries();
                    cx.notify();
                });
            }
            let result = task.await;
            let _ = this.update(cx, |view, cx| {
                if !view.current_index_query(generation) {
                    return;
                }
                let ids = match result {
                    Ok(ids) => ids,
                    Err(e) => {
                        eprintln!("Indexed search failed: {e}");
                        if !e.is::<std::io::Error>() {
                            search_index::failed(cx, &source);
                        }
                        view.search_live(cx);
                        return;
                    }
                };
                let state = view.search.indexed.as_mut().unwrap();
                state.next = ids.len().min(PAGE);
                state.ids = Some(Arc::new(ids));
                view.search.recursive_status = RecursiveSearchStatus::Idle;
                view.continue_index_query(cx);
                cx.notify();
            });
        }));
    }

    pub(in crate::explorer) fn index_grid_shift(&mut self) -> isize {
        self.search
            .indexed
            .as_mut()
            .map_or(0, |s| std::mem::take(&mut s.grid_shift))
    }

    pub(in crate::explorer) fn prefetch_index(
        &mut self,
        start: usize,
        end: usize,
        cx: &mut Context<Self>,
    ) {
        if start < PAGE / 2
            && self
                .search
                .indexed
                .as_ref()
                .is_some_and(|s| s.start > 0 && !s.loading && s.pending.is_none())
            && self
                .scrollbar_metrics()
                .is_some_and(|metrics| metrics.scroll_top < self.entry_row_height() * PAGE as f32)
        {
            self.request_index_rows(Demand::Previous, cx);
            return;
        }
        if end + PAGE / 2 >= self.entries.len()
            && self
                .search
                .indexed
                .as_ref()
                .is_some_and(|s| !s.loading && s.pending.is_none())
        {
            self.request_index_rows(Demand::More, cx);
        }
    }

    pub(in crate::explorer) fn request_index_rows(
        &mut self,
        demand: Demand,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(state) = &mut self.search.indexed else {
            return false;
        };
        if state.satisfied(demand) && !state.loading {
            return false;
        }
        state.pending = Some(demand);
        self.continue_index_query(cx);
        true
    }

    fn continue_index_query(&mut self, cx: &mut Context<Self>) {
        let Some(state) = &mut self.search.indexed else {
            return;
        };
        if state.loading {
            return;
        }
        let Some(ids) = state.ids.clone() else { return };
        let Some(demand) = state.pending.take() else {
            return;
        };
        if state.satisfied(demand) {
            match demand {
                Demand::SelectAll => self.select_all_entries(),
                Demand::End => self.select_edge(SelectionEdge::End),
                Demand::ExtendEnd => self.extend_selection_to_edge(SelectionEdge::End),
                Demand::Sort => {
                    if !self.schedule_listing(cx) {
                        let selected = self.selected_paths();
                        if let Some(sort) = self.recursive_file_sort_override {
                            sort_entries(&mut self.entries, sort)
                        }
                        self.invalidate_visible_entries();
                        self.restore_selection_from_paths(&selected)
                    }
                }
                Demand::Home => self.select_edge(SelectionEdge::Home),
                Demand::ExtendHome => self.extend_selection_to_edge(SelectionEdge::Home),
                Demand::Previous | Demand::More => {}
            }
            return;
        }
        let total = ids.len();
        let (start, end) = match demand {
            Demand::Previous => (state.start.saturating_sub(PAGE), state.start),
            Demand::More => (state.next, (state.next + PAGE).min(total)),
            Demand::Home => (0, PAGE.min(total)),
            Demand::End => (total.saturating_sub(PAGE), total),
            _ => (0, total),
        };
        state.loading = true;
        if !matches!(demand, Demand::More | Demand::Previous) {
            state.pending = Some(demand)
        }
        let source = state.source.clone();
        let cancel = self.search.recursive_cancel.clone().unwrap();
        let generation = self.search.recursive_generation;
        self.search.recursive_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { source.page(&ids[start..end], cancel) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if !view.current_index_query(generation) {
                    return;
                }
                let state = view.search.indexed.as_mut().unwrap();
                state.loading = false;
                let Ok(entries) = result else {
                    search_index::failed(cx, &state.source);
                    view.search_live(cx);
                    return;
                };
                let old_len = view.entries.len();
                let amount = entries.len();
                let mut shift = 0isize;
                // Retain a sliding window of verified rows while scrolling.
                // Never evict a selection or lose track of skipped, stale IDs.
                let can_evict = old_len >= PAGE * 8
                    && view.selection.selected_indices.is_empty()
                    && old_len == state.next - state.start
                    && amount == end - start;
                match demand {
                    Demand::More => {
                        if can_evict {
                            view.entries.drain(..PAGE);
                            state.start += PAGE;
                            shift = -(PAGE as isize);
                        }
                        state.next = end;
                        view.entries.extend(entries);
                    }
                    Demand::Previous => {
                        if can_evict {
                            view.entries.truncate(old_len - PAGE);
                            state.next -= PAGE;
                        }
                        state.start = start;
                        shift = amount as isize;
                        view.entries.splice(0..0, entries);
                    }
                    _ => {
                        state.start = start;
                        state.next = end;
                        let selected = view.selected_paths();
                        view.entries = entries;
                        view.restore_selection_from_paths(&selected);
                    }
                }
                if shift != 0 {
                    if shift > 0 {
                        let delta = shift as usize;
                        view.selection.anchor_index =
                            view.selection.anchor_index.map(|i| i + delta);
                        view.selection.focused_index =
                            view.selection.focused_index.map(|i| i + delta);
                        view.selection.selected_indices = view
                            .selection
                            .selected_indices
                            .iter()
                            .map(|i| i + delta)
                            .collect();
                    }
                    if view.view_mode == crate::settings::FileViewMode::LargeIcons {
                        view.search.indexed.as_mut().unwrap().grid_shift = shift;
                    } else if let Some(metrics) = view.scrollbar_metrics() {
                        view.set_scroll_offset(
                            metrics.scroll_top + shift as f32 * view.entry_row_height(),
                        );
                    }
                }
                if amount == 0 && matches!(demand, Demand::More | Demand::Previous) {
                    view.search
                        .indexed
                        .as_mut()
                        .unwrap()
                        .pending
                        .get_or_insert(demand);
                }
                view.filter_pending_deleted_entries();
                view.invalidate_visible_entries();
                view.continue_index_query(cx);
                cx.notify();
            });
        }));
    }
}
