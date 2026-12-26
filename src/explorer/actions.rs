use std::path::Path;

use gpui::{Context, Window, actions};

use crate::explorer::{
    selection::{LargeIconSelectionDirection, SelectionDirection, SelectionEdge},
    view::ExplorerView,
};

actions!(
    explorer,
    [
        MoveUp,
        MoveDown,
        MoveLargeIconLeft,
        MoveLargeIconRight,
        MoveLargeIconUp,
        MoveLargeIconDown,
        ExtendLargeIconLeft,
        ExtendLargeIconRight,
        ExtendLargeIconUp,
        ExtendLargeIconDown,
        ExtendUp,
        ExtendDown,
        MoveHome,
        MoveEnd,
        ExtendHome,
        ExtendEnd,
        GoBack,
        GoForward,
        GoUp,
        CancelDrag,
        OpenSelected,
        OpenSelectedInNewTab,
        OpenProperties,
        ToggleDetailsPane,
        PropertiesOpenPrevious,
        PropertiesOpenNext,
        OpenSettings,
        EnterSelected,
        EnterSelectedInNewTab,
        Refresh,
        SelectAll,
        CopySelected,
        CutSelected,
        PasteClipboard,
        UndoFileOperation,
        TextInputUndo,
        TextInputRedo,
        TrashSelected,
        PermanentlyDeleteSelected,
        CreateNewFolder,
        CreateNewFile,
        RenameSelected,
        RenameCommit,
        RenameCancel,
        RenameBackspace,
        RenameBackspaceWord,
        RenameDelete,
        RenameLeft,
        RenameRight,
        RenameSelectLeft,
        RenameSelectRight,
        RenameWordLeft,
        RenameWordRight,
        RenameSelectWordLeft,
        RenameSelectWordRight,
        RenameHome,
        RenameEnd,
        RenameSelectHome,
        RenameSelectEnd,
        RenameSelectAll,
        RenameCopy,
        RenameCut,
        RenamePaste,
        RenameNoop,
        RenameUp,
        RenameDown,
        RenameSelectUp,
        RenameSelectDown,
        RenameLineHome,
        RenameLineEnd,
        RenameSelectLineHome,
        RenameSelectLineEnd,
        AddressEdit,
        AddressCommit,
        AddressCancel,
        AddressBackspace,
        AddressBackspaceWord,
        AddressDelete,
        AddressLeft,
        AddressRight,
        AddressSelectLeft,
        AddressSelectRight,
        AddressWordLeft,
        AddressWordRight,
        AddressSelectWordLeft,
        AddressSelectWordRight,
        AddressHome,
        AddressEnd,
        AddressSelectHome,
        AddressSelectEnd,
        AddressSelectAll,
        AddressCopy,
        AddressCut,
        AddressPaste,
        AddressSuggestionUp,
        AddressSuggestionDown,
        AddressAcceptSuggestion,
        SearchEdit,
        RecursiveSearchEdit,
        SearchCommit,
        SearchCancel,
        SearchBackspace,
        SearchBackspaceWord,
        SearchDelete,
        SearchLeft,
        SearchRight,
        SearchSelectLeft,
        SearchSelectRight,
        SearchWordLeft,
        SearchWordRight,
        SearchSelectWordLeft,
        SearchSelectWordRight,
        SearchHome,
        SearchEnd,
        SearchSelectHome,
        SearchSelectEnd,
        SearchSelectAll,
        SearchCopy,
        SearchCut,
        SearchPaste,
        NewWindow,
        NewTab,
        CloseTab,
        RestoreClosedTab,
        SelectNextTab,
        SelectPreviousTab,
        SplitPaneLeft,
        SplitPaneRight,
        SplitPaneUp,
        SplitPaneDown,
        FocusPaneLeft,
        FocusPaneRight,
        FocusPaneUp,
        FocusPaneDown,
        MovePaneLeft,
        MovePaneRight,
        MovePaneUp,
        MovePaneDown
    ]
);

#[derive(Clone, Debug, PartialEq, gpui::Action)]
#[action(namespace = explorer, no_json)]
pub struct SelectTabByIndex {
    pub index: usize,
}

impl ExplorerView {
    pub(super) fn handle_move_large_icon_left(
        &mut self,
        _: &MoveLargeIconLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.selection.selected_indices.is_empty() {
            self.navigate_up_with_watcher(cx);
        } else {
            self.move_large_icon_selection(LargeIconSelectionDirection::Previous);
        }
        cx.notify();
    }

    pub(super) fn handle_move_large_icon_right(
        &mut self,
        _: &MoveLargeIconRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_large_icon_selection(LargeIconSelectionDirection::Next);
        cx.notify();
    }

    pub(super) fn handle_move_large_icon_up(
        &mut self,
        _: &MoveLargeIconUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_large_icon_selection(LargeIconSelectionDirection::Above);
        cx.notify();
    }

    pub(super) fn handle_move_large_icon_down(
        &mut self,
        _: &MoveLargeIconDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_large_icon_selection(LargeIconSelectionDirection::Below);
        cx.notify();
    }

    pub(super) fn handle_extend_large_icon_left(
        &mut self,
        _: &ExtendLargeIconLeft,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_large_icon_selection(LargeIconSelectionDirection::Previous);
        cx.notify();
    }

    pub(super) fn handle_extend_large_icon_right(
        &mut self,
        _: &ExtendLargeIconRight,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_large_icon_selection(LargeIconSelectionDirection::Next);
        cx.notify();
    }

    pub(super) fn handle_extend_large_icon_up(
        &mut self,
        _: &ExtendLargeIconUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_large_icon_selection(LargeIconSelectionDirection::Above);
        cx.notify();
    }

    pub(super) fn handle_extend_large_icon_down(
        &mut self,
        _: &ExtendLargeIconDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_large_icon_selection(LargeIconSelectionDirection::Below);
        cx.notify();
    }

    pub(super) fn handle_move_up(&mut self, _: &MoveUp, _: &mut Window, cx: &mut Context<Self>) {
        self.move_selection(SelectionDirection::Up);
        cx.notify();
    }

    pub(super) fn handle_move_down(
        &mut self,
        _: &MoveDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.move_selection(SelectionDirection::Down);
        cx.notify();
    }

    pub(super) fn handle_extend_up(
        &mut self,
        _: &ExtendUp,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(SelectionDirection::Up);
        cx.notify();
    }

    pub(super) fn handle_extend_down(
        &mut self,
        _: &ExtendDown,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.extend_selection(SelectionDirection::Down);
        cx.notify();
    }

    pub(super) fn handle_move_home(
        &mut self,
        _: &MoveHome,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.request_index_rows(super::search::Demand::Home, cx) {
            self.select_edge(SelectionEdge::Home);
        }
        cx.notify();
    }

    pub(super) fn handle_move_end(&mut self, _: &MoveEnd, _: &mut Window, cx: &mut Context<Self>) {
        if !self.request_index_rows(super::search::Demand::End, cx) {
            self.select_edge(SelectionEdge::End);
        }
        cx.notify();
    }

    pub(super) fn handle_extend_home(
        &mut self,
        _: &ExtendHome,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.request_index_rows(super::search::Demand::ExtendHome, cx) {
            self.extend_selection_to_edge(SelectionEdge::Home);
        }
        cx.notify();
    }

    pub(super) fn handle_extend_end(
        &mut self,
        _: &ExtendEnd,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.request_index_rows(super::search::Demand::ExtendEnd, cx) {
            self.extend_selection_to_edge(SelectionEdge::End);
        }
        cx.notify();
    }

    pub(super) fn handle_go_back(&mut self, _: &GoBack, _: &mut Window, cx: &mut Context<Self>) {
        self.navigate_back_with_watcher(cx);
        cx.notify();
    }

    pub(super) fn handle_go_forward(
        &mut self,
        _: &GoForward,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.navigate_forward_with_watcher(cx);
        cx.notify();
    }

    pub(super) fn handle_go_up(&mut self, _: &GoUp, _: &mut Window, cx: &mut Context<Self>) {
        self.navigate_up_with_watcher(cx);
        cx.notify();
    }

    pub(super) fn file_list_accepts_shortcuts(&self, window: &Window) -> bool {
        self.pane_active
            && !self.pane_input_blocked
            && self
                .focus_handle
                .as_ref()
                .is_some_and(|focus| focus.is_focused(window))
            && !self.has_active_text_input()
            && self.context_menu.is_none()
            && self.open_utility_menu.is_none()
            && !self.search.index_menu_open
            && self.scrollbar_drag.is_none()
            && self.horizontal_scrollbar_drag.is_none()
            && self.sidebar_resize_drag.is_none()
            && self.file_column_resize_drag.is_none()
    }

    pub(super) fn handle_cancel_drag(
        &mut self,
        _: &CancelDrag,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.search.index_menu_open {
            self.search.index_menu_open = false;
            cx.stop_propagation();
            cx.notify();
            return;
        }
        let stopped_drag = cx.stop_active_drag(window);
        let stopped_mouse_selection_drag = self.cancel_mouse_selection_drag();
        let cleared_drop_indicator = self.clear_drop_indicator();
        let cleared_sidebar_drag = self.dragging_sidebar_item.take().is_some();

        let cancelled_drag = stopped_drag
            || stopped_mouse_selection_drag
            || cleared_drop_indicator
            || cleared_sidebar_drag;

        // One Esc cancels the drag. A subsequent Esc can clear the selection.
        if !cancelled_drag {
            if self.selection.selected_indices.is_empty()
                || !self.file_list_accepts_shortcuts(window)
            {
                return;
            }
            self.cancel_pending_transfer_reveal();
            self.pending_delete_reveal.take();
            self.clear_selection();
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub(super) fn handle_open_selected(
        &mut self,
        _: &OpenSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_trash_view() {
            self.open_selected_properties(window, cx);
            cx.notify();
            return;
        }
        if let Some(action) = self.activate_focused_entry_with_watcher(false, cx) {
            self.perform_entry_action(action, window, cx);
        }
        cx.notify();
    }

    pub(super) fn handle_open_selected_in_new_tab(
        &mut self,
        _: &OpenSelectedInNewTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_trash_view() {
            self.open_selected_properties(window, cx);
            cx.notify();
            return;
        }
        if let Some(action) = self.activate_focused_entry_in_new_tab_with_watcher(false, cx) {
            self.perform_entry_action(action, window, cx);
        }
        cx.notify();
    }

    pub(super) fn handle_open_settings(
        &mut self,
        _: &OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = cx
            .global::<crate::settings::SettingsState>()
            .settings_path()
            .map(Path::to_path_buf);
        match path {
            Some(path) => self.open_file_with_default_app(&path, window, cx),
            None => self.set_error_notice(
                "Could not open settings.json: settings file path is unavailable".to_owned(),
            ),
        }
        cx.notify();
    }

    pub(super) fn handle_enter_selected(
        &mut self,
        _: &EnterSelected,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_trash_view() {
            self.open_selected_properties(window, cx);
            cx.notify();
            return;
        }
        if crate::explorer::archive_fs::is_archive_path(&self.path)
            && self.selection.selected_indices.len() > 1
        {
            self.open_selected_files_with_default_app(window, cx);
            cx.notify();
            return;
        }
        if let Some(action) = self.activate_focused_entry_with_watcher(true, cx) {
            self.perform_entry_action(action, window, cx);
        }
        cx.notify();
    }

    pub(super) fn handle_enter_selected_in_new_tab(
        &mut self,
        _: &EnterSelectedInNewTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_trash_view() {
            self.open_selected_properties(window, cx);
            cx.notify();
            return;
        }
        if let Some(action) = self.activate_focused_entry_in_new_tab_with_watcher(true, cx) {
            self.perform_entry_action(action, window, cx);
        }
        cx.notify();
    }

    pub(super) fn handle_refresh(&mut self, _: &Refresh, _: &mut Window, cx: &mut Context<Self>) {
        if self.is_sidebar_group_view() {
            self.refresh_sidebar_group_view(cx);
        } else {
            self.refresh_with_entry_metadata_and_search_resolution(cx);
        }
        self.refresh_sidebar_folders(cx);
        cx.notify();
    }

    pub(super) fn handle_select_all(
        &mut self,
        _: &SelectAll,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.request_index_rows(super::search::Demand::SelectAll, cx) {
            self.select_all_entries();
        }
        cx.notify();
    }

    pub(super) fn handle_copy_selected(
        &mut self,
        _: &CopySelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_active_text_input() {
            cx.stop_propagation();
            return;
        }
        self.copy_selected_to_clipboard(cx);
        cx.notify();
    }

    pub(super) fn handle_cut_selected(
        &mut self,
        _: &CutSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_active_text_input() {
            cx.stop_propagation();
            return;
        }
        self.cut_selected_to_clipboard(cx);
        cx.notify();
    }

    pub(super) fn handle_paste_clipboard(
        &mut self,
        _: &PasteClipboard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_active_text_input() {
            cx.stop_propagation();
            return;
        }
        self.paste_clipboard(window, cx);
        cx.notify();
    }

    pub(super) fn handle_undo_file_operation(
        &mut self,
        _: &UndoFileOperation,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.has_active_text_input() || self.is_sidebar_group_view() {
            cx.stop_propagation();
            return;
        }
        self.undo_file_operation(cx);
        cx.notify();
    }

    pub(super) fn handle_trash_selected(
        &mut self,
        _: &TrashSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.trash_selected_paths(cx);
        cx.notify();
    }

    pub(super) fn handle_permanently_delete_selected(
        &mut self,
        _: &PermanentlyDeleteSelected,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.request_permanent_delete_selected(cx);
        cx.notify();
    }

    pub(super) fn handle_create_new_folder(
        &mut self,
        _: &CreateNewFolder,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_new_folder(window, cx);
        cx.notify();
    }

    pub(super) fn handle_create_new_file(
        &mut self,
        _: &CreateNewFile,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.create_new_file(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::{
        clipboard::{
            FileClipboard, FileClipboardOperation, clipboard_item_for_files,
            file_clipboard_from_item,
        },
        file_commands::{FileOperationUndo, TrashUndo},
        test_support::{TempDir, selected_names, test_view_entity, test_view_entity_at_path},
    };
    use gpui::{AppContext, ClipboardItem, Image, ImageFormat, TestAppContext};
    use std::fs;

    #[gpui::test]
    fn escape_clears_selection_and_pending_reveals_only_when_selected(cx: &mut TestAppContext) {
        use crate::explorer::{
            remote_transfer::RevealTarget,
            view::{PendingTransferReveal, TransferRevealJob},
        };

        cx.update(|app| app.bind_keys(crate::app::platform_key_bindings()));
        let (temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        cx.update(|_, app| {
            view.update(app, |v, _| {
                v.pending_transfer_reveal = Some(PendingTransferReveal {
                    job_id: TransferRevealJob::Server(1),
                    target: RevealTarget {
                        directory: temp.path().to_path_buf(),
                        paths: vec![temp.path().join("b.txt")],
                    },
                });
            });
        });
        cx.simulate_keystrokes("escape");
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                assert!(v.pending_transfer_reveal.is_some());
                v.select_single_index(1);
                *v.pending_delete_reveal.borrow_mut() = Some(temp.path().join("b.txt"));
                cx.notify();
            });
        });
        cx.simulate_keystrokes("escape");
        cx.read_entity(&view, |v, _| {
            assert_eq!(v.selection, Default::default());
            assert!(v.pending_transfer_reveal.is_none());
            assert!(v.pending_delete_reveal.borrow().is_none());
        });
        cx.simulate_keystrokes("down");
        cx.read_entity(&view, |v, _| assert_eq!(selected_names(v), ["a.txt"]));
    }

    #[gpui::test]
    fn escape_cancels_rename_and_drag_before_deselecting(cx: &mut TestAppContext) {
        cx.update(|app| app.bind_keys(crate::app::platform_key_bindings()));
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        cx.simulate_keystrokes("down f2");
        cx.read_entity(&view, |v, _| assert!(v.has_active_text_input()));
        cx.simulate_keystrokes("escape");
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                assert!(!v.has_active_text_input());
                assert_eq!(selected_names(v), ["a.txt"]);
                v.begin_mouse_selection_drag(
                    gpui::MouseButton::Left,
                    Default::default(),
                    Default::default(),
                );
                cx.notify();
            });
        });
        cx.simulate_keystrokes("escape");
        cx.read_entity(&view, |v, _| {
            assert!(v.mouse_selection_drag.is_none());
            assert_eq!(selected_names(v), ["a.txt"]);
        });
        cx.simulate_keystrokes("escape");
        cx.read_entity(&view, |v, _| {
            assert!(v.selection.selected_indices.is_empty())
        });
    }

    #[gpui::test]
    fn selection_action_handlers_move_extend_and_select_all(cx: &mut TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt", "c.txt"]);

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.handle_move_down(&MoveDown, window, cx);
                assert_eq!(selected_names(view), vec!["a.txt"]);

                view.handle_move_down(&MoveDown, window, cx);
                assert_eq!(selected_names(view), vec!["b.txt"]);

                view.handle_extend_down(&ExtendDown, window, cx);
                assert_eq!(selected_names(view), vec!["b.txt", "c.txt"]);

                view.handle_move_home(&MoveHome, window, cx);
                assert_eq!(selected_names(view), vec!["a.txt"]);

                view.handle_extend_end(&ExtendEnd, window, cx);
                assert_eq!(selected_names(view), vec!["a.txt", "b.txt", "c.txt"]);

                view.handle_select_all(&SelectAll, window, cx);
                assert_eq!(selected_names(view), vec!["a.txt", "b.txt", "c.txt"]);
            });
        });
    }

    #[gpui::test]
    fn large_icon_left_without_selection_navigates_up(cx: &mut TestAppContext) {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir(&child).expect("create child directory");
        fs::write(child.join("inside.txt"), b"inside").expect("create child entry");
        let root = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, child);

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                assert!(view.selection.selected_indices.is_empty());
                view.handle_move_large_icon_left(&MoveLargeIconLeft, window, cx);
                assert_eq!(view.path, root);
            });
        });
    }

    #[gpui::test]
    fn large_icon_left_with_focused_but_deselected_item_navigates_up(cx: &mut TestAppContext) {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir(&child).expect("create child directory");
        fs::write(child.join("inside.txt"), b"inside").expect("create child entry");
        let root = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, child);

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.select_single_index(0);
                view.toggle_selection_index(0);
                assert_eq!(view.selection.focused_index, Some(0));
                assert!(view.selection.selected_indices.is_empty());

                view.handle_move_large_icon_left(&MoveLargeIconLeft, window, cx);
                assert_eq!(view.path, root);
            });
        });
    }

    #[gpui::test]
    fn large_icon_left_with_selection_moves_to_previous_item(cx: &mut TestAppContext) {
        let (temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let root = temp.path().to_path_buf();

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.select_single_index(1);
                view.handle_move_large_icon_left(&MoveLargeIconLeft, window, cx);

                assert_eq!(view.path, root);
                assert_eq!(selected_names(view), vec!["a.txt"]);
            });
        });
    }

    #[gpui::test]
    fn clipboard_action_handlers_copy_and_mark_cut_selection(cx: &mut TestAppContext) {
        let (temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let cut_path = temp.path().join("b.txt");

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.select_single_index(1);
                view.handle_copy_selected(&CopySelected, window, cx);
                assert!(view.cut_paths.is_empty());

                view.handle_cut_selected(&CutSelected, window, cx);
                assert!(view.entry_is_cut(&cut_path));
            });
        });

        let item = cx.read_from_clipboard().expect("clipboard item");
        let clipboard = file_clipboard_from_item(&item).expect("file clipboard");
        assert_eq!(clipboard.operation, FileClipboardOperation::Cut);
        assert_eq!(clipboard.paths, vec![cut_path]);
    }

    #[gpui::test]
    fn active_text_input_blocks_file_clipboard_and_undo_handlers(cx: &mut TestAppContext) {
        let (temp, view, cx) = test_view_entity(cx, &["a.txt"]);
        let external = TempDir::new();
        let external_path = external.path().join("external.txt");
        fs::write(&external_path, b"external").expect("write external file");
        let clipboard =
            FileClipboard::new(FileClipboardOperation::Copy, vec![external_path.clone()]);
        let item = clipboard_item_for_files(&clipboard).expect("file clipboard item");
        cx.update(|_, app| app.write_to_clipboard(item));

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.select_single_path(&temp.path().join("a.txt"));
                view.handle_rename_selected(&RenameSelected, window, cx);
                assert!(view.has_active_text_input());

                view.file_operation_undo_stack
                    .push(FileOperationUndo::Trash(TrashUndo::Unsupported {
                        original_paths: vec![temp.path().join("deleted.txt")],
                        reason: "file undo must remain untouched".to_owned(),
                    }));

                view.handle_paste_clipboard(&PasteClipboard, window, cx);
                view.handle_copy_selected(&CopySelected, window, cx);
                view.handle_cut_selected(&CutSelected, window, cx);
                view.handle_undo_file_operation(&UndoFileOperation, window, cx);

                assert!(view.cut_paths.is_empty());
                assert_eq!(view.file_operation_undo_stack.len(), 1);
                assert!(view.operation_notice.is_none());
            });
        });
        cx.run_until_parked();

        assert!(!temp.path().join("external.txt").exists());
        let item = cx.read_from_clipboard().expect("clipboard item");
        assert_eq!(file_clipboard_from_item(&item), Some(clipboard));
    }

    #[gpui::test]
    fn create_item_action_handlers_create_and_select_new_entries(cx: &mut TestAppContext) {
        let temp = TempDir::new();
        let root = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, root.clone());

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.handle_create_new_folder(&CreateNewFolder, window, cx);
                assert!(root.join("New folder").is_dir());
            });
        });
        cx.run_until_parked();
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                assert_eq!(selected_names(view), vec!["New folder"]);
                let folder_path = root.join("New folder");
                assert!(view.rename_is_active_for_path(&folder_path));
                let rename_focus = view
                    .active_rename_focus_handle()
                    .expect("new folder rename focus");
                assert!(rename_focus.is_focused(window));
                view.cancel_active_rename();
                cx.notify();
            });
        });

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.handle_create_new_file(&CreateNewFile, window, cx);
                assert!(root.join("New file").is_file());
            });
        });
        cx.run_until_parked();
        cx.update(|window, app| {
            view.update(app, |view, _| {
                assert_eq!(selected_names(view), vec!["New file"]);
                let file_path = root.join("New file");
                assert!(view.rename_is_active_for_path(&file_path));
                let rename_focus = view
                    .active_rename_focus_handle()
                    .expect("new file rename focus");
                assert!(rename_focus.is_focused(window));
            });
        });
    }

    #[gpui::test]
    fn navigation_action_handlers_update_history_and_refresh_entries(cx: &mut TestAppContext) {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir(&child).unwrap();
        fs::write(child.join("inside.txt"), b"inside").unwrap();
        let root = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, child.clone());

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.handle_go_up(&GoUp, window, cx);
                assert_eq!(view.path, root);
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec!["child"]);
        });

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.handle_go_back(&GoBack, window, cx);
                assert_eq!(view.path, child);
            });
        });
        cx.run_until_parked();

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.handle_go_forward(&GoForward, window, cx);
                assert_eq!(view.path, root);
            });
        });
        cx.run_until_parked();

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                fs::write(root.join("new.txt"), b"new").unwrap();
                view.handle_refresh(&Refresh, window, cx);
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(view.entries.iter().any(|entry| entry.name == "new.txt"));
        });
    }

    #[gpui::test]
    fn open_settings_action_reports_unavailable_settings_path(cx: &mut TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt"]);

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.handle_open_settings(&OpenSettings, window, cx);
                assert_eq!(
                    view.operation_notice
                        .as_ref()
                        .map(|notice| notice.text.as_str()),
                    Some("Could not open settings.json: settings file path is unavailable")
                );
            });
        });
    }

    #[gpui::test]
    fn permanent_delete_action_stages_selected_paths_for_confirmation(cx: &mut TestAppContext) {
        let (temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let selected = temp.path().join("b.txt");

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.select_single_path(&selected);
                view.handle_permanently_delete_selected(&PermanentlyDeleteSelected, window, cx);
                assert_eq!(
                    view.pending_permanent_delete
                        .as_ref()
                        .map(|pending| pending.paths.as_slice()),
                    Some([selected.clone()].as_slice())
                );
                assert!(view.operation_notice.is_none());
            });
        });
    }

    #[gpui::test]
    fn paste_clipboard_action_saves_clipboard_image(cx: &mut TestAppContext) {
        let temp = TempDir::new();
        let root = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, root.clone());
        let image = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3, 4]);
        cx.update(|_, app| app.write_to_clipboard(ClipboardItem::new_image(&image)));

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.handle_paste_clipboard(&PasteClipboard, window, cx);
                assert_eq!(fs::read(root.join("image.png")).unwrap(), vec![1, 2, 3, 4]);
            });
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, _| {
                assert_eq!(selected_names(view), vec!["image.png"]);
            });
        });
    }
}
