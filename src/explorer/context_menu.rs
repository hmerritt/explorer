use std::{
    ffi::OsString,
    io,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

use git2::Repository;
use gpui::{ClipboardItem, Context, Pixels, Point, Window};

use crate::explorer::{
    DirectoryKind,
    entry::FileEntry,
    filesystem::archive_path_is_supported,
    filesystem::format_open_error,
    filesystem::mountable_image_path_is_supported,
    formatting::format_timestamp,
    navigation::{HistoryMode, directory_new_tab_target},
    rename::ActiveTextInput,
    text_input::EditableTextState,
    view::{ExplorerView, ExplorerViewEvent},
};
use crate::settings::{
    ContextMenuAction, ContextMenuConfiguredIcon, ContextMenuOnlyFilter, CustomContextMenuItem,
    SidebarHiddenItem, resolve_context_menu_only_filter,
};

pub(super) const CONTEXT_MENU_BORDER_WIDTH: f32 = 1.0;
pub(super) const CONTEXT_MENU_ROW_HEIGHT: f32 = 30.0;
pub(super) const CONTEXT_MENU_SEPARATOR_HEIGHT: f32 = 10.0;
const CONTEXT_MENU_SUBMENU_OVERLAP: f32 = 1.0;

fn bin_context_menu_items(selected: bool) -> Vec<ContextMenuItem> {
    let action = |id: &str, label: String, command, icon| ContextMenuItem::Action {
        id: id.into(),
        label,
        command,
        icon,
        enabled: true,
    };
    if selected {
        vec![
            action(
                "context-menu-bin-restore",
                "Restore".into(),
                ContextMenuCommand::RestoreBinSelected,
                None,
            ),
            action(
                "context-menu-bin-restore-to",
                "Restore to…".into(),
                ContextMenuCommand::RestoreBinToFolder,
                None,
            ),
            ContextMenuItem::Separator,
            action(
                "context-menu-bin-cut",
                "Cut".into(),
                ContextMenuCommand::CutSelected,
                Some(ContextMenuIcon::Cut),
            ),
            action(
                "context-menu-bin-delete",
                "Delete".into(),
                ContextMenuCommand::DeleteSelected,
                Some(ContextMenuIcon::Delete),
            ),
            action(
                "context-menu-bin-properties",
                "Properties".into(),
                ContextMenuCommand::PropertiesSelected,
                Some(ContextMenuIcon::Properties),
            ),
        ]
    } else {
        vec![action(
            "context-menu-bin-empty",
            format!("Empty {}", super::trash::label()),
            ContextMenuCommand::EmptyBin,
            Some(ContextMenuIcon::Delete),
        )]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ContextMenuState {
    pub(super) origin: Point<Pixels>,
    pub(super) items: Vec<ContextMenuItem>,
    pub(super) hovered_path: Vec<usize>,
    pub(super) source: Option<ContextMenuSource>,
    pub(super) native_icon_entry: Option<FileEntry>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ContextMenuSource {
    SidebarItem { row_id: usize },
    TextInput(ActiveTextInput),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TextEditCommand {
    Undo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) enum ContextMenuItem {
    Action {
        id: String,
        icon: Option<ContextMenuIcon>,
        label: String,
        command: ContextMenuCommand,
        enabled: bool,
    },
    Submenu {
        id: String,
        icon: Option<ContextMenuIcon>,
        label: String,
        children: Vec<ContextMenuItem>,
    },
    Separator,
    Detail {
        label: &'static str,
        value: String,
        icon_slot: ContextMenuIconSlot,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ContextMenuIconSlot {
    Reserve,
    Collapse,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ContextMenuIcon {
    Check,
    Cut,
    Copy,
    CopyAsPath,
    Paste,
    Delete,
    Rename,
    PowerRename,
    New,
    Properties,
    RunElevated,
    Compress,
    Extract,
    Mount,
    File,
    NativeFile,
    Folder,
    FolderKind(Option<DirectoryKind>),
    FolderKindForPath {
        path: PathBuf,
        kind: Option<DirectoryKind>,
    },
    ImagePath(PathBuf),
    ImagePathWithExecutableFallback(PathBuf),
    ImageUrl(String),
    ImageUrlWithExecutableFallback(String),
    NativePath(PathBuf),
    NativePathOptional(PathBuf),
    NewTab,
    OpenWith,
    OpenLocation,
    Eject,
    Unpin,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ContextMenuCommand {
    MediaLocation(PathBuf),
    EditText {
        input: ActiveTextInput,
        command: TextEditCommand,
    },
    ToggleFileColumn(crate::settings::FileColumnKind),
    RestoreBinSelected,
    RestoreBinToFolder,
    EmptyBin,
    OpenDirectory {
        path: PathBuf,
    },
    OpenDirectoryInNewTab {
        path: PathBuf,
    },
    OpenItemLocation {
        directory: PathBuf,
        select_path: PathBuf,
    },
    OpenSelectedFiles,
    ChooseApplication {
        path: PathBuf,
    },
    #[cfg(target_os = "macos")]
    OpenWithApplication {
        target: PathBuf,
        application: PathBuf,
    },
    OpenSelectedDirectoriesInNewTabs,
    CutSelected,
    CopySelected,
    CopyPath {
        path: PathBuf,
    },
    CopyRepoRelativePath {
        relative_path: String,
    },
    Paste,
    ExtractSelectedArchives,
    MountSelectedImage,
    DeleteSelected,
    RenameSelected,
    PowerRename,
    PropertiesSelected,
    PropertiesForPath {
        path: PathBuf,
    },
    RunSelectedElevated {
        paths: Vec<PathBuf>,
    },
    NewFile,
    NewFolder,
    Compress {
        paths: Vec<PathBuf>,
    },
    RunCustom {
        hide_console: bool,
        executable: PathBuf,
        args: Vec<String>,
        targets: Vec<PathBuf>,
        working_directory: PathBuf,
    },
    EjectMountedVolume {
        path: PathBuf,
    },
    UnpinSidebar {
        configured_index: usize,
    },
    HideSidebarItem {
        item: SidebarHiddenItem,
    },
}

impl ContextMenuState {
    pub(super) fn new(origin: Point<Pixels>, items: Vec<ContextMenuItem>) -> Self {
        Self {
            origin,
            items,
            hovered_path: Vec::new(),
            source: None,
            native_icon_entry: None,
        }
    }

    pub(super) fn new_with_native_icon_entry(
        origin: Point<Pixels>,
        items: Vec<ContextMenuItem>,
        native_icon_entry: Option<FileEntry>,
    ) -> Self {
        Self {
            origin,
            items,
            hovered_path: Vec::new(),
            source: None,
            native_icon_entry,
        }
    }

    pub(super) fn new_with_source(
        origin: Point<Pixels>,
        items: Vec<ContextMenuItem>,
        source: ContextMenuSource,
    ) -> Self {
        Self {
            origin,
            items,
            hovered_path: Vec::new(),
            source: Some(source),
            native_icon_entry: None,
        }
    }
}

fn text_context_menu_items(
    input: ActiveTextInput,
    text: &EditableTextState,
    can_paste: bool,
) -> Vec<ContextMenuItem> {
    let selected = !text.selected_range.is_empty();
    let action = |id: &str, label: &str, command, enabled| ContextMenuItem::Action {
        id: format!("text-context-menu-{id}"),
        label: label.into(),
        command: ContextMenuCommand::EditText { input, command },
        icon: None,
        enabled,
    };
    vec![
        action("undo", "Undo", TextEditCommand::Undo, text.can_undo()),
        ContextMenuItem::Separator,
        action("cut", "Cut", TextEditCommand::Cut, selected),
        action("copy", "Copy", TextEditCommand::Copy, selected),
        action("paste", "Paste", TextEditCommand::Paste, can_paste),
        action("delete", "Delete", TextEditCommand::Delete, selected),
        ContextMenuItem::Separator,
        action(
            "select-all",
            "Select All",
            TextEditCommand::SelectAll,
            !text.content.is_empty(),
        ),
    ]
}

impl ExplorerView {
    pub(super) fn text_input_state(&self, input: ActiveTextInput) -> Option<&EditableTextState> {
        match input {
            ActiveTextInput::Rename => self.active_rename.as_deref(),
            ActiveTextInput::Address => self.active_address_bar.as_deref(),
            ActiveTextInput::Search => self.search_is_editing().then_some(&*self.search),
        }
    }

    pub(super) fn close_text_context_menu(&mut self, input: ActiveTextInput) -> bool {
        if self
            .context_menu
            .as_ref()
            .is_some_and(|menu| menu.source == Some(ContextMenuSource::TextInput(input)))
        {
            self.close_context_menu()
        } else {
            false
        }
    }

    pub(super) fn paste_into_text_input(
        &mut self,
        input: ActiveTextInput,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: fn(&mut Self, &str, &mut Context<Self>),
    ) {
        if cfg!(test) {
            if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
                apply(self, &text.replace(['\r', '\n'], " "), cx);
            }
            return;
        }
        let Some(editor) = self.text_input_state(input) else {
            return;
        };
        let focus = window.focused(cx);
        let view_revision = self.clipboard_target_revision;
        let content = editor.content.clone();
        let selection = editor.selected_range.clone();
        let read = super::clipboard::request_clipboard_read(cx);
        cx.spawn_in(window, async move |this, cx| {
            let (revision, item) = read.await;
            let Some(text) = item.and_then(|item| item.text()) else {
                return;
            };
            let _ = this.update_in(cx, |view, window, cx| {
                if super::clipboard::clipboard_read_is_current(revision, cx)
                    && view.clipboard_target_revision == view_revision
                    && window.is_window_active()
                    && view.pane_visible
                    && window.focused(cx) == focus
                    && view.active_text_input() == Some(input)
                    && view.text_input_state(input).is_some_and(|editor| {
                        editor.content == content && editor.selected_range == selection
                    })
                {
                    apply(view, &text.replace(['\r', '\n'], " "), cx);
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub(super) fn open_text_context_menu(
        &mut self,
        input: ActiveTextInput,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if input == ActiveTextInput::Search
            && !self.search_is_editing()
            && !self.start_search_edit(window, cx)
        {
            return;
        }
        let can_paste = super::clipboard::clipboard_has_text(cx);
        let Some(text) = self.text_input_state(input) else {
            return;
        };
        let items = text_context_menu_items(input, text, can_paste);
        self.cancel_pending_click_rename();
        self.cancel_mouse_selection_drag();
        self.open_utility_menu = None;
        self.context_menu = Some(ContextMenuState::new_with_source(
            origin,
            items,
            ContextMenuSource::TextInput(input),
        ));
        let focus = match input {
            ActiveTextInput::Rename => self.active_rename_focus_handle(),
            ActiveTextInput::Address => self.active_address_focus_handle(),
            ActiveTextInput::Search => self.active_search_focus_handle(),
        };
        if let Some(focus) = focus {
            focus.focus(window);
        }
        cx.notify();
    }

    fn execute_text_context_menu_command(
        &mut self,
        input: ActiveTextInput,
        command: TextEditCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_text_input() != Some(input) {
            return;
        }
        // Validate the target before touching an editor: it may have ended since
        // the menu opened. In particular, Delete here must never delete a file.
        let Some(text) = self.text_input_state(input) else {
            return;
        };
        if matches!(
            command,
            TextEditCommand::Cut | TextEditCommand::Copy | TextEditCommand::Delete
        ) && text.selected_range.is_empty()
        {
            return;
        }
        macro_rules! route {
            ($rename:ident, $address:ident, $search:ident, $rename_action:ident, $address_action:ident, $search_action:ident) => {
                match input {
                    ActiveTextInput::Rename => self.$rename(&super::$rename_action, window, cx),
                    ActiveTextInput::Address => self.$address(&super::$address_action, window, cx),
                    ActiveTextInput::Search => self.$search(&super::$search_action, window, cx),
                }
            };
        }
        match command {
            TextEditCommand::Undo => self.handle_text_input_undo(&super::TextInputUndo, window, cx),
            TextEditCommand::Cut => route!(
                handle_rename_cut,
                handle_address_cut,
                handle_search_cut,
                RenameCut,
                AddressCut,
                SearchCut
            ),
            TextEditCommand::Copy => route!(
                handle_rename_copy,
                handle_address_copy,
                handle_search_copy,
                RenameCopy,
                AddressCopy,
                SearchCopy
            ),
            TextEditCommand::Paste => route!(
                handle_rename_paste,
                handle_address_paste,
                handle_search_paste,
                RenamePaste,
                AddressPaste,
                SearchPaste
            ),
            TextEditCommand::Delete => route!(
                handle_rename_delete,
                handle_address_delete,
                handle_search_delete,
                RenameDelete,
                AddressDelete,
                SearchDelete
            ),
            TextEditCommand::SelectAll => route!(
                handle_rename_select_all,
                handle_address_select_all,
                handle_search_select_all,
                RenameSelectAll,
                AddressSelectAll,
                SearchSelectAll
            ),
        }
    }

    pub(super) fn open_folder_context_menu(
        &mut self,
        origin: Point<Pixels>,
        can_paste: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.commit_active_rename_before_interaction(window, cx) {
            return false;
        }

        self.clear_selection();
        self.finish_search_edit();
        self.cancel_address_bar_edit();
        self.cancel_pending_click_rename();
        self.open_utility_menu = None;
        let custom_items = cx
            .try_global::<crate::settings::SettingsState>()
            .map(|settings| settings.value.contextmenu.items.clone())
            .unwrap_or_default();
        if self.is_trash_view() {
            self.context_menu = Some(ContextMenuState::new(origin, bin_context_menu_items(false)));
            return true;
        }
        if self.is_media_view() {
            self.context_menu = Some(ContextMenuState::new(
                origin,
                vec![media_location_item(
                    &self.path,
                    self.has_media_bookmark(&self.path),
                )],
            ));
            return true;
        }
        self.context_menu = Some(ContextMenuState::new(
            origin,
            folder_context_menu_items_with_custom_and_times(
                &self.path,
                self.directory_times,
                can_paste && crate::explorer::explorer_fs::ExplorerFs::new().can_mutate(&self.path),
                &self.date_format,
                &custom_items,
            ),
        ));
        true
    }

    pub(super) fn open_sidebar_context_menu(
        &mut self,
        origin: Point<Pixels>,
        path: PathBuf,
        row_id: usize,
        configured_index: Option<usize>,
        hide_item: Option<SidebarHiddenItem>,
        open_icon_kind: Option<DirectoryKind>,
        can_eject: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.commit_active_rename_before_interaction(window, cx) {
            return false;
        }

        self.clear_selection();
        self.finish_search_edit();
        self.cancel_address_bar_edit();
        self.cancel_pending_click_rename();
        self.open_utility_menu = None;
        if super::trash::is_root(&path) {
            let mut items = vec![ContextMenuItem::Action {
                id: "context-menu-bin-open".into(),
                icon: None,
                label: "Open".into(),
                command: ContextMenuCommand::OpenDirectory {
                    path: super::trash::root(),
                },
                enabled: true,
            }];
            items.push(ContextMenuItem::Action {
                id: "context-menu-bin-empty".into(),
                icon: Some(ContextMenuIcon::Delete),
                label: format!("Empty {}", super::trash::label()),
                command: ContextMenuCommand::EmptyBin,
                enabled: true,
            });
            self.context_menu = Some(ContextMenuState::new_with_source(
                origin,
                items,
                ContextMenuSource::SidebarItem { row_id },
            ));
            return true;
        }
        self.context_menu = Some(ContextMenuState::new_with_source(
            origin,
            sidebar_context_menu_items(
                path,
                configured_index,
                hide_item,
                open_icon_kind,
                can_eject,
            ),
            ContextMenuSource::SidebarItem { row_id },
        ));
        true
    }

    pub(super) fn open_entry_context_menu(
        &mut self,
        origin: Point<Pixels>,
        entry: &FileEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.commit_active_rename_before_interaction(window, cx) {
            return false;
        }

        let Some(ix) = self.entry_index_by_path(&entry.path) else {
            return false;
        };
        if !self.entry_is_selected(ix) {
            self.select_single_index(ix);
        }

        self.finish_search_edit();
        self.cancel_address_bar_edit();
        self.cancel_pending_click_rename();
        self.open_utility_menu = None;
        if self.is_trash_view() {
            self.context_menu = Some(ContextMenuState::new(origin, bin_context_menu_items(true)));
            return true;
        }
        let selected_context = self.selected_entry_context();
        if self.is_sidebar_group_view() {
            self.context_menu = Some(ContextMenuState::new_with_native_icon_entry(
                origin,
                sidebar_group_entry_context_menu_items(
                    selected_context.single_directory_open_target,
                    selected_context.selected_count,
                    self.selected_paths(),
                ),
                selected_context.native_icon_entry,
            ));
            return true;
        }
        let custom_items = cx
            .try_global::<crate::settings::SettingsState>()
            .map(|settings| settings.value.contextmenu.items.clone())
            .unwrap_or_default();
        let targets = self.selected_paths();
        let selected_entries = self.selected_entries();
        let custom_working_directory =
            item_context_menu_working_directory(&entry.path, entry.is_directory_like(), &self.path);
        self.context_menu = Some(ContextMenuState::new_with_native_icon_entry(
            origin,
            entry_context_menu_items_with_custom_in_directory(
                selected_context.single_directory_open_target,
                selected_context.selected_count,
                selected_context.file_open_count,
                selected_context.directory_new_tab_count,
                self.can_start_selected_rename(),
                selected_context.native_icon_entry.is_some(),
                self.recursive_search_results_active(),
                &custom_items,
                &targets,
                &selected_entries,
                &custom_working_directory,
            ),
            selected_context.native_icon_entry,
        ));
        #[cfg(target_os = "macos")]
        self.resolve_mac_menu_applications(cx);
        true
    }

    pub(super) fn open_selected_entries_context_menu(
        &mut self,
        origin: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.commit_active_rename_before_interaction(window, cx) {
            return false;
        }

        let Some((focused_entry_path, focused_entry_is_directory)) = self
            .focused_entry()
            .map(|entry| (entry.path.clone(), entry.is_directory_like()))
        else {
            return false;
        };

        self.finish_search_edit();
        self.cancel_address_bar_edit();
        self.cancel_pending_click_rename();
        self.open_utility_menu = None;
        if self.is_trash_view() {
            self.context_menu = Some(ContextMenuState::new(origin, bin_context_menu_items(true)));
            return true;
        }
        let selected_context = self.selected_entry_context();
        if self.is_sidebar_group_view() {
            self.context_menu = Some(ContextMenuState::new_with_native_icon_entry(
                origin,
                sidebar_group_entry_context_menu_items(
                    selected_context.single_directory_open_target,
                    selected_context.selected_count,
                    self.selected_paths(),
                ),
                selected_context.native_icon_entry,
            ));
            return true;
        }
        let custom_items = cx
            .try_global::<crate::settings::SettingsState>()
            .map(|settings| settings.value.contextmenu.items.clone())
            .unwrap_or_default();
        let targets = self.selected_paths();
        let selected_entries = self.selected_entries();
        let custom_working_directory = item_context_menu_working_directory(
            &focused_entry_path,
            focused_entry_is_directory,
            &self.path,
        );
        self.context_menu = Some(ContextMenuState::new_with_native_icon_entry(
            origin,
            entry_context_menu_items_with_custom_in_directory(
                selected_context.single_directory_open_target,
                selected_context.selected_count,
                selected_context.file_open_count,
                selected_context.directory_new_tab_count,
                self.can_start_selected_rename(),
                selected_context.native_icon_entry.is_some(),
                self.recursive_search_results_active(),
                &custom_items,
                &targets,
                &selected_entries,
                &custom_working_directory,
            ),
            selected_context.native_icon_entry,
        ));
        #[cfg(target_os = "macos")]
        self.resolve_mac_menu_applications(cx);
        true
    }

    pub(super) fn close_context_menu(&mut self) -> bool {
        self.context_menu.take().is_some()
    }

    pub(super) fn set_context_menu_hovered_path(&mut self, path: Vec<usize>) {
        if let Some(menu) = self.context_menu.as_mut() {
            menu.hovered_path = path;
        }
    }

    pub(super) fn execute_context_menu_command(
        &mut self,
        command: ContextMenuCommand,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.close_context_menu();
        self.open_utility_menu = None;

        if let ContextMenuCommand::EditText { input, command } = command {
            self.execute_text_context_menu_command(input, command, window, cx);
            return;
        }

        if !self.commit_active_rename_before_interaction(window, cx) {
            return;
        }

        match command {
            ContextMenuCommand::EditText { .. } => unreachable!("text commands are handled above"),
            ContextMenuCommand::ToggleFileColumn(kind) => self.toggle_folder_column(kind, cx),
            ContextMenuCommand::RestoreBinSelected => self.restore_bin_selected(cx),
            ContextMenuCommand::RestoreBinToFolder => self.restore_bin_to_folder(cx),
            ContextMenuCommand::EmptyBin => self.empty_bin(cx),
            ContextMenuCommand::OpenDirectory { path } => {
                self.navigate_to_directory_with_watcher(path, HistoryMode::Record, cx);
            }
            ContextMenuCommand::OpenDirectoryInNewTab { path } => {
                cx.emit(crate::explorer::view::ExplorerViewEvent::OpenDirectoryInNewTab(path));
            }
            ContextMenuCommand::OpenItemLocation {
                directory,
                select_path,
            } => {
                self.navigate_to_directory_with_watcher_selecting(
                    directory,
                    HistoryMode::Record,
                    vec![select_path],
                    cx,
                );
            }
            ContextMenuCommand::OpenSelectedFiles => {
                self.open_selected_files_with_default_app(window, cx);
            }
            ContextMenuCommand::ChooseApplication { path } => {
                self.choose_application_for_file(path, window, cx);
            }
            #[cfg(target_os = "macos")]
            ContextMenuCommand::OpenWithApplication {
                target,
                application,
            } => {
                self.open_file_with_application(target, application, window, cx);
            }
            ContextMenuCommand::OpenSelectedDirectoriesInNewTabs => {
                self.open_archive_targets(self.selected_directory_new_tab_targets(), true, cx);
            }
            ContextMenuCommand::CutSelected => self.cut_selected_to_clipboard(cx),
            ContextMenuCommand::CopySelected => self.copy_selected_to_clipboard(cx),
            ContextMenuCommand::CopyPath { path } => {
                crate::explorer::clipboard::write_to_clipboard_and_refresh(
                    ClipboardItem::new_string(copy_path_text(self, &path)),
                    cx,
                );
                self.cut_paths.clear();
                self.clear_operation_notice();
            }
            ContextMenuCommand::CopyRepoRelativePath { relative_path } => {
                crate::explorer::clipboard::write_to_clipboard_and_refresh(
                    ClipboardItem::new_string(relative_path),
                    cx,
                );
                self.cut_paths.clear();
                self.clear_operation_notice();
            }
            ContextMenuCommand::Paste => self.paste_clipboard(window, cx),
            ContextMenuCommand::ExtractSelectedArchives => self.extract_selected_archives(cx),
            ContextMenuCommand::MountSelectedImage => self.mount_selected_image(cx),
            ContextMenuCommand::DeleteSelected => self.trash_selected_paths(cx),
            ContextMenuCommand::RenameSelected => {
                self.start_rename_selected(window, cx);
            }
            ContextMenuCommand::PowerRename => self.open_power_rename(window, cx),
            ContextMenuCommand::PropertiesSelected => {
                self.open_selected_properties(window, cx);
            }
            ContextMenuCommand::PropertiesForPath { path } => {
                self.open_properties_for_paths(vec![path], window, cx);
            }
            ContextMenuCommand::RunSelectedElevated { paths } => {
                self.run_selected_paths_elevated(paths, window, cx);
            }
            ContextMenuCommand::NewFile => self.create_new_file(window, cx),
            ContextMenuCommand::NewFolder => self.create_new_folder(window, cx),
            ContextMenuCommand::Compress { paths } => self.compress_paths(paths, cx),
            ContextMenuCommand::RunCustom {
                hide_console,
                executable,
                args,
                targets,
                working_directory,
            } => {
                self.handle_custom_command_result(
                    &executable,
                    run_custom_command(
                        &executable,
                        &args,
                        &targets,
                        &working_directory,
                        hide_console,
                    ),
                );
            }
            ContextMenuCommand::EjectMountedVolume { path } => {
                self.eject_mounted_volume(path, cx);
            }
            ContextMenuCommand::MediaLocation(path) => self.open_media_dialog(Some(path), cx),
            ContextMenuCommand::UnpinSidebar { configured_index } => {
                crate::settings::unpin_sidebar_item(configured_index, cx);
            }
            ContextMenuCommand::HideSidebarItem { item } => {
                if crate::settings::hide_sidebar_item(item, cx) {
                    let settings = cx.global::<crate::settings::SettingsState>().value.clone();
                    self.apply_settings(&settings, cx);
                }
            }
        }
    }

    fn run_selected_paths_elevated(
        &mut self,
        paths: Vec<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() || self.run_elevated_task.is_some() {
            return;
        }

        #[cfg(target_os = "windows")]
        {
            let parent = crate::explorer::windows_shell::parent_hwnd(window);
            self.clear_operation_notice();
            let task = cx.spawn(async move |this, cx| {
                let results = run_elevated_paths_until_not_launched(paths, |path| {
                    windows_run_elevated_path(path, parent)
                });

                let _ = this.update(cx, |explorer, cx| {
                    explorer.run_elevated_task = None;
                    explorer.handle_run_elevated_results(results);
                    cx.notify();
                });
            });
            self.run_elevated_task = Some(task);
        }

        #[cfg(not(target_os = "windows"))]
        {
            let _ = window;
            let _ = cx;
        }
    }

    fn handle_run_elevated_results(&mut self, results: Vec<(PathBuf, io::Result<bool>)>) {
        for (path, result) in results {
            match result {
                Ok(true) => self.clear_operation_notice(),
                Ok(false) => break,
                Err(error) => {
                    self.set_error_notice(format_open_error(&path, &error));
                    break;
                }
            }
        }
    }

    fn handle_custom_command_result(&mut self, executable: &Path, result: std::io::Result<()>) {
        match result {
            Ok(()) => self.clear_operation_notice(),
            Err(error) => {
                self.set_error_notice(format!(
                    "Could not run {}: {error}",
                    executable
                        .file_name()
                        .unwrap_or(executable.as_os_str())
                        .to_string_lossy()
                ));
            }
        }
    }

    fn eject_mounted_volume(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.volume_eject_task.is_some() {
            return;
        }

        self.clear_operation_notice();
        let task_path = path.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { eject_mounted_volume_path(&task_path) })
                .await;

            let _ = this.update(cx, |explorer, cx| {
                explorer.volume_eject_task = None;
                explorer.handle_mounted_volume_eject_result(&path, result, cx);
                cx.notify();
            });
        });
        self.volume_eject_task = Some(task);
    }

    fn handle_mounted_volume_eject_result(
        &mut self,
        path: &Path,
        result: io::Result<()>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => {
                cx.emit(ExplorerViewEvent::MountedVolumeEjected(path.to_path_buf()));
            }
            Err(error) => {
                self.set_error_notice(format!(
                    "Could not eject {}: {error}",
                    mounted_volume_error_name(path)
                ));
            }
        }
    }

    pub(super) fn mount_selected_image(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.selected_mountable_image_path() else {
            return;
        };
        if self.image_mount_task.is_some() {
            return;
        }

        self.clear_operation_notice();
        let task_path = path.clone();
        let task = cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    if !task_path.is_file() {
                        return Err(io::Error::new(
                            io::ErrorKind::NotFound,
                            "The image file is no longer available.",
                        ));
                    }
                    mount_image_path(&task_path)
                })
                .await;

            let _ = this.update(cx, |explorer, cx| {
                explorer.image_mount_task = None;
                explorer.handle_image_mount_result(&path, result, cx);
                cx.notify();
            });
        });
        self.image_mount_task = Some(task);
    }

    fn handle_image_mount_result(
        &mut self,
        path: &Path,
        result: io::Result<()>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok(()) => {
                self.clear_operation_notice();
                self.refresh_with_entry_metadata_resolution(cx);
            }
            Err(error) => {
                self.set_error_notice(format!(
                    "Could not mount {}: {error}",
                    mounted_volume_error_name(path)
                ));
            }
        }
    }

    fn selected_entry_context(&self) -> SelectedEntryContext {
        let selected_count = self.selection.selected_indices.len();
        let file_open_targets = self.selected_file_open_targets();
        let directory_new_tab_targets = self.selected_directory_new_tab_targets();
        let single_directory_open_target = if selected_count == 1 && file_open_targets.is_empty() {
            directory_new_tab_targets
                .first()
                .map(|(path, _)| path.clone())
        } else {
            None
        };
        let native_icon_entry = if selected_count == 1 {
            self.selection
                .selected_indices
                .iter()
                .next()
                .and_then(|ix| self.entries.get(*ix))
                .filter(|entry| entry_is_file_open_target(entry))
                .cloned()
        } else {
            None
        };

        SelectedEntryContext {
            selected_count,
            file_open_count: file_open_targets.len(),
            directory_new_tab_count: directory_new_tab_targets.len(),
            single_directory_open_target,
            native_icon_entry,
        }
    }

    fn selected_file_open_targets(&self) -> Vec<PathBuf> {
        self.selection
            .selected_indices
            .iter()
            .filter_map(|ix| self.entries.get(*ix))
            .filter(|entry| entry_is_file_open_target(entry))
            .map(|entry| entry.path.clone())
            .collect()
    }

    fn selected_directory_new_tab_targets(&self) -> Vec<(PathBuf, bool)> {
        self.selection
            .selected_indices
            .iter()
            .filter_map(|ix| self.entries.get(*ix))
            .filter_map(|entry| {
                directory_new_tab_target(entry)
                    .map(|path| (path, false))
                    .or_else(|| {
                        super::archive_fs::is_archive_entry(entry)
                            .then(|| (entry.path.clone(), true))
                    })
            })
            .collect()
    }

    fn selected_entries(&self) -> Vec<FileEntry> {
        self.selection
            .selected_indices
            .iter()
            .filter_map(|ix| self.entries.get(*ix).cloned())
            .collect()
    }

    pub(super) fn open_selected_files_with_default_app(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let targets = self.selected_file_open_targets();
        if let [path] = targets.as_slice()
            && self
                .entries
                .iter()
                .find(|e| &e.path == path)
                .is_some_and(super::archive_fs::is_archive_entry)
        {
            self.perform_entry_action(
                crate::explorer::navigation::EntryAction::OpenArchive(path.clone()),
                window,
                cx,
            );
            return;
        }
        self.open_files_with_default_app(targets, window, cx);
    }

    #[cfg(test)]
    fn open_selected_files_with(&mut self, mut open: impl FnMut(&Path) -> std::io::Result<()>) {
        for path in self.selected_file_open_targets() {
            let result = open(&path);
            self.handle_open_file_result(&path, result);
        }
    }
}

fn sidebar_group_entry_context_menu_items(
    single_directory_open_target: Option<PathBuf>,
    selected_count: usize,
    selected_paths: Vec<PathBuf>,
) -> Vec<ContextMenuItem> {
    let mut items = Vec::new();
    if let Some(path) = single_directory_open_target {
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-open".to_owned(),
            icon: Some(ContextMenuIcon::FolderKind(None)),
            label: "Open".to_owned(),
            command: ContextMenuCommand::OpenDirectory { path },
            enabled: true,
        });
    }
    if selected_count > 0 {
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-open-new-tab".to_owned(),
            icon: Some(ContextMenuIcon::NewTab),
            label: if selected_count > 1 {
                format!("Open new tabs ({selected_count})")
            } else {
                "Open in new tab".to_owned()
            },
            command: ContextMenuCommand::OpenSelectedDirectoriesInNewTabs,
            enabled: true,
        });
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-copy".to_owned(),
            icon: Some(ContextMenuIcon::Copy),
            label: "Copy".to_owned(),
            command: ContextMenuCommand::CopySelected,
            enabled: true,
        });
        if selected_paths.len() == 1 && super::media::is_media(&selected_paths[0]) {
            items.push(media_location_item(&selected_paths[0], true));
            return items;
        }
        if selected_paths.len() == 1 {
            items.push(ContextMenuItem::Action {
                id: "context-menu-entry-copy-path".to_owned(),
                icon: Some(ContextMenuIcon::CopyAsPath),
                label: "Copy as path".to_owned(),
                command: ContextMenuCommand::CopyPath {
                    path: selected_paths[0].clone(),
                },
                enabled: true,
            });
        }
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-properties".to_owned(),
            icon: Some(ContextMenuIcon::Properties),
            label: "Properties".to_owned(),
            command: ContextMenuCommand::PropertiesSelected,
            enabled: true,
        });
    }
    items
}

fn copy_path_text(view: &ExplorerView, path: &Path) -> String {
    if !cfg!(target_os = "windows")
        || super::remote_fs::is_remote(path)
        || super::archive_fs::is_archive_path(path)
        || super::trash::is_root(path)
        || super::trash::is_item(path)
        || super::portable_devices::is_portable_path(path)
    {
        view.address_text_for_path(path)
    } else {
        crate::os_paths::native_path(path)
            .to_string_lossy()
            .into_owned()
    }
}

fn run_custom_command(
    executable: &Path,
    args: &[String],
    targets: &[PathBuf],
    working_directory: &Path,
    hide_console: bool,
) -> std::io::Result<()> {
    #[cfg(not(windows))]
    let _ = hide_console;
    run_custom_command_with(
        executable,
        args,
        targets,
        working_directory,
        |executable, arguments, working_directory| {
            let mut command = Command::new(executable);
            command.args(arguments);
            command.current_dir(working_directory);
            #[cfg(windows)]
            if hide_console {
                use std::os::windows::process::CommandExt;
                use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;

                command.creation_flags(CREATE_NO_WINDOW);
            }
            command.spawn().map(|_| ())
        },
    )
}

#[cfg(any(target_os = "windows", test))]
fn run_elevated_paths_until_not_launched(
    paths: Vec<PathBuf>,
    mut run_path: impl FnMut(&Path) -> io::Result<bool>,
) -> Vec<(PathBuf, io::Result<bool>)> {
    let mut results = Vec::new();
    for path in paths {
        let result = run_path(&path);
        let launched = result.as_ref().is_ok_and(|launched| *launched);
        results.push((path, result));
        if !launched {
            break;
        }
    }
    results
}

#[cfg(target_os = "windows")]
fn windows_run_elevated_path(
    path: &Path,
    parent: Option<windows::Win32::Foundation::HWND>,
) -> io::Result<bool> {
    use std::ffi::OsStr;

    let mut request = crate::explorer::windows_shell::shell_execute_file_request(
        path,
        OsStr::new("runas"),
        None,
        false,
        false,
        parent,
    );
    crate::explorer::windows_shell::execute_shell_request(&mut request)
}

fn run_custom_command_with(
    executable: &Path,
    args: &[String],
    targets: &[PathBuf],
    working_directory: &Path,
    spawn: impl FnOnce(&Path, &[OsString], &Path) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let arguments = custom_command_arguments(args, targets);
    spawn(
        Path::new(&crate::os_paths::native_path(executable)),
        &arguments,
        Path::new(&crate::os_paths::native_path(working_directory)),
    )
}

fn custom_command_arguments(args: &[String], targets: &[PathBuf]) -> Vec<OsString> {
    let mut arguments = Vec::new();

    for arg in args {
        match arg.as_str() {
            "{path}" => {
                if let Some(target) = targets.first() {
                    arguments.push(crate::os_paths::native_path(target));
                }
            }
            "{paths}" => {
                arguments.extend(
                    targets
                        .iter()
                        .map(|target| crate::os_paths::native_path(target)),
                );
            }
            "{cwd}" => {}
            _ => arguments.push(OsString::from(arg)),
        }
    }

    arguments
}

struct SelectedEntryContext {
    selected_count: usize,
    file_open_count: usize,
    directory_new_tab_count: usize,
    single_directory_open_target: Option<PathBuf>,
    native_icon_entry: Option<FileEntry>,
}

fn media_location_item(path: &Path, saved: bool) -> ContextMenuItem {
    ContextMenuItem::Action {
        id: "media-location".into(),
        icon: None,
        label: if saved {
            "Edit network location"
        } else {
            "Save to Network"
        }
        .into(),
        command: ContextMenuCommand::MediaLocation(path.to_owned()),
        enabled: true,
    }
}

pub(super) fn sidebar_context_menu_items(
    path: PathBuf,
    configured_index: Option<usize>,
    hide_item: Option<SidebarHiddenItem>,
    open_icon_kind: Option<DirectoryKind>,
    can_eject: bool,
) -> Vec<ContextMenuItem> {
    let mut items = vec![
        ContextMenuItem::Action {
            id: "context-menu-sidebar-open".to_owned(),
            icon: Some(ContextMenuIcon::FolderKindForPath {
                path: path.clone(),
                kind: open_icon_kind,
            }),
            label: "Open".to_owned(),
            command: ContextMenuCommand::OpenDirectory { path: path.clone() },
            enabled: true,
        },
        ContextMenuItem::Action {
            id: "context-menu-sidebar-open-new-tab".to_owned(),
            icon: Some(ContextMenuIcon::NewTab),
            label: "Open in new tab".to_owned(),
            command: ContextMenuCommand::OpenDirectoryInNewTab { path: path.clone() },
            enabled: true,
        },
    ];
    if super::media::is_media(&path) {
        items.push(media_location_item(&path, true));
        return items;
    }
    if can_eject {
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Action {
            id: "context-menu-sidebar-eject".to_owned(),
            icon: Some(ContextMenuIcon::Eject),
            label: "Eject".to_owned(),
            command: ContextMenuCommand::EjectMountedVolume { path: path.clone() },
            enabled: true,
        });
    }
    if let Some(configured_index) = configured_index {
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Action {
            id: "context-menu-sidebar-unpin".to_owned(),
            icon: Some(ContextMenuIcon::Unpin),
            label: "Unpin".to_owned(),
            command: ContextMenuCommand::UnpinSidebar { configured_index },
            enabled: true,
        });
    } else if let Some(item) = hide_item {
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Action {
            id: "context-menu-sidebar-hide".to_owned(),
            icon: Some(ContextMenuIcon::Unpin),
            label: "Hide".to_owned(),
            command: ContextMenuCommand::HideSidebarItem { item },
            enabled: true,
        });
    }
    items
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PlatformCommand {
    executable: OsString,
    args: Vec<OsString>,
}

fn eject_mounted_volume_path(path: &Path) -> io::Result<()> {
    let Some(command) = mounted_volume_eject_command(path) else {
        return Err(io::Error::other("eject is not supported on this platform"));
    };
    run_platform_command(&command)
}

fn mount_image_path(path: &Path) -> io::Result<()> {
    #[cfg(target_os = "windows")]
    {
        return windows_mount_image_path(path);
    }

    #[cfg(target_os = "macos")]
    {
        return run_platform_command(&macos_mount_image_command(path));
    }

    #[cfg(target_os = "linux")]
    {
        return linux_mount_image_path(path);
    }

    #[allow(unreachable_code)]
    Err(io::Error::other("mount is not supported on this platform"))
}

fn run_platform_command(command: &PlatformCommand) -> io::Result<()> {
    let output = Command::new(&command.executable)
        .args(&command.args)
        .output()?;
    if output.status.success() {
        return Ok(());
    }

    Err(io::Error::other(platform_command_error_message(&output)))
}

fn platform_command_error_message(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr = stderr.trim();
    if !stderr.is_empty() {
        return stderr.to_owned();
    }

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stdout = stdout.trim();
    if !stdout.is_empty() {
        return stdout.to_owned();
    }

    output.status.to_string()
}

fn mounted_volume_error_name(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| path.display().to_string())
}

fn mounted_volume_eject_command(path: &Path) -> Option<PlatformCommand> {
    #[cfg(target_os = "windows")]
    {
        return Some(windows_mounted_volume_eject_command(path));
    }

    #[cfg(target_os = "macos")]
    {
        return Some(macos_mounted_volume_eject_command(path));
    }

    #[cfg(target_os = "linux")]
    {
        return Some(linux_mounted_volume_eject_command(path));
    }

    #[allow(unreachable_code)]
    None
}

#[cfg(target_os = "windows")]
fn windows_mount_image_path(path: &Path) -> io::Result<()> {
    if windows_mount_image_uses_shell(path) {
        run_platform_command(&windows_shell_mount_image_command(path))
    } else {
        run_platform_command(&windows_mount_disk_image_command(path))
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_mount_image_uses_shell(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("img"))
}

#[cfg(any(target_os = "windows", test))]
fn windows_mount_disk_image_command(path: &Path) -> PlatformCommand {
    let path_literal =
        powershell_single_quoted_literal(&crate::os_paths::native_path(path).to_string_lossy());
    PlatformCommand {
        executable: OsString::from("powershell.exe"),
        args: vec![
            OsString::from("-NoProfile"),
            OsString::from("-NonInteractive"),
            OsString::from("-ExecutionPolicy"),
            OsString::from("Bypass"),
            OsString::from("-Command"),
            OsString::from(format!(
                "Mount-DiskImage -ImagePath {path_literal} -ErrorAction Stop",
            )),
        ],
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_shell_mount_image_command(path: &Path) -> PlatformCommand {
    let parent_literal = powershell_single_quoted_literal(
        &path
            .parent()
            .map(|parent| {
                crate::os_paths::native_path(parent)
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_else(|| ".".to_owned()),
    );
    let file_name_literal = powershell_single_quoted_literal(
        &path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| {
                crate::os_paths::native_path(path)
                    .to_string_lossy()
                    .into_owned()
            }),
    );
    PlatformCommand {
        executable: OsString::from("powershell.exe"),
        args: vec![
            OsString::from("-NoProfile"),
            OsString::from("-NonInteractive"),
            OsString::from("-ExecutionPolicy"),
            OsString::from("Bypass"),
            OsString::from("-Command"),
            OsString::from(format!(
                "$folder = (New-Object -ComObject Shell.Application).Namespace({parent_literal}); \
                 if ($null -eq $folder) {{ throw \"Folder not found\" }}; \
                 $item = $folder.ParseName({file_name_literal}); \
                 if ($null -eq $item) {{ throw \"Image not found\" }}; \
                 $item.InvokeVerb('Mount')",
            )),
        ],
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_mounted_volume_eject_command(path: &Path) -> PlatformCommand {
    let path_literal =
        powershell_single_quoted_literal(&crate::os_paths::native_path(path).to_string_lossy());
    PlatformCommand {
        executable: OsString::from("powershell.exe"),
        args: vec![
            OsString::from("-NoProfile"),
            OsString::from("-NonInteractive"),
            OsString::from("-ExecutionPolicy"),
            OsString::from("Bypass"),
            OsString::from("-Command"),
            OsString::from(format!(
                "$drive = [System.IO.Path]::GetPathRoot({path_literal}).TrimEnd('\\'); \
                 $item = (New-Object -ComObject Shell.Application).Namespace(17).ParseName($drive); \
                 if ($null -eq $item) {{ throw \"Drive not found: $drive\" }}; \
                 $item.InvokeVerb('Eject')",
            )),
        ],
    }
}

#[cfg(any(target_os = "windows", test))]
fn powershell_single_quoted_literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

#[cfg(any(target_os = "macos", test))]
fn macos_mounted_volume_eject_command(path: &Path) -> PlatformCommand {
    PlatformCommand {
        executable: OsString::from("/usr/sbin/diskutil"),
        args: vec![OsString::from("eject"), path.as_os_str().to_os_string()],
    }
}

#[cfg(any(target_os = "macos", test))]
fn macos_mount_image_command(path: &Path) -> PlatformCommand {
    PlatformCommand {
        executable: OsString::from("/usr/bin/hdiutil"),
        args: vec![OsString::from("attach"), path.as_os_str().to_os_string()],
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_mounted_volume_eject_command(path: &Path) -> PlatformCommand {
    PlatformCommand {
        executable: OsString::from("gio"),
        args: vec![
            OsString::from("mount"),
            OsString::from("--eject"),
            path.as_os_str().to_os_string(),
        ],
    }
}

#[cfg(target_os = "linux")]
fn linux_mount_image_path(path: &Path) -> io::Result<()> {
    let loop_output = run_platform_command_output(&linux_loop_setup_command(path))?;
    let loop_device = linux_loop_device_from_loop_setup_output(&loop_output).ok_or_else(|| {
        io::Error::other("udisksctl did not report a loop device for the mounted image")
    })?;

    match run_platform_command(&linux_mount_loop_device_command(&loop_device)) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = run_platform_command(&linux_loop_delete_command(&loop_device));
            Err(error)
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_loop_setup_command(path: &Path) -> PlatformCommand {
    PlatformCommand {
        executable: OsString::from("udisksctl"),
        args: vec![
            OsString::from("loop-setup"),
            OsString::from("--read-only"),
            OsString::from("--file"),
            path.as_os_str().to_os_string(),
        ],
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_mount_loop_device_command(loop_device: &Path) -> PlatformCommand {
    PlatformCommand {
        executable: OsString::from("udisksctl"),
        args: vec![
            OsString::from("mount"),
            OsString::from("--block-device"),
            loop_device.as_os_str().to_os_string(),
        ],
    }
}

#[cfg(any(target_os = "linux", test))]
fn linux_loop_delete_command(loop_device: &Path) -> PlatformCommand {
    PlatformCommand {
        executable: OsString::from("udisksctl"),
        args: vec![
            OsString::from("loop-delete"),
            OsString::from("--block-device"),
            loop_device.as_os_str().to_os_string(),
        ],
    }
}

#[cfg(target_os = "linux")]
fn run_platform_command_output(command: &PlatformCommand) -> io::Result<std::process::Output> {
    let output = Command::new(&command.executable)
        .args(&command.args)
        .output()?;
    if output.status.success() {
        return Ok(output);
    }

    Err(io::Error::other(platform_command_error_message(&output)))
}

#[cfg(target_os = "linux")]
fn linux_loop_device_from_loop_setup_output(output: &std::process::Output) -> Option<PathBuf> {
    let stdout = String::from_utf8_lossy(&output.stdout);
    linux_loop_device_from_loop_setup_stdout(&stdout)
}

#[cfg(any(target_os = "linux", test))]
fn linux_loop_device_from_loop_setup_stdout(stdout: &str) -> Option<PathBuf> {
    stdout
        .split_whitespace()
        .map(|word| {
            word.trim_matches(|character: char| {
                character == '.' || character == ',' || character == ';'
            })
        })
        .find(|word| word.starts_with("/dev/loop"))
        .map(PathBuf::from)
}

fn item_context_menu_working_directory(
    item_path: &Path,
    is_directory: bool,
    current_directory: &Path,
) -> PathBuf {
    if is_directory {
        return item_path.to_path_buf();
    }
    item_path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map(Path::to_path_buf)
        .unwrap_or_else(|| current_directory.to_path_buf())
}

#[cfg(test)]
pub(super) fn entry_context_menu_items(
    single_directory_open_target: Option<PathBuf>,
    selected_count: usize,
    selected_file_count: usize,
    selected_directory_count: usize,
    can_rename: bool,
    use_native_file_icon: bool,
) -> Vec<ContextMenuItem> {
    let selected_entries = test_context_menu_entries(
        &single_directory_open_target,
        selected_count,
        selected_file_count,
        selected_directory_count,
    );
    let targets = selected_entries
        .iter()
        .map(|entry| entry.path.clone())
        .collect::<Vec<_>>();
    entry_context_menu_items_with_custom(
        single_directory_open_target,
        selected_count,
        selected_file_count,
        selected_directory_count,
        can_rename,
        use_native_file_icon,
        false,
        &[],
        &targets,
        &selected_entries,
    )
}

#[cfg(test)]
fn test_context_menu_entries(
    single_directory_open_target: &Option<PathBuf>,
    selected_count: usize,
    selected_file_count: usize,
    selected_directory_count: usize,
) -> Vec<FileEntry> {
    let mut entries = Vec::new();

    for index in 0..selected_file_count.min(selected_count) {
        entries.push(test_context_menu_entry(
            PathBuf::from(format!("file-{}.txt", index + 1)),
            false,
        ));
    }

    for index in 0..selected_directory_count.min(selected_count.saturating_sub(entries.len())) {
        let path = if index == 0 {
            single_directory_open_target
                .clone()
                .unwrap_or_else(|| PathBuf::from("folder-1"))
        } else {
            PathBuf::from(format!("folder-{}", index + 1))
        };
        entries.push(test_context_menu_entry(path, true));
    }

    entries
}

#[cfg(test)]
fn test_context_menu_entry(path: PathBuf, is_dir: bool) -> FileEntry {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(if is_dir { "folder" } else { "file.txt" })
        .to_owned();
    FileEntry {
        regular_file: false,
        path,
        name,
        kind: if is_dir {
            crate::explorer::entry::EntryKind::Directory
        } else {
            crate::explorer::entry::EntryKind::File
        },
        modified: None,
        size: (!is_dir).then_some(1),
    }
}

#[cfg(test)]
fn entry_context_menu_items_with_custom(
    single_directory_open_target: Option<PathBuf>,
    selected_count: usize,
    selected_file_count: usize,
    selected_directory_count: usize,
    can_rename: bool,
    use_native_file_icon: bool,
    recursive_search_results_active: bool,
    custom_items: &[CustomContextMenuItem],
    targets: &[PathBuf],
    selected_entries: &[FileEntry],
) -> Vec<ContextMenuItem> {
    let working_directory = targets
        .first()
        .map(|target| {
            item_context_menu_working_directory(
                target,
                selected_entries
                    .first()
                    .is_some_and(|entry| entry.is_directory_like()),
                Path::new("."),
            )
        })
        .unwrap_or_else(|| PathBuf::from("."));
    entry_context_menu_items_with_custom_in_directory(
        single_directory_open_target,
        selected_count,
        selected_file_count,
        selected_directory_count,
        can_rename,
        use_native_file_icon,
        recursive_search_results_active,
        custom_items,
        targets,
        selected_entries,
        &working_directory,
    )
}

fn entry_context_menu_items_with_custom_in_directory(
    single_directory_open_target: Option<PathBuf>,
    selected_count: usize,
    selected_file_count: usize,
    selected_directory_count: usize,
    can_rename: bool,
    use_native_file_icon: bool,
    recursive_search_results_active: bool,
    custom_items: &[CustomContextMenuItem],
    targets: &[PathBuf],
    selected_entries: &[FileEntry],
    working_directory: &Path,
) -> Vec<ContextMenuItem> {
    let mut items = Vec::new();
    let can_delete = targets.iter().all(|path| {
        !crate::explorer::archive_fs::is_archive_path(path)
            && (!crate::explorer::portable_devices::is_portable_path(path)
                || crate::explorer::portable_devices::capabilities(path).can_delete)
    });

    if selected_count == 1 {
        let command = match single_directory_open_target {
            Some(path) => ContextMenuCommand::OpenDirectory { path },
            None => ContextMenuCommand::OpenSelectedFiles,
        };
        let icon = if selected_file_count > 0 {
            if use_native_file_icon {
                ContextMenuIcon::NativeFile
            } else {
                ContextMenuIcon::File
            }
        } else {
            ContextMenuIcon::FolderKind(None)
        };
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-open".to_owned(),
            icon: Some(icon),
            label: "Open".to_owned(),
            command,
            enabled: true,
        });

        if recursive_search_results_active
            && let Some(item) = selected_entries
                .first()
                .and_then(open_location_context_menu_item)
        {
            items.push(item);
        }

        if selected_entries_are_supported_mountable_images(selected_entries) {
            items.push(ContextMenuItem::Action {
                id: "context-menu-entry-mount".to_owned(),
                icon: Some(ContextMenuIcon::Mount),
                label: "Mount".to_owned(),
                command: ContextMenuCommand::MountSelectedImage,
                enabled: true,
            });
        }

        #[cfg(target_os = "windows")]
        if selected_entries_are_run_elevated_targets(selected_entries) {
            items.push(run_elevated_context_menu_item(targets));
        }

        if let Some(entry) = selected_entries
            .first()
            .filter(|entry| {
                !super::media::is_media(&entry.path)
                    && entry_is_open_with_context_menu_target(entry)
            })
            .filter(|entry| {
                let _ = entry;
                true
            })
        {
            items.push(crate::explorer::open_with::context_menu_item(&entry.path));
        }
    }

    if selected_count > 1 && selected_file_count > 0 {
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-open".to_owned(),
            icon: Some(ContextMenuIcon::File),
            label: format!("Open files ({selected_file_count})"),
            command: ContextMenuCommand::OpenSelectedFiles,
            enabled: true,
        });
        #[cfg(target_os = "windows")]
        if selected_entries_are_run_elevated_targets(selected_entries) {
            items.push(run_elevated_context_menu_item(targets));
        }
    }

    if selected_directory_count > 0 {
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-open-new-tab".to_owned(),
            icon: Some(ContextMenuIcon::NewTab),
            label: if selected_directory_count > 1 {
                format!("Open new tabs ({selected_directory_count})")
            } else {
                "Open in new tab".to_owned()
            },
            command: ContextMenuCommand::OpenSelectedDirectoriesInNewTabs,
            enabled: true,
        });
    }

    if targets.iter().any(|p| super::media::is_media(p)) {
        if targets.len() == 1 && selected_directory_count == 1 {
            items.push(media_location_item(&targets[0], false));
        }
        items.push(ContextMenuItem::Separator);
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-copy".into(),
            icon: Some(ContextMenuIcon::Copy),
            label: "Copy".into(),
            command: ContextMenuCommand::CopySelected,
            enabled: true,
        });
        return items;
    }
    if selected_entries_are_supported_archives(selected_entries) {
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-extract".to_owned(),
            icon: Some(ContextMenuIcon::Extract),
            label: "Extract".to_owned(),
            command: ContextMenuCommand::ExtractSelectedArchives,
            enabled: true,
        });
    }

    if !items.is_empty() {
        items.push(ContextMenuItem::Separator);
    }
    insert_custom_items_after_first_separator(
        &mut items,
        custom_items,
        targets,
        CustomContextMenuTarget::Entries(selected_entries),
        recursive_search_results_active,
        working_directory,
    );

    items.extend([
        ContextMenuItem::Action {
            id: "context-menu-entry-cut".to_owned(),
            icon: Some(ContextMenuIcon::Cut),
            label: "Cut".to_owned(),
            command: ContextMenuCommand::CutSelected,
            enabled: can_delete,
        },
        ContextMenuItem::Action {
            id: "context-menu-entry-copy".to_owned(),
            icon: Some(ContextMenuIcon::Copy),
            label: "Copy".to_owned(),
            command: ContextMenuCommand::CopySelected,
            enabled: true,
        },
    ]);
    if selected_count == 1
        && let Some(entry) = selected_entries.first()
    {
        let is_folder = directory_new_tab_target(entry).is_some();
        if !super::remote_fs::is_remote(&entry.path)
            && !crate::explorer::portable_devices::is_portable_path(&entry.path)
            && !crate::explorer::archive_fs::is_archive_path(&entry.path)
        {
            items.push(copy_path_context_menu_item(
                "context-menu-entry-copy-path",
                &entry.path,
                is_folder,
            ));
            if let Some(item) = copy_repo_relative_path_context_menu_item(
                "context-menu-entry-copy-relative-repo-path",
                &entry.path,
                is_folder,
            ) {
                items.push(item);
            }
        }
    }
    items.extend([
        ContextMenuItem::Separator,
        ContextMenuItem::Action {
            id: "context-menu-entry-delete".to_owned(),
            icon: Some(ContextMenuIcon::Delete),
            label: "Delete".to_owned(),
            command: ContextMenuCommand::DeleteSelected,
            enabled: can_delete,
        },
    ]);
    if selected_count == 1 {
        items.push(ContextMenuItem::Action {
            id: "context-menu-entry-rename".to_owned(),
            icon: Some(ContextMenuIcon::Rename),
            label: "Rename".to_owned(),
            command: ContextMenuCommand::RenameSelected,
            enabled: can_rename,
        });
    }
    if selected_count > 0 {
        items.push(ContextMenuItem::Action {
            id: "context-menu-power-rename".to_owned(),
            icon: Some(ContextMenuIcon::PowerRename),
            label: "Power Rename…".to_owned(),
            command: ContextMenuCommand::PowerRename,
            enabled: (selected_count > 1 || can_rename)
                && targets.iter().all(|p| super::power_rename::eligible(p)),
        });
    }
    items.extend([
        ContextMenuItem::Separator,
        ContextMenuItem::Action {
            id: "context-menu-entry-properties".to_owned(),
            icon: Some(ContextMenuIcon::Properties),
            label: "Properties".to_owned(),
            command: ContextMenuCommand::PropertiesSelected,
            enabled: selected_count > 0,
        },
    ]);
    items
}

fn open_location_context_menu_item(entry: &FileEntry) -> Option<ContextMenuItem> {
    let directory = entry.path.parent()?;
    if directory.as_os_str().is_empty() {
        return None;
    }

    let label = if directory_new_tab_target(entry).is_some() {
        "Open folder location"
    } else {
        "Open file location"
    };

    Some(ContextMenuItem::Action {
        id: "context-menu-entry-open-location".to_owned(),
        icon: Some(ContextMenuIcon::OpenLocation),
        label: label.to_owned(),
        command: ContextMenuCommand::OpenItemLocation {
            directory: directory.to_path_buf(),
            select_path: entry.path.clone(),
        },
        enabled: true,
    })
}

fn entry_is_file_open_target(entry: &FileEntry) -> bool {
    !entry.is_directory_like() || entry.is_app_bundle()
}

fn entry_is_open_with_context_menu_target(entry: &FileEntry) -> bool {
    entry.is_open_with_target() && !path_is_windows_open_with_context_menu_excluded(&entry.path)
}

fn path_is_windows_open_with_context_menu_excluded(path: &Path) -> bool {
    cfg!(target_os = "windows")
        && path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extension.eq_ignore_ascii_case("exe"))
}

fn selected_entries_are_supported_archives(selected_entries: &[FileEntry]) -> bool {
    !selected_entries.is_empty()
        && selected_entries.iter().all(|entry| {
            !super::remote_fs::is_remote(&entry.path)
                && !crate::explorer::portable_devices::is_portable_path(&entry.path)
                && !crate::explorer::archive_fs::is_archive_path(&entry.path)
                && entry.is_open_with_target()
                && archive_path_is_supported(&entry.path)
        })
}

fn selected_entries_are_supported_mountable_images(selected_entries: &[FileEntry]) -> bool {
    let [entry] = selected_entries else {
        return false;
    };
    !super::remote_fs::is_remote(&entry.path)
        && !crate::explorer::portable_devices::is_portable_path(&entry.path)
        && entry.is_open_with_target()
        && mountable_image_path_is_supported(&entry.path)
}

fn selected_entries_are_run_elevated_targets(selected_entries: &[FileEntry]) -> bool {
    !selected_entries.is_empty() && selected_entries.iter().all(entry_is_run_elevated_target)
}

fn entry_is_run_elevated_target(entry: &FileEntry) -> bool {
    !super::remote_fs::is_remote(&entry.path)
        && !crate::explorer::portable_devices::is_portable_path(&entry.path)
        && entry.is_open_with_target()
        && path_is_run_elevated_target(&entry.path)
}

fn path_is_run_elevated_target(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            extension.eq_ignore_ascii_case("exe") || extension.eq_ignore_ascii_case("bat")
        })
}

fn run_elevated_context_menu_item(targets: &[PathBuf]) -> ContextMenuItem {
    ContextMenuItem::Action {
        id: "context-menu-entry-run-elevated".to_owned(),
        icon: Some(ContextMenuIcon::RunElevated),
        label: "Run as administrator".to_owned(),
        command: ContextMenuCommand::RunSelectedElevated {
            paths: targets.to_vec(),
        },
        enabled: true,
    }
}

#[cfg(test)]
fn folder_context_menu_items_with_custom(
    path: &Path,
    can_paste: bool,
    date_format: &str,
    custom_items: &[CustomContextMenuItem],
) -> Vec<ContextMenuItem> {
    let times = std::fs::metadata(path)
        .map(|metadata| (metadata.created().ok(), metadata.modified().ok()))
        .unwrap_or_default();
    folder_context_menu_items_with_custom_and_times(
        path,
        times,
        can_paste,
        date_format,
        custom_items,
    )
}

fn folder_context_menu_items_with_custom_and_times(
    path: &Path,
    (created, modified): (Option<SystemTime>, Option<SystemTime>),
    can_paste: bool,
    date_format: &str,
    custom_items: &[CustomContextMenuItem],
) -> Vec<ContextMenuItem> {
    let path_is_transfer_path = crate::explorer::archive_fs::is_archive_path(path)
        || super::portable_devices::is_portable_path(path);
    let mut items = folder_context_menu_items_from_times_with_format(
        path,
        can_paste,
        created,
        modified,
        date_format,
    );
    if !path_is_transfer_path {
        insert_custom_items_after_first_separator(
            &mut items,
            custom_items,
            &[path.to_path_buf()],
            CustomContextMenuTarget::Directory,
            false,
            path,
        );
    }
    items
}

#[cfg(test)]
pub(super) fn folder_context_menu_items_from_times(
    can_paste: bool,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
) -> Vec<ContextMenuItem> {
    folder_context_menu_items_from_times_with_format(
        Path::new("folder"),
        can_paste,
        created,
        modified,
        crate::settings::DEFAULT_DATE_FORMAT,
    )
}

fn folder_context_menu_items_from_times_with_format(
    path: &Path,
    can_paste: bool,
    created: Option<SystemTime>,
    modified: Option<SystemTime>,
    date_format: &str,
) -> Vec<ContextMenuItem> {
    let path_is_archive = crate::explorer::archive_fs::is_archive_path(path);
    let path_is_transfer_path =
        path_is_archive || crate::explorer::portable_devices::is_portable_path(path);
    let portable_capabilities = crate::explorer::portable_devices::capabilities(path);
    let is_portable = crate::explorer::portable_devices::is_portable_path(path);

    let mut items = vec![
        ContextMenuItem::Action {
            id: "context-menu-paste".to_owned(),
            icon: Some(ContextMenuIcon::Paste),
            label: "Paste".to_owned(),
            command: ContextMenuCommand::Paste,
            enabled: !path_is_archive
                && can_paste
                && (!is_portable || portable_capabilities.can_upload),
        },
        ContextMenuItem::Submenu {
            id: "context-menu-new".to_owned(),
            icon: Some(ContextMenuIcon::New),
            label: "New".to_owned(),
            children: vec![
                ContextMenuItem::Action {
                    id: "context-menu-new-file".to_owned(),
                    icon: Some(ContextMenuIcon::File),
                    label: "File".to_owned(),
                    command: ContextMenuCommand::NewFile,
                    enabled: !path_is_archive && (!is_portable || portable_capabilities.can_upload),
                },
                ContextMenuItem::Action {
                    id: "context-menu-new-folder".to_owned(),
                    icon: Some(ContextMenuIcon::Folder),
                    label: "Folder".to_owned(),
                    command: ContextMenuCommand::NewFolder,
                    enabled: !path_is_archive
                        && (!is_portable || portable_capabilities.can_create_folder),
                },
            ],
        },
    ];
    if !path_is_archive {
        items.push(copy_path_context_menu_item(
            "context-menu-folder-copy-path",
            path,
            true,
        ));
    }
    if !path_is_transfer_path
        && let Some(relative_path) = repo_relative_path_text(path, true).filter(|path| path != ".")
    {
        items.push(
            copy_repo_relative_path_context_menu_item_with_relative_path(
                "context-menu-folder-copy-relative-repo-path",
                true,
                relative_path,
            ),
        );
    }
    items.extend([
        ContextMenuItem::Separator,
        ContextMenuItem::Detail {
            label: "Created",
            value: format_timestamp(created, date_format),
            icon_slot: ContextMenuIconSlot::Collapse,
        },
        ContextMenuItem::Detail {
            label: "Modified",
            value: format_timestamp(modified, date_format),
            icon_slot: ContextMenuIconSlot::Collapse,
        },
        ContextMenuItem::Separator,
        ContextMenuItem::Action {
            id: "context-menu-folder-properties".to_owned(),
            icon: Some(ContextMenuIcon::Properties),
            label: "Properties".to_owned(),
            command: ContextMenuCommand::PropertiesForPath {
                path: path.to_path_buf(),
            },
            enabled: !path_is_archive,
        },
    ]);
    items
}

fn copy_path_context_menu_item(id: &str, path: &Path, is_folder: bool) -> ContextMenuItem {
    ContextMenuItem::Action {
        id: id.to_owned(),
        icon: Some(ContextMenuIcon::CopyAsPath),
        label: if is_folder {
            "Copy folder path".to_owned()
        } else {
            "Copy file path".to_owned()
        },
        command: ContextMenuCommand::CopyPath {
            path: path.to_path_buf(),
        },
        enabled: true,
    }
}

fn copy_repo_relative_path_context_menu_item(
    id: &str,
    path: &Path,
    is_folder: bool,
) -> Option<ContextMenuItem> {
    let relative_path = repo_relative_path_text(path, is_folder)?;
    Some(copy_repo_relative_path_context_menu_item_with_relative_path(id, is_folder, relative_path))
}

fn copy_repo_relative_path_context_menu_item_with_relative_path(
    id: &str,
    is_folder: bool,
    relative_path: String,
) -> ContextMenuItem {
    ContextMenuItem::Action {
        id: id.to_owned(),
        icon: Some(ContextMenuIcon::CopyAsPath),
        label: if is_folder {
            "Copy relative folder path".to_owned()
        } else {
            "Copy relative file path".to_owned()
        },
        command: ContextMenuCommand::CopyRepoRelativePath { relative_path },
        enabled: true,
    }
}

fn repo_relative_path_text(path: &Path, is_folder: bool) -> Option<String> {
    let discover_start = if is_folder { path } else { path.parent()? };
    let repo = Repository::discover(discover_start).ok()?;
    let repo_root = repo.workdir()?;
    let relative = path.strip_prefix(repo_root).ok()?;
    Some(format_repo_relative_path(relative))
}

fn format_repo_relative_path(path: &Path) -> String {
    let relative = path
        .iter()
        .map(|component| component.to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    if relative.is_empty() {
        ".".to_owned()
    } else {
        relative
    }
}

fn insert_custom_items_after_first_separator(
    items: &mut Vec<ContextMenuItem>,
    configured: &[CustomContextMenuItem],
    targets: &[PathBuf],
    target: CustomContextMenuTarget<'_>,
    recursive_search_results_active: bool,
    working_directory: &Path,
) {
    let custom = configured
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            configured_context_menu_item(
                item,
                targets,
                target,
                recursive_search_results_active,
                &index.to_string(),
                working_directory,
            )
        })
        .collect::<Vec<_>>();
    if custom.is_empty() {
        return;
    }

    let insertion = items
        .iter()
        .position(|item| matches!(item, ContextMenuItem::Separator))
        .map_or(items.len(), |index| index + 1);
    items.splice(
        insertion..insertion,
        custom
            .into_iter()
            .chain(std::iter::once(ContextMenuItem::Separator)),
    );
}

fn configured_context_menu_item(
    item: &CustomContextMenuItem,
    targets: &[PathBuf],
    target: CustomContextMenuTarget<'_>,
    recursive_search_results_active: bool,
    id_suffix: &str,
    working_directory: &Path,
) -> Option<ContextMenuItem> {
    if !context_menu_item_matches_in(item.in_paths(), targets, target) {
        return None;
    }
    match item {
        CustomContextMenuItem::Action {
            label,
            action,
            only,
            ..
        } => {
            if recursive_search_results_active
                || !context_menu_item_matches_only(only, target)
                || !paths_share_parent(targets)
            {
                return None;
            }
            let icon = match item.resolved_icon() {
                Some(ContextMenuConfiguredIcon::Image(path)) => ContextMenuIcon::ImagePath(path),
                Some(ContextMenuConfiguredIcon::Url(url)) => ContextMenuIcon::ImageUrl(url),
                Some(ContextMenuConfiguredIcon::NativePath(path)) => {
                    ContextMenuIcon::NativePathOptional(path)
                }
                None => ContextMenuIcon::Compress,
            };
            let command = match action {
                ContextMenuAction::Compress => ContextMenuCommand::Compress {
                    paths: targets.to_vec(),
                },
            };
            Some(ContextMenuItem::Action {
                id: format!("context-menu-custom-{id_suffix}"),
                icon: Some(icon),
                label: label.clone(),
                command,
                enabled: true,
            })
        }
        CustomContextMenuItem::Item {
            label,
            args,
            hide_console,
            only,
            ..
        } => {
            if !context_menu_item_matches_only(only, target) {
                return None;
            }
            let executable = item.resolved_executable()?;
            let icon = match item.resolved_icon() {
                Some(ContextMenuConfiguredIcon::Image(path)) => {
                    ContextMenuIcon::ImagePathWithExecutableFallback(path)
                }
                Some(ContextMenuConfiguredIcon::Url(url)) => {
                    ContextMenuIcon::ImageUrlWithExecutableFallback(url)
                }
                Some(ContextMenuConfiguredIcon::NativePath(path)) => {
                    ContextMenuIcon::NativePath(path)
                }
                None => {
                    ContextMenuIcon::NativePath(item.resolved_executable_icon_path(&executable))
                }
            };
            Some(ContextMenuItem::Action {
                id: format!("context-menu-custom-{id_suffix}"),
                icon: Some(icon),
                label: label.clone(),
                command: ContextMenuCommand::RunCustom {
                    hide_console: *hide_console,
                    executable,
                    // Resolve the omitted-args default using the menu's entry metadata.
                    // Explicit placeholders retain access to every selected target.
                    args: args.clone().unwrap_or_else(|| vec!["{paths}".to_owned()]),
                    targets: if args.is_some() {
                        targets.to_vec()
                    } else {
                        match target {
                            CustomContextMenuTarget::Directory => Vec::new(),
                            CustomContextMenuTarget::Entries(entries) => entries
                                .iter()
                                .filter(|entry| !entry.is_directory_like())
                                .map(|entry| entry.path.clone())
                                .collect(),
                        }
                    },
                    working_directory: working_directory.to_path_buf(),
                },
                enabled: true,
            })
        }
        CustomContextMenuItem::Submenu { label, items, .. } => {
            let children = items
                .iter()
                .enumerate()
                .filter_map(|(index, item)| {
                    configured_context_menu_item(
                        item,
                        targets,
                        target,
                        recursive_search_results_active,
                        &format!("{id_suffix}-{index}"),
                        working_directory,
                    )
                })
                .collect::<Vec<_>>();
            let icon = match item.resolved_icon() {
                Some(ContextMenuConfiguredIcon::Image(path)) => {
                    Some(ContextMenuIcon::ImagePath(path))
                }
                Some(ContextMenuConfiguredIcon::Url(url)) => Some(ContextMenuIcon::ImageUrl(url)),
                Some(ContextMenuConfiguredIcon::NativePath(path)) => {
                    Some(ContextMenuIcon::NativePathOptional(path))
                }
                None => None,
            };
            (!children.is_empty()).then(|| ContextMenuItem::Submenu {
                id: format!("context-menu-custom-{id_suffix}"),
                icon,
                label: label.clone(),
                children,
            })
        }
    }
}

fn paths_share_parent(paths: &[PathBuf]) -> bool {
    let Some(parent) = paths.first().and_then(|path| path.parent()) else {
        return false;
    };
    paths
        .iter()
        .all(|path| path.parent().is_some_and(|candidate| candidate == parent))
}

#[derive(Clone, Copy)]
enum CustomContextMenuTarget<'a> {
    Directory,
    Entries(&'a [FileEntry]),
}

fn context_menu_item_matches_in(
    in_paths: &[String],
    targets: &[PathBuf],
    target: CustomContextMenuTarget<'_>,
) -> bool {
    if in_paths.is_empty() {
        return true;
    }

    let matches = |path: &Path, is_file: bool| {
        let path = path.as_os_str().as_encoded_bytes();
        let windows = cfg!(target_os = "windows") || context_menu_path_has_windows_prefix(path);
        let mut directory = ContextMenuFilterPath::new(path, windows);
        if is_file {
            directory.components.pop();
        }
        in_paths.iter().any(|filter| {
            directory.matches(&ContextMenuFilterPath::new(filter.as_bytes(), windows))
        })
    };
    match target {
        CustomContextMenuTarget::Directory => {
            !targets.is_empty() && targets.iter().all(|path| matches(path, false))
        }
        CustomContextMenuTarget::Entries(entries) => {
            !entries.is_empty()
                && entries
                    .iter()
                    .all(|entry| matches(&entry.path, entry_is_file_open_target(entry)))
        }
    }
}

#[derive(Debug, Eq, PartialEq)]
enum ContextMenuFilterRoot<'a> {
    Relative,
    Slash,
    Drive(&'a [u8]),
    Unc { server: &'a [u8], share: &'a [u8] },
}

// Byte components preserve non-Unicode filenames without filesystem access or lossy conversion.
struct ContextMenuFilterPath<'a> {
    root: ContextMenuFilterRoot<'a>,
    components: Vec<&'a [u8]>,
}

fn context_menu_path_has_drive(path: &[u8]) -> bool {
    path.len() >= 2 && path[0].is_ascii_alphabetic() && path[1] == b':'
}

fn context_menu_path_has_windows_prefix(path: &[u8]) -> bool {
    context_menu_path_has_drive(path) || path.starts_with(b"\\")
}

impl<'a> ContextMenuFilterPath<'a> {
    fn new(path: &'a [u8], windows: bool) -> Self {
        let windows = windows || context_menu_path_has_windows_prefix(path);
        let is_separator = |byte: u8| byte == b'/' || (windows && byte == b'\\');
        let has_drive = context_menu_path_has_drive(path);
        let rest = if has_drive { &path[2..] } else { path };
        let mut parts = rest
            .split(|byte| is_separator(*byte))
            .filter(|part| !part.is_empty());
        let root = if has_drive {
            ContextMenuFilterRoot::Drive(&path[..2])
        } else if windows && path.len() >= 2 && is_separator(path[0]) && is_separator(path[1]) {
            ContextMenuFilterRoot::Unc {
                server: parts.next().unwrap_or_default(),
                share: parts.next().unwrap_or_default(),
            }
        } else if path.first().is_some_and(|byte| is_separator(*byte)) {
            ContextMenuFilterRoot::Slash
        } else {
            ContextMenuFilterRoot::Relative
        };

        let mut components = Vec::new();
        for part in parts {
            match part {
                b"." => {}
                b".." => {
                    if components.last().is_some_and(|last| *last != b"..") {
                        components.pop();
                    } else if root == ContextMenuFilterRoot::Relative {
                        components.push(part);
                    }
                }
                _ => components.push(part),
            }
        }
        Self { root, components }
    }

    fn matches(&self, filter: &Self) -> bool {
        if filter.root == ContextMenuFilterRoot::Relative {
            filter.components.is_empty()
                || self
                    .components
                    .windows(filter.components.len())
                    .any(|parts| parts == filter.components)
        } else {
            self.root == filter.root && self.components.starts_with(&filter.components)
        }
    }
}

fn context_menu_item_matches_only(only: &[String], target: CustomContextMenuTarget<'_>) -> bool {
    let filters = only
        .iter()
        .filter_map(|extension| resolve_context_menu_only_filter(extension))
        .collect::<Vec<_>>();

    match target {
        CustomContextMenuTarget::Directory => filters
            .iter()
            .any(|filter| matches!(filter, ContextMenuOnlyFilter::Directory)),
        CustomContextMenuTarget::Entries(selected_entries) => {
            if only.is_empty() {
                return true;
            }
            if selected_entries.is_empty() || filters.is_empty() {
                return false;
            }
            selected_entries
                .iter()
                .all(|entry| context_menu_entry_matches_any_filter(entry, &filters))
        }
    }
}

fn context_menu_entry_matches_any_filter(
    entry: &FileEntry,
    filters: &[ContextMenuOnlyFilter],
) -> bool {
    filters
        .iter()
        .any(|filter| context_menu_entry_matches_filter(entry, filter))
}

fn context_menu_entry_matches_filter(entry: &FileEntry, filter: &ContextMenuOnlyFilter) -> bool {
    match filter {
        ContextMenuOnlyFilter::Directory => false,
        ContextMenuOnlyFilter::File => entry_is_file_open_target(entry),
        ContextMenuOnlyFilter::Folder => directory_new_tab_target(entry).is_some(),
        ContextMenuOnlyFilter::Extension(candidate) => {
            entry_file_extension(entry).is_some_and(|extension| candidate == &extension)
        }
        ContextMenuOnlyFilter::Alias(candidates) => entry_file_extension(entry)
            .is_some_and(|extension| candidates.contains(&extension.as_str())),
    }
}

fn entry_file_extension(entry: &FileEntry) -> Option<String> {
    entry_is_file_open_target(entry).then(|| {
        entry
            .path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
    })?
}

pub(super) fn context_menu_path_is_active(hovered_path: &[usize], path: &[usize]) -> bool {
    hovered_path.len() >= path.len() && hovered_path[..path.len()] == *path
}

pub(super) fn context_menu_item_is_persistently_active(
    item: &ContextMenuItem,
    hovered_path: &[usize],
    path: &[usize],
) -> bool {
    matches!(item, ContextMenuItem::Submenu { .. })
        && context_menu_path_is_active(hovered_path, path)
}

pub(super) fn context_menu_item_is_visually_active(
    item: &ContextMenuItem,
    hovered_path: &[usize],
    path: &[usize],
) -> bool {
    hovered_path == path || context_menu_item_is_persistently_active(item, hovered_path, path)
}

fn context_menu_content_height(items: &[ContextMenuItem]) -> f32 {
    items
        .iter()
        .map(|item| match item {
            ContextMenuItem::Separator => CONTEXT_MENU_SEPARATOR_HEIGHT,
            ContextMenuItem::Action { .. }
            | ContextMenuItem::Submenu { .. }
            | ContextMenuItem::Detail { .. } => CONTEXT_MENU_ROW_HEIGHT,
        })
        .sum()
}

pub(super) fn context_menu_height(items: &[ContextMenuItem]) -> f32 {
    context_menu_content_height(items) + 2.0 * CONTEXT_MENU_BORDER_WIDTH
}

pub(super) fn context_submenu_origin(
    (parent_left, parent_top): (f32, f32),
    parent_width: f32,
    preceding_items: &[ContextMenuItem],
    child_width: f32,
    window_width: f32,
) -> (f32, f32) {
    let right = parent_left + parent_width - CONTEXT_MENU_SUBMENU_OVERLAP;
    let left = if right + child_width <= window_width {
        right
    } else {
        parent_left - child_width + CONTEXT_MENU_SUBMENU_OVERLAP
    };
    let top = parent_top + CONTEXT_MENU_BORDER_WIDTH + context_menu_content_height(preceding_items);
    (left, top)
}

pub(super) fn clamped_context_menu_origin(
    origin: (f32, f32),
    menu_size: (f32, f32),
    window_size: (f32, f32),
) -> (f32, f32) {
    let max_x = (window_size.0 - menu_size.0).max(0.0);
    let max_y = (window_size.1 - menu_size.1).max(0.0);

    (origin.0.clamp(0.0, max_x), origin.1.clamp(0.0, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::test_support::{TempDir, test_view_entity_at_path};
    use crate::settings::{ContextMenuAction, CustomContextMenuItem};
    use gpui::AppContext;
    use std::{fs, time::UNIX_EPOCH};

    #[test]
    fn text_menu_order_and_availability_follow_selection_history_and_clipboard() {
        let mut text = EditableTextState::with_selection(String::new(), 0..0);
        for input in [
            ActiveTextInput::Address,
            ActiveTextInput::Search,
            ActiveTextInput::Rename,
        ] {
            let items = text_context_menu_items(input, &text, false);
            assert_eq!(items.len(), 8);
            assert!(matches!(items[1], ContextMenuItem::Separator));
            assert!(matches!(items[6], ContextMenuItem::Separator));
            let actions = items
                .iter()
                .filter_map(|item| match item {
                    ContextMenuItem::Action {
                        label,
                        enabled,
                        command,
                        ..
                    } => Some((label.as_str(), *enabled, command)),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(
                actions
                    .iter()
                    .map(|(label, enabled, _)| (*label, *enabled))
                    .collect::<Vec<_>>(),
                vec![
                    ("Undo", false),
                    ("Cut", false),
                    ("Copy", false),
                    ("Paste", false),
                    ("Delete", false),
                    ("Select All", false)
                ]
            );
            assert!(actions.iter().all(|(_, _, command)| matches!(command,
                ContextMenuCommand::EditText { input: target, .. } if *target == input)));
        }
        text.replace_text_as_typing(None, "a界z");
        text.selected_range = 1..4;
        assert!(text.can_undo());
        let items = text_context_menu_items(ActiveTextInput::Rename, &text, true);
        assert!(
            items
                .iter()
                .all(|item| !matches!(item, ContextMenuItem::Action { enabled: false, .. }))
        );
        text.move_to(0);
        let items = text_context_menu_items(ActiveTextInput::Rename, &text, true);
        for index in [2, 3, 5] {
            assert!(matches!(
                items[index],
                ContextMenuItem::Action { enabled: false, .. }
            ));
        }
        text.undo();
        assert!(!text.can_undo());
        text.redo();
        assert!(text.can_undo());
    }

    #[gpui::test]
    fn address_text_menu_refreshes_suggestions_after_paste_delete_and_undo(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir(&child).unwrap();
        let other = temp.path().join("other");
        fs::create_dir(&other).unwrap();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                assert!(view.start_address_bar_edit(window, cx));
                let prefix = format!("{}/ch", temp.path().display());
                cx.write_to_clipboard(ClipboardItem::new_string(prefix.clone()));
                let edit = |view: &mut ExplorerView,
                            command,
                            window: &mut Window,
                            cx: &mut Context<ExplorerView>| {
                    view.execute_context_menu_command(
                        ContextMenuCommand::EditText {
                            input: ActiveTextInput::Address,
                            command,
                        },
                        window,
                        cx,
                    );
                };
                edit(view, TextEditCommand::Paste, window, cx);
                let address = view.active_address_bar.as_ref().unwrap();
                assert_eq!(address.content, prefix);
                assert!(
                    address
                        .suggestions
                        .iter()
                        .any(|suggestion| suggestion.path == child)
                );
                edit(view, TextEditCommand::SelectAll, window, cx);
                edit(view, TextEditCommand::Delete, window, cx);
                let address = view.active_address_bar.as_ref().unwrap();
                assert!(address.content.is_empty());
                assert_eq!(address.suggestions.len(), 2);
                assert!(
                    address
                        .suggestions
                        .iter()
                        .any(|suggestion| suggestion.path == other)
                );
                edit(view, TextEditCommand::Undo, window, cx);
                let address = view.active_address_bar.as_ref().unwrap();
                assert_eq!(address.content, prefix);
                assert!(
                    address
                        .suggestions
                        .iter()
                        .any(|suggestion| suggestion.path == child)
                );
                assert_eq!(view.path(), temp.path());
                assert_eq!(
                    cx.read_from_clipboard().unwrap().text().as_deref(),
                    Some(prefix.as_str())
                );
            })
        });
    }

    #[test]
    fn bin_background_menu_only_offers_empty_and_selected_menu_keeps_properties() {
        let background = bin_context_menu_items(false);
        assert_eq!(background.len(), 1);
        assert!(matches!(
            &background[0],
            ContextMenuItem::Action {
                command: ContextMenuCommand::EmptyBin,
                ..
            }
        ));
        assert!(bin_context_menu_items(true).iter().any(|item| matches!(
            item,
            ContextMenuItem::Action {
                command: ContextMenuCommand::PropertiesSelected,
                ..
            }
        )));
    }

    fn configured_executable_path() -> PathBuf {
        let dir = unique_temp_dir("configured-executable");
        fs::create_dir_all(&dir).unwrap();
        let executable = dir.join(if cfg!(target_os = "windows") {
            "inspect.exe"
        } else {
            "inspect"
        });
        fs::write(&executable, "").unwrap();
        executable
    }

    fn unique_temp_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("explorer-context-menu-{name}-{nanos}"))
    }

    fn action_index(items: &[ContextMenuItem], expected_id: &str) -> usize {
        items
            .iter()
            .position(|item| {
                matches!(
                    item,
                    ContextMenuItem::Action { id, .. } if id == expected_id
                )
            })
            .expect("context menu action")
    }

    #[test]
    fn sidebar_group_context_menu_contains_only_read_only_collection_actions() {
        let path = PathBuf::from("C:/example");
        let items = sidebar_group_entry_context_menu_items(Some(path.clone()), 1, vec![path]);
        let commands = items
            .iter()
            .filter_map(|item| match item {
                ContextMenuItem::Action { command, .. } => Some(command),
                _ => None,
            })
            .collect::<Vec<_>>();

        assert!(
            commands
                .iter()
                .any(|command| matches!(command, ContextMenuCommand::OpenDirectory { .. }))
        );
        assert!(commands.iter().any(|command| matches!(
            command,
            ContextMenuCommand::OpenSelectedDirectoriesInNewTabs
        )));
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, ContextMenuCommand::CopySelected))
        );
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, ContextMenuCommand::CopyPath { .. }))
        );
        assert!(
            commands
                .iter()
                .any(|command| matches!(command, ContextMenuCommand::PropertiesSelected))
        );
        assert!(!commands.iter().any(|command| matches!(
            command,
            ContextMenuCommand::CutSelected
                | ContextMenuCommand::Paste
                | ContextMenuCommand::DeleteSelected
                | ContextMenuCommand::RenameSelected
                | ContextMenuCommand::NewFile
                | ContextMenuCommand::NewFolder
                | ContextMenuCommand::Compress { .. }
        )));
    }

    fn menu_has_label(items: &[ContextMenuItem], expected: &str) -> bool {
        items.iter().any(|item| match item {
            ContextMenuItem::Action { label, .. } | ContextMenuItem::Submenu { label, .. } => {
                label == expected
            }
            ContextMenuItem::Separator | ContextMenuItem::Detail { .. } => false,
        })
    }

    fn menu_tree_has_label(items: &[ContextMenuItem], expected: &str) -> bool {
        menu_has_label(items, expected)
            || items.iter().any(|item| match item {
                ContextMenuItem::Submenu { children, .. } => {
                    menu_tree_has_label(children, expected)
                }
                _ => false,
            })
    }

    fn menu_extract_count(items: &[ContextMenuItem]) -> usize {
        items
            .iter()
            .filter(|item| {
                matches!(
                    item,
                    ContextMenuItem::Action {
                        command: ContextMenuCommand::ExtractSelectedArchives,
                        ..
                    }
                )
            })
            .count()
    }

    fn menu_mount_count(items: &[ContextMenuItem]) -> usize {
        items
            .iter()
            .filter(|item| {
                matches!(
                    item,
                    ContextMenuItem::Action {
                        command: ContextMenuCommand::MountSelectedImage,
                        ..
                    }
                )
            })
            .count()
    }

    fn attempted_run_elevated_paths(results: &[(PathBuf, io::Result<bool>)]) -> Vec<String> {
        results
            .iter()
            .map(|(path, _)| path.to_string_lossy().into_owned())
            .collect()
    }

    fn entry_menu_for_selected_entries(selected_entries: Vec<FileEntry>) -> Vec<ContextMenuItem> {
        entry_menu_for_selected_entries_with_recursive_state(selected_entries, false)
    }

    fn recursive_entry_menu_for_selected_entries(
        selected_entries: Vec<FileEntry>,
    ) -> Vec<ContextMenuItem> {
        entry_menu_for_selected_entries_with_recursive_state(selected_entries, true)
    }

    fn entry_menu_for_selected_entries_with_recursive_state(
        selected_entries: Vec<FileEntry>,
        recursive_search_results_active: bool,
    ) -> Vec<ContextMenuItem> {
        let targets = selected_entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let selected_file_count = selected_entries
            .iter()
            .filter(|entry| entry_is_file_open_target(entry))
            .count();
        let selected_directory_count = selected_entries
            .iter()
            .filter(|entry| directory_new_tab_target(entry).is_some())
            .count();
        let single_directory_open_target = (selected_entries.len() == 1)
            .then(|| directory_new_tab_target(&selected_entries[0]))
            .flatten();

        entry_context_menu_items_with_custom(
            single_directory_open_target,
            selected_entries.len(),
            selected_file_count,
            selected_directory_count,
            false,
            false,
            recursive_search_results_active,
            &[],
            &targets,
            &selected_entries,
        )
    }

    fn custom_menu_for_entries(
        label: &str,
        only: &[&str],
        selected_entries: Vec<FileEntry>,
    ) -> Vec<ContextMenuItem> {
        let configured = vec![CustomContextMenuItem::Item {
            hide_console: false,
            in_paths: Vec::new(),
            label: label.to_owned(),
            exe: configured_executable_path(),
            icon: None,
            args: None,
            only: only.iter().map(|value| (*value).to_owned()).collect(),
        }];
        custom_menu_for_configured_entries(&configured, &selected_entries, false)
    }

    fn custom_menu_for_configured_entries(
        configured: &[CustomContextMenuItem],
        selected_entries: &[FileEntry],
        recursive_search_results_active: bool,
    ) -> Vec<ContextMenuItem> {
        let targets = selected_entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let selected_file_count = selected_entries
            .iter()
            .filter(|entry| entry_is_file_open_target(entry))
            .count();
        let selected_directory_count = selected_entries
            .iter()
            .filter(|entry| directory_new_tab_target(entry).is_some())
            .count();
        let single_directory_open_target = (selected_entries.len() == 1)
            .then(|| directory_new_tab_target(&selected_entries[0]))
            .flatten();
        entry_context_menu_items_with_custom(
            single_directory_open_target,
            selected_entries.len(),
            selected_file_count,
            selected_directory_count,
            false,
            false,
            recursive_search_results_active,
            configured,
            &targets,
            selected_entries,
        )
    }

    use chrono::{Local, TimeZone};

    #[test]
    fn hovered_path_matches_active_branch() {
        let hovered = vec![1, 0, 2];

        assert!(context_menu_path_is_active(&hovered, &[1]));
        assert!(context_menu_path_is_active(&hovered, &[1, 0]));
        assert!(context_menu_path_is_active(&hovered, &[1, 0, 2]));
        assert!(!context_menu_path_is_active(&hovered, &[0]));
        assert!(!context_menu_path_is_active(&hovered, &[1, 1]));
        assert!(!context_menu_path_is_active(&hovered, &[1, 0, 2, 0]));
    }

    #[test]
    fn only_active_submenu_parents_are_persistently_active() {
        let action = ContextMenuItem::Action {
            id: "action".to_owned(),
            icon: None,
            label: "Action".to_owned(),
            command: ContextMenuCommand::Paste,
            enabled: true,
        };
        let detail = ContextMenuItem::Detail {
            label: "Created",
            value: "Today".to_owned(),
            icon_slot: ContextMenuIconSlot::Collapse,
        };
        let submenu = ContextMenuItem::Submenu {
            id: "submenu".to_owned(),
            icon: None,
            label: "New".to_owned(),
            children: Vec::new(),
        };
        let hovered = vec![1, 0];

        assert!(!context_menu_item_is_persistently_active(
            &action,
            &hovered,
            &[1, 0]
        ));
        assert!(!context_menu_item_is_persistently_active(
            &detail,
            &hovered,
            &[1, 0]
        ));
        assert!(context_menu_item_is_persistently_active(
            &submenu,
            &hovered,
            &[1]
        ));
        assert!(!context_menu_item_is_persistently_active(
            &submenu,
            &hovered,
            &[0]
        ));
    }

    #[test]
    fn visually_active_item_matches_hovered_row_and_submenu_branch() {
        let action = ContextMenuItem::Action {
            id: "action".to_owned(),
            icon: None,
            label: "Action".to_owned(),
            command: ContextMenuCommand::Paste,
            enabled: true,
        };
        let detail = ContextMenuItem::Detail {
            label: "Created",
            value: "Today".to_owned(),
            icon_slot: ContextMenuIconSlot::Collapse,
        };
        let submenu = ContextMenuItem::Submenu {
            id: "submenu".to_owned(),
            icon: None,
            label: "New".to_owned(),
            children: vec![action.clone()],
        };
        let hovered_action = vec![1];
        let hovered_child = vec![2, 0];

        assert!(context_menu_item_is_visually_active(
            &action,
            &hovered_action,
            &[1]
        ));
        assert!(!context_menu_item_is_visually_active(
            &action,
            &hovered_action,
            &[0]
        ));
        assert!(context_menu_item_is_visually_active(
            &submenu,
            &hovered_child,
            &[2]
        ));
        assert!(context_menu_item_is_visually_active(
            &action,
            &hovered_child,
            &[2, 0]
        ));
        assert!(!context_menu_item_is_visually_active(
            &submenu,
            &hovered_child,
            &[3]
        ));
        assert!(!context_menu_item_is_visually_active(
            &action,
            &hovered_child,
            &[1]
        ));
        assert!(!context_menu_item_is_visually_active(
            &detail,
            &hovered_child,
            &[4]
        ));
    }

    #[test]
    fn root_menu_position_clamps_inside_window() {
        assert_eq!(
            clamped_context_menu_origin((120.0, 90.0), (220.0, 180.0), (800.0, 600.0)),
            (120.0, 90.0)
        );
        assert_eq!(
            clamped_context_menu_origin((780.0, 580.0), (220.0, 180.0), (800.0, 600.0)),
            (580.0, 420.0)
        );
        assert_eq!(
            clamped_context_menu_origin((-20.0, -10.0), (220.0, 180.0), (800.0, 600.0)),
            (0.0, 0.0)
        );
    }

    #[test]
    fn submenu_position_overlaps_parent_border() {
        assert_eq!(
            context_submenu_origin((100.0, 50.0), 250.0, &[], 250.0, 800.0),
            (349.0, 51.0)
        );
        assert_eq!(
            context_submenu_origin((500.0, 50.0), 250.0, &[], 250.0, 800.0),
            (251.0, 51.0)
        );
    }

    #[test]
    fn submenu_position_uses_child_width_for_edge_fit() {
        assert_eq!(
            context_submenu_origin((500.0, 50.0), 180.0, &[], 120.0, 800.0),
            (679.0, 51.0)
        );
        assert_eq!(
            context_submenu_origin((500.0, 50.0), 180.0, &[], 280.0, 800.0),
            (221.0, 51.0)
        );
    }

    #[test]
    fn menu_height_counts_rows_separators_and_both_borders() {
        let items = vec![
            ContextMenuItem::Action {
                id: "context-menu-paste".to_owned(),
                icon: Some(ContextMenuIcon::Paste),
                label: "Paste".to_owned(),
                command: ContextMenuCommand::Paste,
                enabled: true,
            },
            ContextMenuItem::Separator,
            ContextMenuItem::Detail {
                label: "Created",
                value: String::new(),
                icon_slot: ContextMenuIconSlot::Collapse,
            },
        ];

        assert_eq!(context_menu_height(&items), 72.0);
    }

    #[test]
    fn submenu_top_counts_only_the_border_and_preceding_items() {
        let items = vec![
            ContextMenuItem::Action {
                id: "context-menu-paste".to_owned(),
                icon: Some(ContextMenuIcon::Paste),
                label: "Paste".to_owned(),
                command: ContextMenuCommand::Paste,
                enabled: true,
            },
            ContextMenuItem::Submenu {
                id: "context-menu-new".to_owned(),
                icon: Some(ContextMenuIcon::New),
                label: "New".to_owned(),
                children: Vec::new(),
            },
            ContextMenuItem::Separator,
            ContextMenuItem::Detail {
                label: "Created",
                value: String::new(),
                icon_slot: ContextMenuIconSlot::Collapse,
            },
        ];

        let top =
            |index| context_submenu_origin((0.0, 20.0), 170.0, &items[..index], 170.0, 800.0).1;
        assert_eq!(top(0), 21.0);
        assert_eq!(top(1), 51.0);
        assert_eq!(top(3), 91.0);
        assert_eq!(top(4), 121.0);
    }

    #[test]
    fn new_state_replaces_origin_for_reopen() {
        let first = ContextMenuState::new(
            Point {
                x: gpui::px(10.0),
                y: gpui::px(20.0),
            },
            Vec::new(),
        );
        let second = ContextMenuState::new(
            Point {
                x: gpui::px(70.0),
                y: gpui::px(80.0),
            },
            Vec::new(),
        );

        assert_ne!(first.origin, second.origin);
        assert_eq!(second.hovered_path, Vec::<usize>::new());
        assert_eq!(second.source, None);
        assert_eq!(second.native_icon_entry, None);
    }

    #[test]
    fn native_icon_state_retains_single_file_entry() {
        let entry = FileEntry::test("report.txt", false, Some(1), None);
        let state = ContextMenuState::new_with_native_icon_entry(
            Point {
                x: gpui::px(10.0),
                y: gpui::px(20.0),
            },
            Vec::new(),
            Some(entry.clone()),
        );

        assert_eq!(state.native_icon_entry, Some(entry));
        assert_eq!(state.source, None);
    }

    #[test]
    fn state_records_and_replaces_menu_source() {
        let first = ContextMenuState::new_with_source(
            Point {
                x: gpui::px(10.0),
                y: gpui::px(20.0),
            },
            Vec::new(),
            ContextMenuSource::SidebarItem { row_id: 1 },
        );
        let second = ContextMenuState::new_with_source(
            Point {
                x: gpui::px(70.0),
                y: gpui::px(80.0),
            },
            Vec::new(),
            ContextMenuSource::SidebarItem { row_id: 4 },
        );

        assert_eq!(
            first.source,
            Some(ContextMenuSource::SidebarItem { row_id: 1 })
        );
        assert_eq!(
            second.source,
            Some(ContextMenuSource::SidebarItem { row_id: 4 })
        );
    }

    #[test]
    fn folder_menu_contains_expected_items_and_icons() {
        let items = folder_context_menu_items_from_times(false, None, None);

        assert_eq!(items.len(), 8);
        assert_eq!(
            items[0],
            ContextMenuItem::Action {
                id: "context-menu-paste".to_owned(),
                icon: Some(ContextMenuIcon::Paste),
                label: "Paste".to_owned(),
                command: ContextMenuCommand::Paste,
                enabled: false,
            }
        );

        let ContextMenuItem::Submenu {
            icon,
            label,
            children,
            ..
        } = &items[1]
        else {
            panic!("expected New submenu");
        };
        assert_eq!(*icon, Some(ContextMenuIcon::New));
        assert_eq!(*label, "New");
        assert_eq!(children.len(), 2);
        assert_eq!(
            items[2],
            ContextMenuItem::Action {
                id: "context-menu-folder-copy-path".to_owned(),
                icon: Some(ContextMenuIcon::CopyAsPath),
                label: "Copy folder path".to_owned(),
                command: ContextMenuCommand::CopyPath {
                    path: PathBuf::from("folder")
                },
                enabled: true,
            }
        );
        assert!(matches!(items[3], ContextMenuItem::Separator));
        assert!(matches!(items[6], ContextMenuItem::Separator));
        assert_eq!(
            items[7],
            ContextMenuItem::Action {
                id: "context-menu-folder-properties".to_owned(),
                icon: Some(ContextMenuIcon::Properties),
                label: "Properties".to_owned(),
                command: ContextMenuCommand::PropertiesForPath {
                    path: PathBuf::from("folder")
                },
                enabled: true,
            }
        );
    }

    #[test]
    fn configured_sidebar_menu_contains_expected_items_icons_and_commands() {
        let path = PathBuf::from("/tmp/custom");
        let items = sidebar_context_menu_items(
            path.clone(),
            Some(2),
            None,
            Some(DirectoryKind::Downloads),
            false,
        );

        assert_eq!(items.len(), 4);
        assert_eq!(
            items[0],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-open".to_owned(),
                icon: Some(ContextMenuIcon::FolderKindForPath {
                    path: path.clone(),
                    kind: Some(DirectoryKind::Downloads),
                }),
                label: "Open".to_owned(),
                command: ContextMenuCommand::OpenDirectory { path: path.clone() },
                enabled: true,
            }
        );
        assert_eq!(
            items[1],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-open-new-tab".to_owned(),
                icon: Some(ContextMenuIcon::NewTab),
                label: "Open in new tab".to_owned(),
                command: ContextMenuCommand::OpenDirectoryInNewTab { path },
                enabled: true,
            }
        );
        assert!(matches!(items[2], ContextMenuItem::Separator));
        assert_eq!(
            items[3],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-unpin".to_owned(),
                icon: Some(ContextMenuIcon::Unpin),
                label: "Unpin".to_owned(),
                command: ContextMenuCommand::UnpinSidebar {
                    configured_index: 2
                },
                enabled: true,
            }
        );
    }

    #[test]
    fn unconfigured_sidebar_menu_contains_hide_with_unpin_icon() {
        let path = PathBuf::from("/tmp/drive");
        let items = sidebar_context_menu_items(
            path.clone(),
            None,
            Some(SidebarHiddenItem::Path(path.clone())),
            Some(DirectoryKind::Drive),
            false,
        );

        assert_eq!(items.len(), 4);
        assert_eq!(
            items[0],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-open".to_owned(),
                icon: Some(ContextMenuIcon::FolderKindForPath {
                    path: path.clone(),
                    kind: Some(DirectoryKind::Drive),
                }),
                label: "Open".to_owned(),
                command: ContextMenuCommand::OpenDirectory { path: path.clone() },
                enabled: true,
            }
        );
        assert_eq!(
            items[1],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-open-new-tab".to_owned(),
                icon: Some(ContextMenuIcon::NewTab),
                label: "Open in new tab".to_owned(),
                command: ContextMenuCommand::OpenDirectoryInNewTab { path: path.clone() },
                enabled: true,
            }
        );
        assert!(matches!(items[2], ContextMenuItem::Separator));
        assert_eq!(
            items[3],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-hide".to_owned(),
                icon: Some(ContextMenuIcon::Unpin),
                label: "Hide".to_owned(),
                command: ContextMenuCommand::HideSidebarItem {
                    item: SidebarHiddenItem::Path(path),
                },
                enabled: true,
            }
        );
    }

    #[test]
    fn unconfigured_wsl_sidebar_menu_uses_wsl_icon_kind() {
        let path = PathBuf::from("\\\\wsl.localhost\\Ubuntu-24.04\\");
        let items = sidebar_context_menu_items(
            path.clone(),
            None,
            Some(SidebarHiddenItem::Path(path.clone())),
            Some(DirectoryKind::DriveWsl),
            false,
        );

        assert_eq!(items.len(), 4);
        assert_eq!(
            items[0],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-open".to_owned(),
                icon: Some(ContextMenuIcon::FolderKindForPath {
                    path: path.clone(),
                    kind: Some(DirectoryKind::DriveWsl),
                }),
                label: "Open".to_owned(),
                command: ContextMenuCommand::OpenDirectory { path: path.clone() },
                enabled: true,
            }
        );
        assert_eq!(
            items[1],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-open-new-tab".to_owned(),
                icon: Some(ContextMenuIcon::NewTab),
                label: "Open in new tab".to_owned(),
                command: ContextMenuCommand::OpenDirectoryInNewTab { path },
                enabled: true,
            }
        );
    }

    #[test]
    fn ejectable_sidebar_drive_menu_contains_eject() {
        let path = PathBuf::from("/Volumes/Backup");
        let items = sidebar_context_menu_items(
            path.clone(),
            None,
            Some(SidebarHiddenItem::Path(path.clone())),
            Some(DirectoryKind::Drive),
            true,
        );
        let items = ContextMenuState::new_with_source(
            Default::default(),
            items,
            ContextMenuSource::SidebarItem { row_id: 0 },
        )
        .items;

        assert_eq!(items.len(), 6);
        assert!(matches!(items[2], ContextMenuItem::Separator));
        assert_eq!(
            items[3],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-eject".to_owned(),
                icon: Some(ContextMenuIcon::Eject),
                label: "Eject".to_owned(),
                command: ContextMenuCommand::EjectMountedVolume { path: path.clone() },
                enabled: true,
            }
        );
        assert!(matches!(items[4], ContextMenuItem::Separator));
        assert_eq!(
            items[5],
            ContextMenuItem::Action {
                id: "context-menu-sidebar-hide".to_owned(),
                icon: Some(ContextMenuIcon::Unpin),
                label: "Hide".to_owned(),
                command: ContextMenuCommand::HideSidebarItem {
                    item: SidebarHiddenItem::Path(path),
                },
                enabled: true,
            }
        );
    }

    #[test]
    fn entry_menu_for_single_folder_contains_open_actions_and_rename_state() {
        let path = PathBuf::from("/tmp/folder-target");
        let items = entry_context_menu_items(Some(path.clone()), 1, 0, 1, false, false);
        let items =
            ContextMenuState::new_with_native_icon_entry(Default::default(), items, None).items;

        assert_eq!(
            items,
            vec![
                ContextMenuItem::Action {
                    id: "context-menu-entry-open".to_owned(),
                    icon: Some(ContextMenuIcon::FolderKind(None)),
                    label: "Open".to_owned(),
                    command: ContextMenuCommand::OpenDirectory { path: path.clone() },
                    enabled: true,
                },
                ContextMenuItem::Action {
                    id: "context-menu-entry-open-new-tab".to_owned(),
                    icon: Some(ContextMenuIcon::NewTab),
                    label: "Open in new tab".to_owned(),
                    command: ContextMenuCommand::OpenSelectedDirectoriesInNewTabs,
                    enabled: true,
                },
                ContextMenuItem::Separator,
                ContextMenuItem::Action {
                    id: "context-menu-entry-cut".to_owned(),
                    icon: Some(ContextMenuIcon::Cut),
                    label: "Cut".to_owned(),
                    command: ContextMenuCommand::CutSelected,
                    enabled: true,
                },
                ContextMenuItem::Action {
                    id: "context-menu-entry-copy".to_owned(),
                    icon: Some(ContextMenuIcon::Copy),
                    label: "Copy".to_owned(),
                    command: ContextMenuCommand::CopySelected,
                    enabled: true,
                },
                ContextMenuItem::Action {
                    id: "context-menu-entry-copy-path".to_owned(),
                    icon: Some(ContextMenuIcon::CopyAsPath),
                    label: "Copy folder path".to_owned(),
                    command: ContextMenuCommand::CopyPath { path: path.clone() },
                    enabled: true,
                },
                ContextMenuItem::Separator,
                ContextMenuItem::Action {
                    id: "context-menu-entry-delete".to_owned(),
                    icon: Some(ContextMenuIcon::Delete),
                    label: "Delete".to_owned(),
                    command: ContextMenuCommand::DeleteSelected,
                    enabled: true,
                },
                ContextMenuItem::Action {
                    id: "context-menu-entry-rename".to_owned(),
                    icon: Some(ContextMenuIcon::Rename),
                    label: "Rename".to_owned(),
                    command: ContextMenuCommand::RenameSelected,
                    enabled: false,
                },
                ContextMenuItem::Action {
                    id: "context-menu-power-rename".to_owned(),
                    icon: Some(ContextMenuIcon::PowerRename),
                    label: "Power Rename…".to_owned(),
                    command: ContextMenuCommand::PowerRename,
                    enabled: false,
                },
                ContextMenuItem::Separator,
                ContextMenuItem::Action {
                    id: "context-menu-entry-properties".to_owned(),
                    icon: Some(ContextMenuIcon::Properties),
                    label: "Properties".to_owned(),
                    command: ContextMenuCommand::PropertiesSelected,
                    enabled: true,
                },
            ]
        );

        let enabled_items =
            entry_context_menu_items(Some(PathBuf::from("/tmp/folder")), 1, 0, 1, true, false);
        assert!(matches!(
            enabled_items.iter().find(|item| matches!(
                item,
                ContextMenuItem::Action {
                    command: ContextMenuCommand::RenameSelected,
                    ..
                }
            )),
            Some(ContextMenuItem::Action {
                command: ContextMenuCommand::RenameSelected,
                enabled: true,
                ..
            })
        ));
    }

    #[test]
    fn entry_menu_for_single_file_opens_selected_file_and_can_rename() {
        let items = entry_context_menu_items(None, 1, 1, 0, true, true);

        assert_eq!(
            items.first(),
            Some(&ContextMenuItem::Action {
                id: "context-menu-entry-open".to_owned(),
                icon: Some(ContextMenuIcon::NativeFile),
                label: "Open".to_owned(),
                command: ContextMenuCommand::OpenSelectedFiles,
                enabled: true,
            })
        );
        assert!(matches!(
            items.iter().find(|item| matches!(
                item,
                ContextMenuItem::Action {
                    command: ContextMenuCommand::RenameSelected,
                    ..
                }
            )),
            Some(ContextMenuItem::Action {
                command: ContextMenuCommand::RenameSelected,
                enabled: true,
                ..
            })
        ));
        assert!(matches!(
            items.iter().find(|item| matches!(
                item,
                ContextMenuItem::Action {
                    command: ContextMenuCommand::CopyPath { .. },
                    ..
                }
            )),
            Some(ContextMenuItem::Action {
                id,
                icon: Some(ContextMenuIcon::CopyAsPath),
                label,
                command: ContextMenuCommand::CopyPath { path },
                enabled: true,
            }) if id == "context-menu-entry-copy-path"
                && label == "Copy file path"
                && path == Path::new("file-1.txt")
        ));
    }

    #[test]
    fn recursive_entry_menu_for_single_file_shows_open_file_location() {
        let path = PathBuf::from("root").join("nested").join("file.txt");
        let directory = path.parent().expect("parent").to_path_buf();
        let entry = test_context_menu_entry(path.clone(), false);
        let items = recursive_entry_menu_for_selected_entries(vec![entry]);

        assert_eq!(
            items.get(1),
            Some(&ContextMenuItem::Action {
                id: "context-menu-entry-open-location".to_owned(),
                icon: Some(ContextMenuIcon::OpenLocation),
                label: "Open file location".to_owned(),
                command: ContextMenuCommand::OpenItemLocation {
                    directory,
                    select_path: path,
                },
                enabled: true,
            })
        );
    }

    #[test]
    fn recursive_entry_menu_for_single_folder_shows_open_folder_location() {
        let path = PathBuf::from("root").join("nested");
        let directory = path.parent().expect("parent").to_path_buf();
        let entry = test_context_menu_entry(path.clone(), true);
        let items = recursive_entry_menu_for_selected_entries(vec![entry]);

        assert_eq!(
            items.get(1),
            Some(&ContextMenuItem::Action {
                id: "context-menu-entry-open-location".to_owned(),
                icon: Some(ContextMenuIcon::OpenLocation),
                label: "Open folder location".to_owned(),
                command: ContextMenuCommand::OpenItemLocation {
                    directory,
                    select_path: path,
                },
                enabled: true,
            })
        );
        assert!(matches!(
            items.get(2),
            Some(ContextMenuItem::Action {
                id,
                command: ContextMenuCommand::OpenSelectedDirectoriesInNewTabs,
                ..
            }) if id == "context-menu-entry-open-new-tab"
        ));
    }

    #[test]
    fn open_location_is_only_shown_for_single_recursive_entries_with_parent() {
        let file =
            test_context_menu_entry(PathBuf::from("root").join("nested").join("file.txt"), false);
        let folder = test_context_menu_entry(PathBuf::from("root").join("nested"), true);
        let rootless = test_context_menu_entry(PathBuf::from("file.txt"), false);

        let normal_items = entry_menu_for_selected_entries(vec![file.clone()]);
        assert!(!menu_has_label(&normal_items, "Open file location"));

        let multi_items = recursive_entry_menu_for_selected_entries(vec![file, folder]);
        assert!(!multi_items.iter().any(|item| matches!(
            item,
            ContextMenuItem::Action {
                command: ContextMenuCommand::OpenItemLocation { .. },
                ..
            }
        )));

        let rootless_items = recursive_entry_menu_for_selected_entries(vec![rootless]);
        assert!(!menu_has_label(&rootless_items, "Open file location"));
    }

    #[gpui::test]
    fn open_location_command_opens_parent_and_selects_original_item(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        let selected = child.join("inside.txt");
        fs::create_dir_all(&child).expect("create child directory");
        fs::write(&selected, b"data").expect("create child file");
        fs::write(child.join("other.png"), b"image").expect("create other file");
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.run_until_parked();

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.set_search_query("child".to_owned());
                view.context_menu = Some(ContextMenuState::new(
                    gpui::point(gpui::px(1.0), gpui::px(1.0)),
                    vec![ContextMenuItem::Action {
                        id: "context-menu-entry-open-location".to_owned(),
                        icon: Some(ContextMenuIcon::OpenLocation),
                        label: "Open file location".to_owned(),
                        command: ContextMenuCommand::OpenItemLocation {
                            directory: child.clone(),
                            select_path: selected.clone(),
                        },
                        enabled: true,
                    }],
                ));
                view.execute_context_menu_command(
                    ContextMenuCommand::OpenItemLocation {
                        directory: child.clone(),
                        select_path: selected.clone(),
                    },
                    window,
                    cx,
                );
            });
        });
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.path, child);
            assert_eq!(view.search_query(), "");
            assert_eq!(view.selected_paths(), vec![selected]);
            assert_eq!(view.back_stack, vec![temp.path().to_path_buf()]);
            assert!(view.forward_stack.is_empty());
            assert!(view.context_menu.is_none());
        });
    }

    #[gpui::test]
    fn hide_sidebar_command_updates_settings_and_rebuilds_sidebar_immediately(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                view.sidebar_sections
                    .network_drives
                    .push(crate::explorer::sidebar::SidebarItem {
                        label: "Google Drive".to_owned(),
                        path: temp.path().join("google-drive"),
                        kind: crate::explorer::sidebar::SidebarItemKind::GoogleDrive,
                        configured_index: None,
                    });
                view.execute_context_menu_command(
                    ContextMenuCommand::HideSidebarItem {
                        item: SidebarHiddenItem::GoogleDrive,
                    },
                    window,
                    cx,
                );
            });
        });

        let hidden_items = cx.update(|_, cx| {
            cx.global::<crate::settings::SettingsState>()
                .value
                .sidebar
                .hide_items
                .clone()
        });
        assert_eq!(hidden_items, vec![SidebarHiddenItem::GoogleDrive]);
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.sidebar_settings.hide_items,
                vec![SidebarHiddenItem::GoogleDrive]
            );
            assert!(
                view.sidebar_sections
                    .network_drives
                    .iter()
                    .all(|item| item.kind != crate::explorer::sidebar::SidebarItemKind::GoogleDrive)
            );
        });
    }

    #[test]
    fn entry_menu_for_file_in_repo_shows_relative_repo_path_after_copy_path() {
        let repo = unique_temp_dir("file-relative-path-repo");
        fs::create_dir_all(repo.join("src").join("explorer")).unwrap();
        Repository::init(&repo).expect("init repo");
        let path = repo.join("src").join("explorer").join("context_menu.rs");
        fs::write(&path, b"file").unwrap();
        let entry = test_context_menu_entry(path.clone(), false);
        let items = entry_menu_for_selected_entries(vec![entry]);
        let copy_path_index = action_index(&items, "context-menu-entry-copy-path");

        assert_eq!(
            items.get(copy_path_index + 1),
            Some(&ContextMenuItem::Action {
                id: "context-menu-entry-copy-relative-repo-path".to_owned(),
                icon: Some(ContextMenuIcon::CopyAsPath),
                label: "Copy relative file path".to_owned(),
                command: ContextMenuCommand::CopyRepoRelativePath {
                    relative_path: "src/explorer/context_menu.rs".to_owned()
                },
                enabled: true,
            })
        );
    }

    #[test]
    fn folder_menu_for_folder_in_repo_shows_relative_repo_path_after_copy_path() {
        let repo = unique_temp_dir("folder-relative-path-repo");
        let path = repo.join("src").join("explorer");
        fs::create_dir_all(&path).unwrap();
        Repository::init(&repo).expect("init repo");
        let items = folder_context_menu_items_with_custom(
            &path,
            false,
            crate::settings::DEFAULT_DATE_FORMAT,
            &[],
        );
        let copy_path_index = action_index(&items, "context-menu-folder-copy-path");

        assert_eq!(
            items.get(copy_path_index + 1),
            Some(&ContextMenuItem::Action {
                id: "context-menu-folder-copy-relative-repo-path".to_owned(),
                icon: Some(ContextMenuIcon::CopyAsPath),
                label: "Copy relative folder path".to_owned(),
                command: ContextMenuCommand::CopyRepoRelativePath {
                    relative_path: "src/explorer".to_owned()
                },
                enabled: true,
            })
        );
    }

    #[test]
    fn context_menus_omit_relative_repo_path_outside_repositories() {
        let dir = unique_temp_dir("outside-relative-path-repo");
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("file.txt");
        fs::write(&file, b"file").unwrap();
        let entry_items =
            entry_menu_for_selected_entries(vec![test_context_menu_entry(file.clone(), false)]);
        let folder_items = folder_context_menu_items_with_custom(
            &dir,
            false,
            crate::settings::DEFAULT_DATE_FORMAT,
            &[],
        );

        assert!(!entry_items.iter().any(|item| matches!(
            item,
            ContextMenuItem::Action {
                command: ContextMenuCommand::CopyRepoRelativePath { .. },
                ..
            }
        )));
        assert!(!folder_items.iter().any(|item| matches!(
            item,
            ContextMenuItem::Action {
                command: ContextMenuCommand::CopyRepoRelativePath { .. },
                ..
            }
        )));
    }

    #[test]
    fn folder_menu_for_repo_root_omits_relative_repo_path() {
        let repo = unique_temp_dir("root-relative-path-repo");
        fs::create_dir_all(&repo).unwrap();
        Repository::init(&repo).expect("init repo");
        let items = folder_context_menu_items_with_custom(
            &repo,
            false,
            crate::settings::DEFAULT_DATE_FORMAT,
            &[],
        );
        let copy_path_index = action_index(&items, "context-menu-folder-copy-path");

        assert!(matches!(
            items.get(copy_path_index + 1),
            Some(ContextMenuItem::Separator)
        ));
        assert!(!items.iter().any(|item| matches!(
            item,
            ContextMenuItem::Action {
                id,
                command: ContextMenuCommand::CopyRepoRelativePath { .. },
                ..
            } if id == "context-menu-folder-copy-relative-repo-path"
        )));
    }

    #[test]
    fn entry_menu_shows_open_with_only_for_one_ordinary_file() {
        let file = FileEntry::test("file.txt", false, Some(1), None);
        let items = entry_context_menu_items_with_custom(
            None,
            1,
            1,
            0,
            true,
            true,
            false,
            &[],
            std::slice::from_ref(&file.path),
            std::slice::from_ref(&file),
        );

        assert!(
            matches!(
                items.get(1),
                Some(ContextMenuItem::Action {
                    icon: Some(ContextMenuIcon::OpenWith),
                    label,
                    command: ContextMenuCommand::ChooseApplication { path },
                    ..
                }) if label == "Open with" && path == Path::new("file.txt")
            ) || matches!(
                items.get(1),
                Some(ContextMenuItem::Submenu {
                    icon: Some(ContextMenuIcon::OpenWith),
                    label,
                    ..
                }) if label == "Open with"
            )
        );

        let folder = FileEntry::test("folder", true, None, None);
        let folder_items = entry_context_menu_items_with_custom(
            Some(folder.path.clone()),
            1,
            0,
            1,
            true,
            false,
            false,
            &[],
            std::slice::from_ref(&folder.path),
            std::slice::from_ref(&folder),
        );
        assert!(!menu_has_label(&folder_items, "Open with"));

        let shortcut = FileEntry::test_directory_link(
            "linked",
            crate::explorer::entry::DirectoryLinkKind::FilesystemLink,
        );
        let shortcut_items = entry_context_menu_items_with_custom(
            None,
            1,
            0,
            1,
            true,
            false,
            false,
            &[],
            std::slice::from_ref(&shortcut.path),
            std::slice::from_ref(&shortcut),
        );
        assert!(!menu_has_label(&shortcut_items, "Open with"));

        let file_shortcut = FileEntry::test_directory_link(
            "file.lnk",
            crate::explorer::entry::DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("file.txt"),
                target_kind: crate::explorer::entry::ShellShortcutTargetKind::NonDirectory,
            },
        );
        let file_shortcut_items = entry_context_menu_items_with_custom(
            None,
            1,
            1,
            0,
            true,
            false,
            false,
            &[],
            std::slice::from_ref(&file_shortcut.path),
            std::slice::from_ref(&file_shortcut),
        );
        assert!(!menu_has_label(&file_shortcut_items, "Open with"));

        #[cfg(target_os = "macos")]
        {
            let app = FileEntry::test("Preview.app", true, None, None);
            let app_items = entry_context_menu_items_with_custom(
                None,
                1,
                1,
                0,
                true,
                true,
                false,
                &[],
                std::slice::from_ref(&app.path),
                std::slice::from_ref(&app),
            );
            assert!(!menu_has_label(&app_items, "Open with"));
        }

        let multi_items = entry_context_menu_items_with_custom(
            None,
            2,
            2,
            0,
            false,
            false,
            false,
            &[],
            &[PathBuf::from("first.txt"), PathBuf::from("second.txt")],
            &[
                FileEntry::test("first.txt", false, Some(1), None),
                FileEntry::test("second.txt", false, Some(1), None),
            ],
        );
        assert!(!menu_has_label(&multi_items, "Open with"));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_entry_menu_omits_open_with_for_exe_case_insensitively() {
        for name in ["setup.exe", "SETUP.EXE"] {
            let items =
                entry_menu_for_selected_entries(vec![FileEntry::test(name, false, Some(1), None)]);

            assert!(menu_has_label(&items, "Open"));
            assert!(menu_has_label(&items, "Run as administrator"));
            assert!(!menu_has_label(&items, "Open with"));
        }
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn non_windows_entry_menu_shows_open_with_for_exe_files() {
        let items = entry_menu_for_selected_entries(vec![FileEntry::test(
            "setup.exe",
            false,
            Some(1),
            None,
        )]);

        assert!(menu_has_label(&items, "Open with"));
    }

    #[test]
    fn entry_menu_for_single_archive_shows_extract_before_first_separator() {
        let archive = FileEntry::test("archive.zip", false, Some(1), None);
        let items = entry_menu_for_selected_entries(vec![archive]);

        let extract_index = items
            .iter()
            .position(|item| {
                matches!(
                    item,
                    ContextMenuItem::Action {
                        command: ContextMenuCommand::ExtractSelectedArchives,
                        ..
                    }
                )
            })
            .expect("extract action");
        let first_separator = items
            .iter()
            .position(|item| matches!(item, ContextMenuItem::Separator))
            .expect("first separator");

        assert!(extract_index < first_separator);
        assert!(matches!(
            items.get(extract_index),
            Some(ContextMenuItem::Action {
                id,
                icon: Some(ContextMenuIcon::Extract),
                label,
                command: ContextMenuCommand::ExtractSelectedArchives,
                enabled: true,
            }) if id == "context-menu-entry-extract" && label == "Extract"
        ));
    }

    #[test]
    fn entry_menu_for_single_mountable_image_shows_mount_below_open() {
        let image = FileEntry::test("installer.iso", false, Some(1), None);
        let items = entry_menu_for_selected_entries(vec![image]);

        let open_index = action_index(&items, "context-menu-entry-open");
        let mount_index = action_index(&items, "context-menu-entry-mount");
        let first_separator = items
            .iter()
            .position(|item| matches!(item, ContextMenuItem::Separator))
            .expect("first separator");

        assert_eq!(mount_index, open_index + 1);
        assert!(mount_index < first_separator);
        assert!(matches!(
            items.get(mount_index),
            Some(ContextMenuItem::Action {
                id,
                icon: Some(ContextMenuIcon::Mount),
                label,
                command: ContextMenuCommand::MountSelectedImage,
                enabled: true,
            }) if id == "context-menu-entry-mount" && label == "Mount"
        ));
    }

    #[test]
    fn entry_menu_omits_mount_for_unsupported_multi_selection_and_folders() {
        let image = FileEntry::test("installer.iso", false, Some(1), None);
        let other_image = FileEntry::test("rescue.img", false, Some(1), None);
        let text = FileEntry::test("notes.txt", false, Some(1), None);
        let folder = FileEntry::test("folder.iso", true, None, None);

        assert_eq!(
            menu_mount_count(&entry_menu_for_selected_entries(vec![
                image.clone(),
                other_image
            ])),
            0
        );
        assert_eq!(
            menu_mount_count(&entry_menu_for_selected_entries(vec![text])),
            0
        );
        assert_eq!(
            menu_mount_count(&entry_menu_for_selected_entries(vec![folder])),
            0
        );
    }

    #[test]
    fn entry_menu_for_multiple_archives_shows_one_extract_action() {
        let items = entry_menu_for_selected_entries(vec![
            FileEntry::test("archive.zip", false, Some(1), None),
            FileEntry::test("package.tar.gz", false, Some(1), None),
        ]);

        assert_eq!(menu_extract_count(&items), 1);
        assert!(matches!(
            items.get(1),
            Some(ContextMenuItem::Action {
                id,
                icon: Some(ContextMenuIcon::Extract),
                label,
                command: ContextMenuCommand::ExtractSelectedArchives,
                enabled: true,
            }) if id == "context-menu-entry-extract" && label == "Extract"
        ));
    }

    #[test]
    fn entry_menu_omits_extract_for_non_archive_mixed_folder_and_empty_selection() {
        let archive = FileEntry::test("archive.zip", false, Some(1), None);
        let text = FileEntry::test("notes.txt", false, Some(1), None);
        let folder = FileEntry::test("folder.zip", true, None, None);

        assert_eq!(
            menu_extract_count(&entry_menu_for_selected_entries(vec![
                archive.clone(),
                text
            ])),
            0
        );
        assert_eq!(
            menu_extract_count(&entry_menu_for_selected_entries(vec![archive, folder])),
            0
        );
        assert_eq!(
            menu_extract_count(&entry_menu_for_selected_entries(Vec::new())),
            0
        );
    }

    #[test]
    fn run_elevated_target_detection_accepts_exe_and_bat_case_insensitively() {
        assert!(entry_is_run_elevated_target(&FileEntry::test(
            "setup.exe",
            false,
            Some(1),
            None
        )));
        assert!(entry_is_run_elevated_target(&FileEntry::test(
            "SCRIPT.BAT",
            false,
            Some(1),
            None
        )));
        assert!(selected_entries_are_run_elevated_targets(&[
            FileEntry::test("setup.EXE", false, Some(1), None),
            FileEntry::test("script.bat", false, Some(1), None),
        ]));
    }

    #[test]
    fn run_elevated_target_detection_rejects_empty_mixed_and_non_files() {
        assert!(!selected_entries_are_run_elevated_targets(&[]));
        assert!(!selected_entries_are_run_elevated_targets(&[
            FileEntry::test("setup.exe", false, Some(1), None),
            FileEntry::test("note.txt", false, Some(1), None),
        ]));
        assert!(!entry_is_run_elevated_target(&FileEntry::test(
            "folder.bat",
            true,
            None,
            None
        )));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn entry_menu_shows_run_as_administrator_for_all_elevatable_files() {
        let items = entry_menu_for_selected_entries(vec![
            FileEntry::test("setup.exe", false, Some(1), None),
            FileEntry::test("script.bat", false, Some(1), None),
        ]);

        assert!(matches!(
            items.get(1),
            Some(ContextMenuItem::Action {
                id,
                icon: Some(ContextMenuIcon::RunElevated),
                label,
                command: ContextMenuCommand::RunSelectedElevated { paths },
                enabled: true,
            }) if id == "context-menu-entry-run-elevated"
                && label == "Run as administrator"
                && paths == &vec![PathBuf::from("setup.exe"), PathBuf::from("script.bat")]
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn entry_menu_omits_run_as_administrator_for_ineligible_selection() {
        let items = entry_menu_for_selected_entries(vec![
            FileEntry::test("setup.exe", false, Some(1), None),
            FileEntry::test("note.txt", false, Some(1), None),
        ]);

        assert!(!menu_has_label(&items, "Run as administrator"));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_open_with_submenu_always_ends_with_other() {
        let item = crate::explorer::open_with::context_menu_item(Path::new("file.txt"));
        let ContextMenuItem::Submenu { children, .. } = item else {
            panic!("expected Open with submenu");
        };

        assert!(matches!(
            children.last(),
            Some(ContextMenuItem::Action {
                label,
                command: ContextMenuCommand::ChooseApplication { .. },
                ..
            }) if label == "Other..."
        ));
    }

    #[test]
    fn entry_menu_for_files_only_multi_selection_opens_files_and_offers_power_rename() {
        let items = entry_context_menu_items(None, 2, 2, 0, false, false);

        assert_eq!(
            items,
            vec![
                ContextMenuItem::Action {
                    id: "context-menu-entry-open".to_owned(),
                    icon: Some(ContextMenuIcon::File),
                    label: "Open files (2)".to_owned(),
                    command: ContextMenuCommand::OpenSelectedFiles,
                    enabled: true,
                },
                ContextMenuItem::Separator,
                ContextMenuItem::Action {
                    id: "context-menu-entry-cut".to_owned(),
                    icon: Some(ContextMenuIcon::Cut),
                    label: "Cut".to_owned(),
                    command: ContextMenuCommand::CutSelected,
                    enabled: true,
                },
                ContextMenuItem::Action {
                    id: "context-menu-entry-copy".to_owned(),
                    icon: Some(ContextMenuIcon::Copy),
                    label: "Copy".to_owned(),
                    command: ContextMenuCommand::CopySelected,
                    enabled: true,
                },
                ContextMenuItem::Separator,
                ContextMenuItem::Action {
                    id: "context-menu-entry-delete".to_owned(),
                    icon: Some(ContextMenuIcon::Delete),
                    label: "Delete".to_owned(),
                    command: ContextMenuCommand::DeleteSelected,
                    enabled: true,
                },
                ContextMenuItem::Action {
                    id: "context-menu-power-rename".to_owned(),
                    icon: Some(ContextMenuIcon::PowerRename),
                    label: "Power Rename…".to_owned(),
                    command: ContextMenuCommand::PowerRename,
                    enabled: true,
                },
                ContextMenuItem::Separator,
                ContextMenuItem::Action {
                    id: "context-menu-entry-properties".to_owned(),
                    icon: Some(ContextMenuIcon::Properties),
                    label: "Properties".to_owned(),
                    command: ContextMenuCommand::PropertiesSelected,
                    enabled: true,
                },
            ]
        );
    }

    #[test]
    fn entry_menu_for_folders_only_multi_selection_opens_new_tabs_and_offers_power_rename() {
        let items = entry_context_menu_items(None, 2, 0, 2, false, false);

        assert_eq!(
            items,
            vec![
                ContextMenuItem::Action {
                    id: "context-menu-entry-open-new-tab".to_owned(),
                    icon: Some(ContextMenuIcon::NewTab),
                    label: "Open new tabs (2)".to_owned(),
                    command: ContextMenuCommand::OpenSelectedDirectoriesInNewTabs,
                    enabled: true,
                },
                ContextMenuItem::Separator,
                ContextMenuItem::Action {
                    id: "context-menu-entry-cut".to_owned(),
                    icon: Some(ContextMenuIcon::Cut),
                    label: "Cut".to_owned(),
                    command: ContextMenuCommand::CutSelected,
                    enabled: true,
                },
                ContextMenuItem::Action {
                    id: "context-menu-entry-copy".to_owned(),
                    icon: Some(ContextMenuIcon::Copy),
                    label: "Copy".to_owned(),
                    command: ContextMenuCommand::CopySelected,
                    enabled: true,
                },
                ContextMenuItem::Separator,
                ContextMenuItem::Action {
                    id: "context-menu-entry-delete".to_owned(),
                    icon: Some(ContextMenuIcon::Delete),
                    label: "Delete".to_owned(),
                    command: ContextMenuCommand::DeleteSelected,
                    enabled: true,
                },
                ContextMenuItem::Action {
                    id: "context-menu-power-rename".to_owned(),
                    icon: Some(ContextMenuIcon::PowerRename),
                    label: "Power Rename…".to_owned(),
                    command: ContextMenuCommand::PowerRename,
                    enabled: true,
                },
                ContextMenuItem::Separator,
                ContextMenuItem::Action {
                    id: "context-menu-entry-properties".to_owned(),
                    icon: Some(ContextMenuIcon::Properties),
                    label: "Properties".to_owned(),
                    command: ContextMenuCommand::PropertiesSelected,
                    enabled: true,
                },
            ]
        );
    }

    #[test]
    fn entry_menu_for_any_selection_ends_with_properties() {
        let items = entry_context_menu_items(None, 2, 1, 1, false, false);

        assert!(matches!(
            items.last(),
            Some(ContextMenuItem::Action {
                id,
                icon: Some(ContextMenuIcon::Properties),
                label,
                command: ContextMenuCommand::PropertiesSelected,
                enabled: true,
            }) if id == "context-menu-entry-properties" && label == "Properties"
        ));
    }

    #[test]
    fn entry_menu_for_mixed_multi_selection_keeps_file_and_folder_open_actions() {
        let items = entry_context_menu_items(None, 3, 1, 2, false, false);

        assert!(matches!(
            items.first(),
            Some(ContextMenuItem::Action {
                label,
                icon: Some(ContextMenuIcon::File),
                command: ContextMenuCommand::OpenSelectedFiles,
                ..
            }) if label == "Open files (1)"
        ));
        assert!(matches!(
            items.get(1),
            Some(ContextMenuItem::Action {
                label,
                command: ContextMenuCommand::OpenSelectedDirectoriesInNewTabs,
                ..
            }) if label == "Open new tabs (2)"
        ));
        assert!(matches!(items.get(2), Some(ContextMenuItem::Separator)));
        assert!(!items.iter().any(|item| matches!(
            item,
            ContextMenuItem::Action {
                command: ContextMenuCommand::RenameSelected,
                ..
            }
        )));
        assert!(!items.iter().any(|item| matches!(
            item,
            ContextMenuItem::Action {
                command: ContextMenuCommand::CopyPath { .. },
                ..
            }
        )));
    }

    #[test]
    fn entry_menu_for_mixed_selection_uses_singular_new_tab_label() {
        let items = entry_context_menu_items(None, 3, 2, 1, false, false);

        assert!(matches!(
            items.get(1),
            Some(ContextMenuItem::Action {
                label,
                command: ContextMenuCommand::OpenSelectedDirectoriesInNewTabs,
                ..
            }) if label == "Open in new tab"
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn single_app_bundle_uses_native_file_icon_context() {
        let entry = FileEntry::test("Preview.app", true, None, None);
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![entry.clone()];
        view.select_single_index(0);

        let context = view.selected_entry_context();

        assert_eq!(context.file_open_count, 1);
        assert_eq!(context.native_icon_entry, Some(entry));
        assert_eq!(context.single_directory_open_target, None);
    }

    #[test]
    fn opening_selected_files_attempts_files_in_selection_order_and_ignores_folders() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![
            FileEntry::test("folder", true, None, None),
            FileEntry::test("a.txt", false, Some(1), None),
            FileEntry::test("b.txt", false, Some(1), None),
        ];
        view.select_all_entries();

        let mut opened = Vec::new();
        view.open_selected_files_with(|path| {
            opened.push(path.to_path_buf());
            Ok(())
        });

        assert_eq!(opened, vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]);
    }

    #[test]
    fn run_elevated_paths_stop_after_cancel_or_error() {
        let cancelled = run_elevated_paths_until_not_launched(
            vec![PathBuf::from("a.exe"), PathBuf::from("b.bat")],
            |_| Ok(false),
        );
        assert_eq!(attempted_run_elevated_paths(&cancelled), vec!["a.exe"]);

        let mut calls = 0;
        let errored = run_elevated_paths_until_not_launched(
            vec![
                PathBuf::from("a.exe"),
                PathBuf::from("b.bat"),
                PathBuf::from("c.exe"),
            ],
            |_| {
                calls += 1;
                if calls == 2 {
                    Err(io::Error::other("denied"))
                } else {
                    Ok(true)
                }
            },
        );
        assert_eq!(
            attempted_run_elevated_paths(&errored),
            vec!["a.exe", "b.bat"]
        );
    }

    #[test]
    fn configured_entry_items_include_selected_targets_and_invoked_item_working_directory() {
        let executable = configured_executable_path();
        let targets = vec![
            PathBuf::from("first/a.txt"),
            PathBuf::from("invoked/folder"),
        ];
        let working_directory = PathBuf::from("invoked/folder");
        let configured = vec![
            CustomContextMenuItem::Item {
                hide_console: true,
                in_paths: Vec::new(),
                label: "Inspect".to_owned(),
                exe: executable.clone(),
                icon: None,
                args: Some(vec!["--inspect".to_owned()]),
                only: Vec::new(),
            },
            CustomContextMenuItem::Submenu {
                in_paths: Vec::new(),
                label: "Tools".to_owned(),
                icon: None,
                items: vec![CustomContextMenuItem::Item {
                    hide_console: false,
                    in_paths: Vec::new(),
                    label: "Deep inspect".to_owned(),
                    exe: executable.clone(),
                    icon: None,
                    args: None,
                    only: Vec::new(),
                }],
            },
        ];

        let items = entry_context_menu_items_with_custom_in_directory(
            None,
            2,
            1,
            1,
            false,
            false,
            false,
            &configured,
            &targets,
            &[
                FileEntry::test("first/a.txt", false, None, None),
                FileEntry::test("invoked/folder", true, None, None),
            ],
            &working_directory,
        );

        assert!(matches!(items[2], ContextMenuItem::Separator));
        assert!(matches!(
            &items[3],
            ContextMenuItem::Action {
                label,
                icon: Some(ContextMenuIcon::NativePath(path)),
                command: ContextMenuCommand::RunCustom {
                    executable: command,
                    args,
                    hide_console: true,
                    targets: command_targets,
                    working_directory: command_working_directory,
                },
                ..
            } if label == "Inspect"
                && path == &executable
                && command == &executable
                && args == &vec!["--inspect".to_owned()]
                && command_targets == &targets
                && command_working_directory == &working_directory
        ));
        assert!(matches!(
            &items[4],
            ContextMenuItem::Submenu { label, children, .. }
                if label == "Tools" && matches!(
                    children.first(),
                    Some(ContextMenuItem::Action {
                        command: ContextMenuCommand::RunCustom {
                            targets: child_targets,
                            working_directory: child_working_directory,
                            ..
                        },
                        ..
                    }) if child_targets == &targets[..1]
                        && child_working_directory == &working_directory
                )
        ));
        assert!(matches!(items[5], ContextMenuItem::Separator));
        assert!(matches!(
            items[6],
            ContextMenuItem::Action {
                command: ContextMenuCommand::CutSelected,
                ..
            }
        ));
    }

    #[test]
    fn configured_entry_items_use_explicit_icons_before_executable_icons() {
        let command = configured_executable_path();
        let icon_executable = configured_executable_path();
        let image_icon = unique_temp_dir("custom-image-icon").join("tool.svg");
        let targets = vec![PathBuf::from("a.txt")];
        let configured = vec![
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Image icon".to_owned(),
                exe: command.clone(),
                icon: Some(image_icon.clone()),
                args: None,
                only: Vec::new(),
            },
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Executable icon".to_owned(),
                exe: command.clone(),
                icon: Some(icon_executable.clone()),
                args: None,
                only: Vec::new(),
            },
        ];

        let items = entry_context_menu_items_with_custom(
            None,
            1,
            1,
            0,
            false,
            false,
            false,
            &configured,
            &targets,
            &[],
        );

        assert!(matches!(
            &items[2],
            ContextMenuItem::Action {
                icon: Some(ContextMenuIcon::ImagePathWithExecutableFallback(path)),
                command: ContextMenuCommand::RunCustom { executable, .. },
                ..
            } if path == &image_icon && executable == &command
        ));
        assert!(matches!(
            &items[3],
            ContextMenuItem::Action {
                icon: Some(ContextMenuIcon::NativePath(path)),
                command: ContextMenuCommand::RunCustom { executable, .. },
                ..
            } if path == &icon_executable && executable == &command
        ));
    }

    #[test]
    fn configured_submenus_include_explicit_image_and_executable_icons() {
        let executable = configured_executable_path();
        let icon_executable = configured_executable_path();
        let image_icon = unique_temp_dir("custom-submenu-image-icon").join("tools.ico");
        let targets = vec![PathBuf::from("a.txt")];
        let child = CustomContextMenuItem::Item {
            hide_console: false,
            in_paths: Vec::new(),
            label: "Inspect".to_owned(),
            exe: executable,
            icon: None,
            args: None,
            only: Vec::new(),
        };
        let configured = vec![
            CustomContextMenuItem::Submenu {
                in_paths: Vec::new(),
                label: "Image tools".to_owned(),
                icon: Some(image_icon.clone()),
                items: vec![child.clone()],
            },
            CustomContextMenuItem::Submenu {
                in_paths: Vec::new(),
                label: "Executable tools".to_owned(),
                icon: Some(icon_executable.clone()),
                items: vec![child],
            },
        ];

        let items = entry_context_menu_items_with_custom(
            None,
            1,
            1,
            0,
            false,
            false,
            false,
            &configured,
            &targets,
            &[],
        );

        assert!(matches!(
            &items[2],
            ContextMenuItem::Submenu {
                icon: Some(ContextMenuIcon::ImagePath(path)),
                ..
            } if path == &image_icon
        ));
        assert!(matches!(
            &items[3],
            ContextMenuItem::Submenu {
                icon: Some(ContextMenuIcon::NativePathOptional(path)),
                ..
            } if path == &icon_executable
        ));
    }

    #[test]
    fn configured_items_and_submenus_include_explicit_url_icons() {
        let executable = configured_executable_path();
        let action_url = "https://example.com/action.svg";
        let submenu_url = "https://example.com/submenu.ico";
        let child = CustomContextMenuItem::Item {
            hide_console: false,
            in_paths: Vec::new(),
            label: "Inspect".to_owned(),
            exe: executable.clone(),
            icon: None,
            args: None,
            only: Vec::new(),
        };
        let configured = vec![
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "URL action".to_owned(),
                exe: executable,
                icon: Some(PathBuf::from(action_url)),
                args: None,
                only: Vec::new(),
            },
            CustomContextMenuItem::Submenu {
                in_paths: Vec::new(),
                label: "URL submenu".to_owned(),
                icon: Some(PathBuf::from(submenu_url)),
                items: vec![child],
            },
        ];

        let items = entry_context_menu_items_with_custom(
            None,
            1,
            1,
            0,
            false,
            false,
            false,
            &configured,
            &[PathBuf::from("a.txt")],
            &[],
        );

        assert!(matches!(
            &items[2],
            ContextMenuItem::Action {
                icon: Some(ContextMenuIcon::ImageUrlWithExecutableFallback(url)),
                ..
            } if url == action_url
        ));
        assert!(matches!(
            &items[3],
            ContextMenuItem::Submenu {
                icon: Some(ContextMenuIcon::ImageUrl(url)),
                ..
            } if url == submenu_url
        ));
    }

    #[test]
    fn configured_entry_items_skip_only_missing_executables() {
        let executable = configured_executable_path();
        let missing = executable.with_file_name("missing-inspect");
        let targets = vec![PathBuf::from("a.txt")];
        let configured = vec![
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Missing".to_owned(),
                exe: missing.clone(),
                icon: None,
                args: None,
                only: Vec::new(),
            },
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Inspect".to_owned(),
                exe: executable.clone(),
                icon: None,
                args: None,
                only: Vec::new(),
            },
            CustomContextMenuItem::Submenu {
                in_paths: Vec::new(),
                label: "Tools".to_owned(),
                icon: None,
                items: vec![
                    CustomContextMenuItem::Item {
                        hide_console: false,
                        in_paths: Vec::new(),
                        label: "Missing child".to_owned(),
                        exe: missing.clone(),
                        icon: None,
                        args: None,
                        only: Vec::new(),
                    },
                    CustomContextMenuItem::Item {
                        hide_console: false,
                        in_paths: Vec::new(),
                        label: "Deep inspect".to_owned(),
                        exe: executable.clone(),
                        icon: None,
                        args: None,
                        only: Vec::new(),
                    },
                ],
            },
            CustomContextMenuItem::Submenu {
                in_paths: Vec::new(),
                label: "Empty".to_owned(),
                icon: None,
                items: vec![CustomContextMenuItem::Item {
                    hide_console: false,
                    in_paths: Vec::new(),
                    label: "Only missing".to_owned(),
                    exe: missing,
                    icon: None,
                    args: None,
                    only: Vec::new(),
                }],
            },
        ];

        let items = entry_context_menu_items_with_custom(
            None,
            1,
            1,
            0,
            false,
            false,
            false,
            &configured,
            &targets,
            &[],
        );

        assert!(matches!(
            &items[2],
            ContextMenuItem::Action { label, .. } if label == "Inspect"
        ));
        assert!(matches!(
            &items[3],
            ContextMenuItem::Submenu { label, children, .. }
                if label == "Tools"
                    && children.len() == 1
                    && matches!(
                        &children[0],
                        ContextMenuItem::Action { label, .. } if label == "Deep inspect"
                    )
        ));
        assert!(matches!(items[4], ContextMenuItem::Separator));
        assert!(!items.iter().any(|item| matches!(
            item,
            ContextMenuItem::Action { label, .. }
            | ContextMenuItem::Submenu { label, .. }
                if label == "Missing" || label == "Empty"
        )));
    }

    #[test]
    fn contextmenu_in_matches_roots_and_whole_directory_sequences_case_sensitively() {
        for (filter, directory, expected) in [
            (
                "C:/Users/hrmer/Documents/my",
                "C:/Users/hrmer/Documents/my",
                true,
            ),
            (
                "C:/Users/hrmer/Documents/my",
                "C:/Users/hrmer/Documents/my/personal/personal-timeline",
                true,
            ),
            (
                "C:/Users/hrmer/Documents/my",
                "C:/Users/hrmer/Documents/my-other",
                false,
            ),
            ("C:/Users/hrmer/Documents/my", "D:/media", false),
            (
                "C:/Users/hrmer/Documents/my",
                "C:/Users/hrmer/Documents/My",
                false,
            ),
            ("C:/media", "c:/media", false),
            ("C:/media", "D:/media/C:/media", false),
            ("C:/", "C:/media", true),
            ("C:", "D:/C:", false),
            ("/media", "/media", true),
            ("/media", "/media/films/trailers", true),
            ("/media", "/sandbox/media", false),
            ("/media", "/media-other", false),
            ("/", "/media", true),
            ("media/films", "E:/my/media/films/trailers", true),
            ("media/films", "C:/Sandbox/media/films", true),
            ("media/films", "C:/Sandbox/multimedia/films", false),
            ("media/films", "/media/filmstrip", false),
            ("media/films", "/media/extra/films", false),
            ("media/films", "/Media/films", false),
            ("media/films", "/media/films/media/films", true),
            ("media/films/", "/media//films/./trailers/../", true),
            ("/media/films/../music", "/media/music/live", true),
            ("/media/films", "/media/films/../music", false),
            ("/../media", "/media", true),
            (r"C:\media\films\", "C:/media/films/trailers", true),
            ("C:/media/films", r"C:\media\films\trailers", true),
            (r"media\films", "C:/media/films", true),
            (r"\media", r"\media\films", true),
            (r"\\server\share\media", r"\\server\share\media\films", true),
            ("//server/share/media", r"\\server\share\media\films", true),
            (r"\\server\share\media", r"\\server\other\media", false),
            (r"\\server\share", r"\\server-other\share", false),
            (r"\\server\share\media", r"\\server\share\..\media", true),
        ] {
            assert_eq!(
                context_menu_item_matches_in(
                    &[filter.to_owned()],
                    &[PathBuf::from(directory)],
                    CustomContextMenuTarget::Directory,
                ),
                expected,
                "filter {filter:?}, directory {directory:?}",
            );
        }
    }

    #[test]
    fn contextmenu_in_preserves_posix_backslashes_and_non_unicode_components() {
        // Exercise POSIX parsing explicitly, even when this test runs on Windows.
        let path = ContextMenuFilterPath::new(b"/media/films\\trailers/\xff", false);
        assert!(path.matches(&ContextMenuFilterPath::new(b"/media", false)));
        assert!(path.matches(&ContextMenuFilterPath::new(b"media/films\\trailers", false)));
        assert!(!path.matches(&ContextMenuFilterPath::new(b"media/films", false)));
        assert!(!path.matches(&ContextMenuFilterPath::new(b"media/films/trailers", false)));
        let path = ContextMenuFilterPath::new(b"//media///films/", false);
        assert!(path.matches(&ContextMenuFilterPath::new(b"/media/films", false)));
    }

    #[test]
    fn contextmenu_in_uses_file_parents_and_folder_paths_for_every_selected_target() {
        let in_paths = vec!["media/films".to_owned(), "media/music".to_owned()];
        let file = FileEntry::test("C:/media/films/script.ps1", false, Some(1), None);
        let folder = FileEntry::test("E:/media/music", true, None, None);
        let matches = |entries: &[FileEntry]| {
            context_menu_item_matches_in(&in_paths, &[], CustomContextMenuTarget::Entries(entries))
        };
        assert!(matches(&[file.clone(), folder.clone()]));
        assert!(!matches(&[
            file.clone(),
            FileEntry::test("D:/other/script.ps1", false, Some(1), None)
        ]));
        assert!(!matches(&[FileEntry::test(
            "C:/media/films",
            false,
            Some(1),
            None
        )]));
        assert!(matches(&[FileEntry::test(
            "C:/media/films",
            true,
            None,
            None
        )]));
        assert!(!matches(&[]));
        assert!(!context_menu_item_matches_in(
            &in_paths,
            &[],
            CustomContextMenuTarget::Directory
        ));
        assert!(context_menu_item_matches_in(
            &[],
            &[],
            CustomContextMenuTarget::Entries(&[])
        ));

        let link = FileEntry::test_directory_link(
            "C:/media/films/link",
            crate::explorer::entry::DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("D:/other"),
                target_kind: crate::explorer::entry::ShellShortcutTargetKind::Directory,
            },
        );
        assert!(matches(&[link]));
    }

    #[test]
    fn configured_in_combines_with_only_and_handles_search_selections() {
        let item: CustomContextMenuItem = serde_json::from_value(serde_json::json!({
            "label": "Run script", "exe": configured_executable_path(),
            "only": [".ps1"], "in": ["media/films", "media/music"]
        }))
        .unwrap();
        for (paths, expected) in [
            (vec!["C:/media/films/a.ps1"], true),
            (vec!["C:/media/films/a.ps1", "E:/media/music/b.ps1"], true),
            (vec!["C:/media/films/a.ps1", "E:/other/b.ps1"], false),
            (vec!["C:/media/films/a.ps1", "E:/media/music/b.txt"], false),
        ] {
            let entries = paths
                .iter()
                .map(|path| FileEntry::test(path, false, Some(1), None))
                .collect::<Vec<_>>();
            for recursive in [false, true] {
                let menu = custom_menu_for_configured_entries(
                    std::slice::from_ref(&item),
                    &entries,
                    recursive,
                );
                assert_eq!(
                    menu_has_label(&menu, "Run script"),
                    expected,
                    "{paths:?}, recursive={recursive}"
                );
            }
        }
    }

    #[test]
    fn configured_in_intersects_nested_groups_and_omits_empty_groups() {
        let item: CustomContextMenuItem = serde_json::from_value(serde_json::json!({
            "label": "Media", "in": "C:/media",
            "items": [{
                "label": "Tools", "in": ["media/films", "media/music"],
                "items": [
                    {"label": "Film tool", "exe": configured_executable_path(), "in": "media/films"},
                    {"label": "Music tool", "exe": configured_executable_path(), "in": "media/music"}
                ]
            }]
        })).unwrap();
        for (path, expected_child) in [
            ("C:/media/films/a.ps1", Some("Film tool")),
            ("C:/media/music/a.ps1", Some("Music tool")),
            ("D:/media/films/a.ps1", None),
            ("C:/media/pictures/a.ps1", None),
        ] {
            let entries = [FileEntry::test(path, false, Some(1), None)];
            let menu =
                custom_menu_for_configured_entries(std::slice::from_ref(&item), &entries, false);
            assert_eq!(
                menu_tree_has_label(&menu, "Media"),
                expected_child.is_some()
            );
            assert_eq!(
                menu_tree_has_label(&menu, "Tools"),
                expected_child.is_some()
            );
            assert_eq!(
                menu_tree_has_label(&menu, "Film tool"),
                expected_child == Some("Film tool")
            );
            assert_eq!(
                menu_tree_has_label(&menu, "Music tool"),
                expected_child == Some("Music tool")
            );
        }
        let group: CustomContextMenuItem = serde_json::from_value(serde_json::json!({
            "label": "Empty after filtering", "items": [{
                "label": "Film tool", "exe": configured_executable_path(), "in": "media/films"
            }]
        }))
        .unwrap();
        let entries = [FileEntry::test("C:/other/a.ps1", false, Some(1), None)];
        let menu = custom_menu_for_configured_entries(&[group], &entries, false);
        assert!(!menu_tree_has_label(&menu, "Empty after filtering"));
        assert_eq!(
            menu.len(),
            custom_menu_for_configured_entries(&[], &entries, false).len()
        );
    }

    #[test]
    fn configured_in_filters_builtin_actions_and_background_menus() {
        let configured: Vec<CustomContextMenuItem> = serde_json::from_value(serde_json::json!([
            {"label": "Media ZIP", "action": "compress", "only": ["*file", "*folder"], "in": "media/films"},
            {"label": "Film tools", "in": "media/films", "items": [
                {"label": "Directory tool", "exe": configured_executable_path(), "only": ["*directory"]},
                {"label": "Entry tool", "exe": configured_executable_path()}
            ]}
        ])).unwrap();
        for (path, expected) in [("C:/media/films/a.ps1", true), ("C:/other/a.ps1", false)] {
            let entries = [FileEntry::test(path, false, Some(1), None)];
            let menu = custom_menu_for_configured_entries(&configured, &entries, false);
            assert_eq!(menu_tree_has_label(&menu, "Media ZIP"), expected);
        }
        for (path, expected) in [("C:/media/films", true), ("C:/other", false)] {
            let menu =
                folder_context_menu_items_with_custom(Path::new(path), false, "%Y", &configured);
            assert_eq!(menu_tree_has_label(&menu, "Film tools"), expected);
            assert_eq!(menu_tree_has_label(&menu, "Directory tool"), expected);
            assert!(!menu_tree_has_label(&menu, "Entry tool"));
            assert!(!menu_tree_has_label(&menu, "Media ZIP"));
        }
    }

    #[test]
    fn configured_entry_items_filter_by_only_extensions() {
        let executable = configured_executable_path();
        let targets = vec![PathBuf::from("README.TXT")];
        let selected_entries = vec![FileEntry::test("README.TXT", false, Some(1), None)];
        let configured = vec![
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Text tool".to_owned(),
                exe: executable.clone(),
                icon: None,
                args: None,
                only: vec!["txt".to_owned(), ".MD".to_owned()],
            },
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Image tool".to_owned(),
                exe: executable.clone(),
                icon: None,
                args: None,
                only: vec!["png".to_owned()],
            },
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Any tool".to_owned(),
                exe: executable,
                icon: None,
                args: None,
                only: Vec::new(),
            },
        ];

        let items = entry_context_menu_items_with_custom(
            None,
            1,
            1,
            0,
            false,
            false,
            false,
            &configured,
            &targets,
            &selected_entries,
        );

        assert!(menu_has_label(&items, "Text tool"));
        assert!(menu_has_label(&items, "Any tool"));
        assert!(!menu_has_label(&items, "Image tool"));
    }

    #[test]
    fn configured_entry_items_ignore_directory_only_filter_and_match_additive_extensions() {
        let directory_only = custom_menu_for_entries(
            "Directory only",
            &["*directory"],
            vec![FileEntry::test("photo.png", false, Some(1), None)],
        );
        assert!(!menu_has_label(&directory_only, "Directory only"));

        let png_or_directory = custom_menu_for_entries(
            "Png or directory",
            &[".png", "*directory"],
            vec![FileEntry::test("photo.PNG", false, Some(1), None)],
        );
        assert!(menu_has_label(&png_or_directory, "Png or directory"));

        let non_png = custom_menu_for_entries(
            "Png or directory",
            &[".png", "*directory"],
            vec![FileEntry::test("report.txt", false, Some(1), None)],
        );
        assert!(!menu_has_label(&non_png, "Png or directory"));
    }

    #[test]
    fn configured_entry_items_filter_by_only_media_aliases() {
        let image_items = custom_menu_for_entries(
            "Image tool",
            &["*image"],
            vec![
                FileEntry::test("photo.JPG", false, Some(1), None),
                FileEntry::test("design.svg", false, Some(1), None),
            ],
        );
        assert!(menu_has_label(&image_items, "Image tool"));

        let photo_items = custom_menu_for_entries(
            "Photo tool",
            &["*photo"],
            vec![
                FileEntry::test("photo.JPG", false, Some(1), None),
                FileEntry::test("design.svg", false, Some(1), None),
            ],
        );
        assert!(menu_has_label(&photo_items, "Photo tool"));

        let audio_items = custom_menu_for_entries(
            "Audio tool",
            &["*audio"],
            vec![
                FileEntry::test("song.M4A", false, Some(1), None),
                FileEntry::test("mix.OPUS", false, Some(1), None),
            ],
        );
        assert!(menu_has_label(&audio_items, "Audio tool"));

        let video_items = custom_menu_for_entries(
            "Video tool",
            &["*video"],
            vec![
                FileEntry::test("clip.MP4", false, Some(1), None),
                FileEntry::test("movie.mkv", false, Some(1), None),
            ],
        );
        assert!(menu_has_label(&video_items, "Video tool"));

        let mixed_items = custom_menu_for_entries(
            "Image tool",
            &["*image"],
            vec![
                FileEntry::test("photo.JPG", false, Some(1), None),
                FileEntry::test("song.mp3", false, Some(1), None),
            ],
        );
        assert!(!menu_has_label(&mixed_items, "Image tool"));

        let combined_items = custom_menu_for_entries(
            "Image or PDF tool",
            &["*image", "pdf"],
            vec![
                FileEntry::test("photo.JPG", false, Some(1), None),
                FileEntry::test("report.PDF", false, Some(1), None),
            ],
        );
        assert!(menu_has_label(&combined_items, "Image or PDF tool"));
    }

    #[test]
    fn configured_entry_items_filter_by_only_file_and_folder_aliases_additively() {
        let file_items = custom_menu_for_entries(
            "Files tool",
            &["*file"],
            vec![
                FileEntry::test("readme.txt", false, Some(1), None),
                FileEntry::test("archive", false, Some(1), None),
            ],
        );
        assert!(menu_has_label(&file_items, "Files tool"));

        let files_with_extension_override = custom_menu_for_entries(
            "Files override",
            &["*files", "png"],
            vec![FileEntry::test("readme.txt", false, Some(1), None)],
        );
        assert!(menu_has_label(
            &files_with_extension_override,
            "Files override"
        ));

        let folder_items = custom_menu_for_entries(
            "Folders tool",
            &["*folder"],
            vec![
                FileEntry::test("src", true, None, None),
                FileEntry::test("target", true, None, None),
            ],
        );
        assert!(menu_has_label(&folder_items, "Folders tool"));

        let folders_with_extension_override = custom_menu_for_entries(
            "Folders override",
            &["*folders", "txt"],
            vec![FileEntry::test("src", true, None, None)],
        );
        assert!(menu_has_label(
            &folders_with_extension_override,
            "Folders override"
        ));

        let file_for_folders = custom_menu_for_entries(
            "Folders tool",
            &["*folder"],
            vec![FileEntry::test("readme.txt", false, Some(1), None)],
        );
        assert!(!menu_has_label(&file_for_folders, "Folders tool"));

        let folder_for_files = custom_menu_for_entries(
            "Files tool",
            &["*file"],
            vec![FileEntry::test("src", true, None, None)],
        );
        assert!(!menu_has_label(&folder_for_files, "Files tool"));

        let mixed_for_files = custom_menu_for_entries(
            "Files tool",
            &["*file"],
            vec![
                FileEntry::test("readme.txt", false, Some(1), None),
                FileEntry::test("src", true, None, None),
            ],
        );
        assert!(!menu_has_label(&mixed_for_files, "Files tool"));

        let mixed_for_folders = custom_menu_for_entries(
            "Folders tool",
            &["*folder"],
            vec![
                FileEntry::test("readme.txt", false, Some(1), None),
                FileEntry::test("src", true, None, None),
            ],
        );
        assert!(!menu_has_label(&mixed_for_folders, "Folders tool"));

        let both_for_files = custom_menu_for_entries(
            "Any item kind",
            &["*file", "*folder"],
            vec![FileEntry::test("readme.txt", false, Some(1), None)],
        );
        assert!(menu_has_label(&both_for_files, "Any item kind"));

        let both_for_folders = custom_menu_for_entries(
            "Any item kind",
            &["*file", "*folder"],
            vec![FileEntry::test("src", true, None, None)],
        );
        assert!(menu_has_label(&both_for_folders, "Any item kind"));

        let both_for_mixed = custom_menu_for_entries(
            "Any item kind",
            &["*file", "*folder"],
            vec![
                FileEntry::test("readme.txt", false, Some(1), None),
                FileEntry::test("src", true, None, None),
            ],
        );
        assert!(menu_has_label(&both_for_mixed, "Any item kind"));
    }

    #[test]
    fn archive_default_filters_match_entry_files_and_folders_but_not_directory_backgrounds() {
        let only = vec!["*file".to_owned(), "*folder".to_owned()];
        let files = vec![FileEntry::test("readme.txt", false, Some(1), None)];
        let folders = vec![FileEntry::test("src", true, None, None)];
        let mixed = vec![
            FileEntry::test("readme.txt", false, Some(1), None),
            FileEntry::test("src", true, None, None),
        ];

        assert!(!context_menu_item_matches_only(
            &only,
            CustomContextMenuTarget::Directory
        ));
        assert!(context_menu_item_matches_only(
            &only,
            CustomContextMenuTarget::Entries(&files)
        ));
        assert!(context_menu_item_matches_only(
            &only,
            CustomContextMenuTarget::Entries(&folders)
        ));
        assert!(context_menu_item_matches_only(
            &only,
            CustomContextMenuTarget::Entries(&mixed)
        ));
    }

    #[test]
    fn compress_action_requires_same_parent_and_is_hidden_in_recursive_search() {
        let configured = vec![CustomContextMenuItem::Action {
            in_paths: Vec::new(),
            label: "Compress".to_owned(),
            action: ContextMenuAction::Compress,
            icon: None,
            only: vec!["*file".to_owned(), "*folder".to_owned()],
        }];
        let entries = vec![
            FileEntry::test("root/a.txt", false, Some(1), None),
            FileEntry::test("root/folder", true, None, None),
        ];
        let same_parent = vec![PathBuf::from("root/a.txt"), PathBuf::from("root/folder")];
        let items = entry_context_menu_items_with_custom(
            None,
            2,
            1,
            1,
            false,
            false,
            false,
            &configured,
            &same_parent,
            &entries,
        );
        assert!(items.iter().any(|item| matches!(
            item,
            ContextMenuItem::Action {
                icon: Some(ContextMenuIcon::Compress),
                command: ContextMenuCommand::Compress { paths },
                ..
            } if paths == &same_parent
        )));

        let different_parents = vec![PathBuf::from("one/a.txt"), PathBuf::from("two/folder")];
        let different_parent_items = entry_context_menu_items_with_custom(
            None,
            2,
            1,
            1,
            false,
            false,
            false,
            &configured,
            &different_parents,
            &entries,
        );
        assert!(!menu_has_label(&different_parent_items, "Compress"));

        let recursive_items = entry_context_menu_items_with_custom(
            None,
            2,
            1,
            1,
            false,
            false,
            true,
            &configured,
            &same_parent,
            &entries,
        );
        assert!(!menu_has_label(&recursive_items, "Compress"));
        assert!(
            configured_context_menu_item(
                &configured[0],
                &[PathBuf::from("root")],
                CustomContextMenuTarget::Directory,
                false,
                "0",
                Path::new("root"),
            )
            .is_none()
        );
    }

    #[test]
    fn configured_entry_only_filters_require_every_selected_file_to_match() {
        let executable = configured_executable_path();
        let configured = vec![CustomContextMenuItem::Item {
            hide_console: false,
            in_paths: Vec::new(),
            label: "Code tool".to_owned(),
            exe: executable,
            icon: None,
            args: None,
            only: vec!["rs".to_owned(), ".toml".to_owned()],
        }];
        let matching_targets = vec![PathBuf::from("main.rs"), PathBuf::from("Cargo.TOML")];
        let matching_entries = vec![
            FileEntry::test("main.rs", false, Some(1), None),
            FileEntry::test("Cargo.TOML", false, Some(1), None),
        ];
        let mixed_entries = vec![
            FileEntry::test("main.rs", false, Some(1), None),
            FileEntry::test("README.md", false, Some(1), None),
        ];
        let file_and_folder_entries = vec![
            FileEntry::test("main.rs", false, Some(1), None),
            FileEntry::test("src", true, None, None),
        ];

        let matching_items = entry_context_menu_items_with_custom(
            None,
            2,
            2,
            0,
            false,
            false,
            false,
            &configured,
            &matching_targets,
            &matching_entries,
        );
        assert!(menu_has_label(&matching_items, "Code tool"));

        let mixed_items = entry_context_menu_items_with_custom(
            None,
            2,
            2,
            0,
            false,
            false,
            false,
            &configured,
            &matching_targets,
            &mixed_entries,
        );
        assert!(!menu_has_label(&mixed_items, "Code tool"));

        let file_and_folder_items = entry_context_menu_items_with_custom(
            None,
            2,
            1,
            1,
            false,
            false,
            false,
            &configured,
            &matching_targets,
            &file_and_folder_entries,
        );
        assert!(!menu_has_label(&file_and_folder_items, "Code tool"));
    }

    #[test]
    fn configured_entry_only_filters_omit_empty_submenus() {
        let executable = configured_executable_path();
        let targets = vec![PathBuf::from("README.txt")];
        let selected_entries = vec![FileEntry::test("README.txt", false, Some(1), None)];
        let configured = vec![CustomContextMenuItem::Submenu {
            in_paths: Vec::new(),
            label: "Tools".to_owned(),
            icon: None,
            items: vec![CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Image tool".to_owned(),
                exe: executable,
                icon: None,
                args: None,
                only: vec!["png".to_owned()],
            }],
        }];

        let items = entry_context_menu_items_with_custom(
            None,
            1,
            1,
            0,
            false,
            false,
            false,
            &configured,
            &targets,
            &selected_entries,
        );

        assert!(!menu_has_label(&items, "Tools"));
    }

    #[test]
    fn configured_directory_items_require_directory_only_filter_and_receive_current_directory() {
        let directory = PathBuf::from("current");
        let executable = configured_executable_path();
        let configured = vec![
            CustomContextMenuItem::Submenu {
                in_paths: Vec::new(),
                label: "Empty".to_owned(),
                icon: None,
                items: Vec::new(),
            },
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Implicit entry-only".to_owned(),
                exe: executable.clone(),
                icon: None,
                args: None,
                only: Vec::new(),
            },
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Inspect directory".to_owned(),
                exe: executable.clone(),
                icon: None,
                args: None,
                only: vec!["*directory".to_owned()],
            },
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Png or directory".to_owned(),
                exe: executable.clone(),
                icon: None,
                args: None,
                only: vec![".png".to_owned(), "*directory".to_owned()],
            },
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Text-only directory".to_owned(),
                exe: executable.clone(),
                icon: None,
                args: None,
                only: vec!["txt".to_owned()],
            },
            CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Folder-only directory".to_owned(),
                exe: executable,
                icon: None,
                args: None,
                only: vec!["*folder".to_owned()],
            },
        ];

        let items = folder_context_menu_items_with_custom(
            &directory,
            false,
            crate::settings::DEFAULT_DATE_FORMAT,
            &configured,
        );

        assert!(matches!(
            items[2],
            ContextMenuItem::Action {
                command: ContextMenuCommand::CopyPath { .. },
                ..
            }
        ));
        assert!(matches!(items[3], ContextMenuItem::Separator));
        assert!(matches!(
            &items[4],
            ContextMenuItem::Action {
                command: ContextMenuCommand::RunCustom {
                    targets,
                    working_directory,
                    ..
                },
                ..
            } if targets.is_empty()
                && working_directory == &directory
        ));
        assert!(menu_has_label(&items, "Png or directory"));
        assert!(matches!(items[6], ContextMenuItem::Separator));
        assert!(!menu_has_label(&items, "Implicit entry-only"));
        assert!(!menu_has_label(&items, "Text-only directory"));
        assert!(!menu_has_label(&items, "Folder-only directory"));
        assert!(!items.iter().any(
            |item| matches!(item, ContextMenuItem::Submenu { label, .. } if label == "Empty")
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn configured_item_can_use_scoop_shim_target_for_icon_only() {
        let dir = unique_temp_dir("scoop-shim-icon");
        let shim_dir = dir.join("shims");
        let app_dir = dir.join("apps").join("zed").join("current").join("bin");
        let executable = shim_dir.join("zed.exe");
        let icon_target = app_dir.join("zed.exe");
        fs::create_dir_all(&shim_dir).unwrap();
        fs::create_dir_all(&app_dir).unwrap();
        fs::write(&executable, "").unwrap();
        fs::write(&icon_target, "").unwrap();
        fs::write(
            shim_dir.join("zed.shim"),
            format!("path = \"{}\"\n", icon_target.display()),
        )
        .unwrap();
        let targets = vec![PathBuf::from("a.txt")];
        let configured = vec![CustomContextMenuItem::Item {
            hide_console: false,
            in_paths: Vec::new(),
            label: "Open in Zed".to_owned(),
            exe: executable.clone(),
            icon: None,
            args: None,
            only: Vec::new(),
        }];

        let items = entry_context_menu_items_with_custom(
            None,
            1,
            1,
            0,
            false,
            false,
            false,
            &configured,
            &targets,
            &[],
        );

        assert!(matches!(
            &items[2],
            ContextMenuItem::Action {
                icon: Some(ContextMenuIcon::NativePath(path)),
                command: ContextMenuCommand::RunCustom { executable: command, .. },
                ..
            } if path == &icon_target && command == &executable
        ));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn custom_command_result_reports_and_clears_spawn_errors() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        let executable = PathBuf::from("missing-tool");

        view.handle_custom_command_result(
            &executable,
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "missing")),
        );
        assert_eq!(
            view.operation_notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("Could not run missing-tool: missing")
        );

        view.handle_custom_command_result(&executable, Ok(()));
        assert_eq!(view.operation_notice, None);
    }

    #[test]
    fn mounted_volume_eject_commands_use_platform_tools() {
        let path = PathBuf::from("/Volumes/Backup Disk");

        assert_eq!(
            macos_mounted_volume_eject_command(&path),
            PlatformCommand {
                executable: OsString::from("/usr/sbin/diskutil"),
                args: vec![OsString::from("eject"), path.as_os_str().to_os_string()],
            }
        );
        assert_eq!(
            linux_mounted_volume_eject_command(&path),
            PlatformCommand {
                executable: OsString::from("gio"),
                args: vec![
                    OsString::from("mount"),
                    OsString::from("--eject"),
                    path.as_os_str().to_os_string(),
                ],
            }
        );

        let windows_path = PathBuf::from("E:\\");
        let windows_command = windows_mounted_volume_eject_command(&windows_path);
        assert_eq!(windows_command.executable, OsString::from("powershell.exe"));
        assert!(windows_command.args.iter().any(|arg| arg == "-NoProfile"));
        assert_eq!(windows_command.args.len(), 6);
        let script = windows_command.args.last().unwrap().to_string_lossy();
        assert!(script.contains("[System.IO.Path]::GetPathRoot('E:\\')"));
        assert!(script.contains("$item.InvokeVerb('Eject')"));
    }

    #[test]
    fn mount_image_commands_use_platform_tools() {
        let image = PathBuf::from("/images/Installer.iso");

        assert_eq!(
            macos_mount_image_command(&image),
            PlatformCommand {
                executable: OsString::from("/usr/bin/hdiutil"),
                args: vec![OsString::from("attach"), image.as_os_str().to_os_string()],
            }
        );
        assert_eq!(
            linux_loop_setup_command(&image),
            PlatformCommand {
                executable: OsString::from("udisksctl"),
                args: vec![
                    OsString::from("loop-setup"),
                    OsString::from("--read-only"),
                    OsString::from("--file"),
                    image.as_os_str().to_os_string(),
                ],
            }
        );

        let loop_device = PathBuf::from("/dev/loop7");
        assert_eq!(
            linux_mount_loop_device_command(&loop_device),
            PlatformCommand {
                executable: OsString::from("udisksctl"),
                args: vec![
                    OsString::from("mount"),
                    OsString::from("--block-device"),
                    loop_device.as_os_str().to_os_string(),
                ],
            }
        );
        assert_eq!(
            linux_loop_delete_command(&loop_device),
            PlatformCommand {
                executable: OsString::from("udisksctl"),
                args: vec![
                    OsString::from("loop-delete"),
                    OsString::from("--block-device"),
                    loop_device.as_os_str().to_os_string(),
                ],
            }
        );
        assert_eq!(
            linux_loop_device_from_loop_setup_stdout("Mapped file image.iso as /dev/loop7.\n"),
            Some(loop_device)
        );

        let windows_command = windows_mount_disk_image_command(&PathBuf::from("/images/Win's.iso"));
        assert_eq!(windows_command.executable, OsString::from("powershell.exe"));
        assert!(windows_command.args.iter().any(|arg| arg == "-NoProfile"));
        let script = windows_command.args.last().unwrap().to_string_lossy();
        assert!(script.contains(if cfg!(target_os = "windows") {
            r"Mount-DiskImage -ImagePath '\images\Win''s.iso'"
        } else {
            "Mount-DiskImage -ImagePath '/images/Win''s.iso'"
        }));

        let shell_image = PathBuf::from("/images/Disk.img");
        assert!(windows_mount_image_uses_shell(&shell_image));
        let shell_command = windows_shell_mount_image_command(&shell_image);
        let script = shell_command.args.last().unwrap().to_string_lossy();
        assert!(script.contains(if cfg!(target_os = "windows") {
            r"Namespace('\images')"
        } else {
            "Namespace('/images')"
        }));
        assert!(script.contains("ParseName('Disk.img')"));
        assert!(script.contains("$item.InvokeVerb('Mount')"));
    }

    #[test]
    fn powershell_single_quoted_literal_escapes_apostrophes() {
        assert_eq!(powershell_single_quoted_literal(r"E:\"), r"'E:\'");
        assert_eq!(
            powershell_single_quoted_literal(r"C:\Bob's Drive"),
            r"'C:\Bob''s Drive'"
        );
    }

    #[test]
    fn mounted_volume_error_name_prefers_last_path_component() {
        assert_eq!(
            mounted_volume_error_name(Path::new("/Volumes/Backup Disk")),
            "Backup Disk"
        );
        assert_eq!(mounted_volume_error_name(Path::new("/")), "/");
    }

    #[test]
    fn item_context_menu_working_directory_uses_item_parent_with_current_directory_fallback() {
        let current_directory = PathBuf::from("current");

        assert_eq!(
            item_context_menu_working_directory(
                Path::new("search/nested/result.txt"),
                false,
                &current_directory,
            ),
            PathBuf::from("search/nested")
        );
        assert_eq!(
            item_context_menu_working_directory(Path::new("result.txt"), false, &current_directory),
            current_directory
        );
    }

    #[test]
    fn custom_command_working_directory_uses_folder_itself_including_roots() {
        for path in ["search/nested/folder", "/", "folder"] {
            let path = Path::new(path);
            assert_eq!(
                item_context_menu_working_directory(path, true, Path::new("current")),
                path,
            );
        }
    }

    #[test]
    fn configured_commands_respect_argument_intent_and_entry_types() {
        let entries = vec![
            FileEntry::test("first/a.txt", false, None, None),
            FileEntry::test("second/folder with spaces", true, None, None),
            FileEntry::test("third/b.txt", false, None, None),
        ];
        for selected_entries in [&entries[..1], &entries[1..2], &entries[..]] {
            let targets = selected_entries
                .iter()
                .map(|entry| entry.path.clone())
                .collect::<Vec<_>>();
            let cwd = item_context_menu_working_directory(
                &selected_entries[0].path,
                selected_entries[0].is_directory_like(),
                Path::new("current"),
            );
            for args in [
                None,
                Some(vec![]),
                Some(vec!["--inspect".to_owned()]),
                Some(vec!["{path}".to_owned()]),
                Some(vec!["{paths}".to_owned()]),
            ] {
                let configured = CustomContextMenuItem::Item {
                    hide_console: false,
                    in_paths: Vec::new(),
                    label: "Inspect".to_owned(),
                    exe: configured_executable_path(),
                    icon: None,
                    args: args.clone(),
                    only: Vec::new(),
                };
                let item = configured_context_menu_item(
                    &configured,
                    &targets,
                    CustomContextMenuTarget::Entries(selected_entries),
                    false,
                    "test",
                    &cwd,
                )
                .unwrap();
                let ContextMenuItem::Action {
                    command:
                        ContextMenuCommand::RunCustom {
                            executable,
                            args: command_args,
                            targets: command_targets,
                            hide_console: false,
                            working_directory,
                        },
                    ..
                } = item
                else {
                    panic!("expected custom command")
                };
                let expected = match args.as_deref() {
                    None => selected_entries
                        .iter()
                        .filter(|entry| !entry.is_directory_like())
                        .map(|entry| crate::os_paths::native_path(&entry.path))
                        .collect(),
                    Some(args) => custom_command_arguments(args, &targets),
                };
                let mut launches = 0;
                run_custom_command_with(
                    &executable,
                    &command_args,
                    &command_targets,
                    &working_directory,
                    |_, actual, actual_cwd| {
                        launches += 1;
                        assert_eq!(actual, expected);
                        assert_eq!(actual_cwd.as_os_str(), crate::os_paths::native_path(&cwd));
                        Ok(())
                    },
                )
                .unwrap();
                assert_eq!(launches, 1);
            }
        }
    }

    #[test]
    fn background_commands_only_pass_explicit_directory_placeholders() {
        let directory = PathBuf::from("current folder");
        for (args, expected) in [
            (None, vec![]),
            (Some(vec![]), vec![]),
            (
                Some(vec!["--inspect".to_owned()]),
                vec![OsString::from("--inspect")],
            ),
            (
                Some(vec!["{path}".to_owned()]),
                vec![crate::os_paths::native_path(&directory)],
            ),
            (
                Some(vec!["{paths}".to_owned()]),
                vec![crate::os_paths::native_path(&directory)],
            ),
        ] {
            let configured = CustomContextMenuItem::Item {
                hide_console: false,
                in_paths: Vec::new(),
                label: "Inspect".to_owned(),
                exe: configured_executable_path(),
                icon: None,
                args,
                only: vec!["*directory".to_owned()],
            };
            let item = configured_context_menu_item(
                &configured,
                std::slice::from_ref(&directory),
                CustomContextMenuTarget::Directory,
                false,
                "test",
                &directory,
            )
            .unwrap();
            let ContextMenuItem::Action {
                command:
                    ContextMenuCommand::RunCustom {
                        args,
                        targets,
                        working_directory,
                        ..
                    },
                ..
            } = item
            else {
                panic!("expected custom command")
            };
            assert_eq!(working_directory, directory);
            assert_eq!(custom_command_arguments(&args, &targets), expected);
        }
    }

    #[test]
    fn explicit_arguments_never_append_targets() {
        let targets = vec![PathBuf::from("a.txt"), PathBuf::from("folder")];
        assert!(custom_command_arguments(&[], &targets).is_empty());
        assert_eq!(
            custom_command_arguments(&["--inspect".to_owned()], &targets),
            vec![OsString::from("--inspect")]
        );
    }

    #[test]
    fn custom_command_launches_once_with_all_targets_in_order() {
        let executable = configured_executable_path();
        let args = vec!["--inspect".to_owned(), "{paths}".to_owned()];
        let targets = vec![PathBuf::from("a.txt"), PathBuf::from("folder")];
        let working_directory = PathBuf::from("current");
        let mut calls = Vec::new();

        run_custom_command_with(
            &executable,
            &args,
            &targets,
            &working_directory,
            |actual_executable, actual_arguments, working_directory| {
                calls.push((
                    actual_executable.to_path_buf(),
                    actual_arguments.to_vec(),
                    working_directory.to_path_buf(),
                ));
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(
            calls,
            vec![(
                executable,
                vec![
                    OsString::from("--inspect"),
                    OsString::from("a.txt"),
                    OsString::from("folder")
                ],
                working_directory,
            )]
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_custom_command_normalizes_only_generated_paths() {
        let targets = vec![
            PathBuf::from(r"C:/first folder\file.txt"),
            PathBuf::from(r"//host/share/folder/"),
        ];
        for args in [vec![
            "https://example.com/a/b".to_owned(),
            "--literal=C:/keep/slashes".to_owned(),
            "{paths}".to_owned(),
        ]] {
            run_custom_command_with(
                Path::new(r"C:/tools\program.exe"),
                &args,
                &targets,
                Path::new(r"C:/working\folder/"),
                |executable, arguments, cwd| {
                    assert_eq!(executable.as_os_str(), r"C:\tools\program.exe");
                    assert_eq!(cwd.as_os_str(), r"C:\working\folder\");
                    assert_eq!(
                        arguments,
                        &[
                            OsString::from("https://example.com/a/b"),
                            OsString::from("--literal=C:/keep/slashes"),
                            OsString::from(r"C:\first folder\file.txt"),
                            OsString::from(r"\\host\share\folder\"),
                        ]
                    );
                    Ok(())
                },
            )
            .unwrap();
        }
        assert_eq!(
            custom_command_arguments(&["{path}".to_owned()], &targets),
            vec![OsString::from(r"C:\first folder\file.txt")]
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_copy_path_is_independent_of_address_display_slashes() {
        use crate::settings::AddressSlash;

        let path = Path::new(r"C:/folder\子 file.txt");
        let mut view = ExplorerView::new(PathBuf::from(r"C:\"));
        view.address_slash = AddressSlash::Forward;
        assert_eq!(view.address_text_for_path(path), "C:/folder/子 file.txt");
        assert_eq!(copy_path_text(&view, path), r"C:\folder\子 file.txt");
        for path in [
            super::super::remote_fs::virtual_root().join("site/folder"),
            PathBuf::from(r"\\explorer.archive\archives\archive/folder"),
            super::super::portable_devices::virtual_root().join("device/folder"),
            PathBuf::from(super::super::trash::ADDRESS),
        ] {
            assert_eq!(
                copy_path_text(&view, &path),
                view.address_text_for_path(&path)
            );
        }
    }

    #[test]
    fn custom_command_arguments_expand_exact_path_placeholder_to_first_target() {
        let args = vec![
            "--open".to_owned(),
            "{path}".to_owned(),
            "--literal={path}".to_owned(),
        ];
        let targets = vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")];

        assert_eq!(
            custom_command_arguments(&args, &targets),
            vec![
                OsString::from("--open"),
                OsString::from("a.txt"),
                OsString::from("--literal={path}")
            ]
        );
    }

    #[test]
    fn custom_command_arguments_expand_paths_placeholder_to_all_targets_without_append() {
        let args = vec!["--open".to_owned(), "{paths}".to_owned()];
        let targets = vec![PathBuf::from("a.txt"), PathBuf::from("folder")];

        assert_eq!(
            custom_command_arguments(&args, &targets),
            vec![
                OsString::from("--open"),
                OsString::from("a.txt"),
                OsString::from("folder")
            ]
        );
    }

    #[test]
    fn archive_default_arguments_preserve_path_then_paths_expansion() {
        let args = vec![
            "a".to_owned(),
            "-ad".to_owned(),
            "-saa".to_owned(),
            "{path}".to_owned(),
            "{paths}".to_owned(),
        ];
        let targets = vec![PathBuf::from("archive me.txt")];

        assert_eq!(
            custom_command_arguments(&args, &targets),
            vec![
                OsString::from("a"),
                OsString::from("-ad"),
                OsString::from("-saa"),
                OsString::from("archive me.txt"),
                OsString::from("archive me.txt"),
            ]
        );
    }

    #[test]
    fn custom_command_arguments_consume_exact_cwd_placeholder_and_preserve_embedded_text() {
        let args = vec!["{cwd}".to_owned(), "--literal={cwd}".to_owned()];
        let targets = vec![
            PathBuf::from("first folder"),
            PathBuf::from("second folder"),
        ];

        assert_eq!(
            custom_command_arguments(&args, &targets),
            vec![OsString::from("--literal={cwd}")]
        );
    }

    #[test]
    fn cwd_placeholder_does_not_override_contextual_working_directory() {
        let executable = PathBuf::from("ghostty");
        let args = vec!["{cwd}".to_owned()];
        let targets = vec![
            PathBuf::from("/home/user/First Project"),
            PathBuf::from("/home/user/Second Project"),
        ];
        let working_directory = PathBuf::from("/home/user/Search Results");
        let mut calls = Vec::new();

        run_custom_command_with(
            &executable,
            &args,
            &targets,
            &working_directory,
            |actual_executable, actual_arguments, working_directory| {
                calls.push((
                    actual_executable.to_path_buf(),
                    actual_arguments.to_vec(),
                    working_directory.to_path_buf(),
                ));
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(calls, vec![(executable, Vec::new(), working_directory,)]);
    }

    #[test]
    fn custom_command_cwd_placeholder_suppresses_targets_when_selection_is_empty() {
        assert_eq!(
            custom_command_arguments(&["{cwd}".to_owned()], &[]),
            Vec::<OsString>::new()
        );
    }

    #[test]
    fn detail_rows_have_no_icons_and_blank_unsupported_dates() {
        let items = folder_context_menu_items_from_times(true, None, None);

        assert_eq!(
            items[4],
            ContextMenuItem::Detail {
                label: "Created",
                value: String::new(),
                icon_slot: ContextMenuIconSlot::Collapse,
            }
        );
        assert_eq!(
            items[5],
            ContextMenuItem::Detail {
                label: "Modified",
                value: String::new(),
                icon_slot: ContextMenuIconSlot::Collapse,
            }
        );
    }

    #[test]
    fn detail_rows_format_supported_dates() {
        let created = Local.with_ymd_and_hms(2026, 6, 1, 9, 15, 0).unwrap();
        let modified = Local.with_ymd_and_hms(2026, 6, 2, 10, 30, 0).unwrap();
        let items =
            folder_context_menu_items_from_times(true, Some(created.into()), Some(modified.into()));

        assert_eq!(
            items[4],
            ContextMenuItem::Detail {
                label: "Created",
                value: "2026/06/01 09:15".to_owned(),
                icon_slot: ContextMenuIconSlot::Collapse,
            }
        );
        assert_eq!(
            items[5],
            ContextMenuItem::Detail {
                label: "Modified",
                value: "2026/06/02 10:30".to_owned(),
                icon_slot: ContextMenuIconSlot::Collapse,
            }
        );
    }

    #[test]
    fn detail_rows_use_configured_date_format() {
        let timestamp = Local.with_ymd_and_hms(2026, 2, 5, 9, 15, 0).unwrap();
        let items = folder_context_menu_items_from_times_with_format(
            Path::new("folder"),
            true,
            Some(timestamp.into()),
            Some(timestamp.into()),
            "%d %B %Y",
        );

        for item in &items[4..=5] {
            assert!(matches!(
                item,
                ContextMenuItem::Detail { value, .. } if value == "05 February 2026"
            ));
        }
    }
}
