use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
};

use gpui::{Modifiers, ScrollStrategy};

use crate::{
    explorer::{
        constants::LARGE_ICON_TILE_HEIGHT, entry::FileEntry, mouse_selection::LargeIconGridMetrics,
        view::ExplorerView,
    },
    settings::FileViewMode,
};

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct SelectionState {
    pub(super) anchor_index: Option<usize>,
    pub(super) focused_index: Option<usize>,
    pub(super) selected_indices: BTreeSet<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct SelectionRange {
    pub(super) start: usize,
    pub(super) end: usize,
}

impl SelectionRange {
    pub(super) fn new(a: usize, b: usize) -> Self {
        Self {
            start: a.min(b),
            end: a.max(b),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SelectionDirection {
    Up,
    Down,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LargeIconSelectionDirection {
    Previous,
    Next,
    Above,
    Below,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SelectionEdge {
    Home,
    End,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct SelectionModifiers {
    pub(super) toggle: bool,
    pub(super) extend: bool,
}

impl SelectionModifiers {
    pub(super) fn from_gpui(modifiers: Modifiers) -> Self {
        Self {
            toggle: modifiers.secondary(),
            extend: modifiers.shift,
        }
    }
}

impl ExplorerView {
    pub(super) fn selected_paths(&self) -> Vec<PathBuf> {
        self.selection
            .selected_indices
            .iter()
            .filter_map(|ix| self.entries.get(*ix).map(|entry| entry.path.clone()))
            .collect()
    }

    pub(super) fn restore_selection_from_paths(&mut self, paths: &[PathBuf]) {
        self.cancel_pending_click_rename();

        if paths.is_empty() {
            self.clear_selection();
            return;
        }
        let mut wanted: HashSet<&Path> = paths.iter().map(PathBuf::as_path).collect();
        let mut indices = Vec::with_capacity(wanted.len().min(self.entries.len()));
        for (index, entry) in self.entries.iter().enumerate() {
            if wanted.remove(entry.path.as_path()) {
                indices.push(index);
                if wanted.is_empty() {
                    break;
                }
            }
        }
        let Some(anchor) = indices.first().copied() else {
            self.clear_selection();
            return;
        };

        let focused = indices.last().copied().unwrap_or(anchor);
        self.selection = SelectionState {
            anchor_index: Some(anchor),
            focused_index: Some(focused),
            selected_indices: indices.into_iter().collect(),
        };
    }

    pub(super) fn entry_index_by_path(&self, path: &Path) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| entry.path.as_path() == path)
    }

    pub(super) fn entry_is_selected(&self, ix: usize) -> bool {
        self.selection.selected_indices.contains(&ix)
    }

    pub(super) fn focused_entry(&self) -> Option<&FileEntry> {
        self.selection
            .focused_index
            .and_then(|ix| self.entries.get(ix))
    }

    pub(super) fn select_single_index(&mut self, ix: usize) {
        self.cancel_pending_click_rename();

        if ix >= self.entries.len() {
            self.clear_selection();
            return;
        }

        self.selection = SelectionState {
            anchor_index: Some(ix),
            focused_index: Some(ix),
            selected_indices: BTreeSet::from([ix]),
        };
        self.scroll_index_into_view(ix);
    }

    pub(super) fn select_single_path(&mut self, path: &Path) {
        if let Some(ix) = self.entry_index_by_path(path) {
            self.select_single_index(ix);
        } else {
            self.clear_selection();
        }
    }

    pub(super) fn extend_selection_to_index(&mut self, ix: usize) {
        self.cancel_pending_click_rename();

        if ix >= self.entries.len() {
            return;
        }

        let anchor = self
            .selection
            .anchor_index
            .or(self.selection.focused_index)
            .unwrap_or(ix);
        self.selection = SelectionState {
            anchor_index: Some(anchor),
            focused_index: Some(ix),
            selected_indices: indices_in_range(anchor, ix).collect(),
        };
        self.scroll_index_into_view(ix);
    }

    pub(super) fn toggle_selection_index(&mut self, ix: usize) {
        self.cancel_pending_click_rename();

        if ix >= self.entries.len() {
            return;
        }

        if !self.selection.selected_indices.remove(&ix) {
            self.selection.selected_indices.insert(ix);
        }
        self.selection.anchor_index = Some(ix);
        self.selection.focused_index = Some(ix);
        self.scroll_index_into_view(ix);
    }

    pub(super) fn apply_click_selection(&mut self, ix: usize, modifiers: SelectionModifiers) {
        if ix >= self.entries.len() {
            self.clear_selection();
            return;
        }

        match (modifiers.toggle, modifiers.extend) {
            (false, false) => self.select_single_index(ix),
            (true, false) => self.toggle_selection_index(ix),
            (false, true) => self.extend_selection_to_index(ix),
            (true, true) => {}
        }
    }

    pub(super) fn replace_selection_with_indices(&mut self, selected_indices: BTreeSet<usize>) {
        self.cancel_pending_click_rename();

        let Some(anchor) = selected_indices.first().copied() else {
            self.clear_selection();
            return;
        };

        let focused = selected_indices.last().copied().unwrap_or(anchor);
        self.selection = SelectionState {
            anchor_index: Some(anchor),
            focused_index: Some(focused),
            selected_indices,
        };
    }

    pub(super) fn select_all_entries(&mut self) {
        self.cancel_pending_transfer_reveal();
        self.cancel_pending_click_rename();

        if self.entries.is_empty() {
            self.clear_selection();
            return;
        }

        let last = self.entries.len() - 1;
        self.selection = SelectionState {
            anchor_index: Some(0),
            focused_index: Some(last),
            selected_indices: (0..=last).collect(),
        };
        self.scroll_index_into_view(last);
    }

    pub(super) fn scroll_focused_selection_to_view_bottom(&self) -> bool {
        let Some(ix) = self.selection.focused_index else {
            return false;
        };
        if ix >= self.entries.len() {
            return false;
        }

        self.scroll_index_to_view_bottom(ix);
        true
    }

    pub(super) fn reveal_selection_after_delete(&self) {
        let Some(ix) = self.selection.focused_index else {
            return;
        };
        if self.view_mode == FileViewMode::LargeIcons {
            // Deletion may have reflowed the grid. Resolve the path against the
            // new layout at render time rather than scrolling with stale rows.
            *self.pending_delete_reveal.borrow_mut() =
                self.entries.get(ix).map(|entry| entry.path.clone());
        } else {
            self.scroll_index_into_view(ix);
        }
    }

    pub(super) fn scroll_index_into_view(&self, ix: usize) {
        if self.view_mode == FileViewMode::LargeIcons {
            self.scroll_large_icon_index_into_view(ix);
            return;
        }

        let row_height = self.entry_row_height();
        let row_top = ix as f32 * row_height;
        let row_bottom = row_top + row_height;

        if let Some(metrics) = self.scrollbar_metrics() {
            let viewport_bottom = metrics.scroll_top + metrics.viewport_height;
            if row_top < metrics.scroll_top {
                self.set_scroll_offset(row_top);
            } else if row_bottom > viewport_bottom {
                self.set_scroll_offset(row_bottom - metrics.viewport_height);
            }
        } else {
            self.scroll_handle.scroll_to_item(ix, ScrollStrategy::Top);
        }
    }

    fn scroll_index_to_view_bottom(&self, ix: usize) {
        if self.view_mode == FileViewMode::LargeIcons {
            self.scroll_large_icon_index_into_view(ix);
            return;
        }

        let row_height = self.entry_row_height();
        let row_top = ix as f32 * row_height;
        let row_bottom = row_top + row_height;

        if let Some(metrics) = self.scrollbar_metrics() {
            let viewport_bottom = metrics.scroll_top + metrics.viewport_height;
            if row_top < metrics.scroll_top || row_bottom > viewport_bottom {
                self.set_scroll_offset(row_bottom - metrics.viewport_height);
            }
        } else {
            self.scroll_handle
                .scroll_to_item(ix, ScrollStrategy::Bottom);
        }
    }

    fn scroll_large_icon_index_into_view(&self, ix: usize) {
        if let Some(layout) = &self.large_icon_layout {
            let Some((_, row_top, _, row_height)) = layout.index_bounds(ix) else {
                return;
            };
            let row_bottom = row_top + row_height;
            if let Some(metrics) = self.scrollbar_metrics() {
                let viewport_bottom = metrics.scroll_top + metrics.viewport_height;
                if row_top < metrics.scroll_top {
                    self.set_scroll_offset(row_top);
                } else if row_bottom > viewport_bottom {
                    self.set_scroll_offset(row_bottom - metrics.viewport_height);
                }
            } else {
                self.large_icon_list_state
                    .scroll_to_reveal_item(layout.row_for_index(ix));
            }
            return;
        }

        if let Some(metrics) = self.scrollbar_metrics() {
            let row = LargeIconGridMetrics::new(metrics.viewport_width).row_for_index(ix);
            let row_top = row as f32 * LARGE_ICON_TILE_HEIGHT;
            let row_bottom = row_top + LARGE_ICON_TILE_HEIGHT;
            let viewport_bottom = metrics.scroll_top + metrics.viewport_height;
            if row_top < metrics.scroll_top {
                self.set_scroll_offset(row_top);
            } else if row_bottom > viewport_bottom {
                self.set_scroll_offset(row_bottom - metrics.viewport_height);
            }
        } else {
            self.large_icon_list_state.scroll_to_reveal_item(ix);
        }
    }

    pub(super) fn clear_selection(&mut self) {
        self.cancel_pending_click_rename();
        self.selection = SelectionState::default();
    }

    pub(super) fn move_selection(&mut self, direction: SelectionDirection) {
        self.cancel_pending_transfer_reveal();
        let Some(last) = self.entries.len().checked_sub(1) else {
            self.clear_selection();
            return;
        };

        let target = match (self.selection.focused_index, direction) {
            (Some(ix), SelectionDirection::Up) => ix.saturating_sub(1),
            (Some(ix), SelectionDirection::Down) => (ix + 1).min(last),
            (None, SelectionDirection::Up) => last,
            (None, SelectionDirection::Down) => 0,
        };

        self.select_single_index(target);
    }

    pub(super) fn move_large_icon_selection(&mut self, direction: LargeIconSelectionDirection) {
        self.move_large_icon_selection_with_extension(direction, false);
    }

    pub(super) fn extend_large_icon_selection(&mut self, direction: LargeIconSelectionDirection) {
        self.move_large_icon_selection_with_extension(direction, true);
    }

    fn move_large_icon_selection_with_extension(
        &mut self,
        direction: LargeIconSelectionDirection,
        extend: bool,
    ) {
        self.cancel_pending_transfer_reveal();
        if self.entries.is_empty() {
            self.clear_selection();
            return;
        }

        if self.selection.selected_indices.is_empty()
            || self
                .selection
                .focused_index
                .is_none_or(|ix| ix >= self.entries.len())
        {
            self.select_single_index(0);
            return;
        }

        let columns = match direction {
            LargeIconSelectionDirection::Previous | LargeIconSelectionDirection::Next => 1,
            LargeIconSelectionDirection::Above | LargeIconSelectionDirection::Below => {
                let Some(layout) = &self.large_icon_layout else {
                    return;
                };
                layout.columns
            }
        };

        if let Some(target) = large_icon_selection_target(
            self.selection.focused_index,
            self.entries.len(),
            columns,
            direction,
        ) {
            if extend {
                self.extend_selection_to_index(target);
            } else {
                self.select_single_index(target);
            }
        }
    }

    pub(super) fn extend_selection(&mut self, direction: SelectionDirection) {
        self.cancel_pending_transfer_reveal();
        let Some(last) = self.entries.len().checked_sub(1) else {
            self.clear_selection();
            return;
        };

        let Some(focused) = self.selection.focused_index else {
            self.move_selection(direction);
            return;
        };

        let target = match direction {
            SelectionDirection::Up if focused > 0 => focused - 1,
            SelectionDirection::Down if focused < last => focused + 1,
            _ => return,
        };

        self.extend_selection_to_index(target);
    }

    pub(super) fn select_edge(&mut self, edge: SelectionEdge) {
        self.cancel_pending_transfer_reveal();
        let Some(last) = self.entries.len().checked_sub(1) else {
            self.clear_selection();
            return;
        };

        let target = match edge {
            SelectionEdge::Home => 0,
            SelectionEdge::End => last,
        };
        self.select_single_index(target);
    }

    pub(super) fn extend_selection_to_edge(&mut self, edge: SelectionEdge) {
        self.cancel_pending_transfer_reveal();
        let Some(last) = self.entries.len().checked_sub(1) else {
            self.clear_selection();
            return;
        };

        let target = match edge {
            SelectionEdge::Home => 0,
            SelectionEdge::End => last,
        };
        self.extend_selection_to_index(target);
    }
}

fn large_icon_selection_target(
    focused_index: Option<usize>,
    entry_count: usize,
    columns: usize,
    direction: LargeIconSelectionDirection,
) -> Option<usize> {
    if entry_count == 0 {
        return None;
    }

    let Some(focused_index) = focused_index.filter(|ix| *ix < entry_count) else {
        return Some(0);
    };
    let columns = columns.max(1);

    match direction {
        LargeIconSelectionDirection::Previous => focused_index.checked_sub(1),
        LargeIconSelectionDirection::Next => {
            (focused_index + 1 < entry_count).then_some(focused_index + 1)
        }
        LargeIconSelectionDirection::Above => focused_index.checked_sub(columns),
        LargeIconSelectionDirection::Below => {
            let last_index = entry_count - 1;
            (focused_index / columns < last_index / columns)
                .then(|| focused_index.saturating_add(columns).min(last_index))
        }
    }
}

fn indices_in_range(a: usize, b: usize) -> impl Iterator<Item = usize> {
    let range = SelectionRange::new(a, b);
    range.start..=range.end
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::explorer::{
        entry::FileEntry,
        large_icons::LargeIconLayout,
        test_support::{TempDir, selected_names, test_view_with_entries},
        view::ExplorerView,
    };
    use std::fs;

    #[test]
    fn large_selection_survives_reorder_refresh_and_pending_deletes() {
        for count in [10_000, 100_000] {
            let mut view = test_view_with_entries(&[]);
            view.entries = (0..count)
                .map(|i| FileEntry::test(&format!("file-{i}"), false, None, None))
                .collect();
            view.select_all_entries();
            let paths = view.selected_paths();
            view.entries.reverse();
            view.restore_selection_from_paths(&paths);
            assert_eq!(view.selection.selected_indices.len(), count);
            assert_eq!(view.selection.anchor_index, Some(0));
            assert_eq!(view.selection.focused_index, Some(count - 1));
            view.pending_deleted_paths = paths.iter().step_by(2).cloned().collect();
            assert!(view.filter_pending_deleted_entries());
            view.restore_selection_from_paths(&paths);
            assert_eq!(view.selection.selected_indices.len(), count / 2);
            assert_eq!(view.entries.last().unwrap().name, "file-1");
        }
    }

    #[test]
    fn clear_selection_removes_selected_paths() {
        let temp = TempDir::new();
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_index(0);

        view.clear_selection();
        assert!(view.selected_paths().is_empty());

        view.clear_selection();
        assert!(view.selected_paths().is_empty());
    }

    #[test]
    fn pending_delete_all_after_a_refresh_does_not_hide_a_new_row() {
        let mut view = test_view_with_entries(&["first", "replacement"]);
        let requested = vec![PathBuf::from("first"), PathBuf::from("old")];
        assert_eq!(
            view.mark_pending_deletions(&requested),
            Some("replacement".into())
        );
        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.selected_paths(), [PathBuf::from("replacement")]);
        assert_eq!(view.pending_deleted_paths, requested);
    }

    #[test]
    fn selection_after_removing_paths_prefers_survivor_after_first_removed_row() {
        let mut view =
            test_view_with_entries(&["a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt"]);

        assert_eq!(
            view.mark_pending_deletions(&[PathBuf::from("b.txt"), PathBuf::from("d.txt"),]),
            Some(PathBuf::from("c.txt"))
        );
    }

    #[test]
    fn selection_after_removing_paths_falls_back_to_nearest_survivor_above() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt", "d.txt"]);

        assert_eq!(
            view.mark_pending_deletions(&[PathBuf::from("c.txt"), PathBuf::from("d.txt"),]),
            Some(PathBuf::from("b.txt"))
        );
    }

    #[test]
    fn selection_after_removing_paths_handles_single_items_and_removed_ranges() {
        for (removed, expected) in [
            (vec!["b.txt"], Some("c.txt")),
            (vec!["d.txt"], Some("c.txt")),
            (vec!["a.txt"], Some("b.txt")),
            (vec!["a.txt", "b.txt"], Some("c.txt")),
            (vec!["a.txt", "c.txt"], Some("b.txt")),
            (vec!["b.txt", "c.txt"], Some("d.txt")),
            (vec!["b.txt", "c.txt", "d.txt"], Some("a.txt")),
            (vec!["d.txt", "b.txt"], Some("c.txt")),
        ] {
            let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt", "d.txt"]);
            assert_eq!(
                view.mark_pending_deletions(
                    &removed.into_iter().map(PathBuf::from).collect::<Vec<_>>()
                ),
                expected.map(PathBuf::from)
            );
        }
        let mut view = test_view_with_entries(&["only.txt"]);
        assert_eq!(view.mark_pending_deletions(&["only.txt".into()]), None);
    }

    #[test]
    fn selection_after_removing_paths_uses_display_order() {
        let mut view = test_view_with_entries(&["d.txt", "b.txt", "a.txt"]);
        assert_eq!(
            view.mark_pending_deletions(&["b.txt".into()]),
            Some("a.txt".into())
        );
        assert_eq!(view.mark_pending_deletions(&[]), None);
    }

    #[test]
    fn scroll_to_top_clears_deferred_deletion_reveal() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt"]);
        view.view_mode = FileViewMode::LargeIcons;
        view.select_single_index(1);
        view.reveal_selection_after_delete();
        assert_eq!(*view.pending_delete_reveal.borrow(), Some("b.txt".into()));
        view.scroll_to_top();
        assert!(view.pending_delete_reveal.borrow().is_none());
    }

    #[test]
    fn selection_after_removing_paths_returns_none_when_no_visible_row_survives() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt"]);

        assert_eq!(
            view.mark_pending_deletions(&[PathBuf::from("a.txt"), PathBuf::from("b.txt"),]),
            None
        );
        assert_eq!(
            view.mark_pending_deletions(&[PathBuf::from("not-visible.txt")]),
            None
        );
    }

    #[test]
    fn selection_after_removing_paths_treats_folders_and_files_as_rows() {
        let mut view = test_view_with_entries(&[]);
        view.entries = vec![
            FileEntry::test("folder-a", true, None, None),
            FileEntry::test("file-b.txt", false, Some(1), None),
            FileEntry::test("folder-c", true, None, None),
        ];
        view.all_entries = view.entries.clone().into();

        assert_eq!(
            view.mark_pending_deletions(&[PathBuf::from("file-b.txt")]),
            Some(PathBuf::from("folder-c"))
        );
    }

    #[test]
    fn up_down_selection_initializes_and_clamps_at_bounds() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);

        view.move_selection(SelectionDirection::Down);
        assert_eq!(selected_names(&view), vec!["a.txt"]);

        view.move_selection(SelectionDirection::Down);
        assert_eq!(selected_names(&view), vec!["b.txt"]);

        view.move_selection(SelectionDirection::Down);
        view.move_selection(SelectionDirection::Down);
        assert_eq!(selected_names(&view), vec!["c.txt"]);

        view.clear_selection();
        view.move_selection(SelectionDirection::Up);
        assert_eq!(selected_names(&view), vec!["c.txt"]);

        view.move_selection(SelectionDirection::Up);
        view.move_selection(SelectionDirection::Up);
        view.move_selection(SelectionDirection::Up);
        assert_eq!(selected_names(&view), vec!["a.txt"]);
    }

    #[test]
    fn large_icon_selection_targets_follow_grid_rows_without_wrapping() {
        use LargeIconSelectionDirection::{Above, Below, Next, Previous};

        assert_eq!(large_icon_selection_target(None, 8, 3, Previous), Some(0));
        assert_eq!(large_icon_selection_target(None, 8, 3, Next), Some(0));
        assert_eq!(large_icon_selection_target(None, 8, 3, Above), Some(0));
        assert_eq!(large_icon_selection_target(None, 8, 3, Below), Some(0));

        assert_eq!(large_icon_selection_target(Some(0), 8, 3, Previous), None);
        assert_eq!(large_icon_selection_target(Some(7), 8, 3, Next), None);
        assert_eq!(large_icon_selection_target(Some(2), 8, 3, Above), None);
        assert_eq!(large_icon_selection_target(Some(4), 8, 3, Above), Some(1));
        assert_eq!(large_icon_selection_target(Some(1), 8, 3, Below), Some(4));
        assert_eq!(large_icon_selection_target(Some(4), 8, 3, Below), Some(7));
        assert_eq!(large_icon_selection_target(Some(5), 8, 3, Below), Some(7));
        assert_eq!(large_icon_selection_target(Some(2), 4, 3, Below), Some(3));
        assert_eq!(large_icon_selection_target(Some(7), 8, 3, Below), None);
    }

    #[test]
    fn large_icon_arrow_selection_uses_rendered_columns_and_collapses_ranges() {
        let mut view = test_view_with_entries(&[
            "a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt", "g.txt", "h.txt",
        ]);
        view.large_icon_layout = Some(LargeIconLayout::from_tile_heights(
            3,
            0.0,
            vec![100.0; view.entries.len()],
        ));

        for direction in [
            LargeIconSelectionDirection::Previous,
            LargeIconSelectionDirection::Next,
            LargeIconSelectionDirection::Above,
            LargeIconSelectionDirection::Below,
        ] {
            view.clear_selection();
            view.move_large_icon_selection(direction);
            assert_eq!(selected_names(&view), vec!["a.txt"]);
        }

        for direction in [
            LargeIconSelectionDirection::Next,
            LargeIconSelectionDirection::Above,
            LargeIconSelectionDirection::Below,
        ] {
            view.select_single_index(4);
            view.toggle_selection_index(4);
            assert!(view.selection.selected_indices.is_empty());
            assert_eq!(view.selection.focused_index, Some(4));

            view.move_large_icon_selection(direction);
            assert_eq!(selected_names(&view), vec!["a.txt"]);
        }

        view.select_single_index(1);
        view.extend_selection_to_index(4);
        view.move_large_icon_selection(LargeIconSelectionDirection::Above);
        assert_eq!(selected_names(&view), vec!["b.txt"]);

        view.select_single_index(4);
        view.move_large_icon_selection(LargeIconSelectionDirection::Below);
        assert_eq!(selected_names(&view), vec!["h.txt"]);

        view.select_single_index(5);
        view.move_large_icon_selection(LargeIconSelectionDirection::Below);
        assert_eq!(selected_names(&view), vec!["h.txt"]);

        view.large_icon_layout = Some(LargeIconLayout::from_tile_heights(
            4,
            0.0,
            vec![100.0; view.entries.len()],
        ));
        view.select_single_index(6);
        view.move_large_icon_selection(LargeIconSelectionDirection::Above);
        assert_eq!(selected_names(&view), vec!["c.txt"]);
    }

    #[test]
    fn large_icon_shift_arrows_select_inclusive_ranges_in_every_direction() {
        use LargeIconSelectionDirection::{Above, Below, Next, Previous};

        let mut view = test_view_with_entries(&[
            "a.txt", "b.txt", "folder-c", "d.txt", "e.txt", "f.txt", "g.txt", "h.txt",
        ]);
        view.entries[2] = FileEntry::test("folder-c", true, None, None);
        view.large_icon_layout = Some(LargeIconLayout::from_tile_heights(
            3,
            0.0,
            vec![100.0; view.entries.len()],
        ));

        for (direction, target) in [(Previous, 3), (Next, 5), (Above, 1), (Below, 7)] {
            view.select_single_index(4);
            view.extend_large_icon_selection(direction);
            assert_eq!(view.selection.anchor_index, Some(4));
            assert_eq!(view.selection.focused_index, Some(target));
            assert_eq!(
                view.selection.selected_indices,
                (target.min(4)..=target.max(4)).collect()
            );
        }

        // Horizontal movement across a row boundary still follows display order.
        view.select_single_index(2);
        view.extend_large_icon_selection(Next);
        assert_eq!(selected_names(&view), vec!["folder-c", "d.txt"]);
        view.extend_large_icon_selection(Previous);
        assert_eq!(selected_names(&view), vec!["folder-c"]);
    }

    #[test]
    fn large_icon_shift_arrows_reverse_and_cross_the_original_anchor() {
        use LargeIconSelectionDirection::{Above, Below, Next, Previous};

        let mut view = test_view_with_entries(&[
            "a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt", "g.txt", "h.txt", "i.txt",
            "j.txt", "k.txt", "l.txt",
        ]);
        view.large_icon_layout = Some(LargeIconLayout::from_tile_heights(
            3,
            0.0,
            vec![100.0; view.entries.len()],
        ));
        view.select_single_index(4);

        for (direction, target) in [
            (Above, 1),
            (Below, 4),
            (Below, 7),
            (Below, 10),
            (Above, 7),
            (Above, 4),
            (Above, 1),
            (Next, 2),
            (Next, 3),
            (Next, 4),
            (Next, 5),
            (Previous, 4),
            (Previous, 3),
        ] {
            view.extend_large_icon_selection(direction);
            assert_eq!(view.selection.anchor_index, Some(4));
            assert_eq!(view.selection.focused_index, Some(target));
            assert_eq!(
                view.selection.selected_indices,
                (target.min(4)..=target.max(4)).collect()
            );
        }
    }

    #[test]
    fn large_icon_shift_arrows_preserve_ranges_at_bounds_and_clamp_partial_rows() {
        use LargeIconSelectionDirection::{Above, Below, Next, Previous};

        let mut view = test_view_with_entries(&[
            "a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt", "g.txt", "h.txt",
        ]);
        view.large_icon_layout = Some(LargeIconLayout::from_tile_heights(
            3,
            0.0,
            vec![100.0; view.entries.len()],
        ));

        view.select_single_index(5);
        view.extend_large_icon_selection(Below);
        assert_eq!(selected_names(&view), vec!["f.txt", "g.txt", "h.txt"]);
        let bottom_selection = view.selection.clone();
        view.extend_large_icon_selection(Below);
        view.extend_large_icon_selection(Next);
        assert_eq!(view.selection, bottom_selection);

        view.select_single_index(4);
        view.extend_large_icon_selection(Above);
        let top_selection = view.selection.clone();
        view.extend_large_icon_selection(Above);
        assert_eq!(view.selection, top_selection);
        view.extend_large_icon_selection(Previous);
        assert_eq!(view.selection.selected_indices, (0..=4).collect());
        let first_selection = view.selection.clone();
        view.extend_large_icon_selection(Previous);
        assert_eq!(view.selection, first_selection);
    }

    #[test]
    fn large_icon_shift_arrows_initialize_missing_selection_and_handle_empty_folders() {
        use LargeIconSelectionDirection::{Above, Below, Next, Previous};

        let mut view = test_view_with_entries(&["a.txt", "b.txt"]);
        for direction in [Previous, Next, Above, Below] {
            for focused in [None, Some(1), Some(20)] {
                view.clear_selection();
                view.selection.focused_index = focused;
                view.extend_large_icon_selection(direction);
                assert_eq!(selected_names(&view), vec!["a.txt"]);
                assert_eq!(view.selection.anchor_index, Some(0));
                assert_eq!(view.selection.focused_index, Some(0));
            }

            view.selection.focused_index = None;
            view.extend_large_icon_selection(direction);
            assert_eq!(selected_names(&view), vec!["a.txt"]);

            let mut empty_view = test_view_with_entries(&[]);
            empty_view.selection = view.selection.clone();
            empty_view.extend_large_icon_selection(direction);
            assert_eq!(empty_view.selection, SelectionState::default());

            let mut single_view = test_view_with_entries(&["only.txt"]);
            single_view.large_icon_layout =
                Some(LargeIconLayout::from_tile_heights(3, 0.0, vec![100.0]));
            single_view.select_single_index(0);
            single_view.extend_large_icon_selection(direction);
            assert_eq!(selected_names(&single_view), vec!["only.txt"]);
        }
    }

    #[test]
    fn large_icon_shift_arrows_use_current_layout_and_wait_for_missing_rows() {
        use LargeIconSelectionDirection::{Above, Below, Next};

        let mut view = test_view_with_entries(&[
            "a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt", "g.txt", "h.txt",
        ]);
        view.select_single_index(6);
        let original = view.selection.clone();
        view.extend_large_icon_selection(Above);
        view.extend_large_icon_selection(Below);
        assert_eq!(view.selection, original);
        view.extend_large_icon_selection(Next);
        assert_eq!(selected_names(&view), vec!["g.txt", "h.txt"]);

        view.select_single_index(6);
        view.large_icon_layout = Some(LargeIconLayout::from_tile_heights(
            3,
            0.0,
            vec![100.0; view.entries.len()],
        ));
        view.extend_large_icon_selection(Above);
        assert_eq!(view.selection.focused_index, Some(3));
        view.large_icon_layout = Some(LargeIconLayout::from_tile_heights(
            4,
            0.0,
            vec![100.0; view.entries.len()],
        ));
        view.extend_large_icon_selection(Below);
        assert_eq!(view.selection.anchor_index, Some(6));
        assert_eq!(view.selection.focused_index, Some(7));
        assert_eq!(selected_names(&view), vec!["g.txt", "h.txt"]);
    }

    #[test]
    fn shift_up_down_extends_selection_and_stops_at_bounds() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);

        view.select_single_index(1);
        view.extend_selection(SelectionDirection::Down);
        assert_eq!(selected_names(&view), vec!["b.txt", "c.txt"]);

        view.extend_selection(SelectionDirection::Down);
        assert_eq!(selected_names(&view), vec!["b.txt", "c.txt"]);

        view.select_single_index(1);
        view.extend_selection(SelectionDirection::Up);
        assert_eq!(selected_names(&view), vec!["a.txt", "b.txt"]);

        view.extend_selection(SelectionDirection::Up);
        assert_eq!(selected_names(&view), vec!["a.txt", "b.txt"]);
    }

    #[test]
    fn ctrl_click_toggles_discontiguous_selection() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);

        view.select_single_index(0);
        view.apply_click_selection(
            2,
            SelectionModifiers {
                toggle: true,
                extend: false,
            },
        );
        assert_eq!(selected_names(&view), vec!["a.txt", "c.txt"]);

        view.apply_click_selection(
            0,
            SelectionModifiers {
                toggle: true,
                extend: false,
            },
        );
        assert_eq!(selected_names(&view), vec!["c.txt"]);
        assert_eq!(view.selection.anchor_index, Some(0));
        assert_eq!(view.selection.focused_index, Some(0));
    }

    #[test]
    fn shift_click_replaces_with_anchor_range() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt", "d.txt"]);

        view.select_single_index(1);
        view.apply_click_selection(
            3,
            SelectionModifiers {
                toggle: false,
                extend: true,
            },
        );

        assert_eq!(selected_names(&view), vec!["b.txt", "c.txt", "d.txt"]);
        assert_eq!(view.selection.anchor_index, Some(1));
        assert_eq!(view.selection.focused_index, Some(3));
    }

    #[test]
    fn repeated_shift_click_shrinks_selection_to_anchor_range() {
        let mut view = test_view_with_entries(&[
            "a.txt", "b.txt", "c.txt", "d.txt", "e.txt", "f.txt", "g.txt", "h.txt",
        ]);

        view.select_single_index(4);
        view.apply_click_selection(
            7,
            SelectionModifiers {
                toggle: false,
                extend: true,
            },
        );
        assert_eq!(
            selected_names(&view),
            vec!["e.txt", "f.txt", "g.txt", "h.txt"]
        );

        view.apply_click_selection(
            5,
            SelectionModifiers {
                toggle: false,
                extend: true,
            },
        );

        assert_eq!(selected_names(&view), vec!["e.txt", "f.txt"]);
        assert_eq!(view.selection.anchor_index, Some(4));
        assert_eq!(view.selection.focused_index, Some(5));
    }

    #[test]
    fn shift_click_below_selected_file_selects_inclusive_range() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]);

        view.select_single_index(1);
        view.apply_click_selection(
            4,
            SelectionModifiers {
                toggle: false,
                extend: true,
            },
        );

        assert_eq!(
            selected_names(&view),
            vec!["b.txt", "c.txt", "d.txt", "e.txt"]
        );
        assert_eq!(view.selection.anchor_index, Some(1));
        assert_eq!(view.selection.focused_index, Some(4));
    }

    #[test]
    fn shift_click_above_selected_file_selects_inclusive_range() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]);

        view.select_single_index(3);
        view.apply_click_selection(
            0,
            SelectionModifiers {
                toggle: false,
                extend: true,
            },
        );

        assert_eq!(
            selected_names(&view),
            vec!["a.txt", "b.txt", "c.txt", "d.txt"]
        );
        assert_eq!(view.selection.anchor_index, Some(3));
        assert_eq!(view.selection.focused_index, Some(0));
    }

    #[test]
    fn shift_click_from_selected_folder_selects_range_across_entry_types() {
        let mut view = test_view_with_entries(&[]);
        view.entries = vec![
            FileEntry::test("folder-a", true, None, None),
            FileEntry::test("file-b.txt", false, Some(1), None),
            FileEntry::test("folder-c", true, None, None),
            FileEntry::test("file-d.txt", false, Some(1), None),
        ];

        view.select_single_index(0);
        view.apply_click_selection(
            2,
            SelectionModifiers {
                toggle: false,
                extend: true,
            },
        );

        assert_eq!(
            selected_names(&view),
            vec!["folder-a", "file-b.txt", "folder-c"]
        );
        assert_eq!(view.selection.anchor_index, Some(0));
        assert_eq!(view.selection.focused_index, Some(2));
    }

    #[test]
    fn ctrl_shift_click_does_not_change_selection() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt", "d.txt", "e.txt"]);

        view.select_single_index(1);
        view.apply_click_selection(
            4,
            SelectionModifiers {
                toggle: true,
                extend: false,
            },
        );
        let selection_before = view.selection.clone();

        view.apply_click_selection(
            3,
            SelectionModifiers {
                toggle: true,
                extend: true,
            },
        );

        assert_eq!(selected_names(&view), vec!["b.txt", "e.txt"]);
        assert_eq!(view.selection, selection_before);
        assert_eq!(view.selection.anchor_index, Some(4));
        assert_eq!(view.selection.focused_index, Some(4));
    }

    #[test]
    fn keyboard_move_replaces_discontiguous_selection() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt", "d.txt"]);

        view.select_single_index(0);
        view.apply_click_selection(
            3,
            SelectionModifiers {
                toggle: true,
                extend: false,
            },
        );
        view.move_selection(SelectionDirection::Up);

        assert_eq!(selected_names(&view), vec!["c.txt"]);
    }

    #[test]
    fn home_end_and_shift_home_end_update_selection_ranges() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt", "d.txt"]);

        view.select_edge(SelectionEdge::End);
        assert_eq!(selected_names(&view), vec!["d.txt"]);

        view.select_edge(SelectionEdge::Home);
        assert_eq!(selected_names(&view), vec!["a.txt"]);

        view.select_single_index(2);
        view.extend_selection_to_edge(SelectionEdge::Home);
        assert_eq!(selected_names(&view), vec!["a.txt", "b.txt", "c.txt"]);

        view.select_single_index(1);
        view.extend_selection_to_edge(SelectionEdge::End);
        assert_eq!(selected_names(&view), vec!["b.txt", "c.txt", "d.txt"]);
    }

    #[test]
    fn select_all_entries_selects_every_entry() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);

        view.select_all_entries();

        assert_eq!(selected_names(&view), vec!["a.txt", "b.txt", "c.txt"]);
    }

    #[test]
    fn auto_reveal_bottom_aligns_focused_selection_with_measured_rows() {
        let mut view = ExplorerView::new(PathBuf::from("selection"));
        view.entries = (0..80)
            .map(|ix| FileEntry::test(&format!("item-{ix:03}.txt"), false, Some(1), None))
            .collect();
        view.all_entries = view.entries.clone().into();

        let row_height = view.entry_row_height();
        {
            let mut scroll_state = view.scroll_handle.0.borrow_mut();
            scroll_state.last_item_size = Some(gpui::ItemSize {
                item: gpui::size(gpui::px(400.0), gpui::px(100.0)),
                contents: gpui::size(
                    gpui::px(400.0),
                    gpui::px(row_height * view.entries.len() as f32),
                ),
            });
            scroll_state
                .base_handle
                .set_offset(gpui::point(gpui::px(0.0), gpui::px(0.0)));
        }

        view.selection = SelectionState {
            anchor_index: Some(2),
            focused_index: Some(2),
            selected_indices: std::collections::BTreeSet::from([2]),
        };
        assert!(view.scroll_focused_selection_to_view_bottom());
        assert_eq!(
            view.scroll_handle.0.borrow().base_handle.offset().y,
            gpui::px(0.0)
        );

        view.selection = SelectionState {
            anchor_index: Some(40),
            focused_index: Some(40),
            selected_indices: std::collections::BTreeSet::from([40]),
        };
        assert!(view.scroll_focused_selection_to_view_bottom());
        let scroll_top = -f32::from(view.scroll_handle.0.borrow().base_handle.offset().y);
        let expected_scroll_top = (41.0 * row_height) - 100.0;
        assert!(
            (scroll_top - expected_scroll_top).abs() < 0.000_1,
            "expected scroll top {expected_scroll_top}, got {scroll_top}"
        );
    }

    #[test]
    fn reload_preserves_surviving_selected_paths() {
        let temp = TempDir::new();
        let a = temp.path().join("a.txt");
        let b = temp.path().join("b.txt");
        let c = temp.path().join("c.txt");
        fs::write(&a, b"a").expect("create a");
        fs::write(&b, b"b").expect("create b");
        fs::write(&c, b"c").expect("create c");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&a);
        view.apply_click_selection(
            view.entry_index_by_path(&c).expect("c entry"),
            SelectionModifiers {
                toggle: true,
                extend: false,
            },
        );
        fs::remove_file(&b).expect("remove b");

        view.reload();

        assert_eq!(view.selected_paths(), vec![a, c]);
    }
}
