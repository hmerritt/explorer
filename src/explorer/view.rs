use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, VecDeque},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

#[cfg(test)]
use super::filesystem::FileConflictBatch;
#[cfg(test)]
use std::cell::Cell;

use futures::FutureExt;
use gpui::{
    AnyWindowHandle, Context, EventEmitter, FocusHandle, Font, Pixels, Point, Size, Subscription,
    Task, UniformListScrollHandle, Window, point, px, size,
};

use crate::explorer::sidebar::{
    SidebarCatalog, SidebarDragIdentity, SidebarSections, sidebar_sections,
};
use crate::explorer::{
    address_bar::AddressBarState,
    clipboard::ClipboardDownload,
    codebase_summary::{
        CodebaseSummary, codebase_summary_for_repository, find_git_repository_root,
    },
    context_menu::ContextMenuState,
    download::{ActiveRemoteDownload, DownloadNoticeRow, YtDlpProcessControl},
    drag_drop::DropIndicator,
    entry::{FileEntry, ShellShortcutTargetKind, resolve_shell_shortcut_target_kind},
    explorer_fs::{ExplorerFs, ExplorerRefreshDriver},
    file_commands::FileOperationUndo,
    filesystem::{
        EntryVisibility, RemoteDeleteProgress, path_is_filesystem_root, path_is_remote_drive,
        path_is_wsl_unc_root,
    },
    folder_size::{FolderSizeCache, FolderSizeCalculation, calculate_folder_sizes},
    git_status::{
        GitEntryStatusSnapshot, GitRepositoryStatus, scan_git_entry_status,
        scan_git_repository_status,
    },
    image_thumbnails::ThumbnailSourcePolicy,
    large_icons::{LargeIconFilenameCache, LargeIconLayout, LargeIconLayoutCacheKey},
    mouse_selection::MouseSelectionDrag,
    remote_directory_cache::DirectoryLoadRequest,
    rename::{PendingClickRename, RenameState},
    scrollbar::{HorizontalScrollbarDrag, ScrollbarDrag},
    search::{SearchState, filtered_entries},
    selection::{SelectionModifiers, SelectionState},
    sidebar_group_view::{
        SidebarGroupViewState, query_drive_capacities, sidebar_group_entries, sidebar_group_items,
        sidebar_group_label,
    },
    sidebar_tree::SidebarTree,
    sorting::sort_entries,
    text_hover_preview::TextHoverPreviewSession,
    video_hover_preview::VideoHoverPreviewSession,
    watcher::DirectoryWatcher,
};
use crate::settings::{
    ExplorerSettings, FileColumnKind, FileColumnSettings, FileSortColumn, FileSortSettings,
    FileViewMode, SearchMode, SidebarGroupKind, SidebarSettings, SortDirection,
};

mod folder_preferences;

const FOLDER_SIZE_PROGRESS_INTERVAL: Duration = Duration::from_millis(50);
const GIT_ENTRY_STATUS_POLL_INTERVAL: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ViewModeSelection {
    Pending,
    Automatic,
    Manual,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum NavigationLocation {
    Directory(PathBuf),
    SidebarGroup(SidebarGroupKind),
    Trash,
}

impl From<PathBuf> for NavigationLocation {
    fn from(path: PathBuf) -> Self {
        Self::Directory(path)
    }
}

impl PartialEq<PathBuf> for NavigationLocation {
    fn eq(&self, other: &PathBuf) -> bool {
        matches!(self, Self::Directory(path) if path == other)
    }
}

pub struct ExplorerView {
    pub(super) path: PathBuf,
    pub(super) trash_view: Option<super::trash_ui::TrashViewState>,
    pub(super) trash_preferences: Option<super::trash_ui::TrashPreferences>,
    pub(super) trash_dialog_serial: u64,
    pub(super) pane_visible: bool,
    pub(super) pane_active: bool,
    pub(super) pane_input_blocked: bool,
    pub(super) entries: Vec<FileEntry>,
    // Weak references to this token identify pending icons in the current viewport.
    pub(super) icon_demand: std::rc::Rc<()>,
    // GPUI's replayable scene does not own the decoded images it references.
    pub(super) rendered_image_leases: RefCell<HashMap<gpui::ImageId, Arc<gpui::RenderImage>>>,
    pub(super) resource_image_leases: RefCell<HashMap<gpui::ImageId, Arc<gpui::RenderImage>>>,
    pub(super) all_entries: Arc<Vec<FileEntry>>,
    pub(super) directory_load_generation: u64,
    pub(super) directory_watch_generation: u64,
    pub(super) clipboard_target_revision: u64,
    pub(super) directory_load_task: Option<Task<()>>,
    pub(super) loading_path: Option<PathBuf>,
    pub(super) hide_live_entries_during_load: bool,
    pub(super) selection: SelectionState,
    pub(super) read_error: Option<String>,
    pub(super) operation_notice: Option<OperationNotice>,
    pub(super) download_notice_rows: Vec<DownloadNoticeRow>,
    pub(super) download_tasks: Vec<(u64, Task<()>)>,
    pub(super) ytdlp_process_controls: Vec<(u64, YtDlpProcessControl)>,
    pub(super) pending_remote_downloads: VecDeque<(ClipboardDownload, PathBuf)>,
    pub(super) active_remote_download: Option<ActiveRemoteDownload>,
    pub(super) remote_transfer_snapshots: Vec<super::remote_transfer::JobSnapshot>,
    pub(super) transfer_completion_cleanup_task: Option<Task<()>>,
    pub(super) remote_transfer_panel_collapsed: bool,
    pub(super) pending_transfer_reveal: Option<PendingTransferReveal>,
    pub(super) remote_credentials: HashMap<
        crate::explorer::remote_download::RemoteEndpointKey,
        crate::explorer::remote_download::RemoteCredentials,
    >,
    pub(super) next_download_id: u64,
    pub(super) download_batch_succeeded: usize,
    pub(super) download_batch_failed: usize,
    pub(super) download_batch_last_error: Option<String>,
    pub(super) download_batch_active: bool,
    pub(super) open_with_task: Option<Task<()>>,
    pub(super) archive_copy_task: Option<Task<()>>,
    pub(super) run_elevated_task: Option<Task<()>>,
    pub(super) volume_eject_task: Option<Task<()>>,
    pub(super) image_mount_task: Option<Task<()>>,
    #[cfg(target_os = "windows")]
    pub(super) network_connect_task: Option<Task<()>>,
    pub(super) back_stack: Vec<NavigationLocation>,
    pub(super) forward_stack: Vec<NavigationLocation>,
    pub(super) scroll_handle: UniformListScrollHandle,
    pub(super) large_icon_list_state: gpui::ListState,
    pub(super) large_icon_layout: Option<LargeIconLayout>,
    pub(super) large_icon_rename_tail: f32,
    pub(super) large_icon_layout_key: Option<LargeIconLayoutCacheKey>,
    pub(super) listing_task: Option<Task<()>>,
    pub(super) visible_entries_revision: u64,
    pub(super) large_icon_filename_cache: LargeIconFilenameCache,
    #[cfg(test)]
    pub(super) large_icon_row_render_count: usize,
    pub(super) pending_delete_reveal: RefCell<Option<PathBuf>>,
    delete_selection_load_generation: Option<u64>,
    pub(super) focus_handle: Option<FocusHandle>,
    pub(super) scrollbar_hovered: bool,
    pub(super) scrollbar_drag: Option<ScrollbarDrag>,
    pub(super) horizontal_scrollbar_hovered: bool,
    pub(super) horizontal_scrollbar_drag: Option<HorizontalScrollbarDrag>,
    pub(super) mouse_selection_drag: Option<MouseSelectionDrag>,
    pub(super) hovered_entry_path: Option<PathBuf>,
    #[cfg(any(target_os = "windows", target_os = "linux"))]
    pub(super) window_was_hovered: bool,
    pub(super) details_name_whitespace_press: Option<DetailsNameWhitespacePress>,
    pub(super) suppress_next_click: bool,
    pub(super) mouse_down_entry_selection: Option<MouseDownEntrySelection>,
    pub(super) entry_click_sequence: Option<EntryClickSequence>,
    pub(super) cut_paths: BTreeSet<PathBuf>,
    pub(super) undo_pending: bool,
    pub(super) rename_pending: bool,
    pub(super) archive_open_task: Option<Task<()>>,
    pub(super) file_operation_undo_stack: Vec<FileOperationUndo>,
    pub(super) active_drop_indicator: Option<DropIndicator>,
    pub(super) dragging_sidebar_item: Option<SidebarDragIdentity>,
    pub(super) details_pane: super::properties::DetailsPane,
    pub(super) sidebar_width: f32,
    pub(super) sidebar_auto_hide_expanded: bool,
    pub(super) sidebar_lower_hovered: bool,
    pub(super) sidebar_lower_hover_generation: usize,
    pub(super) sidebar_resize_drag: Option<SidebarResizeDrag>,
    pub(super) image_hover_preview: Option<ImageHoverPreview>,
    pub(super) image_hover_preview_alt: bool,
    pub(super) preview_geometry: super::render::PreviewGeometry,
    pub(super) media_preview_size: u32,
    pub(super) animated_hover_image_cache:
        Option<(String, PathBuf, gpui::Entity<gpui::RetainAllImageCache>)>,
    pub(super) video_hover_preview: Option<VideoHoverPreviewSession>,
    pub(super) video_hover_preview_generation: u64,
    pub(super) text_hover_preview: Option<TextHoverPreviewSession>,
    pub(super) text_hover_preview_generation: u64,
    pub(super) file_columns: FileColumnSettings,
    pub(super) file_column_resize_drag: Option<FileColumnResizeDrag>,
    pub(super) file_sort: FileSortSettings,
    pub(super) recursive_file_sort_override: Option<FileSortSettings>,
    pub(super) pending_permanent_delete: Option<PendingPermanentDelete>,
    pub(super) pending_trash: Option<PendingTrash>,
    pub(super) pending_trash_task: Option<Task<()>>,
    pub(super) pending_deleted_paths: Vec<PathBuf>,
    #[cfg(test)]
    pub(super) pending_file_conflict: Option<FileConflictBatch>,
    pub(super) external_drop_hover: super::drag_drop::ExternalDropHover,
    pub(super) pending_drop_task: Option<Task<()>>,
    pub(super) transfer_count: usize,
    pub(super) active_remote_delete: Option<RemoteDeleteState>,
    pub(super) active_dialog_window: Option<AnyWindowHandle>,
    pub(super) dialog_placement: super::dialog_placement::DialogPlacement,
    pub(super) hosted_window: Option<AnyWindowHandle>,
    pub(super) tab_bindings: Vec<Subscription>,
    pub(super) active_rename: Option<RenameState>,
    pub(super) rename_focus_out: Option<Subscription>,
    pub(super) active_address_bar: Option<AddressBarState>,
    pub(super) directory_bar_hovered: bool,
    pub(super) directory_bar_hover_generation: usize,
    pub(super) clipboard_status_hovered: bool,
    pub(super) clipboard_status_hover_generation: u64,
    pub(super) clipboard_status_popup_visible: bool,
    #[cfg(target_os = "windows")]
    pub(super) address_slash: crate::settings::AddressSlash,
    pub(super) search: SearchState,
    pub(super) pending_click_rename: Option<PendingClickRename>,
    pub(super) next_pending_click_rename_id: u64,
    pub(super) date_format: String,
    pub(super) filesystem_name: String,
    pub(super) font: Font,
    pub(super) copy_verify: Option<bool>,
    pub(super) show_dotfiles: bool,
    pub(super) show_hidden_files: bool,
    pub(super) show_file_name_extensions: bool,
    pub(super) show_folder_size: bool,
    pub(super) resolve_icons: bool,
    pub(super) base_view_mode: FileViewMode,
    default_file_sort: FileSortSettings,
    default_file_columns: FileColumnSettings,
    folder_view_revision: Option<u64>,
    pub(super) media_view_mode: FileViewMode,
    pub(super) remote_media_view_mode: FileViewMode,
    pub(super) view_mode: FileViewMode,
    pub(super) view_mode_selection: ViewModeSelection,
    pub(super) search_mode: SearchMode,
    pub(super) directory_is_remote: bool,
    pub(super) remote_thumbnails: bool,
    pub(super) thumbnail_source_policy: ThumbnailSourcePolicy,
    pub(super) open_utility_menu: Option<UtilityMenu>,
    pub(super) context_menu: Option<ContextMenuState>,
    pub(super) shared_chrome_hosted: bool,
    pub(super) view_origin: Point<Pixels>,
    pub(super) view_size: Size<Pixels>,
    pub(super) directory_watcher: Option<DirectoryWatcher>,
    pub(super) volume_redirect_task: Option<Task<()>>,
    pub(super) directory_times: (Option<std::time::SystemTime>, Option<std::time::SystemTime>),
    pub(super) sidebar_settings: SidebarSettings,
    pub(super) sidebar_sections: SidebarSections,
    pub(super) sidebar_tree: SidebarTree,
    pub(super) sidebar_group_view: Option<SidebarGroupViewState>,
    pub(super) shell_shortcut_resolution_generation: u64,
    pub(super) shell_shortcut_resolution_task: Option<Task<()>>,
    pub(super) folder_size_generation: u64,
    folder_size_started: Instant,
    pub(super) folder_size_task: Option<Task<()>>,
    pub(super) folder_size_cancel: Option<Arc<AtomicBool>>,
    pub(super) codebase_summary: Option<CodebaseSummary>,
    pub(super) git_status: Option<GitRepositoryStatus>,
    repository_metadata_task: Option<Task<()>>,
    #[cfg(test)]
    pause_repository_discovery: Option<futures::channel::oneshot::Receiver<()>>,
    pub(super) git_entry_status: Option<GitEntryStatusSnapshot>,
    pub(super) git_entry_status_generation: u64,
    pub(super) git_entry_status_task: Option<Task<()>>,
    pub(super) git_entry_status_refresh_pending: bool,
    pub(super) git_entry_status_poll_task: Option<Task<()>>,
    #[cfg(test)]
    pub(super) drag_payload_build_count: Cell<usize>,
    #[cfg(test)]
    pub(super) drop_predicate_evaluation_count: Cell<usize>,
    #[cfg(test)]
    pub(super) details_name_hit_measurement_count: Cell<usize>,
}

pub(super) struct RemoteDeleteState {
    pub(super) progress: RemoteDeleteProgress,
    pub(super) cancel: Arc<AtomicBool>,
    pub(super) task: Option<Task<()>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct OperationNotice {
    pub(super) kind: OperationNoticeKind,
    pub(super) text: String,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum OperationNoticeKind {
    Error,
    Info,
    Success,
}

impl OperationNotice {
    pub(super) fn error(text: impl Into<String>) -> Self {
        Self {
            kind: OperationNoticeKind::Error,
            text: text.into(),
        }
    }

    #[allow(dead_code)]
    pub(super) fn info(text: impl Into<String>) -> Self {
        Self {
            kind: OperationNoticeKind::Info,
            text: text.into(),
        }
    }

    pub(super) fn success(text: impl Into<String>) -> Self {
        Self {
            kind: OperationNoticeKind::Success,
            text: text.into(),
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct EntryClickSequence {
    pub(super) path: PathBuf,
    pub(super) last_raw_click_count: usize,
    pub(super) effective_click_count: usize,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct MouseDownEntrySelection {
    pub(super) path: PathBuf,
    pub(super) modifiers: SelectionModifiers,
    pub(super) was_selected: bool,
    pub(super) selection_applied: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DetailsNameWhitespacePress {
    pub(super) path: PathBuf,
    pub(super) selected_indices: BTreeSet<usize>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SidebarResizeDrag {
    pub(super) start_pointer_x: f32,
    pub(super) start_width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct FileColumnResizeDrag {
    pub(super) target: FileColumnResizeTarget,
    pub(super) start_pointer_x: f32,
    pub(super) start_width: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum FileColumnResizeTarget {
    Name,
    Column(FileColumnKind),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum FileColumnResizeResult {
    Name(u32),
    Column(FileColumnKind, u32),
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct ImageHoverPreview {
    pub(super) entry: FileEntry,
    pub(super) position: Point<Pixels>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ShellShortcutResolution {
    pub(super) path: PathBuf,
    pub(super) target_kind: ShellShortcutTargetKind,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum ExplorerViewEvent {
    FilesystemChanged,
    DownloadFinished { id: u64, paths: Vec<PathBuf> },
    MountedVolumeEjected(PathBuf),
    OpenDirectoryInNewTab(PathBuf),
    OpenSidebarGroupInNewTab(SidebarGroupKind),
    ExpandTransfers,
}

impl EventEmitter<ExplorerViewEvent> for ExplorerView {}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingPermanentDelete {
    pub(super) paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingTrash {
    pub(super) paths: Vec<PathBuf>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct PendingTransferReveal {
    pub(super) job_id: TransferRevealJob,
    pub(super) target: super::remote_transfer::RevealTarget,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum TransferRevealJob {
    Server(u64),
    Download { owner: gpui::EntityId, id: u64 },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ExplorerContentBranch {
    Error,
    Loading,
    Empty,
    SearchWorking,
    NoSearchMatches,
    List,
}

#[derive(Clone, Debug)]
struct DirectoryLoadState {
    path: PathBuf,
    generation: u64,
    selected_paths: Vec<PathBuf>,
    select_after_load: Vec<PathBuf>,
    rename_after_load: Option<PathBuf>,
    mode: ReloadMode,
    schedule_metadata: bool,
    refresh_search: bool,
    restart_watcher: bool,
    preserve_live_selection: bool,
}

const BACKGROUND_LISTING_THRESHOLD: usize = 2048;

#[derive(Debug)]
struct PreparedRows {
    sort: FileSortSettings,
    query: String,
    // A refresh can keep the current rows and live selection only if this
    // exact immutable snapshot is still installed when the result arrives.
    unchanged: Option<(u64, std::sync::Weak<Vec<FileEntry>>)>,
    visible: Vec<FileEntry>,
}

impl PreparedRows {
    fn build(entries: &mut [FileEntry], sort: FileSortSettings, query: String) -> Self {
        let _span = crate::startup_trace::Span::new("directory_sort");
        sort_entries(entries, sort);
        let visible = if query.is_empty() {
            entries.to_vec()
        } else {
            filtered_entries(entries, &query)
        };
        Self {
            sort,
            query,
            unchanged: None,
            visible,
        }
    }
}

#[derive(Debug)]
struct DirectoryLoadResult {
    prepared: Option<PreparedRows>,
    entries: io::Result<Vec<FileEntry>>,
    sidebar_sections: Option<SidebarSections>,
    directory_facts: Option<DirectoryFacts>,
}

#[derive(Debug)]
struct DirectoryFacts {
    remote: bool,
    created: Option<std::time::SystemTime>,
    modified: Option<std::time::SystemTime>,
}

async fn load_directory(
    automatic: bool,
    path: &Path,
    request: DirectoryLoadRequest,
    sort: FileSortSettings,
    query: String,
    previous: Option<(u64, Arc<Vec<FileEntry>>)>,
) -> DirectoryLoadResult {
    let remote = path_is_remote_drive(path);
    let mut entries = if super::media::is_media(path) {
        super::media::list_dir(path)
    } else if super::portable_devices::is_portable_path(path) {
        super::portable_devices::list_for_view(path, automatic).await
    } else {
        request.load_for_classified_path(remote)
    };
    let prepared = entries
        .as_mut()
        .ok()
        .filter(|rows| rows.len() >= BACKGROUND_LISTING_THRESHOLD && !super::trash::is_root(path))
        .map(|rows| {
            let mut prepared = PreparedRows::build(rows, sort, query);
            if let Some((revision, old)) = previous
                && rows == old.as_ref()
            {
                prepared.unchanged = Some((revision, Arc::downgrade(&old)));
            }
            prepared
        });
    let metadata = if entries.is_ok()
        && matches!(
            ExplorerFs::new().classify(path),
            super::explorer_fs::ExplorerLocation::Local(_)
        )
        && !super::trash::is_root(path)
    {
        std::fs::metadata(path).ok()
    } else {
        None
    };
    DirectoryLoadResult {
        prepared,
        entries,
        sidebar_sections: None,
        directory_facts: Some(DirectoryFacts {
            remote,
            created: metadata
                .as_ref()
                .and_then(|metadata| metadata.created().ok()),
            modified: metadata
                .as_ref()
                .and_then(|metadata| metadata.modified().ok()),
        }),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum UtilityMenu {
    New,
    Sort,
    View,
    More,
}

impl ExplorerView {
    pub(super) fn entry_visibility(&self) -> EntryVisibility {
        EntryVisibility::new(self.show_dotfiles, self.show_hidden_files)
    }

    #[cfg(test)]
    pub fn new(initial_path: PathBuf) -> Self {
        Self::new_inner_with_settings(initial_path, None, &test_explorer_settings())
    }

    pub fn new_watched_with_focus_handle(
        initial_path: PathBuf,
        sidebar_group: Option<SidebarGroupKind>,
        focus_handle: FocusHandle,
        parent_window: Option<&Window>,
        cx: &mut Context<Self>,
    ) -> Self {
        let settings = cx.global::<crate::settings::SettingsState>().value.clone();
        let mut view =
            Self::new_unloaded_inner_with_settings(initial_path, Some(focus_handle), &settings);
        view.observe_folder_views(cx);
        view.observe_index(cx);
        if let Some(window) = parent_window {
            view.hosted_window = Some(window.window_handle());
            view.dialog_placement =
                super::dialog_placement::DialogPlacement::from_window(window, cx);
        }
        if let Some(kind) = sidebar_group {
            view.show_sidebar_group(kind, cx);
        } else {
            view.reset_folder_view_for_navigation(Some(cx));
            view.load_initial_path(parent_window, cx);
        }
        view.start_device_catalog_tasks(cx);
        view.observe_icon_caches(cx);
        view.observe_image_thumbnail_cache(cx);
        view.observe_clipboard_summary(cx);
        view
    }

    fn load_initial_path(&mut self, parent_window: Option<&Window>, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        {
            #[cfg(not(test))]
            let parent = parent_window.and_then(crate::explorer::windows_shell::parent_hwnd);
            #[cfg(test)]
            let parent = {
                let _ = parent_window;
                None
            };
            if self.connect_network_path_with_watcher(
                self.path.clone(),
                crate::explorer::navigation::HistoryMode::Preserve,
                parent,
                true,
                cx,
            ) {
                return;
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = parent_window;
        }
        self.start_initial_directory_load(cx);
    }

    pub(super) fn observe_clipboard_summary(&mut self, cx: &mut Context<Self>) {
        cx.observe_global::<super::trash_ui::TrashRevision>(|view, cx| {
            let _revision = cx.global::<super::trash_ui::TrashRevision>().0;
            view.reconcile_bin_undo();
            view.reconcile_bin_clipboard(cx);
            if view.is_trash_view()
                && !view.has_background_operation()
                && view.directory_load_task.is_none()
            {
                view.reload_async_with_entry_metadata_resolution(cx);
            }
        })
        .detach();
        cx.observe_global::<crate::explorer::clipboard::ClipboardSummaryState>(|_, cx| {
            cx.notify();
        })
        .detach();
    }

    pub(super) fn start_initial_directory_load(&mut self, cx: &mut Context<Self>) {
        self.reload_async_with_options(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Cached,
                preserve_selection: false,
                rebuild_sidebar: false,
                preserve_context_menu: false,
            },
            Vec::new(),
            true,
            false,
            true,
            cx,
        );
    }

    #[cfg(test)]
    pub(super) fn new_with_focus_handle_for_test(
        initial_path: PathBuf,
        focus_handle: FocusHandle,
    ) -> Self {
        Self::new_inner_with_settings(initial_path, Some(focus_handle), &test_explorer_settings())
    }

    #[cfg(test)]
    pub(super) fn new_with_settings_for_test(
        initial_path: PathBuf,
        focus_handle: Option<FocusHandle>,
        settings: &ExplorerSettings,
    ) -> Self {
        Self::new_inner_with_settings(initial_path, focus_handle, settings)
    }

    #[cfg(test)]
    pub(super) fn new_unloaded_with_settings_for_test(
        initial_path: PathBuf,
        focus_handle: Option<FocusHandle>,
        settings: &ExplorerSettings,
    ) -> Self {
        Self::new_unloaded_inner_with_settings(initial_path, focus_handle, settings)
    }

    #[cfg(test)]
    fn new_inner_with_settings(
        initial_path: PathBuf,
        focus_handle: Option<FocusHandle>,
        settings: &ExplorerSettings,
    ) -> Self {
        let mut view = Self::new_unloaded_inner_with_settings(initial_path, focus_handle, settings);
        view.reload();
        view
    }

    fn new_unloaded_inner_with_settings(
        initial_path: PathBuf,
        focus_handle: Option<FocusHandle>,
        settings: &ExplorerSettings,
    ) -> Self {
        let directory_is_remote =
            super::media::is_media(&initial_path) || super::remote_fs::is_remote(&initial_path);
        let thumbnail_source_policy = thumbnail_source_policy_for_remote(
            directory_is_remote,
            settings.view.remote_thumbnails,
        );
        let filesystem_name = crate::settings::filesystem_name(settings);
        Self {
            path: initial_path,
            trash_view: None,
            trash_preferences: None,
            trash_dialog_serial: 0,
            pane_visible: true,
            pane_active: true,
            pane_input_blocked: false,
            entries: Vec::new(),
            icon_demand: Default::default(),
            rendered_image_leases: RefCell::new(HashMap::new()),
            resource_image_leases: RefCell::new(HashMap::new()),
            all_entries: Arc::default(),
            directory_load_generation: 0,
            directory_watch_generation: 0,
            clipboard_target_revision: 0,
            directory_load_task: None,
            loading_path: None,
            hide_live_entries_during_load: false,
            selection: SelectionState::default(),
            read_error: None,
            operation_notice: None,
            download_notice_rows: Vec::new(),
            download_tasks: Vec::new(),
            ytdlp_process_controls: Vec::new(),
            pending_remote_downloads: VecDeque::new(),
            active_remote_download: None,
            remote_transfer_snapshots: Vec::new(),
            transfer_completion_cleanup_task: None,
            remote_transfer_panel_collapsed: false,
            pending_transfer_reveal: None,
            remote_credentials: HashMap::new(),
            next_download_id: 0,
            download_batch_succeeded: 0,
            download_batch_failed: 0,
            download_batch_last_error: None,
            download_batch_active: false,
            open_with_task: None,
            archive_copy_task: None,
            run_elevated_task: None,
            volume_eject_task: None,
            image_mount_task: None,
            #[cfg(target_os = "windows")]
            network_connect_task: None,
            back_stack: Vec::new(),
            forward_stack: Vec::new(),
            scroll_handle: UniformListScrollHandle::new(),
            large_icon_list_state: gpui::ListState::new(0, gpui::ListAlignment::Top, px(400.0)),
            large_icon_layout: None,
            large_icon_layout_key: None,
            large_icon_rename_tail: 0.0,
            listing_task: None,
            visible_entries_revision: 0,
            large_icon_filename_cache: LargeIconFilenameCache::default(),
            #[cfg(test)]
            large_icon_row_render_count: 0,
            pending_delete_reveal: RefCell::new(None),
            delete_selection_load_generation: None,
            focus_handle,
            scrollbar_hovered: false,
            scrollbar_drag: None,
            horizontal_scrollbar_hovered: false,
            horizontal_scrollbar_drag: None,
            mouse_selection_drag: None,
            hovered_entry_path: None,
            #[cfg(any(target_os = "windows", target_os = "linux"))]
            window_was_hovered: false,
            details_name_whitespace_press: None,
            suppress_next_click: false,
            mouse_down_entry_selection: None,
            entry_click_sequence: None,
            cut_paths: BTreeSet::new(),
            undo_pending: false,
            rename_pending: false,
            archive_open_task: None,
            file_operation_undo_stack: Vec::new(),
            active_drop_indicator: None,
            dragging_sidebar_item: None,
            details_pane: Default::default(),
            sidebar_width: settings.sidebar.width as f32,
            sidebar_auto_hide_expanded: false,
            sidebar_lower_hovered: false,
            sidebar_lower_hover_generation: 0,
            sidebar_resize_drag: None,
            image_hover_preview: None,
            image_hover_preview_alt: false,
            preview_geometry: Default::default(),
            media_preview_size: settings.view.media_preview_size,
            animated_hover_image_cache: None,
            video_hover_preview: None,
            video_hover_preview_generation: 0,
            text_hover_preview: None,
            text_hover_preview_generation: 0,
            file_columns: settings.view.file_columns.clone(),
            file_column_resize_drag: None,
            file_sort: settings.view.sort,
            recursive_file_sort_override: None,
            pending_permanent_delete: None,
            pending_trash: None,
            pending_trash_task: None,
            pending_deleted_paths: Vec::new(),
            #[cfg(test)]
            pending_file_conflict: None,
            external_drop_hover: super::drag_drop::ExternalDropHover::default(),
            pending_drop_task: None,
            transfer_count: 0,
            active_remote_delete: None,
            active_dialog_window: None,
            dialog_placement: Default::default(),
            hosted_window: None,
            tab_bindings: Vec::new(),
            active_rename: None,
            rename_focus_out: None,
            active_address_bar: None,
            directory_bar_hovered: false,
            directory_bar_hover_generation: 0,
            clipboard_status_hovered: false,
            clipboard_status_hover_generation: 0,
            clipboard_status_popup_visible: false,
            #[cfg(target_os = "windows")]
            address_slash: settings.view.address_slash,
            search: SearchState::default(),
            pending_click_rename: None,
            next_pending_click_rename_id: 0,
            date_format: settings.view.date_format.clone(),
            filesystem_name: filesystem_name.clone(),
            font: crate::settings::app_font(settings),
            copy_verify: settings.app.copy_verify,
            show_dotfiles: settings.view.show_dotfiles,
            show_hidden_files: settings.view.show_hidden,
            show_file_name_extensions: settings.view.show_extensions,
            show_folder_size: settings.view.show_folder_sizes,
            resolve_icons: settings.view.native_icons,
            base_view_mode: settings.view.mode,
            default_file_sort: settings.view.sort,
            default_file_columns: settings.view.file_columns.clone(),
            folder_view_revision: None,
            media_view_mode: settings.view.mode_media,
            remote_media_view_mode: settings.view.remote_mode_media,
            view_mode: settings.view.mode,
            view_mode_selection: ViewModeSelection::Pending,
            search_mode: settings.view.search_mode,
            directory_is_remote,
            remote_thumbnails: settings.view.remote_thumbnails,
            thumbnail_source_policy,
            open_utility_menu: None,
            context_menu: None,
            shared_chrome_hosted: false,
            view_origin: point(px(0.0), px(0.0)),
            view_size: size(px(0.0), px(0.0)),
            directory_watcher: None,
            volume_redirect_task: None,
            directory_times: (None, None),
            sidebar_settings: settings.sidebar.clone(),
            sidebar_sections: if cfg!(test) {
                sidebar_sections(&settings.sidebar, &filesystem_name)
            } else {
                SidebarCatalog::default().sections(&settings.sidebar)
            },
            sidebar_tree: SidebarTree::default(),
            sidebar_group_view: None,
            shell_shortcut_resolution_generation: 0,
            shell_shortcut_resolution_task: None,
            folder_size_generation: 0,
            folder_size_started: Instant::now(),
            folder_size_task: None,
            folder_size_cancel: None,
            codebase_summary: None,
            git_status: None,
            repository_metadata_task: None,
            #[cfg(test)]
            pause_repository_discovery: None,
            git_entry_status: None,
            git_entry_status_generation: 0,
            git_entry_status_task: None,
            git_entry_status_refresh_pending: false,
            git_entry_status_poll_task: None,
            #[cfg(test)]
            drag_payload_build_count: Cell::new(0),
            #[cfg(test)]
            drop_predicate_evaluation_count: Cell::new(0),
            #[cfg(test)]
            details_name_hit_measurement_count: Cell::new(0),
        }
    }

    pub(super) fn apply_settings(&mut self, settings: &ExplorerSettings, cx: &mut Context<Self>) {
        let bin_preferences = self
            .is_trash_view()
            .then(|| (self.file_columns.clone(), self.file_sort, self.view_mode));
        let visibility_changed = self.show_dotfiles != settings.view.show_dotfiles
            || self.show_hidden_files != settings.view.show_hidden;
        let folder_size_changed = self.show_folder_size != settings.view.show_folder_sizes;
        let filesystem_name = crate::settings::filesystem_name(settings);
        let filesystem_name_changed = self.filesystem_name != filesystem_name;
        let sidebar_changed = self.sidebar_settings != settings.sidebar;
        self.default_file_sort = settings.view.sort;
        self.default_file_columns
            .clone_from(&settings.view.file_columns);
        let folder_view_enabled = self.folder_view_enabled(cx);
        let (mode, sort, columns) = self.resolved_folder_view(cx);
        let file_sort_changed = self.file_sort != sort;
        let media_preview_size_changed =
            self.media_preview_size != settings.view.media_preview_size;
        self.date_format.clone_from(&settings.view.date_format);
        self.filesystem_name = filesystem_name;
        self.font = crate::settings::app_font(settings);
        self.copy_verify = settings.app.copy_verify;
        self.show_dotfiles = settings.view.show_dotfiles;
        self.show_hidden_files = settings.view.show_hidden;
        self.show_file_name_extensions = settings.view.show_extensions;
        self.show_folder_size = settings.view.show_folder_sizes;
        self.resolve_icons = settings.view.native_icons;
        self.file_sort = sort;
        self.media_preview_size = settings.view.media_preview_size;
        #[cfg(target_os = "windows")]
        {
            self.address_slash = settings.view.address_slash;
        }
        let base_view_mode_changed = self.base_view_mode != settings.view.mode;
        let media_view_mode_changed = self.media_view_mode != settings.view.mode_media;
        let remote_media_view_mode_changed =
            self.remote_media_view_mode != settings.view.remote_mode_media;
        let old_thumbnail_source_policy = self.thumbnail_source_policy;
        self.base_view_mode = settings.view.mode;
        self.media_view_mode = settings.view.mode_media;
        self.remote_media_view_mode = settings.view.remote_mode_media;
        self.search_mode = settings.view.search_mode;
        self.remote_thumbnails = settings.view.remote_thumbnails;
        self.thumbnail_source_policy =
            thumbnail_source_policy_for_remote(self.directory_is_remote, self.remote_thumbnails);
        if old_thumbnail_source_policy == ThumbnailSourcePolicy::ReadSource
            && self.thumbnail_source_policy == ThumbnailSourcePolicy::CacheOnly
        {
            self.cancel_standard_image_thumbnail_extraction(cx);
        }
        if media_preview_size_changed {
            self.cancel_hover_image_preview_extraction(cx);
            self.cancel_video_hover_preview(cx);
            self.cancel_text_hover_preview();
        }
        if folder_view_enabled {
            self.apply_folder_view_mode(
                mode,
                base_view_mode_changed || media_view_mode_changed || remote_media_view_mode_changed,
            );
        } else if base_view_mode_changed {
            self.view_mode_selection = ViewModeSelection::Manual;
            self.set_active_view_mode(self.base_view_mode);
        } else if (media_view_mode_changed || remote_media_view_mode_changed)
            && self.view_mode_selection == ViewModeSelection::Automatic
        {
            self.apply_automatic_view_mode();
        } else if self.view_mode_selection == ViewModeSelection::Pending {
            self.set_active_view_mode(self.base_view_mode);
        }

        self.sidebar_settings = settings.sidebar.clone();
        if self.sidebar_resize_drag.is_none() {
            self.sidebar_width = settings.sidebar.width as f32;
        }
        self.apply_view_columns(columns);

        if self.is_sidebar_group_view() {
            self.invalidate_recursive_search_cache();
            self.refresh_sidebar_catalog(cx);
            self.schedule_sidebar_group_capacities(cx);
        } else if visibility_changed {
            self.invalidate_recursive_search_cache();
            self.reload_async_with_options(
                ReloadMode {
                    cache_policy:
                        crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                    preserve_selection: true,
                    rebuild_sidebar: true,
                    preserve_context_menu: false,
                },
                Vec::new(),
                true,
                true,
                false,
                cx,
            );
        } else {
            if folder_size_changed {
                if self.show_folder_size {
                    self.schedule_folder_sizes(cx);
                } else {
                    self.cancel_folder_size_task();
                    self.clear_folder_sizes();
                }
            }
            if file_sort_changed {
                self.apply_file_sort_preserving_selection();
            }
            if sidebar_changed || filesystem_name_changed || !folder_size_changed {
                self.refresh_sidebar_catalog(cx);
            }
        }
        if let Some((columns, sort, mode)) = bin_preferences {
            if let Some(state) = self.trash_view.as_mut() {
                state.columns = settings.view.file_columns.clone();
                state.sort = settings.view.sort;
                state.view_mode = settings.view.mode;
            }
            self.file_columns = columns;
            self.file_sort = sort;
            self.view_mode = mode;
            self.apply_file_sort_preserving_selection();
            self.apply_trash_location_sort();
        }
        if visibility_changed {
            self.refresh_sidebar_folders(cx);
        }
        cx.notify();
    }

    pub fn reload(&mut self) {
        let _timing_batch = crate::debug_options::NavTimingBatch::start();
        self.reload_inner(ReloadMode {
            cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
            preserve_selection: true,
            rebuild_sidebar: true,
            preserve_context_menu: false,
        });
    }

    pub(super) fn reload_for_navigation(&mut self) {
        self.reload_inner(ReloadMode {
            cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Cached,
            preserve_selection: false,
            rebuild_sidebar: false,
            preserve_context_menu: false,
        });
    }

    fn reload_inner(&mut self, mode: ReloadMode) {
        let total_started = Instant::now();
        self.cancel_directory_load();
        self.directory_is_remote = path_is_remote_drive(&self.path);
        self.thumbnail_source_policy =
            thumbnail_source_policy_for_remote(self.directory_is_remote, self.remote_thumbnails);
        let selected_paths = self.prepare_directory_reload(mode);

        let load_started = Instant::now();
        match DirectoryLoadRequest::new(
            &self.path,
            self.entry_visibility(),
            self.directory_is_remote,
            mode.cache_policy,
        )
        .load()
        {
            Ok(entries) => {
                crate::debug_options::log_nav_timing(
                    load_started.elapsed(),
                    format_args!(
                        "reload.load_entries path={:?} ok=true entries={}",
                        self.path,
                        entries.len()
                    ),
                );
                self.apply_loaded_entries(mode, selected_paths, Vec::new(), entries);
            }
            Err(error) => {
                crate::debug_options::log_nav_timing(
                    load_started.elapsed(),
                    format_args!(
                        "reload.load_entries path={:?} ok=false error={error}",
                        self.path
                    ),
                );
                self.apply_directory_load_error(error);
            }
        }
        self.finish_directory_reload_layout();
        crate::debug_options::log_nav_timing(
            total_started.elapsed(),
            format_args!(
                "reload.total path={:?} entries={} all_entries={} read_error={}",
                self.path,
                self.entries.len(),
                self.all_entries.len(),
                self.read_error.is_some()
            ),
        );
    }

    fn prepare_directory_reload(&mut self, mode: ReloadMode) -> Vec<PathBuf> {
        self.prepare_directory_reload_inner(mode, true)
    }

    fn prepare_directory_reload_preserving_live_entries(
        &mut self,
        mode: ReloadMode,
    ) -> Vec<PathBuf> {
        self.prepare_directory_reload_inner(mode, false)
    }

    fn prepare_directory_reload_inner(
        &mut self,
        mode: ReloadMode,
        clear_entries: bool,
    ) -> Vec<PathBuf> {
        self.sync_trash_view_settings();
        self.cancel_folder_size_task();
        if !mode.preserve_context_menu {
            self.context_menu = None;
        }
        self.clear_operation_notice();
        self.read_error = None;
        self.details_name_whitespace_press = None;
        let selected_paths_started = Instant::now();
        let selected_paths = if mode.preserve_selection {
            self.selected_paths()
        } else {
            Vec::new()
        };
        crate::debug_options::log_nav_timing(
            selected_paths_started.elapsed(),
            format_args!(
                "reload.selected_paths path={:?} selected={}",
                self.path,
                selected_paths.len()
            ),
        );

        if mode.rebuild_sidebar {
            let sidebar_started = Instant::now();
            self.replace_sidebar_sections(sidebar_sections(
                &self.sidebar_settings,
                &self.filesystem_name,
            ));
            crate::debug_options::log_nav_timing(
                sidebar_started.elapsed(),
                format_args!("reload.sidebar_sections path={:?}", self.path),
            );
        }

        if clear_entries {
            self.entries.clear();
            self.invalidate_visible_entries();
            self.all_entries = Arc::default();
            self.clear_selection();
            self.set_horizontal_scroll_offset(0.0);
            self.horizontal_scrollbar_drag = None;
        }
        selected_paths
    }

    fn apply_loaded_entries(
        &mut self,
        mode: ReloadMode,
        selected_paths: Vec<PathBuf>,
        select_after_load: Vec<PathBuf>,
        entries: Vec<FileEntry>,
    ) -> bool {
        self.apply_rows(mode, selected_paths, select_after_load, entries, None)
    }

    fn apply_rows(
        &mut self,
        mode: ReloadMode,
        selected_paths: Vec<PathBuf>,
        select_after_load: Vec<PathBuf>,
        entries: Vec<FileEntry>,
        prepared: Option<PreparedRows>,
    ) -> bool {
        self.listing_task = None;
        let prepared = prepared
            .filter(|rows| rows.sort == self.file_sort && rows.query == self.listing_query());
        let previous_entries = std::mem::take(&mut self.entries);
        let previous_all_entries = std::mem::take(&mut self.all_entries);
        let previous_selection = self.selection.clone();
        let previous_recursive_results_active = self.search.recursive_results_active;
        let previous_recursive_file_sort_override = self.recursive_file_sort_override;
        let had_read_error = self.read_error.is_some();

        self.read_error = None;
        let mut entries = entries;

        let sort_started = Instant::now();
        if prepared.is_none() {
            let _span = crate::startup_trace::Span::new("directory_sort");
            sort_entries(&mut entries, self.file_sort);
        }
        crate::debug_options::log_nav_timing(
            sort_started.elapsed(),
            format_args!(
                "reload.sort path={:?} entries={} sort={:?}",
                self.path,
                entries.len(),
                self.file_sort
            ),
        );

        let filter_started = Instant::now();
        if let Some(prepared) = prepared {
            self.all_entries = entries.into();
            self.entries = prepared.visible;
            self.search.recursive_results_active = false;
            self.recursive_file_sort_override = None;
            self.filter_pending_deleted_entries();
            if mode.preserve_selection || self.search_is_active() {
                self.restore_selection_from_paths(&selected_paths);
            } else {
                self.selection = SelectionState::default();
            }
        } else if self.search_is_active() {
            self.all_entries = entries.into();
            self.apply_search_filter_preserving_selection(&selected_paths);
        } else {
            self.all_entries = entries.into();
            self.entries = self.all_entries.to_vec();
            self.filter_pending_deleted_entries();
            if mode.preserve_selection {
                self.restore_selection_from_paths(&selected_paths);
            } else {
                self.selection = SelectionState::default();
            }
        }
        if !select_after_load.is_empty() {
            self.restore_selection_from_paths(&select_after_load);
        }
        crate::debug_options::log_nav_timing(
            filter_started.elapsed(),
            format_args!(
                "reload.search_filter path={:?} query={:?} visible={} selected={}",
                self.path,
                self.search_query(),
                self.entries.len(),
                self.selection.selected_indices.len()
            ),
        );

        self.apply_trash_location_sort();
        let entries_changed = self.entries != previous_entries;
        if entries_changed {
            self.invalidate_visible_entries();
        }
        had_read_error
            || self.all_entries != previous_all_entries
            || entries_changed
            || self.selection != previous_selection
            || self.search.recursive_results_active != previous_recursive_results_active
            || self.recursive_file_sort_override != previous_recursive_file_sort_override
    }

    fn apply_directory_load_error(&mut self, error: io::Error) -> bool {
        let previous_entries = std::mem::take(&mut self.entries);
        let previous_all_entries = std::mem::take(&mut self.all_entries);
        let previous_selection = self.selection.clone();
        let error = error.to_string();
        let previous_read_error = self.read_error.clone();

        self.all_entries = Arc::default();
        self.entries.clear();
        self.invalidate_visible_entries();
        self.clear_selection();
        self.read_error = Some(error);

        self.all_entries != previous_all_entries
            || self.entries != previous_entries
            || self.selection != previous_selection
            || self.read_error != previous_read_error
    }

    fn finish_directory_reload_layout(&mut self) -> bool {
        let mut changed = false;

        if self.entries.is_empty() {
            let previous_horizontal_scroll_offset = self.visible_horizontal_scroll_offset();
            let had_horizontal_scrollbar_drag = self.horizontal_scrollbar_drag.is_some();
            self.set_horizontal_scroll_offset(0.0);
            self.horizontal_scrollbar_drag = None;
            changed |= previous_horizontal_scroll_offset != self.visible_horizontal_scroll_offset()
                || had_horizontal_scrollbar_drag;
        }
        if self.view_mode_selection == ViewModeSelection::Pending {
            changed |= self.apply_automatic_view_mode();
            self.view_mode_selection = ViewModeSelection::Automatic;
        }

        changed
    }

    pub(super) fn reload_async_with_entry_metadata_resolution(&mut self, cx: &mut Context<Self>) {
        self.reload_async_with_options_preserving_live_selection(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                preserve_selection: true,
                rebuild_sidebar: true,
                preserve_context_menu: true,
            },
            Vec::new(),
            true,
            false,
            false,
            cx,
        );
    }

    pub(super) fn reload_for_navigation_async(
        &mut self,
        select_after_load: Vec<PathBuf>,
        restart_watcher: bool,
        cx: &mut Context<Self>,
    ) {
        self.reload_async_with_options(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Cached,
                preserve_selection: false,
                rebuild_sidebar: false,
                preserve_context_menu: false,
            },
            select_after_load,
            true,
            false,
            restart_watcher,
            cx,
        );
    }

    fn refresh_async_with_entry_metadata_resolution(
        &mut self,
        refresh_search: bool,
        cx: &mut Context<Self>,
    ) {
        self.invalidate_current_folder_size_cache(cx);
        self.reload_async_with_options_preserving_live_selection(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                preserve_selection: true,
                rebuild_sidebar: true,
                preserve_context_menu: false,
            },
            Vec::new(),
            true,
            refresh_search,
            false,
            cx,
        );
    }

    pub(super) fn reload_async_with_options(
        &mut self,
        mode: ReloadMode,
        select_after_load: Vec<PathBuf>,
        schedule_metadata: bool,
        refresh_search: bool,
        restart_watcher: bool,
        cx: &mut Context<Self>,
    ) {
        self.reload_async_with_options_and_rename(
            mode,
            select_after_load,
            None,
            schedule_metadata,
            refresh_search,
            restart_watcher,
            false,
            cx,
        );
    }

    pub(super) fn reload_async_with_options_preserving_live_selection(
        &mut self,
        mode: ReloadMode,
        select_after_load: Vec<PathBuf>,
        schedule_metadata: bool,
        refresh_search: bool,
        restart_watcher: bool,
        cx: &mut Context<Self>,
    ) {
        self.reload_async_with_options_and_rename(
            mode,
            select_after_load,
            None,
            schedule_metadata,
            refresh_search,
            restart_watcher,
            true,
            cx,
        );
    }

    pub(super) fn reload_async_with_options_and_rename(
        &mut self,
        mode: ReloadMode,
        select_after_load: Vec<PathBuf>,
        rename_after_load: Option<PathBuf>,
        schedule_metadata: bool,
        refresh_search: bool,
        restart_watcher: bool,
        preserve_live_selection: bool,
        cx: &mut Context<Self>,
    ) {
        let total_started = Instant::now();
        self.directory_load_generation = self.directory_load_generation.wrapping_add(1);
        let generation = self.directory_load_generation;
        self.directory_load_task = None;
        self.loading_path = Some(self.path.clone());
        self.hide_live_entries_during_load = false;

        let selected_paths = if preserve_live_selection {
            self.prepare_directory_reload_preserving_live_entries(ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                // Selection is read at completion so clicks during a refresh win.
                preserve_selection: false,
                rebuild_sidebar: false,
                preserve_context_menu: mode.preserve_context_menu,
            })
        } else {
            self.prepare_directory_reload(ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                preserve_selection: mode.preserve_selection,
                rebuild_sidebar: false,
                preserve_context_menu: mode.preserve_context_menu,
            })
        };
        if mode.rebuild_sidebar {
            self.refresh_sidebar_catalog(cx);
        }
        let state = DirectoryLoadState {
            path: self.path.clone(),
            generation,
            selected_paths,
            select_after_load,
            rename_after_load,
            mode,
            schedule_metadata,
            refresh_search,
            restart_watcher,
            preserve_live_selection,
        };
        let path = state.path.clone();
        let request =
            DirectoryLoadRequest::new(&path, self.entry_visibility(), true, mode.cache_policy);
        let load_path = path.clone();
        crate::debug_options::log_nav_timing(
            total_started.elapsed(),
            format_args!("reload.async_start path={path:?} generation={generation}"),
        );

        let sort = self.file_sort;
        let query = self.listing_query().to_owned();
        let previous = (state.preserve_live_selection
            && state.mode.preserve_selection
            && state.select_after_load.is_empty()
            && state.rename_after_load.is_none()
            && self.entries.len() >= BACKGROUND_LISTING_THRESHOLD
            && self.entries.len() == self.all_entries.len()
            && self.pending_deleted_paths.is_empty()
            && !self.search.recursive_results_active
            && query.is_empty()
            && self.listing_task.is_none())
        .then(|| (self.visible_entries_revision, self.all_entries.clone()));
        let folder_views_ready = self.folder_views_pending(cx);
        let automatic = state.preserve_live_selection
            && state.mode.preserve_context_menu
            && state.select_after_load.is_empty();
        let task = cx.spawn(async move |this, cx| {
            let load_started = Instant::now();
            let result = cx
                .background_executor()
                .spawn({
                    async move {
                        let _span = crate::startup_trace::Span::new("directory_load");
                        load_directory(automatic, &load_path, request, sort, query, previous).await
                    }
                })
                .await;
            crate::debug_options::log_nav_timing(
                load_started.elapsed(),
                format_args!(
                    "reload.async_load path={:?} generation={} ok={}",
                    state.path,
                    state.generation,
                    result.entries.is_ok()
                ),
            );

            {
                let _span = crate::startup_trace::Span::new("directory_wait_for_saved_view");
                folder_preferences::wait_for_folder_views(folder_views_ready).await;
            }
            let Some(result) = Self::update_prepared_rows(&this, cx, &state, result).await else {
                return;
            };
            let _ = this.update(cx, |explorer, cx| {
                if explorer.apply_directory_load_result(state, result, None, cx) {
                    cx.notify();
                }
            });
        });
        self.directory_load_task = Some(task);
    }

    pub(super) fn reload_async_with_options_and_focused_rename(
        &mut self,
        mode: ReloadMode,
        select_after_load: Vec<PathBuf>,
        rename_after_load: PathBuf,
        schedule_metadata: bool,
        refresh_search: bool,
        restart_watcher: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let total_started = Instant::now();
        self.directory_load_generation = self.directory_load_generation.wrapping_add(1);
        let generation = self.directory_load_generation;
        self.directory_load_task = None;
        self.loading_path = Some(self.path.clone());
        self.hide_live_entries_during_load = false;

        let selected_paths = self.prepare_directory_reload(ReloadMode {
            cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
            preserve_selection: mode.preserve_selection,
            rebuild_sidebar: false,
            preserve_context_menu: mode.preserve_context_menu,
        });
        if mode.rebuild_sidebar {
            self.refresh_sidebar_catalog(cx);
        }
        let state = DirectoryLoadState {
            path: self.path.clone(),
            generation,
            selected_paths,
            select_after_load,
            rename_after_load: Some(rename_after_load),
            mode,
            schedule_metadata,
            refresh_search,
            restart_watcher,
            preserve_live_selection: false,
        };
        let path = state.path.clone();
        let request =
            DirectoryLoadRequest::new(&path, self.entry_visibility(), true, mode.cache_policy);
        let load_path = path.clone();
        crate::debug_options::log_nav_timing(
            total_started.elapsed(),
            format_args!("reload.async_start path={path:?} generation={generation}"),
        );

        self.hosted_window = Some(window.window_handle());
        let focus = window.focused(cx);
        let sort = self.file_sort;
        let query = self.listing_query().to_owned();
        let folder_views_ready = self.folder_views_pending(cx);
        let task = cx.spawn(async move |this, cx| {
            let load_started = Instant::now();
            let result = cx
                .background_executor()
                .spawn(async move {
                    load_directory(false, &load_path, request, sort, query, None).await
                })
                .await;
            crate::debug_options::log_nav_timing(
                load_started.elapsed(),
                format_args!(
                    "reload.async_load path={:?} generation={} ok={}",
                    state.path,
                    state.generation,
                    result.entries.is_ok()
                ),
            );

            {
                let _span = crate::startup_trace::Span::new("directory_wait_for_saved_view");
                folder_preferences::wait_for_folder_views(folder_views_ready).await;
            }
            let Some(result) = Self::update_prepared_rows(&this, cx, &state, result).await else {
                return;
            };
            let _ = cx.update(|cx| {
                // Resolve ownership when the load completes: the live view may
                // have moved to another window while the filesystem was loading.
                let host = this.upgrade().and_then(|view| view.read(cx).hosted_window);
                if let Some(host) = host {
                    let _ = host.update(cx, |_, window, cx| {
                        let _ = this.update(cx, |explorer, cx| {
                            let mut state = state;
                            if super::portable_devices::is_portable_path(&state.path)
                                && (!explorer.pane_visible
                                    || focus != window.focused(cx)
                                    || !window.is_window_active()
                                    || explorer.active_rename.is_some())
                            {
                                state.rename_after_load = None;
                                state.select_after_load.clear();
                                state.preserve_live_selection = true;
                            }
                            if explorer.apply_directory_load_result(state, result, Some(window), cx)
                            {
                                cx.notify();
                            }
                        });
                    });
                } else {
                    let _ = this.update(cx, |explorer, cx| {
                        if explorer.apply_directory_load_result(state, result, None, cx) {
                            cx.notify();
                        }
                    });
                }
            });
        });
        self.directory_load_task = Some(task);
    }

    fn refresh_sidebar_catalog(&mut self, cx: &mut Context<Self>) {
        if let Some(catalog) = cx.try_global::<SidebarCatalog>() {
            self.replace_sidebar_sections(catalog.sections(&self.sidebar_settings));
        } else if cfg!(test) {
            self.replace_sidebar_sections(sidebar_sections(
                &self.sidebar_settings,
                &self.filesystem_name,
            ));
        }
        self.rebuild_active_sidebar_group_items(true);
        SidebarCatalog::refresh(cx);
    }

    fn replace_sidebar_sections(&mut self, sections: SidebarSections) {
        if sections != self.sidebar_sections {
            self.sidebar_tree.reconcile_roots(&sections);
            self.sidebar_sections = sections;
        }
    }

    pub(super) fn active_sidebar_group(&self) -> Option<SidebarGroupKind> {
        self.sidebar_group_view.as_ref().map(|view| view.kind)
    }

    pub(super) fn is_sidebar_group_view(&self) -> bool {
        self.sidebar_group_view.is_some()
    }

    pub(super) fn current_navigation_location(&self) -> NavigationLocation {
        if self.is_trash_view() {
            return NavigationLocation::Trash;
        }
        self.active_sidebar_group()
            .map(NavigationLocation::SidebarGroup)
            .unwrap_or_else(|| NavigationLocation::Directory(self.path.clone()))
    }

    pub(super) fn rebuild_active_sidebar_group_items(&mut self, preserve_selection: bool) {
        let Some(kind) = self.active_sidebar_group() else {
            return;
        };
        let selected_paths = preserve_selection
            .then(|| self.selected_paths())
            .unwrap_or_default();
        let items = sidebar_group_items(kind, &self.sidebar_sections);
        if let Some(group) = self.sidebar_group_view.as_mut() {
            group.items = items;
            group
                .capacities
                .retain(|path, _| group.items.iter().any(|item| item.path == *path));
        }
        self.rebuild_sidebar_group_entries(&selected_paths);
    }

    pub(super) fn rebuild_sidebar_group_entries(&mut self, selected_paths: &[PathBuf]) {
        let Some(group) = self.sidebar_group_view.as_ref() else {
            return;
        };
        self.all_entries = sidebar_group_entries(&group.items, "").into();
        self.entries = sidebar_group_entries(&group.items, self.search_query());
        self.invalidate_visible_entries();
        self.restore_selection_from_paths(selected_paths);
        self.large_icon_layout = None;
        self.large_icon_layout_key = None;
        self.large_icon_list_state.reset(0);
    }

    pub(super) fn schedule_sidebar_group_capacities(&mut self, cx: &mut Context<Self>) {
        let Some(group) = self.sidebar_group_view.as_mut() else {
            return;
        };
        group.capacity_generation = group.capacity_generation.wrapping_add(1);
        let generation = group.capacity_generation;
        let kind = group.kind;
        let paths = group.capacity_paths();
        group.capacity_task = None;
        if paths.is_empty() {
            return;
        }

        let task = cx.spawn(async move |this, cx| {
            let capacities = cx
                .background_executor()
                .spawn(async move { query_drive_capacities(paths) })
                .await;
            let _ = this.update(cx, |explorer, cx| {
                let Some(group) = explorer.sidebar_group_view.as_mut() else {
                    return;
                };
                if group.kind != kind || group.capacity_generation != generation {
                    return;
                }
                group.capacity_task = None;
                group.capacities = capacities;
                cx.notify();
            });
        });
        if let Some(group) = self.sidebar_group_view.as_mut() {
            group.capacity_task = Some(task);
        }
    }

    pub(super) fn refresh_sidebar_group_view(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_group_view.is_none() {
            return;
        }
        self.refresh_sidebar_catalog(cx);
        self.schedule_sidebar_group_capacities(cx);
    }

    fn is_current_directory_load(&self, path: &Path, generation: u64) -> bool {
        self.directory_load_generation == generation && self.path == path
    }

    // A saved view or a keystroke may have changed the requested order
    // while storage was busy. Never redo a large sort inside the UI callback.
    async fn update_prepared_rows(
        this: &gpui::WeakEntity<Self>,
        cx: &mut gpui::AsyncApp,
        state: &DirectoryLoadState,
        mut result: DirectoryLoadResult,
    ) -> Option<DirectoryLoadResult> {
        while let Some(rows) = result.prepared.as_ref() {
            let (sort, query) = this
                .update(cx, |view, cx| {
                    if !view.is_current_directory_load(&state.path, state.generation) {
                        return None;
                    }
                    view.refresh_folder_view(cx);
                    Some((view.file_sort, view.listing_query().to_owned()))
                })
                .ok()??;
            if rows.sort == sort && rows.query == query {
                break;
            }
            result = cx
                .background_executor()
                .spawn(async move {
                    result.prepared = result
                        .entries
                        .as_mut()
                        .ok()
                        .map(|entries| PreparedRows::build(entries, sort, query));
                    result
                })
                .await;
        }
        Some(result)
    }

    fn apply_directory_load_result(
        &mut self,
        state: DirectoryLoadState,
        result: DirectoryLoadResult,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_current_directory_load(&state.path, state.generation) {
            return false;
        }
        self.refresh_folder_view(cx);
        let _span = crate::startup_trace::Span::new("directory_apply");
        if self.is_trash_view()
            && result
                .entries
                .as_ref()
                .is_ok_and(|entries| !super::trash::listing_is_current(entries))
        {
            self.directory_load_task = None;
            self.reload_async_with_entry_metadata_resolution(cx);
            return false;
        }

        let previous_content_branch = self.content_branch();
        let mut changed = false;

        self.directory_load_task = None;
        self.loading_path = None;
        self.hide_live_entries_during_load = false;

        if let Some(facts) = result.directory_facts {
            self.directory_is_remote = facts.remote;
            self.thumbnail_source_policy =
                thumbnail_source_policy_for_remote(facts.remote, self.remote_thumbnails);
            self.directory_times = (facts.created, facts.modified);
        }
        if let Some(sidebar_sections) = result.sidebar_sections {
            changed |= self.sidebar_sections != sidebar_sections;
            self.replace_sidebar_sections(sidebar_sections);
        }

        let reveal_selection_after_load = !state.select_after_load.is_empty();
        let unchanged = result
            .prepared
            .as_ref()
            .and_then(|rows| rows.unchanged.as_ref())
            .is_some_and(|(revision, old)| {
                *revision == self.visible_entries_revision
                    && old.ptr_eq(&Arc::downgrade(&self.all_entries))
                    && self.listing_task.is_none()
                    && self.pending_deleted_paths.is_empty()
                    && self.search_query().is_empty()
                    && !self.search.recursive_results_active
            });
        match result.entries {
            Ok(entries) if unchanged => {
                super::folder_views::repair_missing_volume(cx, &self.path);
                // Destructing hundreds of thousands of names is also expensive.
                cx.background_executor()
                    .spawn(async move {
                        drop((entries, result.prepared));
                    })
                    .detach();
            }
            Ok(entries) => {
                super::folder_views::repair_missing_volume(cx, &self.path);
                let selected_paths =
                    if state.preserve_live_selection && state.mode.preserve_selection {
                        self.selected_paths()
                    } else {
                        state.selected_paths
                    };
                changed |= self.apply_rows(
                    state.mode,
                    selected_paths,
                    state.select_after_load,
                    entries,
                    result.prepared,
                );
            }
            Err(error) => changed |= self.apply_directory_load_error(error),
        }
        changed |= self.finish_directory_reload_layout();
        if state.mode.cache_policy == super::remote_directory_cache::DirectoryLoadPolicy::Cached
            && !reveal_selection_after_load
            && self.read_error.is_none()
        {
            self.queue_first_image_thumbnails(cx);
        }
        if reveal_selection_after_load {
            if self.delete_selection_load_generation == Some(state.generation) {
                self.reveal_selection_after_delete();
            } else {
                changed |= self.scroll_focused_selection_to_view_bottom();
            }
        }
        self.delete_selection_load_generation = None;
        if let Some(path) = state.rename_after_load {
            changed |= if let Some(window) = window {
                self.start_rename_for_path(&path, window, cx)
            } else {
                self.start_rename_for_path_without_focus(&path)
            };
        }

        if state.refresh_search && self.recursive_search_is_enabled() {
            changed |= self.refresh_search_after_external_change(cx);
        }
        if state.schedule_metadata {
            let _span = crate::startup_trace::Span::new("directory_schedule_metadata");
            changed |= self.schedule_entry_metadata_resolution(cx);
        }
        if state.restart_watcher {
            self.restart_directory_watcher(cx);
        }
        if self.is_trash_view() {
            self.reconcile_bin_clipboard(cx);
            self.reconcile_bin_undo();
            let revision = super::trash::revision();
            if cx
                .try_global::<super::trash_ui::TrashRevision>()
                .is_none_or(|value| value.0 != revision)
            {
                cx.set_global(super::trash_ui::TrashRevision(revision));
            }
        }

        #[cfg(feature = "benchmarks")]
        crate::performance::ui::directory_rows_ready(&self.path, state.generation);

        changed || self.content_branch() != previous_content_branch
    }

    fn cancel_directory_load(&mut self) {
        self.directory_load_generation = self.directory_load_generation.wrapping_add(1);
        self.directory_load_task = None;
        self.loading_path = None;
        self.hide_live_entries_during_load = false;
    }

    pub(super) fn reload_with_entry_metadata_resolution(&mut self, cx: &mut Context<Self>) {
        self.reload_async_with_options_preserving_live_selection(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                preserve_selection: true,
                rebuild_sidebar: true,
                preserve_context_menu: false,
            },
            Vec::new(),
            true,
            false,
            false,
            cx,
        );
    }

    pub(super) fn reload_with_entry_metadata_resolution_selecting(
        &mut self,
        select_after_load: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.reload_async_with_options_preserving_live_selection(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                preserve_selection: false,
                rebuild_sidebar: true,
                preserve_context_menu: false,
            },
            select_after_load,
            true,
            false,
            false,
            cx,
        );
        self.clear_selection();
    }

    pub(super) fn reload_after_successful_delete(
        &mut self,
        select_after_load: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.reload_async_with_options_preserving_live_selection(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                preserve_selection: false,
                rebuild_sidebar: true,
                preserve_context_menu: false,
            },
            select_after_load.into_iter().collect(),
            true,
            false,
            false,
            cx,
        );
        self.delete_selection_load_generation = Some(self.directory_load_generation);
        self.clear_selection();
    }

    pub(super) fn reload_after_failed_delete(
        &mut self,
        select_after_load: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.reload_async_with_options_preserving_live_selection(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                preserve_selection: false,
                rebuild_sidebar: true,
                preserve_context_menu: false,
            },
            select_after_load,
            true,
            false,
            false,
            cx,
        );
        self.delete_selection_load_generation = Some(self.directory_load_generation);
        self.clear_selection();
    }

    pub(super) fn refresh_with_entry_metadata_resolution(&mut self, cx: &mut Context<Self>) {
        self.refresh_async_with_entry_metadata_resolution(false, cx);
    }

    pub(super) fn refresh_with_entry_metadata_and_search_resolution(
        &mut self,
        cx: &mut Context<Self>,
    ) {
        self.refresh_async_with_entry_metadata_resolution(true, cx);
    }

    pub(super) fn schedule_entry_metadata_resolution(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_trash_view() {
            return false;
        }
        self.schedule_pending_shell_shortcut_resolution(cx);
        let mut changed = self.schedule_folder_sizes(cx);
        changed |= self.schedule_repository_metadata(cx);
        changed |= self.schedule_git_entry_status(cx);
        changed
    }

    pub(super) fn clear_git_entry_status(&mut self) {
        self.git_entry_status_generation = self.git_entry_status_generation.wrapping_add(1);
        self.git_entry_status = None;
        self.git_entry_status_task = None;
        self.git_entry_status_refresh_pending = false;
        self.git_entry_status_poll_task = None;
    }

    pub(super) fn schedule_git_entry_status(&mut self, cx: &mut Context<Self>) -> bool {
        let path = self.path.clone();
        if self.is_sidebar_group_view()
            || super::media::is_media(&path)
            || super::remote_fs::is_remote(&path)
            || crate::explorer::portable_devices::is_portable_path(&path)
            || path_is_wsl_unc_root(&path)
        {
            let changed = self.git_entry_status.is_some();
            self.clear_git_entry_status();
            return changed;
        }
        if self.git_entry_status_task.is_some() {
            self.git_entry_status_refresh_pending = true;
            return false;
        }

        self.git_entry_status_generation = self.git_entry_status_generation.wrapping_add(1);
        let generation = self.git_entry_status_generation;
        let task = cx.spawn(async move |this, cx| {
            let scan_path = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move { scan_git_entry_status(&scan_path) })
                .await;
            let _ = this.update(cx, |explorer, cx| {
                if explorer.git_entry_status_generation != generation
                    || explorer.path != path
                    || explorer.is_sidebar_group_view()
                {
                    return;
                }
                let changed = explorer.git_entry_status != result;
                explorer.git_entry_status = result;
                explorer.git_entry_status_task = None;
                if explorer.git_entry_status.is_some()
                    && explorer.git_entry_status_poll_task.is_none()
                {
                    explorer.start_git_entry_status_poll(cx);
                } else if explorer.git_entry_status.is_none() {
                    explorer.git_entry_status_poll_task = None;
                }
                if explorer.git_entry_status_refresh_pending {
                    explorer.git_entry_status_refresh_pending = false;
                    explorer.schedule_git_entry_status(cx);
                }
                if changed {
                    cx.notify();
                }
            });
        });
        self.git_entry_status_task = Some(task);
        false
    }

    fn start_git_entry_status_poll(&mut self, cx: &mut Context<Self>) {
        let path = self.path.clone();
        self.git_entry_status_poll_task = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(GIT_ENTRY_STATUS_POLL_INTERVAL)
                    .await;
                let should_continue = this
                    .update(cx, |explorer, cx| {
                        if explorer.path != path
                            || explorer.is_sidebar_group_view()
                            || explorer.git_entry_status.is_none()
                        {
                            return false;
                        }
                        explorer.schedule_git_entry_status(cx);
                        true
                    })
                    .unwrap_or(false);
                if !should_continue {
                    break;
                }
            }
        }));
    }

    pub(super) fn clear_repository_metadata(&mut self) -> bool {
        self.repository_metadata_task = None;
        let had_summary = self.codebase_summary.take().is_some();
        let had_status = self.git_status.take().is_some();
        had_summary || had_status
    }

    fn schedule_repository_metadata(&mut self, cx: &mut Context<Self>) -> bool {
        let path = self.path.clone();
        if super::media::is_media(&path)
            || super::remote_fs::is_remote(&path)
            || crate::explorer::portable_devices::is_portable_path(&path)
            || path_is_wsl_unc_root(&path)
        {
            return self.clear_repository_metadata();
        }

        let generation = self.directory_load_generation;
        let probe_path = path.clone();
        #[cfg(test)]
        let wait = self.pause_repository_discovery.take();
        let probe = cx.background_executor().spawn(async move {
            #[cfg(test)]
            if let Some(wait) = wait {
                let _ = wait.await;
            }
            find_git_repository_root(&probe_path)
        });
        self.repository_metadata_task = Some(cx.spawn(async move |this, cx| {
            let root = probe.await;
            let current = this.update(cx, |view, cx| {
                if !view.is_current_directory_load(&path, generation) {
                    return false;
                }
                let Some(root) = root.as_ref() else {
                    if view.clear_repository_metadata() {
                        cx.notify();
                    }
                    return false;
                };
                if view.discard_other_repository_metadata(root) {
                    cx.notify();
                }
                true
            });
            if !matches!(current, Ok(true)) {
                return;
            }
            let Some(root) = root else { return };

            // Publish branch status independently of the codebase scan.
            let status_path = path.clone();
            let status = cx
                .background_executor()
                .spawn(async move { scan_git_repository_status(&status_path) });
            let summary_path = path.clone();
            let summary = cx
                .background_executor()
                .spawn(async move { codebase_summary_for_repository(root, &summary_path) });
            let mut status_cx = cx.clone();
            futures::join!(
                async {
                    let status = status.await;
                    let _ = this.update(&mut status_cx, |view, cx| {
                        if view.is_current_directory_load(&path, generation)
                            && view.git_status != status
                        {
                            view.git_status = status;
                            cx.notify();
                        }
                    });
                },
                async {
                    let summary = Some(summary.await);
                    let _ = this.update(cx, |view, cx| {
                        if view.is_current_directory_load(&path, generation)
                            && view.codebase_summary != summary
                        {
                            view.codebase_summary = summary;
                            cx.notify();
                        }
                    });
                },
            );
            let _ = this.update(cx, |view, _| {
                if view.is_current_directory_load(&path, generation) {
                    view.repository_metadata_task = None;
                }
            });
        }));
        false
    }

    fn discard_other_repository_metadata(&mut self, root: &Path) -> bool {
        let mut changed = false;
        if self
            .git_status
            .as_ref()
            .is_some_and(|status| status.repo_root != root)
        {
            self.git_status = None;
            changed = true;
        }
        if self
            .codebase_summary
            .as_ref()
            .is_some_and(|summary| summary.repo_root != root)
        {
            self.codebase_summary = None;
            changed = true;
        }
        changed
    }

    fn schedule_pending_shell_shortcut_resolution(&mut self, cx: &mut Context<Self>) {
        self.shell_shortcut_resolution_generation =
            self.shell_shortcut_resolution_generation.wrapping_add(1);
        let generation = self.shell_shortcut_resolution_generation;
        let path = self.path.clone();
        if super::media::is_media(&path)
            || super::remote_fs::is_remote(&path)
            || crate::explorer::portable_devices::is_portable_path(&path)
        {
            self.shell_shortcut_resolution_task = None;
            return;
        }
        let pending_targets = self.pending_shell_shortcut_targets();

        if pending_targets.is_empty() {
            self.shell_shortcut_resolution_task = None;
            return;
        }

        let task = cx.spawn(async move |this, cx| {
            let output_task = cx.background_executor().spawn(async move {
                pending_targets
                    .into_iter()
                    .map(|(path, target)| ShellShortcutResolution {
                        path,
                        target_kind: resolve_shell_shortcut_target_kind(&target),
                    })
                    .collect::<Vec<_>>()
            });
            let resolutions = output_task.await;

            let _ = this.update(cx, |explorer, cx| {
                if explorer.apply_shortcut_batch(&path, generation, resolutions, Some(cx)) {
                    cx.notify();
                }
            });
        });
        self.shell_shortcut_resolution_task = Some(task);
    }

    pub(super) fn schedule_folder_sizes(&mut self, cx: &mut Context<Self>) -> bool {
        if self.is_trash_view() {
            return false;
        }
        self.cancel_folder_size_task();
        if !self.show_folder_size {
            return false;
        }
        if super::media::is_media(&self.path)
            || super::remote_fs::is_remote(&self.path)
            || crate::explorer::portable_devices::is_portable_path(&self.path)
            || path_is_filesystem_root(&self.path)
            || path_is_wsl_unc_root(&self.path)
        {
            return false;
        }

        let root = self.path.clone();
        let generation = self.folder_size_generation;
        let cache_session = super::image_memory::session(cx);
        let targets = self
            .all_entries
            .iter()
            .filter(|entry| entry.is_real_directory())
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        let mut missing = Vec::new();
        let mut cached = Vec::new();
        if let Some(cache) = cx.try_global::<FolderSizeCache>() {
            for path in targets {
                if let Some(size) = cache.get(&path) {
                    cached.push((path, size));
                } else {
                    missing.push(path);
                }
            }
        } else {
            missing = targets;
        }

        let changed = self.apply_folder_sizes(cached.into_iter().collect(), Some(cx));
        if missing.is_empty() {
            return changed;
        }

        let cancel = Arc::new(AtomicBool::new(false));
        self.folder_size_started = Instant::now();
        self.folder_size_cancel = Some(cancel.clone());
        let (calculation_tx, calculation_rx) = mpsc::channel();
        let task = cx.spawn(async move |this, cx| {
            let calculation_root = root.clone();
            let calculation_task = cx.background_executor().spawn({
                let cancel = cancel.clone();
                async move {
                    calculate_folder_sizes(&calculation_root, missing, cancel, |calculation| {
                        let _ = calculation_tx.send(calculation);
                    })
                }
            });
            let calculation_task = calculation_task.fuse();
            futures::pin_mut!(calculation_task);

            loop {
                Self::drain_folder_size_calculations(
                    &this,
                    cx,
                    &calculation_rx,
                    &root,
                    generation,
                    cache_session,
                );
                futures::select! {
                    _ = calculation_task => break,
                    _ = cx.background_executor().timer(FOLDER_SIZE_PROGRESS_INTERVAL).fuse() => {}
                }
            }

            while Self::drain_folder_size_calculations(
                &this,
                cx,
                &calculation_rx,
                &root,
                generation,
                cache_session,
            ) {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(1))
                    .await;
            }

            let _ = this.update(cx, |explorer, _| {
                if explorer.folder_size_generation == generation {
                    explorer.folder_size_cancel = None;
                    explorer.folder_size_task = None;
                }
            });
        });
        self.folder_size_task = Some(task);
        changed
    }

    fn drain_folder_size_calculations(
        this: &gpui::WeakEntity<Self>,
        cx: &mut gpui::AsyncApp,
        calculation_rx: &mpsc::Receiver<FolderSizeCalculation>,
        root: &Path,
        generation: u64,
        cache_session: u64,
    ) -> bool {
        const BATCH: usize = 2048;
        let calculations: Vec<_> = calculation_rx.try_iter().take(BATCH).collect();
        let full = calculations.len() == BATCH;
        if calculations.is_empty() {
            return false;
        }
        let _ = this.update(cx, |explorer, cx| {
            if super::image_memory::session(cx) != cache_session {
                return;
            }
            if explorer.apply_folder_size_calculations(root, generation, calculations, cx) {
                cx.notify();
            }
        });
        full
    }

    fn apply_folder_size_calculations(
        &mut self,
        root: &Path,
        generation: u64,
        calculations: Vec<FolderSizeCalculation>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.path != root || self.folder_size_generation != generation || !self.show_folder_size
        {
            return false;
        }

        // Completed children can seed the next listing, but must not
        // trigger a scan or re-sort of the current rows.
        let rows = calculations
            .iter()
            .filter(|c| c.path.parent() == Some(root))
            .map(|c| (c.path.clone(), c.size))
            .collect();
        if let Some(cache) = cx.try_global::<FolderSizeCache>() {
            cache.insert_batch(
                root,
                calculations.into_iter().map(|c| (c.path, c.size)),
                self.folder_size_started,
                Instant::now(),
            );
        }
        self.apply_folder_sizes(rows, Some(cx))
    }

    fn cancel_folder_size_task(&mut self) {
        self.folder_size_generation = self.folder_size_generation.wrapping_add(1);
        if let Some(cancel) = self.folder_size_cancel.take() {
            cancel.store(true, Ordering::Relaxed);
        }
        self.folder_size_task = None;
    }

    fn invalidate_current_folder_size_cache(&self, cx: &mut Context<Self>) {
        if let Some(cache) = cx.try_global::<FolderSizeCache>() {
            cache.invalidate(&self.path);
        }
    }

    #[cfg(test)]
    fn apply_folder_size(&mut self, path: &Path, size: u64) -> bool {
        self.apply_folder_sizes(HashMap::from([(path.to_owned(), size)]), None)
    }

    fn apply_folder_sizes(
        &mut self,
        sizes: HashMap<PathBuf, u64>,
        cx: Option<&mut Context<Self>>,
    ) -> bool {
        if sizes.is_empty() {
            return false;
        }
        let mut changed = false;
        for entry in Arc::make_mut(&mut self.all_entries).iter_mut().chain(
            self.entries
                .iter_mut()
                .filter(|_| !self.search.recursive_results_active),
        ) {
            if let Some(size) = sizes.get(&entry.path) {
                changed |= entry.set_folder_size(Some(*size));
            }
        }
        if changed
            && (self.listing_task.is_some()
                || self
                    .active_visible_file_sort()
                    .is_some_and(|sort| sort.column == FileSortColumn::Size))
            && cx.is_some_and(|cx| self.schedule_listing(cx))
        {
            return true;
        }
        if changed
            && self
                .active_visible_file_sort()
                .is_some_and(|sort| sort.column == FileSortColumn::Size)
        {
            if self.search.recursive_results_active {
                self.apply_visible_file_sort_preserving_selection();
            } else {
                self.apply_file_sort_preserving_selection();
            }
        }
        changed
    }

    fn clear_folder_sizes(&mut self) -> bool {
        let mut changed =
            clear_folder_sizes_in_entries(Arc::make_mut(&mut self.all_entries).as_mut_slice());
        if !self.search.recursive_results_active {
            changed |= clear_folder_sizes_in_entries(&mut self.entries);
        }
        if changed
            && self
                .active_visible_file_sort()
                .is_some_and(|sort| sort.column == FileSortColumn::Size)
        {
            if self.search.recursive_results_active {
                self.apply_visible_file_sort_preserving_selection();
            } else {
                self.apply_file_sort_preserving_selection();
            }
        }
        changed
    }

    fn pending_shell_shortcut_targets(&self) -> Vec<(PathBuf, PathBuf)> {
        self.all_entries
            .iter()
            .filter_map(FileEntry::pending_shell_shortcut_target)
            .collect()
    }

    #[cfg(test)]
    pub(super) fn apply_shell_shortcut_resolutions(
        &mut self,
        path: &Path,
        generation: u64,
        resolutions: Vec<ShellShortcutResolution>,
    ) -> bool {
        self.apply_shortcut_batch(path, generation, resolutions, None)
    }

    fn apply_shortcut_batch(
        &mut self,
        path: &Path,
        generation: u64,
        resolutions: Vec<ShellShortcutResolution>,
        cx: Option<&mut Context<Self>>,
    ) -> bool {
        if self.path != path || self.shell_shortcut_resolution_generation != generation {
            return false;
        }

        let selected_paths = self.selected_paths();
        let mut changed = false;
        let targets: HashMap<_, _> = resolutions
            .into_iter()
            .map(|r| (r.path, r.target_kind))
            .collect();
        for entry in Arc::make_mut(&mut self.all_entries)
            .iter_mut()
            .chain(&mut self.entries)
        {
            if let Some(kind) = targets.get(&entry.path) {
                entry.resolve_shell_shortcut_target_kind(*kind);
                changed = true;
            }
        }
        if changed {
            self.invalidate_visible_entries();
            if cx.is_some_and(|cx| self.schedule_listing(cx)) {
                return true;
            }
            if self.active_visible_file_sort().is_some() {
                self.apply_file_sort();
            }
            self.restore_selection_from_paths(&selected_paths);
        }

        changed
    }

    pub(super) fn emit_filesystem_changed(&self, cx: &mut Context<Self>) {
        cx.set_global(super::trash_ui::TrashRevision(super::trash::revision()));
        cx.emit(ExplorerViewEvent::FilesystemChanged);
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    pub(super) fn set_shared_chrome_hosted(&mut self, hosted: bool) {
        self.shared_chrome_hosted = hosted;
    }

    pub(super) fn restart_directory_watcher(&mut self, cx: &mut Context<Self>) -> bool {
        self.directory_watch_generation = self.directory_watch_generation.wrapping_add(1);
        let generation = self.directory_watch_generation;
        let started = Instant::now();
        let refresh_driver = ExplorerFs::new().refresh_driver(&self.path);
        self.directory_watcher = match refresh_driver {
            ExplorerRefreshDriver::Manual => None,
            ExplorerRefreshDriver::Notify => {
                DirectoryWatcher::start(self.path.clone(), generation, cx)
            }
            ExplorerRefreshDriver::Poll => {
                DirectoryWatcher::start_polling(self.path.clone(), generation, cx)
            }
            ExplorerRefreshDriver::Events => {
                DirectoryWatcher::start_portable_events(self.path.clone(), generation, cx)
            }
        };
        let ok = self.directory_watcher.is_some();
        crate::debug_options::log_nav_timing(
            started.elapsed(),
            format_args!(
                "watcher.restart path={:?} driver={refresh_driver:?} ok={ok}",
                self.path
            ),
        );
        ok
    }

    fn start_device_catalog_tasks(&mut self, cx: &mut Context<Self>) {
        #[cfg(feature = "benchmarks")]
        if crate::performance::config_root().is_some() && !crate::performance::startup::is_active()
        {
            return;
        }
        self.start_remote_events(cx);
        #[cfg(not(test))]
        {
            SidebarCatalog::start(cx);
            self.apply_sidebar_catalog(cx);
            cx.observe_global::<SidebarCatalog>(|view, cx| view.apply_sidebar_catalog(cx))
                .detach();
        }
    }

    #[cfg(not(test))]
    fn apply_sidebar_catalog(&mut self, cx: &mut Context<Self>) {
        let catalog = cx.global::<SidebarCatalog>();
        let sections = catalog.sections(&self.sidebar_settings);
        let disconnected = (!self.is_sidebar_group_view())
            .then(|| crate::explorer::portable_devices::device_root_for_path(&self.path))
            .flatten()
            .filter(|root| catalog.device_disconnected(root));
        if sections != self.sidebar_sections {
            self.replace_sidebar_sections(sections);
            if self.is_sidebar_group_view() {
                self.rebuild_active_sidebar_group_items(true);
                self.schedule_sidebar_group_capacities(cx);
            }
            cx.notify();
        }
        if let Some(root) = disconnected {
            self.redirect_after_mounted_volume_ejected_with_watcher(&root, cx);
        }
    }

    pub(super) fn tab_label(&self) -> String {
        if self.is_trash_view() {
            return super::trash::label().into();
        }
        self.active_sidebar_group()
            .map(sidebar_group_label)
            .map(str::to_owned)
            .or_else(|| crate::explorer::archive_fs::display_name_for_path(&self.path))
            .unwrap_or_else(|| tab_label_for_path(&self.path))
    }

    pub(super) fn has_active_mutating_operation(&self) -> bool {
        self.undo_pending
            || self.pending_trash_task.is_some()
            || self.rename_pending
            || self.transfer_count != 0
            || self.active_remote_delete.is_some()
    }

    pub(super) fn has_background_operation(&self) -> bool {
        self.has_active_mutating_operation()
            || self.archive_copy_task.is_some()
            || self.network_connection_is_working()
    }

    pub(super) fn has_active_downloads(&self) -> bool {
        self.download_notice_rows
            .iter()
            .any(|row| row.status.is_active())
    }

    pub(super) fn active_drop_indicator(&self) -> Option<DropIndicator> {
        self.active_drop_indicator.clone()
    }

    pub(super) fn begin_sidebar_resize(&mut self, pointer_x: f32) {
        self.sidebar_resize_drag = Some(SidebarResizeDrag {
            start_pointer_x: pointer_x,
            start_width: self.sidebar_width,
        });
    }

    pub(super) fn update_sidebar_resize(&mut self, pointer_x: f32) -> bool {
        let Some(drag) = self.sidebar_resize_drag else {
            return false;
        };

        let width = sidebar_width_for_drag(drag.start_width, pointer_x - drag.start_pointer_x);
        if (self.sidebar_width - width).abs() <= f32::EPSILON {
            return false;
        }

        self.sidebar_width = width;
        true
    }

    pub(super) fn finish_sidebar_resize(&mut self) -> Option<u32> {
        self.sidebar_resize_drag.take()?;
        Some(normalized_sidebar_width_f32(self.sidebar_width).round() as u32)
    }

    pub(super) fn reset_sidebar_width(&mut self) -> u32 {
        self.sidebar_resize_drag = None;
        self.sidebar_width = crate::settings::SIDEBAR_DEFAULT_WIDTH as f32;
        crate::settings::SIDEBAR_DEFAULT_WIDTH
    }

    pub(super) fn file_column_width(&self, kind: FileColumnKind) -> f32 {
        crate::explorer::columns::file_column_width(&self.file_columns, kind)
    }

    pub(super) fn minimum_file_columns_width(&self) -> f32 {
        crate::explorer::columns::minimum_file_columns_width(&self.file_columns)
            + if self.is_trash_view() { 250.0 } else { 0.0 }
    }

    pub(super) fn effective_name_column_width(&self, viewport_width: f32) -> f32 {
        crate::explorer::columns::effective_name_column_width(
            viewport_width - if self.is_trash_view() { 250.0 } else { 0.0 },
            &self.file_columns,
        )
    }

    pub(super) fn name_column_is_manual_width(&self) -> bool {
        self.file_columns.name_width.is_some()
    }

    pub(super) fn header_file_sort(&self) -> Option<FileSortSettings> {
        if self
            .trash_view
            .as_ref()
            .is_some_and(|s| s.location_sort.is_some())
        {
            return None;
        }
        if self.search.recursive_results_active {
            self.recursive_file_sort_override
        } else {
            Some(self.file_sort)
        }
    }

    #[cfg(test)]
    pub(super) fn sort_entries_from_header(&mut self, column: FileSortColumn) -> FileSortSettings {
        self.sort_header(column, None)
    }

    pub(super) fn sort_header(
        &mut self,
        column: FileSortColumn,
        cx: Option<&mut Context<Self>>,
    ) -> FileSortSettings {
        let direction = match self.header_file_sort() {
            Some(current) if current.column == column => toggle_sort_direction(current.direction),
            _ => SortDirection::Ascending,
        };
        let sort = FileSortSettings { column, direction };
        self.apply_sort_settings(sort, cx);
        sort
    }

    pub(super) fn active_sort_direction(&self) -> Option<SortDirection> {
        self.header_file_sort()
            .map(|sort| sort.direction)
            .or_else(|| self.trash_view.as_ref()?.location_sort)
    }

    pub(super) fn set_sort_direction(&mut self, direction: SortDirection, cx: &mut Context<Self>) {
        if let Some(mut sort) = self.header_file_sort() {
            if sort.direction != direction {
                sort.direction = direction;
                self.apply_sort_settings(sort, Some(cx));
                self.persist_view_sort(sort, cx);
            }
        } else if let Some(state) = self.trash_view.as_mut()
            && state
                .location_sort
                .is_some_and(|current| current != direction)
        {
            state.location_sort = Some(direction);
            self.apply_trash_location_sort();
        }
    }

    fn apply_sort_settings(&mut self, sort: FileSortSettings, cx: Option<&mut Context<Self>>) {
        if let Some(state) = self.trash_view.as_mut() {
            state.location_sort = None;
        }
        if self.search.recursive_results_active {
            self.recursive_file_sort_override = Some(sort);
        } else {
            self.file_sort = sort;
        }
        if !cx.is_some_and(|cx| {
            self.request_index_rows(super::search::Demand::Sort, cx) || self.schedule_listing(cx)
        }) {
            self.apply_file_sort_preserving_selection();
        }
    }

    pub(super) fn schedule_listing(&mut self, cx: &mut Context<Self>) -> bool {
        self.listing_task = None;
        let recursive = self.search.recursive_results_active;
        let source = if recursive {
            &self.entries
        } else {
            &self.all_entries
        };
        if source.len() < BACKGROUND_LISTING_THRESHOLD
            || self.is_trash_view()
            || self.is_sidebar_group_view()
        {
            return false;
        }
        let Some(sort) = self.active_visible_file_sort() else {
            return false;
        };
        let query = self.listing_query().to_owned();
        // Share the immutable directory snapshot. Repeated edits must not
        // duplicate every path and file name on the foreground executor.
        let snapshot = if recursive {
            Arc::new(self.entries.clone())
        } else {
            self.all_entries.clone()
        };
        let revision = self.visible_entries_revision;
        let location = self.path.clone();
        self.listing_task = Some(cx.spawn(async move |this, cx| {
            let (entries, visible) = cx
                .background_executor()
                .spawn(async move {
                    let mut entries = Arc::unwrap_or_clone(snapshot);
                    if recursive {
                        sort_entries(&mut entries, sort);
                        (Vec::new(), entries)
                    } else {
                        let visible = PreparedRows::build(&mut entries, sort, query).visible;
                        (entries, visible)
                    }
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.listing_task = None;
                if view.path != location
                    || view.visible_entries_revision != revision
                    || view.active_visible_file_sort() != Some(sort)
                    || view.search.recursive_results_active != recursive
                {
                    return;
                }
                let all_selected = view.entries.len() == view.selection.selected_indices.len()
                    && (recursive || view.all_entries.len() == view.entries.len())
                    && view.pending_deleted_paths.is_empty()
                    && visible.len() == view.entries.len();
                let selected = (!all_selected).then(|| view.selected_paths());
                let previous_all =
                    (!recursive).then(|| std::mem::replace(&mut view.all_entries, entries.into()));
                let previous = std::mem::replace(&mut view.entries, visible);
                cx.background_executor()
                    .spawn(async move {
                        drop((previous_all, previous));
                    })
                    .detach();
                view.filter_pending_deleted_entries();
                view.invalidate_visible_entries();
                if let Some(selected) = selected {
                    view.restore_selection_from_paths(&selected);
                } else {
                    view.cancel_pending_click_rename();
                }
                cx.notify();
            });
        }));
        true
    }

    fn apply_file_sort_preserving_selection(&mut self) {
        let selected_paths = self.selected_paths();
        self.apply_file_sort();
        self.restore_selection_from_paths(&selected_paths);
    }

    fn apply_visible_file_sort_preserving_selection(&mut self) {
        let selected_paths = self.selected_paths();
        if let Some(sort) = self.active_visible_file_sort() {
            sort_entries(&mut self.entries, sort);
            self.invalidate_visible_entries();
        }
        self.restore_selection_from_paths(&selected_paths);
    }

    fn apply_file_sort(&mut self) {
        self.invalidate_visible_entries();
        if self.search.recursive_results_active {
            if let Some(sort) = self.recursive_file_sort_override {
                sort_entries(&mut self.entries, sort);
            }
            return;
        }

        sort_entries(
            Arc::make_mut(&mut self.all_entries).as_mut_slice(),
            self.file_sort,
        );
        if self.search_is_active() {
            self.entries = filtered_entries(&self.all_entries, self.search_query());
        } else {
            self.entries = self.all_entries.to_vec();
        }
        self.filter_pending_deleted_entries();
    }

    pub(super) fn filter_pending_deleted_entries(&mut self) -> bool {
        if self.pending_deleted_paths.is_empty() {
            return false;
        }

        let previous_len = self.entries.len();
        let deleted: std::collections::HashSet<_> = self.pending_deleted_paths.iter().collect();
        self.entries.retain(|entry| !deleted.contains(&entry.path));
        let changed = self.entries.len() != previous_len;
        if changed {
            self.invalidate_visible_entries();
        }
        changed
    }

    /// Call after replacing, reordering, or changing the identity of visible entries.
    /// Metadata-only changes need this if they affect sorting or displayed names.
    pub(super) fn invalidate_visible_entries(&mut self) {
        self.visible_entries_revision = self.visible_entries_revision.wrapping_add(1);
    }

    fn active_visible_file_sort(&self) -> Option<FileSortSettings> {
        if self.search.recursive_results_active {
            self.recursive_file_sort_override
        } else {
            Some(self.file_sort)
        }
    }

    pub(super) fn begin_name_column_resize(&mut self, pointer_x: f32, start_width: f32) {
        self.file_column_resize_drag = Some(FileColumnResizeDrag {
            target: FileColumnResizeTarget::Name,
            start_pointer_x: pointer_x,
            start_width,
        });
    }

    pub(super) fn begin_file_column_resize(&mut self, kind: FileColumnKind, pointer_x: f32) {
        self.file_column_resize_drag = Some(FileColumnResizeDrag {
            target: FileColumnResizeTarget::Column(kind),
            start_pointer_x: pointer_x,
            start_width: self.file_column_width(kind),
        });
    }

    pub(super) fn update_file_column_resize(&mut self, pointer_x: f32) -> bool {
        let Some(drag) = self.file_column_resize_drag else {
            return false;
        };

        let raw_width = (drag.start_width + pointer_x - drag.start_pointer_x)
            .round()
            .max(0.0) as u32;
        let width = match drag.target {
            FileColumnResizeTarget::Name => {
                crate::settings::normalized_name_column_width(raw_width)
            }
            FileColumnResizeTarget::Column(_) => {
                crate::settings::normalized_file_column_width(raw_width)
            }
        };
        let current_width = match drag.target {
            FileColumnResizeTarget::Name => self.file_columns.name_width.unwrap_or_else(|| {
                crate::settings::normalized_name_column_width(
                    drag.start_width.round().max(0.0) as u32
                )
            }),
            FileColumnResizeTarget::Column(kind) => self
                .file_columns
                .widths
                .get(&kind)
                .copied()
                .unwrap_or_else(|| crate::settings::default_file_column_width(kind)),
        };
        if current_width == width {
            return false;
        }

        match drag.target {
            FileColumnResizeTarget::Name => self.file_columns.name_width = Some(width),
            FileColumnResizeTarget::Column(kind) => {
                self.file_columns.widths.insert(kind, width);
            }
        }
        true
    }

    pub(super) fn finish_file_column_resize(&mut self) -> Option<FileColumnResizeResult> {
        let drag = self.file_column_resize_drag.take()?;
        match drag.target {
            FileColumnResizeTarget::Name => {
                let width = self.file_columns.name_width.unwrap_or_else(|| {
                    crate::settings::normalized_name_column_width(
                        drag.start_width.round().max(0.0) as u32
                    )
                });
                Some(FileColumnResizeResult::Name(
                    crate::settings::normalized_name_column_width(width),
                ))
            }
            FileColumnResizeTarget::Column(kind) => {
                let width = self
                    .file_columns
                    .widths
                    .get(&kind)
                    .copied()
                    .unwrap_or_else(|| crate::settings::default_file_column_width(kind));
                Some(FileColumnResizeResult::Column(
                    kind,
                    crate::settings::normalized_file_column_width(width),
                ))
            }
        }
    }

    pub(super) fn reset_name_column_width(&mut self) {
        self.file_column_resize_drag = None;
        self.file_columns.name_width = None;
    }

    pub(super) fn reset_file_column_width(
        &mut self,
        kind: FileColumnKind,
    ) -> (FileColumnKind, u32) {
        self.file_column_resize_drag = None;
        let width = crate::settings::default_file_column_width(kind);
        self.file_columns.widths.insert(kind, width);
        (kind, width)
    }

    pub(super) fn reorder_file_column(
        &mut self,
        dragged: FileColumnKind,
        target: FileColumnKind,
        before: bool,
    ) -> bool {
        crate::settings::reorder_file_column_in_settings(
            &mut self.file_columns,
            dragged,
            target,
            before,
        )
    }

    pub(super) fn prepare_for_tab_close(&mut self, cx: &mut Context<Self>) {
        self.cancel_pending_transfer_reveal();
        self.icon_demand = Default::default();
        self.rendered_image_leases.borrow_mut().clear();
        self.resource_image_leases.borrow_mut().clear();
        self.animated_hover_image_cache = None;
        self.cancel_image_thumbnail_extraction(cx);
        self.cancel_video_hover_preview(cx);
        self.cancel_text_hover_preview();
        self.cancel_active_rename();
        self.cancel_address_bar_edit();
        self.finish_search_edit();
        self.close_context_menu();
        self.cancel_mouse_selection_drag();
        self.sidebar_resize_drag = None;
        self.file_column_resize_drag = None;
        self.clear_drop_indicator();
        self.pending_permanent_delete = None;
        self.pending_trash = None;
        self.pending_drop_task = None;
        self.archive_open_task = None;
        self.listing_task = None;
        self.open_with_task = None;

        if !self.has_active_mutating_operation()
            && !self.has_active_downloads()
            && let Some(handle) = self.active_dialog_window.take()
        {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }

        self.directory_watcher = None;
    }
}

#[cfg(test)]
fn thumbnail_source_policy_for_path(path: &Path, remote_thumbnails: bool) -> ThumbnailSourcePolicy {
    thumbnail_source_policy_for_remote(path_is_remote_drive(path), remote_thumbnails)
}

fn thumbnail_source_policy_for_remote(
    directory_is_remote: bool,
    remote_thumbnails: bool,
) -> ThumbnailSourcePolicy {
    if directory_is_remote && !remote_thumbnails {
        ThumbnailSourcePolicy::CacheOnly
    } else {
        ThumbnailSourcePolicy::ReadSource
    }
}

pub(super) fn normalized_sidebar_width_f32(width: f32) -> f32 {
    if width.is_finite() {
        width.max(crate::settings::SIDEBAR_MIN_WIDTH as f32)
    } else {
        crate::settings::SIDEBAR_DEFAULT_WIDTH as f32
    }
}

pub(super) fn sidebar_width_for_drag(start_width: f32, pointer_delta_x: f32) -> f32 {
    normalized_sidebar_width_f32(start_width + pointer_delta_x)
}

#[cfg(test)]
fn test_explorer_settings() -> ExplorerSettings {
    let mut settings = ExplorerSettings::default();
    settings.view.sort = FileSortSettings {
        column: FileSortColumn::Name,
        direction: SortDirection::Ascending,
    };
    settings
}

#[derive(Clone, Copy, Debug)]
pub(super) struct ReloadMode {
    pub(super) cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy,
    pub(super) preserve_selection: bool,
    pub(super) rebuild_sidebar: bool,
    pub(super) preserve_context_menu: bool,
}

pub(super) fn tab_label_for_path(path: &Path) -> String {
    if super::trash::is_root(path) {
        return super::trash::label().into();
    }
    if let Some(name) = super::media::display_name(path) {
        return name;
    }
    if let Some(location) = super::remote_fs::RemoteLocation::from_provider(path) {
        return location.tab_label();
    }
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| {
            let display = path.display().to_string();
            if display.is_empty() {
                ".".to_owned()
            } else {
                display
            }
        })
}

impl ExplorerView {
    pub(super) fn clear_operation_notice(&mut self) {
        self.operation_notice = None;
    }

    pub(super) fn set_error_notice(&mut self, text: impl Into<String>) {
        self.operation_notice = Some(OperationNotice::error(text));
    }

    pub(super) fn set_info_notice(&mut self, text: impl Into<String>) {
        self.operation_notice = Some(OperationNotice::info(text));
    }

    #[allow(dead_code)]
    pub(super) fn set_success_notice(&mut self, text: impl Into<String>) {
        self.operation_notice = Some(OperationNotice::success(text));
    }

    pub(super) fn is_directory_loading(&self) -> bool {
        self.loading_path.as_deref() == Some(self.path.as_path())
            && (self.directory_load_task.is_some() || self.network_connection_is_working())
    }

    pub(super) fn should_show_empty_folder_message(&self) -> bool {
        self.all_entries.is_empty() && self.read_error.is_none() && !self.is_directory_loading()
    }

    pub(super) fn network_connection_is_working(&self) -> bool {
        #[cfg(target_os = "windows")]
        {
            self.network_connect_task.is_some()
        }

        #[cfg(not(target_os = "windows"))]
        {
            false
        }
    }

    pub(super) fn content_branch(&self) -> ExplorerContentBranch {
        if self.read_error.is_some() {
            ExplorerContentBranch::Error
        } else if self.recursive_search_is_working() {
            ExplorerContentBranch::SearchWorking
        } else if self.is_directory_loading()
            && (self.hide_live_entries_during_load
                || (self.all_entries.is_empty() && self.entries.is_empty()))
        {
            ExplorerContentBranch::Loading
        } else if self.should_show_empty_folder_message() {
            ExplorerContentBranch::Empty
        } else if self.entries.is_empty() && self.search_is_active() {
            ExplorerContentBranch::NoSearchMatches
        } else {
            ExplorerContentBranch::List
        }
    }
}

impl ExplorerView {
    pub(super) fn select_view_mode(&mut self, view_mode: FileViewMode, cx: &mut Context<Self>) {
        if self.folder_view_enabled(cx) {
            self.edit_folder_view(cx, |view| view.mode = Some(view_mode));
            return;
        }
        self.view_mode_selection = ViewModeSelection::Manual;
        if self.is_trash_view() {
            self.set_active_view_mode(view_mode);
            cx.notify();
            return;
        }
        self.base_view_mode = view_mode;
        self.set_active_view_mode(view_mode);
        crate::settings::set_view_mode(view_mode, cx);
    }

    fn apply_automatic_view_mode(&mut self) -> bool {
        let view_mode = effective_view_mode_for_entries(
            &self.all_entries,
            self.base_view_mode,
            self.media_view_mode,
            self.remote_media_view_mode,
            self.directory_is_remote,
        );
        self.set_active_view_mode(view_mode)
    }

    fn set_active_view_mode(&mut self, view_mode: FileViewMode) -> bool {
        if self.view_mode == view_mode {
            return false;
        }

        self.scroll_to_top();
        self.horizontal_scrollbar_drag = None;
        self.view_mode = view_mode;
        true
    }
}

fn effective_view_mode_for_entries(
    entries: &[FileEntry],
    base_view_mode: FileViewMode,
    media_view_mode: FileViewMode,
    remote_media_view_mode: FileViewMode,
    directory_is_remote: bool,
) -> FileViewMode {
    if directory_is_media_majority(entries) {
        if directory_is_remote {
            remote_media_view_mode
        } else {
            media_view_mode
        }
    } else {
        base_view_mode
    }
}

fn directory_is_media_majority(entries: &[FileEntry]) -> bool {
    let media_entries = entries
        .iter()
        .filter(|entry| !entry.is_directory_like())
        .filter(|entry| super::icons::file_path_counts_for_media_view(&entry.path))
        .count();

    (media_entries as u128) * 4 > (entries.len() as u128) * 3
}

fn toggle_sort_direction(direction: SortDirection) -> SortDirection {
    match direction {
        SortDirection::Ascending => SortDirection::Descending,
        SortDirection::Descending => SortDirection::Ascending,
    }
}

fn clear_folder_sizes_in_entries(entries: &mut [FileEntry]) -> bool {
    entries.iter_mut().fold(false, |changed, entry| {
        entry.set_folder_size(None) || changed
    })
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::explorer::test_support::{TempDir, test_view_entity_at_path};
    use git2::{Repository, Signature};

    #[gpui::test]
    fn git_entry_status_poll_detects_external_git_and_file_changes(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let repo = Repository::init(temp.path()).unwrap();
        repo.set_head("refs/heads/main").unwrap();
        let file = temp.path().join("file.txt");
        std::fs::write(&file, "new").unwrap();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.schedule_git_entry_status(cx);
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.git_entry_status.as_ref().unwrap().markers.get(&file),
                Some(&super::super::git_status::GitEntryMarker::New)
            );
        });

        let mut index = repo.index().unwrap();
        index.add_path(Path::new("file.txt")).unwrap();
        index.write().unwrap();
        let tree = repo.find_tree(index.write_tree().unwrap()).unwrap();
        let signature = Signature::now("Explorer Tests", "explorer@example.com").unwrap();
        repo.commit(Some("HEAD"), &signature, &signature, "initial", &tree, &[])
            .unwrap();
        cx.executor().advance_clock(GIT_ENTRY_STATUS_POLL_INTERVAL);
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(
                !view
                    .git_entry_status
                    .as_ref()
                    .unwrap()
                    .markers
                    .contains_key(&file)
            );
        });

        std::fs::write(&file, "edited").unwrap();
        cx.executor().advance_clock(GIT_ENTRY_STATUS_POLL_INTERVAL);
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.git_entry_status.as_ref().unwrap().markers.get(&file),
                Some(&super::super::git_status::GitEntryMarker::Changed)
            );
        });
    }

    #[gpui::test]
    fn git_entry_status_discards_scan_after_navigation(cx: &mut gpui::TestAppContext) {
        let repo_dir = TempDir::new();
        let destination = TempDir::new();
        let _repo = Repository::init(repo_dir.path()).unwrap();
        std::fs::write(repo_dir.path().join("new.txt"), "new").unwrap();
        let (view, cx) = test_view_entity_at_path(cx, repo_dir.path().to_path_buf());
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.schedule_git_entry_status(cx);
                view.navigate_to_directory_with_watcher(
                    destination.path().to_path_buf(),
                    crate::explorer::navigation::HistoryMode::Record,
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.path, destination.path());
            assert!(view.git_entry_status.is_none());
            assert!(view.git_entry_status_poll_task.is_none());
        });
    }
    use crate::explorer::entry::{DirectoryLinkKind, EntryKind, FileEntry};
    use gpui::AppContext;
    use std::path::{Path, PathBuf};

    fn test_pending_shell_shortcut(path: &str, target: &str) -> FileEntry {
        FileEntry {
            regular_file: false,
            path: PathBuf::from(path),
            name: path.to_owned(),
            kind: EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from(target),
                target_kind: ShellShortcutTargetKind::Pending,
            }),
            modified: None,
            size: Some(1),
        }
    }

    fn test_file(name: &str) -> FileEntry {
        FileEntry::test(name, false, Some(1), None)
    }

    fn test_folder(name: &str) -> FileEntry {
        FileEntry::test(name, true, None, None)
    }

    fn names(entries: &[FileEntry]) -> Vec<&str> {
        entries.iter().map(|entry| entry.name.as_str()).collect()
    }

    #[test]
    fn empty_directory_without_error_shows_empty_folder_message() {
        let mut view = ExplorerView::new(PathBuf::from("empty"));
        view.entries.clear();
        view.read_error = None;

        assert!(view.should_show_empty_folder_message());
    }

    #[test]
    fn active_remote_delete_is_a_mutating_background_operation() {
        let mut view = ExplorerView::new(PathBuf::from("remote-delete"));
        view.active_remote_delete = Some(RemoteDeleteState {
            progress: RemoteDeleteProgress {
                phase: crate::explorer::filesystem::RemoteDeletePhase::Deleting,
                total_items: 2,
                completed_items: 0,
                current_item: Some(PathBuf::from("one.txt")),
            },
            cancel: Arc::new(AtomicBool::new(false)),
            task: None,
        });

        assert!(view.has_active_mutating_operation());
        assert!(view.has_background_operation());
    }

    #[test]
    fn view_options_use_settings_defaults() {
        let view = ExplorerView::new_inner_with_settings(
            PathBuf::from("defaults"),
            None,
            &ExplorerSettings::default(),
        );

        assert!(view.show_dotfiles);
        assert!(!view.show_hidden_files);
        assert_eq!(view.date_format, crate::settings::DEFAULT_DATE_FORMAT);
        assert_eq!(view.filesystem_name, "Filesystem");
        assert_eq!(view.font.family, ".SystemUIFont");
        assert!(view.show_file_name_extensions);
        assert!(!view.show_folder_size);
        assert!(view.resolve_icons);
        assert_eq!(view.base_view_mode, crate::settings::FileViewMode::Details);
        assert_eq!(
            view.media_view_mode,
            crate::settings::FileViewMode::LargeIcons
        );
        assert_eq!(
            view.remote_media_view_mode,
            crate::settings::FileViewMode::Details
        );
        assert_eq!(view.view_mode, crate::settings::FileViewMode::Details);
        assert_eq!(view.view_mode_selection, ViewModeSelection::Automatic);
        assert_eq!(view.search_mode, crate::settings::SearchMode::Detailed);
        assert!(!view.directory_is_remote);
        assert!(!view.remote_thumbnails);
        assert_eq!(
            view.sidebar_width,
            crate::settings::SIDEBAR_DEFAULT_WIDTH as f32
        );
        assert!(!view.sidebar_auto_hide_expanded);
        assert_eq!(view.file_sort, crate::settings::FileSortSettings::default());
        assert_eq!(view.open_utility_menu, None);
        assert!(view.directory_watcher.is_none());
    }

    #[test]
    fn view_uses_configured_sidebar_width() {
        let view = ExplorerView::new_inner_with_settings(
            PathBuf::from("configured"),
            None,
            &ExplorerSettings {
                sidebar: crate::settings::SidebarSettings {
                    width: 320,
                    ..crate::settings::SidebarSettings::default()
                },
                ..ExplorerSettings::default()
            },
        );

        assert_eq!(view.sidebar_width, 320.0);
    }

    #[test]
    fn view_uses_configured_resolve_icons() {
        let view = ExplorerView::new_inner_with_settings(
            PathBuf::from("configured"),
            None,
            &ExplorerSettings {
                view: crate::settings::ViewSettings {
                    native_icons: false,
                    ..crate::settings::ViewSettings::default()
                },
                ..ExplorerSettings::default()
            },
        );

        assert!(!view.resolve_icons);
    }

    #[test]
    fn view_uses_configured_file_sort() {
        let sort = FileSortSettings {
            column: FileSortColumn::Size,
            direction: SortDirection::Ascending,
        };
        let view = ExplorerView::new_inner_with_settings(
            PathBuf::from("configured"),
            None,
            &ExplorerSettings {
                view: crate::settings::ViewSettings {
                    sort,
                    ..crate::settings::ViewSettings::default()
                },
                ..ExplorerSettings::default()
            },
        );

        assert_eq!(view.file_sort, sort);
    }

    #[test]
    fn apply_loaded_entries_sorts_with_active_file_sort() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.file_sort = FileSortSettings {
            column: FileSortColumn::Size,
            direction: SortDirection::Ascending,
        };

        view.apply_loaded_entries(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                preserve_selection: false,
                rebuild_sidebar: false,
                preserve_context_menu: false,
            },
            Vec::new(),
            Vec::new(),
            vec![
                FileEntry::test("large.txt", false, Some(30), None),
                FileEntry::test("small.txt", false, Some(10), None),
                FileEntry::test("medium.txt", false, Some(20), None),
            ],
        );

        assert_eq!(
            names(&view.entries),
            vec!["small.txt", "medium.txt", "large.txt"]
        );
        assert_eq!(
            names(&view.all_entries),
            vec!["small.txt", "medium.txt", "large.txt"]
        );
    }

    #[test]
    fn apply_loaded_entries_keeps_pending_deleted_paths_hidden() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.pending_deleted_paths = vec![PathBuf::from("pending.txt")];

        view.apply_loaded_entries(
            ReloadMode {
                cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                preserve_selection: false,
                rebuild_sidebar: false,
                preserve_context_menu: false,
            },
            Vec::new(),
            Vec::new(),
            vec![test_file("pending.txt"), test_file("survivor.txt")],
        );

        assert_eq!(names(&view.entries), vec!["survivor.txt"]);
        assert_eq!(
            names(&view.all_entries),
            vec!["pending.txt", "survivor.txt"]
        );
    }

    #[test]
    fn visible_entry_revision_tracks_load_sort_and_deletion_but_not_unchanged_refresh() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        let entries = vec![
            FileEntry::test("a.txt", false, Some(1), None),
            FileEntry::test("b.txt", false, Some(2), None),
        ];
        let mode = ReloadMode {
            cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
            preserve_selection: true,
            rebuild_sidebar: false,
            preserve_context_menu: false,
        };
        view.apply_loaded_entries(mode, Vec::new(), Vec::new(), entries.clone());
        let loaded_revision = view.visible_entries_revision;
        assert!(loaded_revision > 0);
        view.apply_loaded_entries(mode, Vec::new(), Vec::new(), entries);
        assert_eq!(view.visible_entries_revision, loaded_revision);
        view.sort_entries_from_header(FileSortColumn::Name);
        let sorted_revision = view.visible_entries_revision;
        assert!(sorted_revision > loaded_revision);
        view.pending_deleted_paths = vec![PathBuf::from("a.txt")];
        assert!(view.filter_pending_deleted_entries());
        let deleted_revision = view.visible_entries_revision;
        assert!(deleted_revision > sorted_revision);
        assert!(!view.filter_pending_deleted_entries());
        assert_eq!(view.visible_entries_revision, deleted_revision);
        view.apply_directory_load_error(io::Error::other("test error"));
        assert!(view.visible_entries_revision > deleted_revision);
        assert!(view.entries.is_empty());
    }

    #[test]
    fn header_sort_toggles_and_preserves_selection() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.file_sort = FileSortSettings::default();
        view.all_entries = vec![test_file("c.txt"), test_file("a.txt"), test_file("b.txt")].into();
        view.entries = view.all_entries.to_vec();
        view.select_single_path(Path::new("a.txt"));

        let sort = view.sort_entries_from_header(FileSortColumn::Name);

        assert_eq!(
            sort,
            FileSortSettings {
                column: FileSortColumn::Name,
                direction: SortDirection::Descending,
            }
        );
        assert_eq!(names(&view.entries), vec!["c.txt", "b.txt", "a.txt"]);
        assert_eq!(view.selected_paths(), vec![PathBuf::from("a.txt")]);
    }

    #[test]
    fn recursive_results_keep_shallow_order_until_header_sort() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.search.recursive_results_active = true;
        view.entries = vec![test_file("a.txt"), test_file("c.txt"), test_file("b.txt")];

        assert_eq!(view.header_file_sort(), None);
        assert_eq!(names(&view.entries), vec!["a.txt", "c.txt", "b.txt"]);

        let sort = view.sort_entries_from_header(FileSortColumn::Name);

        assert_eq!(
            sort,
            FileSortSettings {
                column: FileSortColumn::Name,
                direction: SortDirection::Ascending,
            }
        );
        assert_eq!(view.header_file_sort(), Some(sort));
        assert_eq!(names(&view.entries), vec!["a.txt", "b.txt", "c.txt"]);
    }

    #[test]
    fn view_uses_configured_view_mode() {
        let view = ExplorerView::new_inner_with_settings(
            PathBuf::from("configured"),
            None,
            &ExplorerSettings {
                view: crate::settings::ViewSettings {
                    mode: crate::settings::FileViewMode::LargeIcons,
                    ..crate::settings::ViewSettings::default()
                },
                ..ExplorerSettings::default()
            },
        );

        assert_eq!(view.view_mode, crate::settings::FileViewMode::LargeIcons);
    }

    #[test]
    fn directory_media_majority_is_strict_and_counts_folders() {
        assert!(!directory_is_media_majority(&[]));
        assert!(!directory_is_media_majority(&[
            test_file("photo.jpg"),
            test_file("notes.txt"),
        ]));
        assert!(!directory_is_media_majority(&[
            test_file("photo.jpg"),
            test_file("clip.mp4"),
            test_file("scan.png"),
            test_file("notes.txt"),
        ]));
        assert!(directory_is_media_majority(&[
            test_file("photo.jpg"),
            test_file("clip.mp4"),
            test_file("scan.png"),
            test_file("poster.webp"),
            test_file("notes.txt"),
        ]));
        assert!(!directory_is_media_majority(&[
            test_folder("folder-1"),
            test_file("photo.jpg"),
            test_file("clip.mp4"),
            test_file("scan.png"),
        ]));
        assert!(directory_is_media_majority(&[
            test_folder("folder"),
            test_file("photo.jpg"),
            test_file("clip.mp4"),
            test_file("scan.PNG"),
            test_file("poster.webp"),
        ]));
        assert!(directory_is_media_majority(&[
            test_file("photo.jpg"),
            test_file("clip.mp4"),
            test_file("scan.png"),
            test_file("favicon.ICO"),
            test_file("notes.txt"),
        ]));
    }

    #[test]
    fn effective_view_mode_uses_base_for_non_media_majority_directories() {
        let entries = vec![
            test_folder("folder"),
            test_file("photo.jpg"),
            test_file("clip.mp4"),
            test_file("scan.png"),
        ];

        assert_eq!(
            effective_view_mode_for_entries(
                &entries,
                crate::settings::FileViewMode::LargeIcons,
                crate::settings::FileViewMode::Details,
                crate::settings::FileViewMode::Details,
                false,
            ),
            crate::settings::FileViewMode::LargeIcons
        );
    }

    #[test]
    fn effective_view_mode_uses_media_mode_for_media_majority_directories() {
        let entries = vec![
            test_folder("folder"),
            test_file("photo.jpg"),
            test_file("clip.mov"),
            test_file("scan.png"),
            test_file("poster.webp"),
        ];

        assert_eq!(
            effective_view_mode_for_entries(
                &entries,
                crate::settings::FileViewMode::Details,
                crate::settings::FileViewMode::LargeIcons,
                crate::settings::FileViewMode::Details,
                false,
            ),
            crate::settings::FileViewMode::LargeIcons
        );
    }

    #[test]
    fn effective_view_mode_uses_remote_media_mode_for_remote_media_majority_directories() {
        let entries = vec![
            test_folder("folder"),
            test_file("photo.jpg"),
            test_file("clip.mov"),
            test_file("scan.png"),
            test_file("poster.webp"),
        ];

        assert_eq!(
            effective_view_mode_for_entries(
                &entries,
                crate::settings::FileViewMode::LargeIcons,
                crate::settings::FileViewMode::LargeIcons,
                crate::settings::FileViewMode::Details,
                true,
            ),
            crate::settings::FileViewMode::Details
        );
    }

    #[test]
    fn effective_view_mode_uses_all_entries_not_search_filtered_entries() {
        let mut view = ExplorerView::new(PathBuf::from("media-search"));
        view.read_error = None;
        view.all_entries = vec![
            test_file("photo.jpg"),
            test_file("clip.mp4"),
            test_file("scan.png"),
            test_file("poster.webp"),
            test_file("notes.txt"),
        ]
        .into();
        view.entries = vec![test_file("notes.txt")];

        assert!(view.apply_automatic_view_mode());
        assert_eq!(view.view_mode, crate::settings::FileViewMode::LargeIcons);
    }

    #[test]
    fn automatic_view_mode_is_selected_only_once_for_a_directory() {
        let mut view = ExplorerView::new_unloaded_inner_with_settings(
            PathBuf::from("media"),
            None,
            &ExplorerSettings::default(),
        );
        view.all_entries = vec![
            test_file("photo.jpg"),
            test_file("clip.mp4"),
            test_file("scan.png"),
            test_file("poster.webp"),
            test_file("notes.txt"),
        ]
        .into();

        view.finish_directory_reload_layout();
        assert_eq!(view.view_mode, crate::settings::FileViewMode::LargeIcons);
        assert_eq!(view.view_mode_selection, ViewModeSelection::Automatic);

        view.all_entries = vec![test_file("notes.txt")].into();
        view.finish_directory_reload_layout();

        assert_eq!(view.view_mode, crate::settings::FileViewMode::LargeIcons);
        assert_eq!(view.view_mode_selection, ViewModeSelection::Automatic);
    }

    #[test]
    fn manual_view_mode_survives_reload_of_the_same_directory() {
        let temp = crate::explorer::test_support::TempDir::new();
        std::fs::write(temp.path().join("photo.jpg"), b"jpg").unwrap();
        std::fs::write(temp.path().join("clip.mp4"), b"mp4").unwrap();
        std::fs::write(temp.path().join("scan.png"), b"png").unwrap();
        std::fs::write(temp.path().join("poster.webp"), b"webp").unwrap();
        std::fs::write(temp.path().join("notes.txt"), b"txt").unwrap();
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        assert_eq!(view.view_mode, crate::settings::FileViewMode::LargeIcons);

        view.view_mode_selection = ViewModeSelection::Manual;
        view.set_active_view_mode(crate::settings::FileViewMode::Details);
        view.reload();

        assert_eq!(view.view_mode, crate::settings::FileViewMode::Details);
        assert_eq!(view.view_mode_selection, ViewModeSelection::Manual);
    }

    #[test]
    fn view_uses_configured_date_format() {
        let view = ExplorerView::new_inner_with_settings(
            PathBuf::from("configured"),
            None,
            &ExplorerSettings {
                view: crate::settings::ViewSettings {
                    date_format: "%d %B %Y".to_owned(),
                    ..crate::settings::ViewSettings::default()
                },
                ..ExplorerSettings::default()
            },
        );

        assert_eq!(view.date_format, "%d %B %Y");
    }

    #[test]
    fn view_uses_configured_font() {
        let view = ExplorerView::new_inner_with_settings(
            PathBuf::from("configured"),
            None,
            &ExplorerSettings {
                view: crate::settings::ViewSettings {
                    font: "Inter".to_owned(),
                    ..crate::settings::ViewSettings::default()
                },
                ..ExplorerSettings::default()
            },
        );

        assert_eq!(view.font.family, "Inter");
    }

    #[test]
    fn thumbnail_source_policy_defaults_to_read_source_for_local_paths() {
        assert_eq!(
            thumbnail_source_policy_for_path(Path::new("local-folder"), false),
            ThumbnailSourcePolicy::ReadSource
        );
    }

    #[test]
    fn thumbnail_source_policy_uses_cache_only_for_remote_paths_by_default() {
        assert_eq!(
            thumbnail_source_policy_for_remote(true, false),
            ThumbnailSourcePolicy::CacheOnly
        );
    }

    #[test]
    fn thumbnail_source_policy_reads_remote_source_when_setting_enabled() {
        assert_eq!(
            thumbnail_source_policy_for_remote(true, true),
            ThumbnailSourcePolicy::ReadSource
        );
    }

    #[gpui::test]
    fn apply_settings_updates_font(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("settings"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            font: "Inter".to_owned(),
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.font.family, "Inter");
        });
    }

    #[gpui::test]
    fn apply_settings_updates_copy_verification_policy(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("settings"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        app: crate::settings::AppSettings {
                            copy_verify: Some(false),
                            ..crate::settings::AppSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.copy_verify, Some(false));
        });
    }

    #[gpui::test]
    fn apply_settings_updates_media_preview_size(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("settings"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            media_preview_size: 960,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.media_preview_size, 960);
        });
    }

    #[gpui::test]
    fn apply_settings_updates_sidebar_width(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("settings"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        sidebar: crate::settings::SidebarSettings {
                            width: 333,
                            ..crate::settings::SidebarSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.sidebar_width, 333.0);
        });
    }

    #[gpui::test]
    fn apply_settings_updates_hidden_sidebar_groups(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(
                PathBuf::from("settings"),
                focus_handle,
            );
            view.sidebar_sections
                .wsl_drives
                .push(crate::explorer::sidebar::SidebarItem {
                    label: "Ubuntu".to_owned(),
                    path: PathBuf::from("\\\\wsl.localhost\\Ubuntu\\"),
                    kind: crate::explorer::sidebar::SidebarItemKind::DriveWsl,
                    configured_index: None,
                });
            view
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        sidebar: crate::settings::SidebarSettings {
                            hide_groups: vec![crate::settings::SidebarGroupKind::Wsl],
                            ..crate::settings::SidebarSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.sidebar_settings.hide_groups,
                vec![crate::settings::SidebarGroupKind::Wsl]
            );
        });
    }

    #[gpui::test]
    fn apply_settings_hides_google_drive_and_rebuilds_sidebar(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(
                PathBuf::from("settings"),
                focus_handle,
            );
            view.sidebar_sections
                .network_drives
                .push(crate::explorer::sidebar::SidebarItem {
                    label: "Google Drive".to_owned(),
                    path: PathBuf::from("google-drive"),
                    kind: crate::explorer::sidebar::SidebarItemKind::GoogleDrive,
                    configured_index: None,
                });
            view
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        sidebar: crate::settings::SidebarSettings {
                            hide_items: vec![crate::settings::SidebarHiddenItem::GoogleDrive],
                            ..crate::settings::SidebarSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.sidebar_settings.hide_items,
                vec![crate::settings::SidebarHiddenItem::GoogleDrive]
            );
            assert!(
                view.sidebar_sections
                    .network_drives
                    .iter()
                    .all(|item| item.kind != crate::explorer::sidebar::SidebarItemKind::GoogleDrive)
            );
        });
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[gpui::test]
    fn apply_settings_recomputes_sidebar_sections_when_filesystem_name_changes(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("settings"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            filesystem_name: "System Root".to_owned(),
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.filesystem_name, "System Root");
            assert!(
                view.sidebar_sections
                    .drives
                    .iter()
                    .any(|item| item.path == Path::new("/") && item.label == "System Root")
            );
        });
    }

    #[gpui::test]
    fn apply_settings_updates_resolve_icons(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("settings"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            native_icons: false,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert!(!view.resolve_icons);
        });
    }

    #[gpui::test]
    fn apply_settings_updates_view_mode(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("settings"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            mode: crate::settings::FileViewMode::LargeIcons,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.view_mode, crate::settings::FileViewMode::LargeIcons);
        });
    }

    #[gpui::test]
    fn apply_settings_recomputes_media_view_mode(cx: &mut gpui::TestAppContext) {
        let temp = crate::explorer::test_support::TempDir::new();
        std::fs::write(temp.path().join("photo.jpg"), b"jpg").unwrap();
        std::fs::write(temp.path().join("clip.mp4"), b"mp4").unwrap();
        std::fs::write(temp.path().join("scan.png"), b"png").unwrap();
        std::fs::write(temp.path().join("poster.webp"), b"webp").unwrap();
        std::fs::write(temp.path().join("notes.txt"), b"txt").unwrap();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.view_mode, crate::settings::FileViewMode::LargeIcons);
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            mode_media: crate::settings::FileViewMode::Details,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.view_mode, crate::settings::FileViewMode::Details);
            assert_eq!(view.view_mode_selection, ViewModeSelection::Automatic);
        });
    }

    #[gpui::test]
    fn apply_settings_recomputes_remote_media_view_mode_when_automatic(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_unloaded_inner_with_settings(
                PathBuf::from("remote-media"),
                Some(focus_handle),
                &ExplorerSettings::default(),
            )
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.directory_is_remote = true;
                view.all_entries = vec![
                    test_folder("folder"),
                    test_file("photo.jpg"),
                    test_file("clip.mov"),
                    test_file("scan.png"),
                    test_file("poster.webp"),
                ]
                .into();
                view.entries = view.all_entries.to_vec();
                view.view_mode_selection = ViewModeSelection::Automatic;
                view.set_active_view_mode(crate::settings::FileViewMode::Details);
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            remote_mode_media: crate::settings::FileViewMode::LargeIcons,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.view_mode, crate::settings::FileViewMode::LargeIcons);
            assert_eq!(view.view_mode_selection, ViewModeSelection::Automatic);
        });
    }

    #[gpui::test]
    fn apply_settings_does_not_replace_manual_view_with_remote_media_mode(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_unloaded_inner_with_settings(
                PathBuf::from("remote-media"),
                Some(focus_handle),
                &ExplorerSettings::default(),
            )
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.directory_is_remote = true;
                view.all_entries = vec![
                    test_folder("folder"),
                    test_file("photo.jpg"),
                    test_file("clip.mov"),
                    test_file("scan.png"),
                    test_file("poster.webp"),
                ]
                .into();
                view.entries = view.all_entries.to_vec();
                view.view_mode_selection = ViewModeSelection::Manual;
                view.set_active_view_mode(crate::settings::FileViewMode::Details);
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            remote_mode_media: crate::settings::FileViewMode::LargeIcons,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.view_mode, crate::settings::FileViewMode::Details);
            assert_eq!(view.view_mode_selection, ViewModeSelection::Manual);
        });
    }

    #[gpui::test]
    fn apply_settings_disables_remote_thumbnail_source_reads(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_unloaded_inner_with_settings(
                PathBuf::from("remote"),
                Some(focus_handle),
                &ExplorerSettings {
                    view: crate::settings::ViewSettings {
                        remote_thumbnails: true,
                        ..crate::settings::ViewSettings::default()
                    },
                    ..ExplorerSettings::default()
                },
            )
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.directory_is_remote = true;
                view.remote_thumbnails = true;
                view.thumbnail_source_policy = ThumbnailSourcePolicy::ReadSource;
                let video = FileEntry::test("movie.mp4", false, Some(1), None);
                assert!(view.hover_video_preview_for_entry(&video, cx).is_some());
                assert!(view.video_hover_preview.is_some());

                view.apply_settings(&ExplorerSettings::default(), cx);
                assert!(view.video_hover_preview.is_some());
            });
        });

        cx.read_entity(&view, |view, _| {
            assert!(!view.remote_thumbnails);
            assert_eq!(
                view.thumbnail_source_policy,
                ThumbnailSourcePolicy::CacheOnly
            );
        });
    }

    #[gpui::test]
    fn apply_settings_does_not_replace_manual_view_with_media_mode(cx: &mut gpui::TestAppContext) {
        cx.set_global(crate::settings::SettingsState::for_test(
            ExplorerSettings::default(),
        ));
        let temp = crate::explorer::test_support::TempDir::new();
        std::fs::write(temp.path().join("photo.jpg"), b"jpg").unwrap();
        std::fs::write(temp.path().join("clip.mp4"), b"mp4").unwrap();
        std::fs::write(temp.path().join("scan.png"), b"png").unwrap();
        std::fs::write(temp.path().join("poster.webp"), b"webp").unwrap();
        std::fs::write(temp.path().join("notes.txt"), b"txt").unwrap();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.select_view_mode(crate::settings::FileViewMode::LargeIcons, cx);
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            mode: crate::settings::FileViewMode::LargeIcons,
                            mode_media: crate::settings::FileViewMode::Details,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.view_mode, crate::settings::FileViewMode::LargeIcons);
            assert_eq!(view.view_mode_selection, ViewModeSelection::Manual);
        });
    }

    #[gpui::test]
    fn enabling_folder_sizes_calculates_and_disabling_clears_real_directories(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.set_global(FolderSizeCache::new());
        let temp = crate::explorer::test_support::TempDir::new();
        let folder = temp.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("file.txt"), b"abc").unwrap();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            show_folder_sizes: true,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.all_entries[0].size, Some(3));
            assert_eq!(view.entries[0].size, Some(3));
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(&ExplorerSettings::default(), cx);
            });
        });
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.all_entries[0].size, None);
            assert_eq!(view.entries[0].size, None);
        });
        assert_eq!(
            cx.read_global::<FolderSizeCache, _>(|cache, _| cache.get(&folder)),
            Some(3)
        );
    }

    #[gpui::test]
    fn folder_sizes_reuse_cache_until_explicit_refresh(cx: &mut gpui::TestAppContext) {
        cx.set_global(FolderSizeCache::new());
        let temp = crate::explorer::test_support::TempDir::new();
        let folder = temp.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("file.txt"), b"abc").unwrap();
        cx.read_global::<FolderSizeCache, _>(|cache, _| cache.insert(folder.clone(), 99));
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            show_folder_sizes: true,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..ExplorerSettings::default()
                    },
                    cx,
                );
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| assert_eq!(view.entries[0].size, Some(99)));

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.refresh_with_entry_metadata_resolution(cx);
            });
        });
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| assert_eq!(view.entries[0].size, Some(3)));
        assert_eq!(
            cx.read_global::<FolderSizeCache, _>(|cache, _| cache.get(&folder)),
            Some(3)
        );
    }

    #[gpui::test]
    fn folder_sizes_reuse_children_on_navigation_and_rescan_after_refresh(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.set_global(FolderSizeCache::new());
        let temp = crate::explorer::test_support::TempDir::new();
        let folder = temp.path().join("project");
        let child = folder.join("target");
        std::fs::create_dir_all(&child).unwrap();
        std::fs::write(child.join("file"), b"abc").unwrap();
        std::fs::write(folder.join("readme"), b"1234").unwrap();
        let parent = cx.new(|_| ExplorerView::new(temp.path().to_owned()));
        parent.update(cx, |view, cx| {
            view.show_folder_size = true;
            view.schedule_folder_sizes(cx);
        });
        cx.run_until_parked();
        cx.read_entity(&parent, |view, _| assert_eq!(view.entries[0].size, Some(7)));
        assert_eq!(
            cx.read_global::<FolderSizeCache, _>(|cache, _| cache.get(&child)),
            Some(3)
        );

        std::fs::write(child.join("file"), b"longer").unwrap();
        let nested = cx.new(|_| ExplorerView::new(folder.clone()));
        nested.update(cx, |view, cx| {
            view.show_folder_size = true;
            view.schedule_folder_sizes(cx);
            assert!(view.folder_size_task.is_none());
            assert_eq!(
                view.entries
                    .iter()
                    .find(|entry| entry.path == child)
                    .unwrap()
                    .size,
                Some(3)
            );
            view.refresh_with_entry_metadata_resolution(cx);
        });
        cx.run_until_parked();
        cx.read_global::<FolderSizeCache, _>(|cache, _| {
            assert_eq!(cache.get(&child), Some(6));
            assert_eq!(cache.get(&folder), None);
        });
    }

    #[gpui::test]
    fn streamed_folder_size_result_updates_view_and_cache(cx: &mut gpui::TestAppContext) {
        cx.set_global(FolderSizeCache::new());
        let temp = crate::explorer::test_support::TempDir::new();
        let folder = temp.path().join("folder");
        std::fs::create_dir(&folder).unwrap();
        let path = temp.path().to_path_buf();
        let root = path.clone();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.show_folder_size = true;
                let generation = view.folder_size_generation;
                assert!(view.apply_folder_size_calculations(
                    &root,
                    generation,
                    vec![FolderSizeCalculation {
                        path: folder.clone(),
                        size: 7,
                    }],
                    cx,
                ));
            });
        });

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.all_entries[0].size, Some(7));
            assert_eq!(view.entries[0].size, Some(7));
        });
        assert_eq!(
            cx.read_global::<FolderSizeCache, _>(|cache, _| cache.get(&folder)),
            Some(7)
        );
    }

    #[gpui::test]
    fn streamed_folder_sizes_from_old_cache_session_are_ignored(cx: &mut gpui::TestAppContext) {
        cx.set_global(FolderSizeCache::new());
        let temp = crate::explorer::test_support::TempDir::new();
        let root = temp.path().to_path_buf();
        let folder = root.join("folder");
        std::fs::create_dir(&folder).unwrap();
        let view = cx.new(|_| ExplorerView::new(root.clone()));
        let generation = cx.update(|cx| {
            view.update(cx, |view, _| {
                view.show_folder_size = true;
                view.folder_size_generation
            })
        });
        let old_session = cx.read(super::super::image_memory::session);
        cx.update(super::super::image_memory::clear_memory_caches);
        let mut async_cx = cx.update(|cx| cx.to_async());
        let (tx, rx) = mpsc::channel();
        tx.send(FolderSizeCalculation {
            path: folder.clone(),
            size: 42,
        })
        .unwrap();
        ExplorerView::drain_folder_size_calculations(
            &view.downgrade(),
            &mut async_cx,
            &rx,
            &root,
            generation,
            old_session,
        );
        assert_eq!(
            cx.read(|cx| cx.global::<FolderSizeCache>().get(&folder)),
            None
        );
        tx.send(FolderSizeCalculation {
            path: folder.clone(),
            size: 7,
        })
        .unwrap();
        ExplorerView::drain_folder_size_calculations(
            &view.downgrade(),
            &mut async_cx,
            &rx,
            &root,
            generation,
            cx.read(super::super::image_memory::session),
        );
        assert_eq!(
            cx.read(|cx| cx.global::<FolderSizeCache>().get(&folder)),
            Some(7)
        );
        cx.update(super::super::folder_size::clear_memory);
        assert_eq!(
            cx.read(|cx| cx.global::<FolderSizeCache>().get(&folder)),
            None
        );
    }

    #[gpui::test]
    fn unchanged_large_refresh_reuses_rows_but_keeps_clicks_during_load(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = crate::explorer::test_support::TempDir::new();
        for i in 0..BACKGROUND_LISTING_THRESHOLD {
            std::fs::write(temp.path().join(format!("row-{i}.txt")), b"x").unwrap();
        }
        let (view, cx) =
            crate::explorer::test_support::test_view_entity_at_path(cx, temp.path().to_owned());
        let before = cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.select_all_entries();
                let before = v.all_entries.clone();
                v.refresh_with_entry_metadata_resolution(cx);
                v.select_single_index(3);
                before
            })
        });
        cx.run_until_parked();
        cx.read_entity(&view, |v, _| {
            assert!(Arc::ptr_eq(&before, &v.all_entries));
            assert_eq!(v.selected_paths(), [before[3].path.clone()]);
            assert!(v.loading_path.is_none());
        });
        std::fs::write(temp.path().join("another.txt"), b"x").unwrap();
        cx.update(|_, app| view.update(app, |v, cx| v.refresh_with_entry_metadata_resolution(cx)));
        cx.run_until_parked();
        cx.read_entity(&view, |v, _| {
            assert_eq!(v.entries.len(), before.len() + 1);
            assert_eq!(v.selected_paths(), [before[3].path.clone()]);
        });
    }

    #[gpui::test]
    fn large_folder_size_batch_supersedes_pending_sort_and_keeps_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = crate::explorer::test_support::TempDir::new();
        let (view, cx) =
            crate::explorer::test_support::test_view_entity_at_path(cx, temp.path().to_owned());
        cx.update(|_, app| {
            view.update(app, |v, cx| {
                v.entries = (0..10_000)
                    .map(|i| test_folder(&format!("folder-{i}")))
                    .collect();
                v.all_entries = v.entries.clone().into();
                v.file_sort.column = crate::settings::FileSortColumn::Size;
                v.file_sort.direction = crate::settings::SortDirection::Descending;
                v.select_single_index(10);
                assert!(v.schedule_listing(cx));
                let sizes = v
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(i, entry)| (entry.path.clone(), i as u64))
                    .collect();
                assert!(v.apply_folder_sizes(sizes, Some(cx)));
                assert!(v.listing_task.is_some());
            })
        });
        cx.run_until_parked();
        cx.read_entity(&view, |v, _| {
            assert!(v.listing_task.is_none());
            assert_eq!(v.entries.first().unwrap().size, Some(9999));
            assert_eq!(v.entries.last().unwrap().size, Some(0));
            assert_eq!(v.selected_paths(), [PathBuf::from("folder-10")]);
            assert_eq!(v.entries, *v.all_entries);
        });
    }

    #[test]
    fn folder_size_updates_only_real_directories_and_skip_recursive_results() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        let folder = FileEntry::test("folder", true, None, None);
        let link = FileEntry::test_directory_link("link", DirectoryLinkKind::FilesystemLink);
        view.all_entries = vec![folder.clone(), link.clone()].into();
        view.entries = vec![folder, link];

        assert!(view.apply_folder_size(Path::new("folder"), 12));
        assert!(!view.apply_folder_size(Path::new("link"), 34));
        assert_eq!(view.all_entries[0].size, Some(12));
        assert_eq!(view.all_entries[1].size, None);

        view.search.recursive_results_active = true;
        view.entries = vec![FileEntry::test("folder", true, None, None)];
        assert!(view.apply_folder_size(Path::new("folder"), 56));
        assert_eq!(view.all_entries[0].size, Some(56));
        assert_eq!(view.entries[0].size, None);
    }

    #[test]
    fn cancelling_folder_sizes_invalidates_generation_and_signals_work() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        let cancel = Arc::new(AtomicBool::new(false));
        view.folder_size_generation = 7;
        view.folder_size_cancel = Some(cancel.clone());

        view.cancel_folder_size_task();

        assert_eq!(view.folder_size_generation, 8);
        assert!(cancel.load(Ordering::Relaxed));
        assert!(view.folder_size_cancel.is_none());
        assert!(view.folder_size_task.is_none());
    }

    #[test]
    fn sidebar_resize_drag_clamps_to_minimum() {
        assert_eq!(
            normalized_sidebar_width_f32((crate::settings::SIDEBAR_MIN_WIDTH - 1) as f32),
            crate::settings::SIDEBAR_MIN_WIDTH as f32
        );
        assert_eq!(sidebar_width_for_drag(225.0, 25.0), 250.0);
        assert_eq!(
            sidebar_width_for_drag(225.0, -200.0),
            crate::settings::SIDEBAR_MIN_WIDTH as f32
        );
    }

    #[test]
    fn reset_sidebar_width_restores_default_and_clears_drag() {
        let mut view = ExplorerView::new(PathBuf::from("reset-sidebar"));
        view.sidebar_width = 320.0;
        view.begin_sidebar_resize(320.0);

        assert_eq!(
            view.reset_sidebar_width(),
            crate::settings::SIDEBAR_DEFAULT_WIDTH
        );
        assert_eq!(
            view.sidebar_width,
            crate::settings::SIDEBAR_DEFAULT_WIDTH as f32
        );
        assert_eq!(view.sidebar_resize_drag, None);
    }

    #[test]
    fn reset_file_column_width_restores_default_and_clears_drag() {
        let mut view = ExplorerView::new(PathBuf::from("reset-file-column"));
        view.file_columns.widths.insert(FileColumnKind::Type, 320);
        view.begin_file_column_resize(FileColumnKind::Type, 320.0);

        assert_eq!(
            view.reset_file_column_width(FileColumnKind::Type),
            (
                FileColumnKind::Type,
                crate::settings::default_file_column_width(FileColumnKind::Type)
            )
        );
        assert_eq!(
            view.file_columns.widths[&FileColumnKind::Type],
            crate::settings::default_file_column_width(FileColumnKind::Type)
        );
        assert_eq!(view.file_column_resize_drag, None);
    }

    #[test]
    fn name_column_resize_sets_manual_width_and_finishes() {
        let mut view = ExplorerView::new(PathBuf::from("resize-name-column"));
        view.begin_name_column_resize(300.0, 312.0);

        assert!(view.update_file_column_resize(420.0));

        assert_eq!(view.file_columns.name_width, Some(432));
        assert_eq!(
            view.finish_file_column_resize(),
            Some(FileColumnResizeResult::Name(432))
        );
        assert_eq!(view.file_column_resize_drag, None);
    }

    #[test]
    fn name_column_resize_clamps_to_minimum() {
        let mut view = ExplorerView::new(PathBuf::from("resize-name-column-min"));
        view.begin_name_column_resize(300.0, 312.0);

        assert!(view.update_file_column_resize(0.0));

        assert_eq!(
            view.file_columns.name_width,
            Some(crate::explorer::constants::COLUMN_NAME_MIN_WIDTH as u32)
        );
    }

    #[test]
    fn reset_name_column_width_restores_auto_and_clears_drag() {
        let mut view = ExplorerView::new(PathBuf::from("reset-name-column"));
        view.file_columns.name_width = Some(360);
        view.begin_name_column_resize(300.0, 360.0);

        view.reset_name_column_width();

        assert_eq!(view.file_columns.name_width, None);
        assert_eq!(view.file_column_resize_drag, None);
    }

    #[test]
    fn read_error_suppresses_empty_folder_message() {
        let mut view = ExplorerView::new(PathBuf::from("missing"));
        view.entries.clear();
        view.read_error = Some("missing".to_owned());

        assert!(!view.should_show_empty_folder_message());
    }

    #[test]
    fn reload_without_visible_rows_resets_horizontal_scroll() {
        let mut view = ExplorerView::new(PathBuf::from("missing"));
        view.set_horizontal_scroll_offset(80.0);

        view.reload();

        assert_eq!(view.visible_horizontal_scroll_offset(), 0.0);
    }

    #[test]
    fn non_empty_directory_suppresses_empty_folder_message() {
        let mut view = ExplorerView::new(PathBuf::from("non-empty"));
        view.all_entries = vec![FileEntry::test("file.txt", false, Some(1), None)].into();
        view.entries = view.all_entries.to_vec();
        view.read_error = None;

        assert!(!view.should_show_empty_folder_message());
    }

    #[test]
    fn content_branch_prioritizes_error_empty_then_list() {
        let mut view = ExplorerView::new(PathBuf::from("branch"));

        view.entries.clear();
        view.read_error = Some("error".to_owned());
        assert_eq!(view.content_branch(), ExplorerContentBranch::Error);

        view.read_error = None;
        assert_eq!(view.content_branch(), ExplorerContentBranch::Empty);

        view.all_entries = vec![FileEntry::test("file.txt", false, Some(1), None)].into();
        view.entries = view.all_entries.to_vec();
        assert_eq!(view.content_branch(), ExplorerContentBranch::List);

        view.set_search_query("missing".to_owned());
        assert_eq!(
            view.content_branch(),
            ExplorerContentBranch::NoSearchMatches
        );
    }

    #[gpui::test]
    fn reload_with_entry_metadata_resolution_starts_async_load(cx: &mut gpui::TestAppContext) {
        let temp = crate::explorer::test_support::TempDir::new();
        std::fs::write(temp.path().join("file.txt"), b"file").unwrap();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view({
            let path = path.clone();
            move |window, cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window);
                ExplorerView::new_unloaded_with_settings_for_test(
                    path,
                    Some(focus_handle),
                    &test_explorer_settings(),
                )
            }
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.reload_with_entry_metadata_resolution(cx);
                assert_eq!(view.loading_path.as_deref(), Some(path.as_path()));
                assert!(view.directory_load_task.is_some());
                assert!(view.entries.is_empty());
            });
        });
    }

    #[gpui::test]
    fn remote_cache_initial_navigation_and_refresh_handlers(cx: &mut gpui::TestAppContext) {
        use crate::explorer::{
            actions::Refresh,
            remote_directory_cache::{DirectoryLoadPolicy, DirectoryLoadRequest},
            test_support::{RemoteDriveForTest, TempDir},
        };
        let temp = TempDir::new();
        let _remote = RemoteDriveForTest::new(temp.path());
        let path = temp.path().to_path_buf();
        let selected = path.join("old.txt");
        std::fs::write(&selected, b"old").unwrap();
        let visibility = EntryVisibility::new(true, true);
        DirectoryLoadRequest::new(&path, visibility, true, DirectoryLoadPolicy::Cached)
            .load()
            .unwrap();
        // Simulate an external change after another tab populated the shared cache.
        std::fs::write(path.join("external.txt"), b"external").unwrap();
        let (view, cx) = cx.add_window_view({
            let path = path.clone();
            move |window, cx| {
                let mut view = ExplorerView::new_unloaded_with_settings_for_test(
                    path,
                    Some(cx.focus_handle()),
                    &test_explorer_settings(),
                );
                view.show_dotfiles = visibility.show_dotfiles;
                view.show_hidden_files = visibility.show_hidden_attributes;
                view.focus_handle.as_ref().unwrap().focus(window);
                view.start_initial_directory_load(cx);
                view
            }
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert_eq!(names(&view.all_entries), ["old.txt"]);
                // These tests drive the watcher handler explicitly, avoiding OS timing.
                view.directory_watcher = None;
                view.reload_for_navigation_async(Vec::new(), false, cx);
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(names(&view.all_entries), ["old.txt"])
        });

        for trigger in 0..4 {
            let name = format!("new-{trigger}.txt");
            std::fs::write(path.join(&name), b"new").unwrap();
            cx.update(|window, app| {
                view.update(app, |view, cx| {
                    view.set_search_query("old".to_owned());
                    view.restore_selection_from_paths(std::slice::from_ref(&selected));
                    match trigger {
                        0 => view.refresh_with_entry_metadata_and_search_resolution(cx), // icon
                        1 => view.handle_refresh(&Refresh, window, cx),                  // keyboard
                        2 => view.refresh_with_entry_metadata_resolution(cx), // context menu
                        _ => view.reload_async_with_entry_metadata_resolution(cx), // watcher
                    }
                    assert_eq!(view.content_branch(), ExplorerContentBranch::List);
                });
            });
            cx.run_until_parked();
            cx.read_entity(&view, |view, _| {
                assert!(view.all_entries.iter().any(|entry| entry.name == name));
                assert!(
                    view.all_entries
                        .iter()
                        .any(|entry| entry.name == "external.txt")
                );
                assert_eq!(view.search_query(), "old");
                assert_eq!(view.selected_paths(), [selected.clone()]);
                assert_eq!(view.path(), path.as_path());
                assert!(view.back_stack.is_empty());
                assert!(view.forward_stack.is_empty());
            });
            let cached =
                DirectoryLoadRequest::new(&path, visibility, true, DirectoryLoadPolicy::Cached)
                    .load()
                    .unwrap();
            assert!(cached.iter().any(|entry| entry.name == name));
        }
    }

    #[gpui::test]
    fn refresh_with_existing_entries_keeps_list_visible_while_loading(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = crate::explorer::test_support::TempDir::new();
        std::fs::write(temp.path().join("file.txt"), b"file").unwrap();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert_eq!(view.content_branch(), ExplorerContentBranch::List);
                assert_eq!(view.entries.len(), 1);
                view.refresh_with_entry_metadata_resolution(cx);
                assert_eq!(view.loading_path.as_deref(), Some(view.path.as_path()));
                assert!(view.directory_load_task.is_some());
                assert_eq!(view.content_branch(), ExplorerContentBranch::List);
                assert_eq!(view.entries.len(), 1);
                assert_eq!(view.entries[0].name, "file.txt");
            });
        });
    }

    #[gpui::test]
    fn first_directory_rows_are_visible_while_git_discovery_is_pending(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = crate::explorer::test_support::TempDir::new();
        let path = temp.path().to_path_buf();
        git2::Repository::init(&path).unwrap();
        std::fs::write(path.join("lib.rs"), "pub fn sample() {}\n").unwrap();

        let (resume, wait) = futures::channel::oneshot::channel();
        let (view, cx) = cx.add_window_view({
            let path = path.clone();
            move |window, cx| {
                let focus = cx.focus_handle();
                focus.focus(window);
                let mut view = ExplorerView::new_unloaded_with_settings_for_test(
                    path,
                    Some(focus),
                    &test_explorer_settings(),
                );
                view.pause_repository_discovery = Some(wait);
                view.reload_for_navigation_async(Vec::new(), false, cx);
                view
            }
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.content_branch(), ExplorerContentBranch::List);
            assert!(view.entries.iter().any(|entry| entry.name == "lib.rs"));
            assert!(view.repository_metadata_task.is_some());
            assert!(view.codebase_summary.is_none());
        });

        resume.send(()).unwrap();
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.codebase_summary.as_ref().unwrap().repo_root, path);
            assert!(view.repository_metadata_task.is_none());
        });
    }

    #[gpui::test]
    fn navigating_between_siblings_replaces_only_the_folder_counts(cx: &mut gpui::TestAppContext) {
        let temp = crate::explorer::test_support::TempDir::new();
        git2::Repository::init(temp.path()).unwrap();
        let src = temp.path().join("src");
        let tests = temp.path().join("tests");
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir(&tests).unwrap();
        std::fs::write(src.join("lib.rs"), "fn sample() {}\n").unwrap();
        std::fs::write(tests.join("tests.rs"), "fn a() {}\nfn b() {}\n").unwrap();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            let mut view = ExplorerView::new_unloaded_with_settings_for_test(
                src,
                Some(focus),
                &test_explorer_settings(),
            );
            view.reload_for_navigation_async(Vec::new(), false, cx);
            view
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert_eq!(
                    view.codebase_summary.as_ref().unwrap().total_label(),
                    "3 (1)"
                );
                view.navigate_to_directory_with_watcher(
                    tests,
                    crate::explorer::navigation::HistoryMode::Record,
                    cx,
                );
                assert!(view.codebase_summary.is_none());
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.codebase_summary.as_ref().unwrap().total_label(),
                "3 (2)"
            );
        });
    }

    #[gpui::test]
    fn superseded_git_discovery_cannot_publish_after_navigation(cx: &mut gpui::TestAppContext) {
        let temp = crate::explorer::test_support::TempDir::new();
        let repo = temp.path().join("repo");
        let other = temp.path().join("other");
        git2::Repository::init(&repo).unwrap();
        std::fs::create_dir(&other).unwrap();
        std::fs::write(repo.join("lib.rs"), "pub fn sample() {}\n").unwrap();
        std::fs::write(other.join("file.txt"), "other").unwrap();
        let (resume, wait) = futures::channel::oneshot::channel();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            let mut view = ExplorerView::new_unloaded_with_settings_for_test(
                repo,
                Some(focus),
                &test_explorer_settings(),
            );
            view.pause_repository_discovery = Some(wait);
            view.reload_for_navigation_async(Vec::new(), false, cx);
            view
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert!(view.repository_metadata_task.is_some());
                view.navigate_to_directory_with_watcher(
                    other.clone(),
                    crate::explorer::navigation::HistoryMode::Record,
                    cx,
                );
            });
        });
        let _ = resume.send(());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.path(), other.as_path());
            assert_eq!(names(&view.entries), ["file.txt"]);
            assert!(view.codebase_summary.is_none());
            assert!(view.git_status.is_none());
        });
    }

    #[gpui::test]
    fn first_async_directory_load_shows_loading_until_entries_apply(cx: &mut gpui::TestAppContext) {
        let temp = crate::explorer::test_support::TempDir::new();
        std::fs::write(temp.path().join("file.txt"), b"file").unwrap();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_unloaded_with_settings_for_test(
                path,
                Some(focus_handle),
                &test_explorer_settings(),
            )
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.reload_async_with_entry_metadata_resolution(cx);
                assert_eq!(view.content_branch(), ExplorerContentBranch::Loading);
                assert!(!view.should_show_empty_folder_message());
            });
        });
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.content_branch(), ExplorerContentBranch::List);
            assert_eq!(view.entries.len(), 1);
            assert_eq!(view.entries[0].name, "file.txt");
            assert!(view.loading_path.is_none());
            assert!(view.directory_load_task.is_none());
        });
    }

    #[gpui::test]
    fn unchanged_async_directory_load_result_reports_no_visible_change(
        cx: &mut gpui::TestAppContext,
    ) {
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_unloaded_with_settings_for_test(
                PathBuf::from("current"),
                Some(focus_handle),
                &test_explorer_settings(),
            )
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entry = FileEntry::test("file.txt", false, Some(1), None);
                view.path = PathBuf::from("current");
                view.all_entries = vec![entry.clone()].into();
                view.entries = vec![entry.clone()];
                view.directory_load_generation = 3;
                view.loading_path = Some(view.path.clone());
                let state = DirectoryLoadState {
                    path: view.path.clone(),
                    generation: 3,
                    selected_paths: Vec::new(),
                    select_after_load: Vec::new(),
                    rename_after_load: None,
                    mode: ReloadMode {
                        cache_policy:
                            crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                        preserve_selection: true,
                        rebuild_sidebar: true,
                        preserve_context_menu: false,
                    },
                    schedule_metadata: false,
                    refresh_search: false,
                    restart_watcher: false,
                    preserve_live_selection: true,
                };

                assert!(!view.apply_directory_load_result(
                    state,
                    DirectoryLoadResult {
                        prepared: None,
                        entries: Ok(vec![entry]),
                        sidebar_sections: None,
                        directory_facts: None,
                    },
                    None,
                    cx,
                ));
                assert_eq!(view.content_branch(), ExplorerContentBranch::List);
                assert_eq!(view.entries.len(), 1);
                assert!(view.loading_path.is_none());
            });
        });
    }

    #[gpui::test]
    fn changed_async_directory_load_result_reports_visible_change(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_unloaded_with_settings_for_test(
                PathBuf::from("current"),
                Some(focus_handle),
                &test_explorer_settings(),
            )
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.path = PathBuf::from("current");
                view.all_entries = vec![FileEntry::test("old.txt", false, Some(1), None)].into();
                view.entries = view.all_entries.to_vec();
                view.directory_load_generation = 4;
                view.loading_path = Some(view.path.clone());
                let state = DirectoryLoadState {
                    path: view.path.clone(),
                    generation: 4,
                    selected_paths: Vec::new(),
                    select_after_load: Vec::new(),
                    rename_after_load: None,
                    mode: ReloadMode {
                        cache_policy:
                            crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                        preserve_selection: true,
                        rebuild_sidebar: true,
                        preserve_context_menu: false,
                    },
                    schedule_metadata: false,
                    refresh_search: false,
                    restart_watcher: false,
                    preserve_live_selection: true,
                };

                assert!(view.apply_directory_load_result(
                    state,
                    DirectoryLoadResult {
                        prepared: None,
                        entries: Ok(vec![FileEntry::test("new.txt", false, Some(1), None)]),
                        sidebar_sections: None,
                        directory_facts: None,
                    },
                    None,
                    cx,
                ));
                assert_eq!(names(&view.entries), vec!["new.txt"]);
                assert!(view.loading_path.is_none());
            });
        });
    }

    #[gpui::test]
    fn async_directory_load_reveals_select_after_load(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_unloaded_with_settings_for_test(
                PathBuf::from("current"),
                Some(focus_handle),
                &test_explorer_settings(),
            )
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entries = (0..80)
                    .map(|ix| FileEntry::test(&format!("item-{ix:03}.txt"), false, Some(1), None))
                    .collect::<Vec<_>>();
                let target = PathBuf::from("item-040.txt");

                view.path = PathBuf::from("current");
                view.all_entries = entries.clone().into();
                view.entries = entries.clone();
                view.restore_selection_from_paths(std::slice::from_ref(&target));
                view.directory_load_generation = 5;
                view.loading_path = Some(view.path.clone());
                let state = DirectoryLoadState {
                    path: view.path.clone(),
                    generation: 5,
                    selected_paths: vec![target.clone()],
                    select_after_load: vec![target.clone()],
                    rename_after_load: None,
                    mode: ReloadMode {
                        cache_policy:
                            crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                        preserve_selection: true,
                        rebuild_sidebar: true,
                        preserve_context_menu: false,
                    },
                    schedule_metadata: false,
                    refresh_search: false,
                    restart_watcher: false,
                    preserve_live_selection: true,
                };

                assert!(view.apply_directory_load_result(
                    state,
                    DirectoryLoadResult {
                        prepared: None,
                        entries: Ok(entries),
                        sidebar_sections: None,
                        directory_facts: None,
                    },
                    None,
                    cx,
                ));
                assert_eq!(view.selected_paths(), vec![target]);
                assert_eq!(view.selection.focused_index, Some(40));
                let scroll_state = view.scroll_handle.0.borrow();
                let deferred_scroll = scroll_state
                    .deferred_scroll_to_item
                    .as_ref()
                    .expect("select_after_load should request a deferred reveal");
                assert_eq!(deferred_scroll.item_index, 40);
                assert_eq!(deferred_scroll.strategy, gpui::ScrollStrategy::Bottom);
            });
        });
    }

    #[gpui::test]
    fn async_directory_load_failure_sets_read_error(cx: &mut gpui::TestAppContext) {
        let missing = std::env::temp_dir().join("explorer-missing-directory-for-async-load-test");
        let _ = std::fs::remove_dir_all(&missing);
        let missing_path = missing.clone();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("unused"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.path = missing_path.clone();
                view.reload_async_with_entry_metadata_resolution(cx);
            });
        });
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.content_branch(), ExplorerContentBranch::Error);
            assert!(view.read_error.is_some());
            assert!(view.entries.is_empty());
            assert!(view.loading_path.is_none());
        });
    }

    #[gpui::test]
    fn stale_async_directory_load_result_is_ignored(cx: &mut gpui::TestAppContext) {
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("current"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.path = PathBuf::from("current");
                view.directory_load_generation = 2;
                let state = DirectoryLoadState {
                    path: PathBuf::from("stale"),
                    generation: 1,
                    selected_paths: Vec::new(),
                    select_after_load: Vec::new(),
                    rename_after_load: None,
                    mode: ReloadMode {
                        cache_policy:
                            crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                        preserve_selection: false,
                        rebuild_sidebar: false,
                        preserve_context_menu: false,
                    },
                    schedule_metadata: true,
                    refresh_search: true,
                    restart_watcher: true,
                    preserve_live_selection: false,
                };

                assert!(!view.apply_directory_load_result(
                    state,
                    DirectoryLoadResult {
                        prepared: None,
                        entries: Ok(vec![FileEntry::test("stale.txt", false, Some(1), None)]),
                        sidebar_sections: None,
                        directory_facts: None,
                    },
                    None,
                    cx,
                ));
                assert!(view.entries.is_empty());
            });
        });
    }

    #[gpui::test]
    fn initial_async_directory_load_preserves_constructor_sidebar(cx: &mut gpui::TestAppContext) {
        let temp = crate::explorer::test_support::TempDir::new();
        let path = temp.path().to_path_buf();
        let mut constructor_sidebar = SidebarSections::default();
        constructor_sidebar
            .drives
            .push(crate::explorer::sidebar::SidebarItem {
                label: "Constructor drive".to_owned(),
                path: PathBuf::from("/constructor-drive"),
                kind: crate::explorer::sidebar::SidebarItemKind::Drive,
                configured_index: None,
            });
        let expected_sidebar = constructor_sidebar.clone();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_unloaded_inner_with_settings(
                path,
                Some(focus_handle),
                &ExplorerSettings::default(),
            );
            view.sidebar_sections = constructor_sidebar;
            view.start_initial_directory_load(cx);
            view
        });

        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.sidebar_sections, expected_sidebar);
            assert!(view.loading_path.is_none());
        });
    }

    #[gpui::test]
    fn async_directory_load_result_applies_rebuilt_sidebar_sections(cx: &mut gpui::TestAppContext) {
        let temp = crate::explorer::test_support::TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view({
            let path = path.clone();
            move |window, cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window);
                ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
            }
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.path = path.clone();
                view.directory_load_generation = 3;
                let mut rebuilt_sidebar = SidebarSections::default();
                rebuilt_sidebar
                    .drives
                    .push(crate::explorer::sidebar::SidebarItem {
                        label: "Drive".to_owned(),
                        path: PathBuf::from("/drive"),
                        kind: crate::explorer::sidebar::SidebarItemKind::Drive,
                        configured_index: None,
                    });
                let state = DirectoryLoadState {
                    path: path.clone(),
                    generation: 3,
                    selected_paths: Vec::new(),
                    select_after_load: Vec::new(),
                    rename_after_load: None,
                    mode: ReloadMode {
                        cache_policy:
                            crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Fresh,
                        preserve_selection: false,
                        rebuild_sidebar: true,
                        preserve_context_menu: false,
                    },
                    schedule_metadata: false,
                    refresh_search: false,
                    restart_watcher: false,
                    preserve_live_selection: false,
                };

                assert!(view.apply_directory_load_result(
                    state,
                    DirectoryLoadResult {
                        prepared: None,
                        entries: Ok(Vec::new()),
                        sidebar_sections: Some(rebuilt_sidebar.clone()),
                        directory_facts: None,
                    },
                    None,
                    cx,
                ));
                assert_eq!(view.sidebar_sections, rebuilt_sidebar);
            });
        });
    }

    #[gpui::test]
    fn folder_sizes_are_not_scheduled_for_filesystem_roots(cx: &mut gpui::TestAppContext) {
        cx.set_global(FolderSizeCache::new());
        let root = if cfg!(target_os = "windows") {
            PathBuf::from("C:\\")
        } else {
            PathBuf::from("/")
        };
        let root_path = root.clone();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("unused"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.path = root_path.clone();
                view.show_folder_size = true;
                view.all_entries = vec![FileEntry::test("folder", true, None, None)].into();
                view.entries = view.all_entries.to_vec();
                view.schedule_folder_sizes(cx);
                assert!(view.folder_size_task.is_none());
            });
        });
    }

    #[test]
    fn shell_shortcut_resolution_updates_entries_and_preserves_selection() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.path = PathBuf::from("root");
        view.shell_shortcut_resolution_generation = 7;
        view.all_entries = vec![test_pending_shell_shortcut("shortcut.lnk", "target")].into();
        view.entries = view.all_entries.to_vec();
        view.select_single_path(Path::new("shortcut.lnk"));

        assert!(view.apply_shell_shortcut_resolutions(
            Path::new("root"),
            7,
            vec![ShellShortcutResolution {
                path: PathBuf::from("shortcut.lnk"),
                target_kind: ShellShortcutTargetKind::Directory,
            }],
        ));

        assert!(view.all_entries[0].is_directory_like());
        assert!(view.entries[0].is_directory_like());
        assert_eq!(view.all_entries[0].size, None);
        assert_eq!(view.entries[0].size, None);
        assert_eq!(view.entries[0].navigation_path(), Path::new("target"));
        assert_eq!(view.selected_paths(), vec![PathBuf::from("shortcut.lnk")]);
    }

    #[test]
    fn stale_shell_shortcut_resolution_is_ignored() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.path = PathBuf::from("root");
        view.shell_shortcut_resolution_generation = 2;
        view.all_entries = vec![test_pending_shell_shortcut("shortcut.lnk", "target")].into();
        view.entries = view.all_entries.to_vec();

        assert!(!view.apply_shell_shortcut_resolutions(
            Path::new("root"),
            1,
            vec![ShellShortcutResolution {
                path: PathBuf::from("shortcut.lnk"),
                target_kind: ShellShortcutTargetKind::Directory,
            }],
        ));
        assert!(!view.entries[0].is_directory_like());

        assert!(!view.apply_shell_shortcut_resolutions(
            Path::new("other"),
            2,
            vec![ShellShortcutResolution {
                path: PathBuf::from("shortcut.lnk"),
                target_kind: ShellShortcutTargetKind::Directory,
            }],
        ));
        assert!(!view.entries[0].is_directory_like());
    }
}
