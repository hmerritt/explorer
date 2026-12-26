mod actions;
mod address_bar;
mod app_icons;
mod archive_diagnostics;
mod archive_fs;
#[cfg(feature = "benchmarks")]
mod benchmark_ui;
mod breadcrumb;
mod cache_cleanup;
mod cache_directory;
mod clipboard;
mod codebase_summary;
mod columns;
pub(crate) mod constants;
mod context_menu;
mod dialog;
mod dialog_placement;
mod directory_kind;
mod download;
mod drag_drop;
mod entry;
mod epub_hover_preview;
mod explorer_fs;
mod file_commands;
#[cfg(target_os = "windows")]
pub(crate) mod file_locksmith;
mod filesystem;
mod folder_size;
mod folder_views;
mod formatting;
mod git_status;
mod icons;
mod image_memory;
mod image_preview;
mod image_resize;
mod image_thumbnails;
mod large_icons;
pub(crate) mod media;
mod mouse_selection;
mod navigation;
mod open_with;
mod pdf_hover_preview;
mod portable_devices;
mod power_rename;
mod properties;
mod recursive_search;
mod remote_dialog;
mod remote_directory_cache;
mod remote_download;
mod remote_fs;
mod remote_transfer;
mod remote_ui;
mod rename;
mod render;
mod resource_images;
mod resumable_copy;
mod scrollbar;
mod search;
mod search_index;
pub(crate) use search_index::initialize as initialize_search_index;
mod selection;
mod shortcut;
mod shortcut_dialog;
mod sidebar;
mod sidebar_group_view;
mod sidebar_tree;
mod size_scan;
mod sorting;
mod tabs;
#[cfg(test)]
mod test_support;
mod text_hover_preview;
pub(crate) mod text_input;
mod thumbnail_io;
mod tooltip;
mod transfers;
mod trash;
mod trash_ui;
mod url_shortcut;
mod video;
mod video_hover_preview;
mod video_thumbnails;
mod view;
mod watcher;
#[cfg(target_os = "windows")]
mod windows_shell;
mod ytdlp_sites;

pub(crate) const EXPLORER_LARGE_ICONS_KEY_CONTEXT: &str = "Explorer view = large_icons";
pub(crate) const EXPLORER_LARGE_ICONS_BINDING_CONTEXT: &str = "Explorer && view == large_icons";
pub(crate) const EXPLORER_PANE_BINDING_CONTEXT: &str = "(ExplorerTabs > Explorer) && !ExplorerRenameInput && !ExplorerAddressInput && !ExplorerSearchInput";
pub(crate) const EXPLORER_SPLIT_PANE_BINDING_CONTEXT: &str = "((ExplorerTabs && split == true) > Explorer) && !ExplorerRenameInput && !ExplorerAddressInput && !ExplorerSearchInput";

pub(crate) use actions::{
    ExtendLargeIconDown, ExtendLargeIconLeft, ExtendLargeIconRight, ExtendLargeIconUp,
    MoveLargeIconDown, MoveLargeIconLeft, MoveLargeIconRight, MoveLargeIconUp, RenameDown,
    RenameLineEnd, RenameLineHome, RenameSelectDown, RenameSelectLineEnd, RenameSelectLineHome,
    RenameSelectUp, RenameUp,
};

pub use actions::{
    AddressAcceptSuggestion, AddressBackspace, AddressBackspaceWord, AddressCancel, AddressCommit,
    AddressCopy, AddressCut, AddressDelete, AddressEdit, AddressEnd, AddressHome, AddressLeft,
    AddressPaste, AddressRight, AddressSelectAll, AddressSelectEnd, AddressSelectHome,
    AddressSelectLeft, AddressSelectRight, AddressSelectWordLeft, AddressSelectWordRight,
    AddressSuggestionDown, AddressSuggestionUp, AddressWordLeft, AddressWordRight, CancelDrag,
    CloseTab, CopySelected, CreateNewFolder, CutSelected, EnterSelected, EnterSelectedInNewTab,
    ExtendDown, ExtendEnd, ExtendHome, ExtendUp, FocusPaneDown, FocusPaneLeft, FocusPaneRight,
    FocusPaneUp, GoBack, GoForward, GoUp, MoveDown, MoveEnd, MoveHome, MovePaneDown, MovePaneLeft,
    MovePaneRight, MovePaneUp, MoveUp, NewTab, NewWindow, OpenProperties, OpenSelected,
    OpenSelectedInNewTab, OpenSettings, PasteClipboard, PermanentlyDeleteSelected,
    PropertiesOpenNext, PropertiesOpenPrevious, RecursiveSearchEdit, Refresh, RenameBackspace,
    RenameBackspaceWord, RenameCancel, RenameCommit, RenameCopy, RenameCut, RenameDelete,
    RenameEnd, RenameHome, RenameLeft, RenameNoop, RenamePaste, RenameRight, RenameSelectAll,
    RenameSelectEnd, RenameSelectHome, RenameSelectLeft, RenameSelectRight, RenameSelectWordLeft,
    RenameSelectWordRight, RenameSelected, RenameWordLeft, RenameWordRight, RestoreClosedTab,
    SearchBackspace, SearchBackspaceWord, SearchCancel, SearchCommit, SearchCopy, SearchCut,
    SearchDelete, SearchEdit, SearchEnd, SearchHome, SearchLeft, SearchPaste, SearchRight,
    SearchSelectAll, SearchSelectEnd, SearchSelectHome, SearchSelectLeft, SearchSelectRight,
    SearchSelectWordLeft, SearchSelectWordRight, SearchWordLeft, SearchWordRight, SelectAll,
    SelectNextTab, SelectPreviousTab, SelectTabByIndex, SplitPaneDown, SplitPaneLeft,
    SplitPaneRight, SplitPaneUp, TextInputRedo, TextInputUndo, ToggleDetailsPane, TrashSelected,
    UndoFileOperation,
};
pub(crate) use app_icons::initialize as initialize_native_icon_cache;
pub(crate) use cache_cleanup::initialize as initialize_cache_cleanup;
pub(crate) use cache_directory::initialize as initialize_cache_directory;
pub(crate) use clipboard::initialize_clipboard_summary;
pub use dialog::{DialogCancel, DialogConfirm, DialogFocusPrimary, DialogFocusSecondary};
pub(crate) use directory_kind::{DirectoryKind, resolve_directory_kind};
#[allow(unused_imports)]
pub use entry::FileEntry;
pub(crate) use filesystem::{
    default_start_path, drive_display_label, local_drive_roots, macos_applications_dir,
    macos_bin_dir, user_desktop_dir, user_documents_dir, user_downloads_dir, user_home_dir,
    user_music_dir, user_pictures_dir, user_videos_dir, wsl_drive_roots,
};
pub(crate) use folder_size::initialize as initialize_folder_size_cache;
pub(crate) use folder_views::{
    flush_on_quit as flush_folder_views, initialize as initialize_folder_views,
};
pub(crate) use formatting::format_size;
pub(crate) use image_memory::{clear_memory_caches, initialize_window_cleanup};
pub(crate) use image_preview::load_svg_rgba_from_tree;
pub(crate) use image_thumbnails::{
    initialize as initialize_image_thumbnail_cache, load_properties_thumbnail,
};
pub(crate) use properties::initialize_file_checksum_cache;
#[cfg(target_os = "linux")]
pub(crate) use properties::may_close_window;
pub(crate) use remote_transfer::edit::finish_on_quit as finish_remote_edits;
pub(crate) use scrollbar::{
    HorizontalScrollbarDrag, HorizontalScrollbarMetrics, ScrollbarArrow, ScrollbarDrag,
    ScrollbarMetrics, horizontal_scrollbar_arrow_button, scrollbar_arrow_button, scrollbar_corner,
};
pub(crate) use sorting::compare_file_names;
pub(crate) use tooltip::explorer_tooltip;
pub(crate) use transfers::wait_for_transfers_on_quit;
#[cfg(feature = "benchmarks")]
pub mod benchmark_support {
    pub(crate) use super::app_icons::native_icon_writes_pending;
    pub(crate) use super::benchmark_ui::*;
    #[cfg(target_os = "windows")]
    pub(crate) use super::download::WindowsJob;
    pub use super::filesystem::benchmark_support::{
        copy_paths, copy_with_cancel_after_progress, execute_prepared_archive_extraction,
        execute_prepared_copy, extract_archives, extract_archives_with_progress, list_archive,
        load_entries, plan_archives, prepare_archive_extraction, prepare_copy,
        set_copy_parallelism,
    };
    pub use super::folder_views::benchmark_support::FolderViewLookup;
    pub use super::image_preview::benchmark_support::*;
    pub use super::image_thumbnails::benchmark_support::*;
    pub use super::properties::benchmark_support::*;
    pub use super::recursive_search::benchmark_support::*;
    pub use super::resumable_copy::set_fresh_copy_tuning;
    pub use super::search_index::benchmark::IndexFixture;
    pub use super::video_hover_preview::benchmark_support::*;
    pub use super::video_thumbnails::benchmark_support::*;

    pub fn collect_inline_folder_size(path: &std::path::Path) -> u64 {
        let mut size = None;
        super::folder_size::calculate_folder_sizes(
            path.parent().expect("benchmark folder must have a parent"),
            vec![path.to_owned()],
            Default::default(),
            |result| {
                if result.path == path {
                    size = Some(result.size);
                }
            },
        )
        .expect("scan benchmark folder");
        size.expect("missing benchmark folder total")
    }

    pub fn set_archive_diagnostics(enabled: bool, verbose: bool) {
        crate::debug_options::set_archive_debug_for_benchmark(enabled, verbose);
    }

    pub fn set_copy_fast(enabled: bool) {
        crate::debug_options::set_copy_fast_for_benchmark(enabled);
    }
}
pub use tabs::ExplorerTabs;
pub(crate) use tabs::TabTransfer;
#[allow(unused_imports)]
pub use view::ExplorerView;
