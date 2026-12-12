use std::{
    path::{Path, PathBuf},
    time::Instant,
};

use gpui::{Context, Window};

#[cfg(test)]
use crate::explorer::filesystem::format_open_error;
use crate::explorer::{
    entry::FileEntry,
    filesystem::{default_start_path, local_drive_roots, path_is_same_or_descendant},
    selection::SelectionModifiers,
    sidebar_group_view::SidebarGroupViewState,
    view::{
        EntryClickSequence, ExplorerView, ExplorerViewEvent, MouseDownEntrySelection,
        NavigationLocation, ReloadMode,
    },
};
use crate::settings::SidebarGroupKind;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum HistoryMode {
    Record,
    Preserve,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum EntryAction {
    OpenFile(PathBuf),
    OpenDirectoryInNewTab(PathBuf),
    OpenArchive(PathBuf),
    OpenArchiveInNewTab(PathBuf),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DirectoryOpenMode {
    CurrentTab,
    NewTab,
}

fn navigation_parent(path: &Path) -> Option<PathBuf> {
    if super::trash::is_root(path) {
        return None;
    }
    if super::remote_fs::is_remote(path) {
        return super::remote_fs::parent(path);
    }
    if crate::explorer::archive_fs::is_archive_path(path) {
        crate::explorer::archive_fs::parent(path)
    } else if crate::explorer::portable_devices::is_portable_path(path) {
        crate::explorer::portable_devices::parent(path)
    } else {
        path.parent().map(Path::to_path_buf)
    }
}

impl ExplorerView {
    #[cfg(test)]
    pub(super) fn navigate_to_directory(&mut self, path: PathBuf, history_mode: HistoryMode) {
        self.navigate_to_directory_inner(path, history_mode, None);
    }

    pub(super) fn navigate_to_directory_with_watcher(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to_directory_with_watcher_selecting(path, history_mode, Vec::new(), cx);
    }

    pub(super) fn navigate_to_directory_with_watcher_selecting(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        select_after_load: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(target_os = "windows")]
        {
            self.navigate_to_directory_with_watcher_and_parent_selecting(
                path,
                history_mode,
                None,
                select_after_load,
                cx,
            );
            return;
        }

        #[cfg(not(target_os = "windows"))]
        self.navigate_to_directory_with_watcher_after_platform_connect_selecting(
            path,
            history_mode,
            select_after_load,
            cx,
        );
    }

    #[cfg(target_os = "windows")]
    pub(super) fn navigate_to_directory_with_watcher_and_parent(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        parent: Option<windows::Win32::Foundation::HWND>,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to_directory_with_watcher_and_parent_selecting(
            path,
            history_mode,
            parent,
            Vec::new(),
            cx,
        );
    }

    #[cfg(target_os = "windows")]
    fn navigate_to_directory_with_watcher_and_parent_selecting(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        parent: Option<windows::Win32::Foundation::HWND>,
        select_after_load: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        if self.connect_network_path_with_watcher_selecting(
            path.clone(),
            history_mode,
            parent,
            select_after_load.clone(),
            false,
            cx,
        ) {
            return;
        }

        self.navigate_to_directory_with_watcher_after_platform_connect_selecting(
            path,
            history_mode,
            select_after_load,
            cx,
        );
    }

    fn navigate_to_directory_with_watcher_after_platform_connect_selecting(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        select_after_load: Vec<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to_directory_inner_selecting(path, history_mode, Some(cx), select_after_load);
    }

    fn navigate_to_directory_inner(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        cx: Option<&mut Context<Self>>,
    ) {
        self.navigate_to_directory_inner_selecting(path, history_mode, cx, Vec::new());
    }

    fn navigate_to_directory_inner_selecting(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        cx: Option<&mut Context<Self>>,
        select_after_load: Vec<PathBuf>,
    ) {
        self.navigate_to_directory_inner_with_options(
            path,
            history_mode,
            cx,
            false,
            select_after_load,
        );
    }

    fn navigate_to_directory_inner_with_options(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        mut cx: Option<&mut Context<Self>>,
        rebuild_sidebar: bool,
        select_after_load: Vec<PathBuf>,
    ) {
        let path = if super::trash::is_root(&path)
            || super::filesystem::macos_bin_dir(super::filesystem::user_home_dir().as_deref())
                .as_ref()
                == Some(&path)
        {
            super::trash::root()
        } else {
            path
        };
        if path != self.path {
            self.invalidate_address_resolution();
            self.cancel_pending_transfer_reveal();
            self.directory_watch_generation = self.directory_watch_generation.wrapping_add(1);
            self.clipboard_target_revision = self.clipboard_target_revision.wrapping_add(1);
            self.directory_watcher = None;
            self.directory_times = (None, None);
            self.clear_repository_metadata();
        }
        let _timing_batch = crate::debug_options::NavTimingBatch::start();
        let total_started = Instant::now();
        let original_path = self.path.clone();
        let original_location = self.current_navigation_location();
        crate::debug_options::log_nav_timing(
            total_started.elapsed(),
            format_args!(
                "navigate.start from={original_path:?} to={path:?} history={history_mode:?} same_path={}",
                path == original_path
            ),
        );

        if path == self.path && !self.is_sidebar_group_view() {
            if let Some(cx) = cx.as_deref_mut() {
                self.refresh_address_suggestions_after_navigation(cx);
            }
            let reload_started = Instant::now();
            if select_after_load.is_empty() {
                if let Some(cx) = cx.as_deref_mut() {
                    self.reload_async_with_options_preserving_live_selection(
                        ReloadMode {
                            cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Cached,
                            preserve_selection: true,
                            rebuild_sidebar: true,
                            preserve_context_menu: false,
                        },
                        Vec::new(),
                        true,
                        true,
                        true,
                        cx,
                    );
                } else {
                    self.reload();
                }
            } else {
                self.reset_search_for_navigation();
                self.clear_selection();
                self.read_error = None;
                self.clear_operation_notice();
                self.scroll_to_top();
                if let Some(cx) = cx.as_deref_mut() {
                    self.reload_async_with_options(
                        ReloadMode {
                            cache_policy: crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Cached,
                            preserve_selection: false,
                            rebuild_sidebar: true,
                            preserve_context_menu: false,
                        },
                        select_after_load,
                        true,
                        false,
                        true,
                        cx,
                    );
                } else {
                    self.reload_for_navigation();
                    self.restore_selection_from_paths(&select_after_load);
                }
            }
            crate::debug_options::log_nav_timing(
                reload_started.elapsed(),
                format_args!("navigate.reload same_path=true path={:?}", self.path),
            );
            crate::debug_options::log_nav_timing(
                total_started.elapsed(),
                format_args!(
                    "navigate.total from={original_path:?} to={:?} same_path=true",
                    self.path
                ),
            );
            return;
        }

        let select_after_load = if select_after_load.is_empty() {
            (self.path.parent() == Some(path.as_path()))
                .then(|| self.path.clone())
                .into_iter()
                .collect()
        } else {
            select_after_load
        };

        let pre_reload_started = Instant::now();
        if matches!(history_mode, HistoryMode::Record) {
            self.back_stack.push(original_location);
            self.forward_stack.clear();
        }

        if let Some(cx) = cx.as_deref_mut() {
            self.cancel_image_thumbnail_extraction(cx);
            self.cancel_video_hover_preview(cx);
            self.cancel_text_hover_preview();
        }
        self.sidebar_group_view = None;
        self.path = path;
        if let Some(cx) = cx.as_deref_mut() {
            self.refresh_address_suggestions_after_navigation(cx);
        }
        self.sync_trash_view_settings();
        self.clear_git_entry_status();
        if !self.is_trash_view() {
            self.reset_folder_view_for_navigation(cx.as_deref().map(|cx| &**cx));
        }
        self.reset_search_for_navigation();
        self.clear_selection();
        self.read_error = None;
        self.clear_operation_notice();
        self.scroll_to_top();
        crate::debug_options::log_nav_timing(
            pre_reload_started.elapsed(),
            format_args!(
                "navigate.pre_reload from={original_path:?} to={:?} history={history_mode:?}",
                self.path
            ),
        );

        let reload_started = Instant::now();
        if let Some(cx) = cx.as_deref_mut() {
            if rebuild_sidebar {
                self.reload_async_with_options(
                    ReloadMode {
                        cache_policy:
                            crate::explorer::remote_directory_cache::DirectoryLoadPolicy::Cached,
                        preserve_selection: false,
                        rebuild_sidebar: true,
                        preserve_context_menu: false,
                    },
                    select_after_load.clone(),
                    true,
                    false,
                    true,
                    cx,
                );
            } else {
                self.reload_for_navigation_async(select_after_load.clone(), true, cx);
            }
        } else {
            self.reload_for_navigation();
        }
        crate::debug_options::log_nav_timing(
            reload_started.elapsed(),
            format_args!("navigate.reload same_path=false path={:?}", self.path),
        );

        if cx.is_none() && !select_after_load.is_empty() {
            let selection_started = Instant::now();
            self.restore_selection_from_paths(&select_after_load);
            crate::debug_options::log_nav_timing(
                selection_started.elapsed(),
                format_args!(
                    "navigate.select_origin paths={} selected={}",
                    select_after_load.len(),
                    self.selection.selected_indices.len()
                ),
            );
        }
        crate::debug_options::log_nav_timing(
            total_started.elapsed(),
            format_args!(
                "navigate.total from={original_path:?} to={:?} same_path=false entries={} read_error={}",
                self.path,
                self.entries.len(),
                self.read_error.is_some()
            ),
        );
    }

    #[cfg(test)]
    pub(super) fn navigate_to_sidebar_path(&mut self, path: PathBuf) {
        self.navigate_to_directory(path, HistoryMode::Record);
    }

    #[cfg_attr(target_os = "windows", allow(dead_code))]
    pub(super) fn navigate_to_sidebar_path_with_watcher(
        &mut self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to_directory_with_watcher(path, HistoryMode::Record, cx);
    }

    pub(super) fn navigate_to_sidebar_group(
        &mut self,
        kind: SidebarGroupKind,
        cx: &mut Context<Self>,
    ) {
        self.cancel_pending_transfer_reveal();
        #[cfg(target_os = "windows")]
        {
            self.network_connect_task = None;
        }
        if self.active_sidebar_group() == Some(kind) {
            self.refresh_sidebar_group_view(cx);
            return;
        }

        self.back_stack.push(self.current_navigation_location());
        self.forward_stack.clear();
        self.directory_load_generation = self.directory_load_generation.wrapping_add(1);
        self.directory_watch_generation = self.directory_watch_generation.wrapping_add(1);
        self.clipboard_target_revision = self.clipboard_target_revision.wrapping_add(1);
        self.directory_load_task = None;
        self.loading_path = None;
        self.hide_live_entries_during_load = false;
        self.directory_watcher = None;
        self.cancel_image_thumbnail_extraction(cx);
        self.cancel_video_hover_preview(cx);
        self.cancel_text_hover_preview();
        self.cancel_active_rename();
        self.cancel_address_bar_edit();
        self.reset_search_for_navigation();
        self.clear_selection();
        self.read_error = None;
        self.clear_operation_notice();
        self.clear_repository_metadata();
        self.clear_git_entry_status();
        self.scroll_to_top();
        self.sidebar_group_view = Some(SidebarGroupViewState::new(kind, &self.sidebar_sections));
        self.sync_trash_view_settings();
        self.reset_folder_view_for_navigation(Some(cx));
        self.rebuild_sidebar_group_entries(&[]);
        self.schedule_sidebar_group_capacities(cx);
    }

    #[cfg(target_os = "windows")]
    pub(super) fn navigate_to_sidebar_path_with_watcher_and_parent(
        &mut self,
        path: PathBuf,
        parent: Option<windows::Win32::Foundation::HWND>,
        cx: &mut Context<Self>,
    ) {
        self.navigate_to_directory_with_watcher_and_parent(path, HistoryMode::Record, parent, cx);
    }

    #[cfg(target_os = "windows")]
    pub(super) fn connect_network_path_with_watcher(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        parent: Option<windows::Win32::Foundation::HWND>,
        initial_load: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.connect_network_path_with_watcher_selecting(
            path,
            history_mode,
            parent,
            Vec::new(),
            initial_load,
            cx,
        )
    }

    #[cfg(target_os = "windows")]
    fn connect_network_path_with_watcher_selecting(
        &mut self,
        path: PathBuf,
        history_mode: HistoryMode,
        parent: Option<windows::Win32::Foundation::HWND>,
        select_after_load: Vec<PathBuf>,
        initial_load: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        self.network_connect_task = None;
        if super::remote_fs::is_remote(&path)
            || !path.has_root()
            || super::trash::is_root(&path)
            || super::archive_fs::is_archive_path(&path)
            || super::portable_devices::is_portable_path(&path)
        {
            return false;
        }
        #[cfg(test)]
        let test_target = {
            let Some(target) =
                crate::explorer::filesystem::network_connection_target_for_path(&path)
            else {
                return false;
            };
            self.set_info_notice(format!("Connecting to {}...", target.label));
            Some(target)
        };
        #[cfg(not(test))]
        let test_target = None;

        if initial_load {
            self.loading_path = Some(path.clone());
            self.read_error = None;
        }
        let parent = parent.map(|parent| parent.0 as isize);
        let task = cx.spawn(async move |this, cx| {
            let lookup_path = path.clone();
            let target = match test_target {
                Some(target) => Some(target),
                None => {
                    cx.background_executor()
                        .spawn(async move {
                            let _span = crate::startup_trace::Span::new(
                                "directory_windows_connection_check",
                            );
                            crate::explorer::filesystem::network_connection_target_for_path(
                                &lookup_path,
                            )
                        })
                        .await
                }
            };
            let Some(target) = target else {
                let _ = this.update(cx, |explorer, cx| {
                    explorer.network_connect_task = None;
                    if initial_load {
                        explorer.start_initial_directory_load(cx);
                    } else {
                        explorer
                            .navigate_to_directory_with_watcher_after_platform_connect_selecting(
                                path,
                                history_mode,
                                select_after_load,
                                cx,
                            );
                    }
                    cx.notify();
                });
                return;
            };
            let label = target.label.clone();
            let _ = this.update(cx, |explorer, cx| {
                explorer.set_info_notice(format!("Connecting to {label}..."));
                cx.notify();
            });
            let result = cx
                .background_executor()
                .spawn(async move {
                    let _span = crate::startup_trace::Span::new("directory_windows_connect");
                    let parent =
                        parent.map(|parent| windows::Win32::Foundation::HWND(parent as *mut _));
                    crate::explorer::filesystem::connect_network_target(&target, parent)
                })
                .await;

            let _ = this.update(cx, |explorer, cx| {
                explorer.network_connect_task = None;
                if initial_load && explorer.loading_path.as_deref() == Some(path.as_path()) {
                    explorer.loading_path = None;
                }
                match result {
                    Ok(()) => {
                        explorer.navigate_to_directory_inner_with_options(
                            path,
                            history_mode,
                            Some(cx),
                            true,
                            select_after_load,
                        );
                    }
                    Err(error) => {
                        let error_message = format!("Could not connect to {label}: {error}");
                        if initial_load && explorer.path == path {
                            explorer.read_error = Some(error_message.clone());
                        }
                        explorer.set_error_notice(error_message);
                    }
                }
                cx.notify();
            });
        });
        self.network_connect_task = Some(task);
        true
    }

    pub(super) fn redirect_after_mounted_volume_ejected_with_watcher(
        &mut self,
        ejected_root: &Path,
        cx: &mut Context<Self>,
    ) -> bool {
        if !path_is_same_or_descendant(&self.path, ejected_root) {
            return false;
        }

        if cfg!(test) {
            let target = Self::choose_volume_redirect(
                &mut self.back_stack,
                &mut self.forward_stack,
                ejected_root,
                local_drive_roots(),
                Some(default_start_path()),
            );
            return target.is_some_and(|target| {
                self.navigate_to_directory_inner_with_options(
                    target,
                    HistoryMode::Preserve,
                    Some(cx),
                    true,
                    Vec::new(),
                );
                true
            });
        }
        if self.volume_redirect_task.is_some() {
            return true;
        }
        let path = self.path.clone();
        let back = self.back_stack.clone();
        let forward = self.forward_stack.clone();
        let ejected = ejected_root.to_path_buf();
        self.volume_redirect_task = Some(cx.spawn(async move |this, cx| {
            let mut remaining_back = back.clone();
            let mut remaining_forward = forward.clone();
            let (target, remaining_back, remaining_forward) = cx
                .background_executor()
                .spawn(async move {
                    let target = Self::choose_volume_redirect(
                        &mut remaining_back,
                        &mut remaining_forward,
                        &ejected,
                        local_drive_roots(),
                        Some(default_start_path()),
                    );
                    (target, remaining_back, remaining_forward)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.volume_redirect_task = None;
                if view.path == path && view.back_stack == back && view.forward_stack == forward {
                    view.back_stack = remaining_back;
                    view.forward_stack = remaining_forward;
                    if let Some(target) = target {
                        view.navigate_to_directory_inner_with_options(
                            target,
                            HistoryMode::Preserve,
                            Some(cx),
                            true,
                            Vec::new(),
                        );
                        cx.notify();
                    }
                }
            });
        }));
        true
    }

    #[cfg(test)]
    fn mounted_volume_eject_redirect_target_from(
        &mut self,
        ejected_root: &Path,
        drive_roots: impl IntoIterator<Item = PathBuf>,
        default_start: Option<PathBuf>,
    ) -> Option<PathBuf> {
        Self::choose_volume_redirect(
            &mut self.back_stack,
            &mut self.forward_stack,
            ejected_root,
            drive_roots,
            default_start,
        )
    }

    fn choose_volume_redirect(
        back_stack: &mut Vec<NavigationLocation>,
        forward_stack: &mut Vec<NavigationLocation>,
        ejected_root: &Path,
        drive_roots: impl IntoIterator<Item = PathBuf>,
        default_start: Option<PathBuf>,
    ) -> Option<PathBuf> {
        let mut target = None;
        while let Some(candidate) = back_stack.pop() {
            if let NavigationLocation::Directory(path) = candidate {
                if mounted_volume_redirect_candidate_is_valid(&path, ejected_root) {
                    target = Some(path);
                    break;
                }
            }
        }

        let retain_location = |location: &NavigationLocation| match location {
            NavigationLocation::Directory(path) => !path_is_same_or_descendant(path, ejected_root),
            NavigationLocation::SidebarGroup(_) | NavigationLocation::Trash => true,
        };
        back_stack.retain(retain_location);
        forward_stack.retain(retain_location);

        target
            .or_else(|| {
                drive_roots
                    .into_iter()
                    .find(|path| mounted_volume_redirect_candidate_is_valid(path, ejected_root))
            })
            .or_else(|| {
                default_start
                    .filter(|path| mounted_volume_redirect_candidate_is_valid(path, ejected_root))
            })
    }

    #[cfg(test)]
    pub(super) fn navigate_back(&mut self) {
        if let Some(location) = self.back_stack.pop() {
            self.forward_stack.push(self.current_navigation_location());
            match location {
                NavigationLocation::Trash => {
                    self.navigate_to_directory(super::trash::root(), HistoryMode::Preserve)
                }
                NavigationLocation::Directory(path) => {
                    self.navigate_to_directory(path, HistoryMode::Preserve)
                }
                NavigationLocation::SidebarGroup(kind) => {
                    self.sidebar_group_view =
                        Some(SidebarGroupViewState::new(kind, &self.sidebar_sections));
                    self.reset_search_for_navigation();
                    self.rebuild_sidebar_group_entries(&[]);
                }
            }
        }
    }

    pub(super) fn navigate_back_with_watcher(&mut self, cx: &mut Context<Self>) {
        if let Some(location) = self.back_stack.pop() {
            self.forward_stack.push(self.current_navigation_location());
            self.navigate_to_location_with_watcher(location, cx);
        }
    }

    #[cfg(test)]
    pub(super) fn navigate_forward(&mut self) {
        if let Some(location) = self.forward_stack.pop() {
            self.back_stack.push(self.current_navigation_location());
            match location {
                NavigationLocation::Trash => {
                    self.navigate_to_directory(super::trash::root(), HistoryMode::Preserve)
                }
                NavigationLocation::Directory(path) => {
                    self.navigate_to_directory(path, HistoryMode::Preserve)
                }
                NavigationLocation::SidebarGroup(kind) => {
                    self.sidebar_group_view =
                        Some(SidebarGroupViewState::new(kind, &self.sidebar_sections));
                    self.reset_search_for_navigation();
                    self.rebuild_sidebar_group_entries(&[]);
                }
            }
        }
    }

    pub(super) fn navigate_forward_with_watcher(&mut self, cx: &mut Context<Self>) {
        if let Some(location) = self.forward_stack.pop() {
            self.back_stack.push(self.current_navigation_location());
            self.navigate_to_location_with_watcher(location, cx);
        }
    }

    fn navigate_to_location_with_watcher(
        &mut self,
        location: NavigationLocation,
        cx: &mut Context<Self>,
    ) {
        match location {
            NavigationLocation::Trash => self.navigate_to_directory_with_watcher(
                super::trash::root(),
                HistoryMode::Preserve,
                cx,
            ),
            NavigationLocation::Directory(path) => {
                self.navigate_to_directory_with_watcher(path, HistoryMode::Preserve, cx)
            }
            NavigationLocation::SidebarGroup(kind) => {
                #[cfg(target_os = "windows")]
                {
                    self.network_connect_task = None;
                }
                self.directory_load_generation = self.directory_load_generation.wrapping_add(1);
                self.directory_watch_generation = self.directory_watch_generation.wrapping_add(1);
                self.clear_repository_metadata();
                self.clipboard_target_revision = self.clipboard_target_revision.wrapping_add(1);
                self.directory_load_task = None;
                self.loading_path = None;
                self.directory_watcher = None;
                self.reset_search_for_navigation();
                self.clear_selection();
                self.read_error = None;
                self.clear_operation_notice();
                self.sidebar_group_view =
                    Some(SidebarGroupViewState::new(kind, &self.sidebar_sections));
                self.sync_trash_view_settings();
                self.reset_folder_view_for_navigation(Some(cx));
                self.rebuild_sidebar_group_entries(&[]);
                self.schedule_sidebar_group_capacities(cx);
            }
        }
    }

    #[cfg(test)]
    pub(super) fn navigate_up(&mut self) {
        if self.is_sidebar_group_view() {
            return;
        }
        if let Some(parent) = navigation_parent(&self.path) {
            self.navigate_to_directory(parent, HistoryMode::Record);
        }
    }

    pub(super) fn navigate_up_with_watcher(&mut self, cx: &mut Context<Self>) {
        if self.is_sidebar_group_view() {
            return;
        }
        if let Some((parent, selected)) = crate::explorer::archive_fs::exit_selection(&self.path) {
            self.navigate_to_directory_with_watcher_selecting(
                parent,
                HistoryMode::Record,
                vec![selected],
                cx,
            );
            return;
        }
        if let Some(parent) = navigation_parent(&self.path) {
            self.navigate_to_directory_with_watcher(parent, HistoryMode::Record, cx);
        }
    }

    pub(super) fn can_go_back(&self) -> bool {
        !self.back_stack.is_empty()
    }

    pub(super) fn can_go_forward(&self) -> bool {
        !self.forward_stack.is_empty()
    }

    pub(super) fn can_go_up(&self) -> bool {
        !self.is_sidebar_group_view() && navigation_parent(&self.path).is_some()
    }

    pub(super) fn normalize_entry_click_count(
        &mut self,
        entry: &FileEntry,
        raw_click_count: usize,
    ) -> usize {
        let effective_click_count = self
            .entry_click_sequence
            .as_ref()
            .filter(|sequence| {
                sequence.path == entry.path
                    && raw_click_count == sequence.last_raw_click_count.saturating_add(1)
            })
            .map_or(1, |sequence| sequence.effective_click_count + 1);

        self.entry_click_sequence = Some(EntryClickSequence {
            path: entry.path.clone(),
            last_raw_click_count: raw_click_count,
            effective_click_count,
        });

        effective_click_count
    }

    #[cfg(test)]
    pub(super) fn handle_entry_click(
        &mut self,
        entry: &FileEntry,
        click_count: usize,
        modifiers: SelectionModifiers,
    ) -> Option<EntryAction> {
        self.handle_entry_click_inner(
            entry,
            click_count,
            modifiers,
            DirectoryOpenMode::CurrentTab,
            None,
            true,
        )
    }

    pub(super) fn handle_entry_click_with_watcher_and_directory_mode(
        &mut self,
        entry: &FileEntry,
        click_count: usize,
        modifiers: SelectionModifiers,
        directory_open_mode: DirectoryOpenMode,
        cx: &mut Context<Self>,
    ) -> Option<EntryAction> {
        self.handle_entry_click_inner(
            entry,
            click_count,
            modifiers,
            directory_open_mode,
            Some(cx),
            true,
        )
    }

    pub(super) fn handle_entry_click_after_mouse_down_selection_with_watcher_and_directory_mode(
        &mut self,
        entry: &FileEntry,
        click_count: usize,
        directory_open_mode: DirectoryOpenMode,
        cx: &mut Context<Self>,
    ) -> Option<EntryAction> {
        self.handle_entry_click_inner(
            entry,
            click_count,
            SelectionModifiers::default(),
            directory_open_mode,
            Some(cx),
            false,
        )
    }

    fn handle_entry_click_inner(
        &mut self,
        entry: &FileEntry,
        click_count: usize,
        modifiers: SelectionModifiers,
        directory_open_mode: DirectoryOpenMode,
        cx: Option<&mut Context<Self>>,
        apply_selection: bool,
    ) -> Option<EntryAction> {
        if apply_selection {
            self.apply_entry_click_selection(entry, modifiers);
        } else {
            self.cancel_pending_click_rename();
            self.clear_operation_notice();
        }

        if click_count != 2 {
            return None;
        }
        if super::trash::is_item(&entry.path) {
            if let Some(cx) = cx {
                self.open_bin_properties(std::slice::from_ref(&entry.path), cx);
            }
            return None;
        }

        self.entry_click_sequence = None;

        if super::archive_fs::is_archive_entry(entry) {
            Some(match directory_open_mode {
                DirectoryOpenMode::CurrentTab => EntryAction::OpenArchive(entry.path.clone()),
                DirectoryOpenMode::NewTab => EntryAction::OpenArchiveInNewTab(entry.path.clone()),
            })
        } else if entry.is_app_bundle() {
            Some(EntryAction::OpenFile(entry.path.clone()))
        } else if entry.is_directory_like() {
            self.activate_directory(
                entry.navigation_path().to_path_buf(),
                directory_open_mode,
                cx,
            )
        } else {
            Some(EntryAction::OpenFile(entry.path.clone()))
        }
    }

    pub(super) fn handle_entry_properties_click(
        &mut self,
        entry: &FileEntry,
        modifiers: SelectionModifiers,
    ) {
        self.apply_entry_click_selection(entry, modifiers);
        self.entry_click_sequence = None;
    }

    fn apply_entry_click_selection(&mut self, entry: &FileEntry, modifiers: SelectionModifiers) {
        self.cancel_pending_click_rename();

        if let Some(ix) = self.entry_index_by_path(&entry.path) {
            self.apply_click_selection(ix, modifiers);
        } else {
            self.clear_selection();
        }
        self.clear_operation_notice();
    }

    pub(super) fn apply_entry_mouse_down_selection(
        &mut self,
        entry: &FileEntry,
        modifiers: SelectionModifiers,
    ) {
        self.cancel_pending_transfer_reveal();
        self.cancel_pending_click_rename();

        if let Some(ix) = self.entry_index_by_path(&entry.path) {
            let was_selected = self.entry_is_selected(ix);
            let selection_applied = modifiers.toggle || modifiers.extend || !was_selected;
            if selection_applied {
                self.apply_click_selection(ix, modifiers);
            }
            self.mouse_down_entry_selection = Some(MouseDownEntrySelection {
                path: entry.path.clone(),
                modifiers,
                was_selected,
                selection_applied,
            });
        } else {
            self.clear_selection();
            self.mouse_down_entry_selection = None;
        }

        self.clear_operation_notice();
    }

    pub(super) fn take_mouse_down_entry_selection(
        &mut self,
        entry: &FileEntry,
        modifiers: SelectionModifiers,
    ) -> Option<MouseDownEntrySelection> {
        let selection = self.mouse_down_entry_selection.take()?;
        (selection.path == entry.path && selection.modifiers == modifiers).then_some(selection)
    }

    pub(super) fn handle_entry_middle_click(
        &mut self,
        entry: &FileEntry,
        modifiers: SelectionModifiers,
    ) -> Option<PathBuf> {
        self.cancel_pending_click_rename();
        if super::trash::is_item(&entry.path) {
            return None;
        }

        let target = if super::archive_fs::is_archive_entry(entry) {
            entry.path.clone()
        } else {
            directory_new_tab_target(entry)?
        };

        if let Some(ix) = self.entry_index_by_path(&entry.path) {
            self.apply_click_selection(ix, modifiers);
        } else {
            self.clear_selection();
        }
        self.clear_operation_notice();

        Some(target)
    }

    #[cfg(test)]
    pub(super) fn activate_focused_entry(&mut self, open_files: bool) -> Option<EntryAction> {
        self.activate_focused_entry_inner(open_files, DirectoryOpenMode::CurrentTab, None)
    }

    #[cfg(test)]
    pub(super) fn activate_focused_entry_in_new_tab(
        &mut self,
        open_files: bool,
    ) -> Option<EntryAction> {
        self.activate_focused_entry_inner(open_files, DirectoryOpenMode::NewTab, None)
    }

    pub(super) fn activate_focused_entry_with_watcher(
        &mut self,
        open_files: bool,
        cx: &mut Context<Self>,
    ) -> Option<EntryAction> {
        self.activate_focused_entry_inner(open_files, DirectoryOpenMode::CurrentTab, Some(cx))
    }

    pub(super) fn activate_focused_entry_in_new_tab_with_watcher(
        &mut self,
        open_files: bool,
        cx: &mut Context<Self>,
    ) -> Option<EntryAction> {
        self.activate_focused_entry_inner(open_files, DirectoryOpenMode::NewTab, Some(cx))
    }

    fn activate_focused_entry_inner(
        &mut self,
        open_files: bool,
        directory_open_mode: DirectoryOpenMode,
        cx: Option<&mut Context<Self>>,
    ) -> Option<EntryAction> {
        let entry = self.focused_entry()?.clone();
        self.clear_operation_notice();
        if super::trash::is_item(&entry.path) {
            if let Some(cx) = cx {
                self.open_bin_properties(std::slice::from_ref(&entry.path), cx);
            }
            return None;
        }

        if super::archive_fs::is_archive_entry(&entry) {
            Some(match directory_open_mode {
                DirectoryOpenMode::CurrentTab => EntryAction::OpenArchive(entry.path),
                DirectoryOpenMode::NewTab => EntryAction::OpenArchiveInNewTab(entry.path),
            })
        } else if entry.is_app_bundle() {
            if open_files {
                Some(EntryAction::OpenFile(entry.path))
            } else {
                None
            }
        } else if entry.is_directory_like() {
            self.activate_directory(
                entry.navigation_path().to_path_buf(),
                directory_open_mode,
                cx,
            )
        } else if open_files {
            Some(EntryAction::OpenFile(entry.path))
        } else {
            None
        }
    }

    fn activate_directory(
        &mut self,
        path: PathBuf,
        directory_open_mode: DirectoryOpenMode,
        cx: Option<&mut Context<Self>>,
    ) -> Option<EntryAction> {
        match directory_open_mode {
            DirectoryOpenMode::CurrentTab => {
                if let Some(cx) = cx {
                    self.navigate_to_directory_with_watcher(path, HistoryMode::Record, cx);
                } else {
                    self.navigate_to_directory_inner(path, HistoryMode::Record, None);
                }
                None
            }
            DirectoryOpenMode::NewTab => Some(EntryAction::OpenDirectoryInNewTab(path)),
        }
    }

    pub(super) fn perform_entry_action(
        &mut self,
        action: EntryAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            EntryAction::OpenFile(path) => self.open_file_with_default_app(&path, window, cx),
            EntryAction::OpenDirectoryInNewTab(path) => {
                cx.emit(ExplorerViewEvent::OpenDirectoryInNewTab(path));
            }
            EntryAction::OpenArchive(path) => {
                self.open_archive_targets(vec![(path, true)], false, cx)
            }
            EntryAction::OpenArchiveInNewTab(path) => {
                self.open_archive_targets(vec![(path, true)], true, cx)
            }
        }
    }

    pub(super) fn open_archive_targets(
        &mut self,
        targets: Vec<(PathBuf, bool)>,
        new_tab: bool,
        cx: &mut Context<Self>,
    ) {
        if targets.iter().all(|(_, archive)| !archive) {
            for (path, _) in targets {
                cx.emit(ExplorerViewEvent::OpenDirectoryInNewTab(path));
            }
            return;
        }
        let revision = self.clipboard_target_revision;
        let task = cx.spawn(async move |this, cx| {
            let results = cx
                .background_executor()
                .spawn(async move {
                    targets
                        .into_iter()
                        .map(|(path, archive)| {
                            if archive {
                                super::archive_fs::mount(&path)
                            } else {
                                Ok(path)
                            }
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if !new_tab {
                    view.archive_open_task = None;
                }
                if !new_tab && revision != view.clipboard_target_revision {
                    return;
                }
                for result in results {
                    match result {
                        Ok(root) if new_tab => {
                            cx.emit(ExplorerViewEvent::OpenDirectoryInNewTab(root))
                        }
                        Ok(root) => {
                            view.navigate_to_directory_with_watcher(root, HistoryMode::Record, cx)
                        }
                        Err(error) => view.set_error_notice(error),
                    }
                }
                cx.notify();
            });
        });
        if new_tab {
            task.detach();
        } else {
            self.archive_open_task = Some(task);
        }
    }

    #[cfg(test)]
    fn open_settings_file_with(
        &mut self,
        path: Option<&Path>,
        open: impl FnOnce(&Path) -> std::io::Result<()>,
    ) {
        let Some(path) = path else {
            self.set_error_notice(
                "Could not open settings.json: settings file path is unavailable".to_owned(),
            );
            return;
        };

        self.handle_open_file_result(path, open(path));
    }

    #[cfg(test)]
    pub(super) fn handle_open_file_result(&mut self, path: &Path, result: std::io::Result<()>) {
        match result {
            Ok(()) => self.clear_operation_notice(),
            Err(error) => {
                self.set_error_notice(format_open_error(path, &error));
            }
        }
    }
}

pub(super) fn directory_new_tab_target(entry: &FileEntry) -> Option<PathBuf> {
    (entry.is_directory_like() && !entry.is_app_bundle())
        .then(|| entry.navigation_path().to_path_buf())
}

fn mounted_volume_redirect_candidate_is_valid(path: &Path, ejected_root: &Path) -> bool {
    !path_is_same_or_descendant(path, ejected_root) && path.is_dir()
}

#[cfg(test)]
mod tests {

    use super::*;
    use crate::explorer::{
        context_menu::ContextMenuState,
        entry::{DirectoryLinkKind, EntryKind, FileEntry, ShellShortcutTargetKind},
        sidebar::{SidebarItem, SidebarItemKind, SidebarSections},
        test_support::TempDir,
        view::{ExplorerView, ViewModeSelection},
    };
    use crate::settings::FileViewMode;
    use std::{fs, path::PathBuf};

    #[cfg(target_os = "windows")]
    fn network_test_target() -> crate::explorer::filesystem::NetworkConnectionTarget {
        crate::explorer::filesystem::NetworkConnectionTarget {
            label: "Team Share (S:)".to_owned(),
            remote_name: r"\\server\share".to_owned(),
            local_name: Some("S:".to_owned()),
        }
    }

    #[cfg(target_os = "windows")]
    fn network_test_connector_failure(
        _: &crate::explorer::filesystem::NetworkConnectionTarget,
        _: Option<windows::Win32::Foundation::HWND>,
    ) -> std::io::Result<()> {
        Err(std::io::Error::new(
            std::io::ErrorKind::NotFound,
            "network path missing",
        ))
    }

    #[cfg(target_os = "windows")]
    fn network_test_connector_success(
        _: &crate::explorer::filesystem::NetworkConnectionTarget,
        _: Option<windows::Win32::Foundation::HWND>,
    ) -> std::io::Result<()> {
        Ok(())
    }

    #[cfg(target_os = "windows")]
    fn network_test_connector_slow_failure(
        target: &crate::explorer::filesystem::NetworkConnectionTarget,
        parent: Option<windows::Win32::Foundation::HWND>,
    ) -> std::io::Result<()> {
        std::thread::sleep(std::time::Duration::from_millis(250));
        network_test_connector_failure(target, parent)
    }

    #[test]
    fn navigating_to_valid_directory_updates_path_and_clears_selection() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir_all(&child).expect("create child directory");
        fs::write(child.join("inside.txt"), b"data").expect("create child file");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&child);
        view.set_error_notice("stale error".to_owned());

        view.navigate_to_directory(child.clone(), HistoryMode::Record);

        assert_eq!(view.path, child);
        assert!(view.selected_paths().is_empty());
        assert_eq!(view.read_error, None);
        assert_eq!(view.operation_notice, None);
        assert_eq!(view.back_stack, vec![temp.path().to_path_buf()]);
        assert!(view.forward_stack.is_empty());
        assert_eq!(view.entries.len(), 1);
        assert_eq!(view.entries[0].name, "inside.txt");
    }

    #[test]
    fn sidebar_group_locations_participate_in_back_and_forward_history() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir(&child).expect("create child directory");
        let drive = SidebarItem {
            label: "Test drive".to_owned(),
            path: temp.path().to_path_buf(),
            kind: SidebarItemKind::Drive,
            configured_index: None,
        };
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.sidebar_sections = SidebarSections {
            drives: vec![drive],
            ..SidebarSections::default()
        };
        view.sidebar_group_view = Some(SidebarGroupViewState::new(
            SidebarGroupKind::Drives,
            &view.sidebar_sections,
        ));
        view.rebuild_sidebar_group_entries(&[]);

        view.navigate_to_directory(child.clone(), HistoryMode::Record);

        assert_eq!(
            view.back_stack,
            vec![NavigationLocation::SidebarGroup(SidebarGroupKind::Drives)]
        );
        assert!(!view.is_sidebar_group_view());

        view.navigate_back();
        assert_eq!(view.active_sidebar_group(), Some(SidebarGroupKind::Drives));
        assert_eq!(view.forward_stack, vec![child.clone()]);

        view.navigate_forward();
        assert!(!view.is_sidebar_group_view());
        assert_eq!(view.path, child);
    }

    #[test]
    fn navigating_to_directory_selecting_path_clears_search_and_selects_item() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        let selected = child.join("inside.txt");
        fs::create_dir_all(&child).expect("create child directory");
        fs::write(&selected, b"data").expect("create child file");
        fs::write(child.join("other.png"), b"image").expect("create other file");
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.set_search_query("child".to_owned());

        view.navigate_to_directory_inner_selecting(
            child.clone(),
            HistoryMode::Record,
            None,
            vec![selected.clone()],
        );

        assert_eq!(view.path, child);
        assert_eq!(view.search_query(), "");
        assert_eq!(view.selected_paths(), vec![selected]);
        assert_eq!(view.back_stack, vec![temp.path().to_path_buf()]);
        assert!(view.forward_stack.is_empty());
        assert_eq!(view.entries.len(), 2);
    }

    #[test]
    fn navigation_closes_open_context_menu() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir_all(&child).expect("create child directory");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.context_menu = Some(ContextMenuState::new(
            gpui::point(gpui::px(20.0), gpui::px(20.0)),
            Vec::new(),
        ));

        view.navigate_to_directory(child, HistoryMode::Record);

        assert!(view.context_menu.is_none());
    }

    #[test]
    fn navigating_to_missing_directory_sets_read_error_and_empty_entries() {
        let temp = TempDir::new();
        let missing = temp.path().join("missing");
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_index(0);

        view.navigate_to_directory(missing.clone(), HistoryMode::Record);

        assert_eq!(view.path, missing);
        assert!(view.selected_paths().is_empty());
        assert!(view.read_error.is_some());
        assert!(view.entries.is_empty());
        assert_eq!(view.back_stack, vec![temp.path().to_path_buf()]);
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn mounted_volume_eject_redirect_uses_most_recent_valid_history_path() {
        let temp = TempDir::new();
        let ejected_root = temp.path().join("drive");
        let current = ejected_root.join("folder");
        let older = temp.path().join("older");
        let newest_valid = temp.path().join("newest-valid");
        fs::create_dir_all(&current).expect("create ejected folder");
        fs::create_dir_all(&older).expect("create older history");
        fs::create_dir_all(&newest_valid).expect("create newest history");

        let mut view = ExplorerView::new(current);
        view.back_stack = vec![older.clone().into(), newest_valid.clone().into()];

        let target = view
            .mounted_volume_eject_redirect_target_from(&ejected_root, Vec::new(), None)
            .expect("redirect target");

        assert_eq!(target, newest_valid);
        assert_eq!(view.back_stack, vec![older]);
    }

    #[test]
    fn mounted_volume_eject_redirect_skips_missing_and_ejected_history_paths() {
        let temp = TempDir::new();
        let ejected_root = temp.path().join("drive");
        let current = ejected_root.join("folder");
        let valid = temp.path().join("valid");
        let missing = temp.path().join("missing");
        let ejected_history = ejected_root.join("old");
        let retained_forward = temp.path().join("retained-forward");
        fs::create_dir_all(&current).expect("create ejected folder");
        fs::create_dir_all(&valid).expect("create valid history");
        fs::create_dir_all(&ejected_history).expect("create ejected history");
        fs::create_dir_all(&retained_forward).expect("create retained forward history");

        let mut view = ExplorerView::new(current);
        view.back_stack = vec![
            valid.clone().into(),
            ejected_history.clone().into(),
            missing.into(),
        ];
        view.forward_stack = vec![ejected_history.into(), retained_forward.clone().into()];

        let target = view
            .mounted_volume_eject_redirect_target_from(&ejected_root, Vec::new(), None)
            .expect("redirect target");

        assert_eq!(target, valid);
        assert!(view.back_stack.is_empty());
        assert_eq!(view.forward_stack, vec![retained_forward]);
    }

    #[test]
    fn mounted_volume_eject_redirect_falls_back_to_existing_drive_root() {
        let temp = TempDir::new();
        let ejected_root = temp.path().join("drive");
        let current = ejected_root.join("folder");
        let other_root = temp.path().join("other-root");
        let default_start = temp.path().join("default-start");
        fs::create_dir_all(&current).expect("create ejected folder");
        fs::create_dir_all(&other_root).expect("create other root");
        fs::create_dir_all(&default_start).expect("create default start");

        let mut view = ExplorerView::new(current);

        let target = view
            .mounted_volume_eject_redirect_target_from(
                &ejected_root,
                vec![ejected_root.clone(), other_root.clone()],
                Some(default_start),
            )
            .expect("redirect target");

        assert_eq!(target, other_root);
    }

    #[test]
    fn mounted_volume_eject_redirect_falls_back_to_default_start_path() {
        let temp = TempDir::new();
        let ejected_root = temp.path().join("drive");
        let current = ejected_root.join("folder");
        let missing_root = temp.path().join("missing-root");
        let default_start = temp.path().join("default-start");
        fs::create_dir_all(&current).expect("create ejected folder");
        fs::create_dir_all(&default_start).expect("create default start");

        let mut view = ExplorerView::new(current);

        let target = view
            .mounted_volume_eject_redirect_target_from(
                &ejected_root,
                vec![ejected_root.clone(), missing_root],
                Some(default_start.clone()),
            )
            .expect("redirect target");

        assert_eq!(target, default_start);
    }

    #[test]
    fn single_click_selects_without_navigating() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir_all(&child).expect("create child directory");
        let entry = FileEntry {
            regular_file: false,
            path: child.clone(),
            name: "child".to_owned(),
            kind: EntryKind::Directory,
            modified: None,
            size: None,
        };
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.set_error_notice("stale error".to_owned());

        let action = view.handle_entry_click(&entry, 1, SelectionModifiers::default());

        assert_eq!(action, None);
        assert_eq!(view.path, temp.path());
        assert_eq!(view.selected_paths(), vec![child]);
        assert_eq!(view.operation_notice, None);
        assert!(view.back_stack.is_empty());
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn double_click_opens_files_and_navigates_directories() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        let file = temp.path().join("file.txt");
        fs::create_dir_all(&child).expect("create child directory");
        fs::write(&file, b"data").expect("create file");

        let file_entry = FileEntry {
            regular_file: false,
            path: file.clone(),
            name: "file.txt".to_owned(),
            kind: EntryKind::File,
            modified: None,
            size: Some(4),
        };
        let dir_entry = FileEntry {
            regular_file: false,
            path: child.clone(),
            name: "child".to_owned(),
            kind: EntryKind::Directory,
            modified: None,
            size: None,
        };
        let mut view = ExplorerView::new(temp.path().to_path_buf());

        let action = view.handle_entry_click(&file_entry, 2, SelectionModifiers::default());
        assert_eq!(action, Some(EntryAction::OpenFile(file.clone())));
        assert_eq!(view.path, temp.path());
        assert_eq!(view.selected_paths(), vec![file.clone()]);
        assert!(view.back_stack.is_empty());
        assert!(view.forward_stack.is_empty());

        let action = view.handle_entry_click(&dir_entry, 2, SelectionModifiers::default());
        assert_eq!(action, None);
        assert_eq!(view.path, child);
        assert!(view.selected_paths().is_empty());
        assert_eq!(view.back_stack, vec![temp.path().to_path_buf()]);
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn properties_click_selects_file_without_opening_it() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![
            FileEntry::test("first.txt", false, Some(1), None),
            FileEntry::test("second.txt", false, Some(1), None),
        ];
        view.select_single_index(0);

        let entry = view.entries[1].clone();
        view.handle_entry_properties_click(&entry, SelectionModifiers::default());

        assert_eq!(view.path, PathBuf::from("root"));
        assert_eq!(view.selected_paths(), vec![PathBuf::from("second.txt")]);
        assert!(view.back_stack.is_empty());
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn properties_click_selects_directory_without_navigating() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![
            FileEntry::test("first", true, None, None),
            FileEntry::test("second", true, None, None),
        ];
        view.select_single_index(0);

        let entry = view.entries[1].clone();
        view.handle_entry_properties_click(&entry, SelectionModifiers::default());

        assert_eq!(view.path, PathBuf::from("root"));
        assert_eq!(view.selected_paths(), vec![PathBuf::from("second")]);
        assert!(view.back_stack.is_empty());
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn entry_click_sequence_requires_consecutive_clicks_on_the_same_entry() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        let first = FileEntry::test("first.txt", false, Some(1), None);
        let second = FileEntry::test("second.txt", false, Some(1), None);

        assert_eq!(view.normalize_entry_click_count(&first, 1), 1);
        assert_eq!(view.normalize_entry_click_count(&first, 2), 2);
        assert_eq!(view.normalize_entry_click_count(&second, 3), 1);
        assert_eq!(view.normalize_entry_click_count(&second, 5), 1);
        assert_eq!(view.normalize_entry_click_count(&second, 1), 1);
        assert_eq!(view.normalize_entry_click_count(&second, 2), 2);
    }

    #[test]
    fn click_after_double_click_navigation_selects_without_opening() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        let file = child.join("inside.txt");
        fs::create_dir_all(&child).expect("create child directory");
        fs::write(&file, b"data").expect("create file");

        let child_entry = FileEntry {
            regular_file: false,
            path: child.clone(),
            name: "child".to_owned(),
            kind: EntryKind::Directory,
            modified: None,
            size: None,
        };
        let file_entry = FileEntry {
            regular_file: false,
            path: file.clone(),
            name: "inside.txt".to_owned(),
            kind: EntryKind::File,
            modified: None,
            size: Some(4),
        };
        let mut view = ExplorerView::new(temp.path().to_path_buf());

        let click_count = view.normalize_entry_click_count(&child_entry, 1);
        assert_eq!(
            view.handle_entry_click(&child_entry, click_count, SelectionModifiers::default()),
            None
        );
        let click_count = view.normalize_entry_click_count(&child_entry, 2);
        assert_eq!(
            view.handle_entry_click(&child_entry, click_count, SelectionModifiers::default()),
            None
        );
        assert_eq!(view.path, child);

        let click_count = view.normalize_entry_click_count(&file_entry, 3);
        let action =
            view.handle_entry_click(&file_entry, click_count, SelectionModifiers::default());
        assert_eq!(action, None);
        assert_eq!(view.selected_paths(), vec![file.clone()]);

        let click_count = view.normalize_entry_click_count(&file_entry, 4);
        let action =
            view.handle_entry_click(&file_entry, click_count, SelectionModifiers::default());
        assert_eq!(action, Some(EntryAction::OpenFile(file)));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn double_click_opens_app_bundles_instead_of_navigating_into_them() {
        let temp = TempDir::new();
        let app = temp.path().join("Preview.app");
        fs::create_dir_all(&app).expect("create app bundle");
        let entry = FileEntry {
            regular_file: false,
            path: app.clone(),
            name: "Preview.app".to_owned(),
            kind: EntryKind::Directory,
            modified: None,
            size: None,
        };
        let mut view = ExplorerView::new(temp.path().to_path_buf());

        let action = view.handle_entry_click(&entry, 2, SelectionModifiers::default());

        assert_eq!(action, Some(EntryAction::OpenFile(app.clone())));
        assert_eq!(view.path, temp.path());
        assert_eq!(view.selected_paths(), vec![app]);
        assert!(view.back_stack.is_empty());
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn middle_click_target_uses_real_directory_path() {
        let entry = FileEntry::test("folder", true, None, None);

        assert_eq!(
            directory_new_tab_target(&entry),
            Some(PathBuf::from("folder"))
        );
    }

    #[test]
    fn middle_click_target_uses_filesystem_directory_link_path() {
        let entry = FileEntry::test_directory_link("linked", DirectoryLinkKind::FilesystemLink);

        assert_eq!(
            directory_new_tab_target(&entry),
            Some(PathBuf::from("linked"))
        );
    }

    #[test]
    fn middle_click_target_uses_shell_directory_shortcut_target() {
        let entry = FileEntry::test_directory_link(
            "shortcut.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("target"),
                target_kind: ShellShortcutTargetKind::Directory,
            },
        );

        assert_eq!(
            directory_new_tab_target(&entry),
            Some(PathBuf::from("target"))
        );
    }

    #[test]
    fn middle_click_target_ignores_unresolved_shell_shortcuts() {
        let pending = FileEntry::test_directory_link(
            "pending.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("target"),
                target_kind: ShellShortcutTargetKind::Pending,
            },
        );
        let non_directory = FileEntry::test_directory_link(
            "file.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("target.txt"),
                target_kind: ShellShortcutTargetKind::NonDirectory,
            },
        );

        assert_eq!(directory_new_tab_target(&pending), None);
        assert_eq!(directory_new_tab_target(&non_directory), None);
    }

    #[test]
    fn middle_click_target_ignores_files_and_app_bundles() {
        let file = FileEntry::test("file.txt", false, Some(4), None);
        assert_eq!(directory_new_tab_target(&file), None);

        #[cfg(target_os = "macos")]
        {
            let app = FileEntry::test("Preview.app", true, None, None);
            assert_eq!(directory_new_tab_target(&app), None);
        }
    }

    #[test]
    fn middle_click_selects_directory_and_returns_background_tab_target() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![
            FileEntry::test("first", true, None, None),
            FileEntry::test("second", true, None, None),
        ];
        view.select_single_index(0);

        let entry = view.entries[1].clone();
        let target = view.handle_entry_middle_click(&entry, SelectionModifiers::default());

        assert_eq!(target, Some(PathBuf::from("second")));
        assert_eq!(view.path, PathBuf::from("root"));
        assert_eq!(view.selected_paths(), vec![PathBuf::from("second")]);
        assert!(view.back_stack.is_empty());
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn middle_click_ignores_file_selection() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![
            FileEntry::test("folder", true, None, None),
            FileEntry::test("file.txt", false, Some(4), None),
        ];
        view.select_single_index(0);

        let entry = view.entries[1].clone();
        let target = view.handle_entry_middle_click(&entry, SelectionModifiers::default());

        assert_eq!(target, None);
        assert_eq!(view.selected_paths(), vec![PathBuf::from("folder")]);
    }

    #[test]
    fn open_file_result_sets_and_clears_open_error() {
        let temp = TempDir::new();
        let file = temp.path().join("file.txt");
        let mut view = ExplorerView::new(temp.path().to_path_buf());

        view.handle_open_file_result(
            &file,
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "missing")),
        );

        assert_eq!(
            view.operation_notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("Could not open file.txt: missing")
        );

        view.handle_open_file_result(&file, Ok(()));

        assert_eq!(view.operation_notice, None);
    }

    #[test]
    fn settings_file_open_result_sets_and_clears_open_error() {
        let temp = TempDir::new();
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        let settings = temp.path().join("settings.json");

        view.open_settings_file_with(Some(&settings), |_| {
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, "missing"))
        });
        assert_eq!(
            view.operation_notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("Could not open settings.json: missing")
        );

        view.open_settings_file_with(Some(&settings), |_| Ok(()));
        assert_eq!(view.operation_notice, None);
    }

    #[test]
    fn unavailable_settings_path_sets_open_error_without_opening() {
        let temp = TempDir::new();
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        let mut opened = false;

        view.open_settings_file_with(None, |_| {
            opened = true;
            Ok(())
        });

        assert!(!opened);
        assert_eq!(
            view.operation_notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("Could not open settings.json: settings file path is unavailable")
        );
    }

    #[test]
    fn refresh_clears_open_error() {
        let temp = TempDir::new();
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.set_error_notice("stale error".to_owned());

        view.reload();

        assert_eq!(view.operation_notice, None);
    }

    #[test]
    fn focused_activation_enters_directories_and_opens_files_on_enter() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![
            FileEntry::test("folder", true, None, None),
            FileEntry::test("file.txt", false, Some(4), None),
        ];

        view.select_single_index(0);
        assert_eq!(view.activate_focused_entry(true), None);
        assert_eq!(view.path, PathBuf::from("folder"));

        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test("file.txt", false, Some(4), None)];
        view.select_single_index(0);

        assert_eq!(
            view.activate_focused_entry(true),
            Some(EntryAction::OpenFile(PathBuf::from("file.txt")))
        );
        assert_eq!(view.path, PathBuf::from("root"));
    }

    #[test]
    fn focused_archive_activation_opens_it_as_a_folder() {
        let temp = TempDir::new();
        let archive = temp.path().join("sample.zip");
        fs::write(&archive, b"archive contents are loaded after activation")
            .expect("create archive-shaped file");
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.entries = vec![FileEntry::from_path(archive.clone()).expect("archive entry")];
        view.select_single_index(0);

        assert_eq!(
            view.activate_focused_entry(true),
            Some(EntryAction::OpenArchive(archive))
        );
    }

    #[test]
    fn focused_activation_can_open_directories_in_new_tab() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test("folder", true, None, None)];
        view.select_single_index(0);

        assert_eq!(
            view.activate_focused_entry_in_new_tab(true),
            Some(EntryAction::OpenDirectoryInNewTab(PathBuf::from("folder")))
        );
        assert_eq!(view.path, PathBuf::from("root"));
        assert!(view.back_stack.is_empty());
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn right_arrow_new_tab_activation_ignores_files() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test("file.txt", false, Some(4), None)];
        view.select_single_index(0);

        assert_eq!(view.activate_focused_entry_in_new_tab(false), None);
        assert_eq!(view.path, PathBuf::from("root"));
    }

    #[test]
    fn enter_new_tab_activation_still_opens_files() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test("file.txt", false, Some(4), None)];
        view.select_single_index(0);

        assert_eq!(
            view.activate_focused_entry_in_new_tab(true),
            Some(EntryAction::OpenFile(PathBuf::from("file.txt")))
        );
        assert_eq!(view.path, PathBuf::from("root"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn focused_activation_opens_app_bundles_on_enter() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test("Preview.app", true, None, None)];
        view.select_single_index(0);

        assert_eq!(
            view.activate_focused_entry(true),
            Some(EntryAction::OpenFile(PathBuf::from("Preview.app")))
        );
        assert_eq!(view.path, PathBuf::from("root"));
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn right_arrow_activation_ignores_app_bundles() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test("Preview.app", true, None, None)];
        view.select_single_index(0);

        assert_eq!(view.activate_focused_entry(false), None);
        assert_eq!(view.path, PathBuf::from("root"));
    }

    #[test]
    fn directory_shortcut_activation_navigates_to_target() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test_directory_link(
            "shortcut.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("target"),
                target_kind: ShellShortcutTargetKind::Directory,
            },
        )];

        view.select_single_index(0);

        assert_eq!(view.activate_focused_entry(true), None);
        assert_eq!(view.path, PathBuf::from("target"));
    }

    #[test]
    fn directory_shortcut_new_tab_activation_uses_target() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test_directory_link(
            "shortcut.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("target"),
                target_kind: ShellShortcutTargetKind::Directory,
            },
        )];

        view.select_single_index(0);

        assert_eq!(
            view.activate_focused_entry_in_new_tab(true),
            Some(EntryAction::OpenDirectoryInNewTab(PathBuf::from("target")))
        );
        assert_eq!(view.path, PathBuf::from("root"));
    }

    #[test]
    fn pending_shell_shortcut_activation_opens_shortcut_file() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test_directory_link(
            "shortcut.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("target"),
                target_kind: ShellShortcutTargetKind::Pending,
            },
        )];

        view.select_single_index(0);

        assert_eq!(
            view.activate_focused_entry(true),
            Some(EntryAction::OpenFile(PathBuf::from("shortcut.lnk")))
        );
        assert_eq!(view.path, PathBuf::from("root"));
    }

    #[test]
    fn non_directory_shell_shortcut_activation_opens_shortcut_file() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test_directory_link(
            "shortcut.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("target.txt"),
                target_kind: ShellShortcutTargetKind::NonDirectory,
            },
        )];

        view.select_single_index(0);

        assert_eq!(
            view.activate_focused_entry(true),
            Some(EntryAction::OpenFile(PathBuf::from("shortcut.lnk")))
        );
        assert_eq!(view.path, PathBuf::from("root"));
    }

    #[test]
    fn right_arrow_activation_ignores_files() {
        let mut view = ExplorerView::new(PathBuf::from("root"));
        view.entries = vec![FileEntry::test("file.txt", false, Some(4), None)];
        view.select_single_index(0);

        assert_eq!(view.activate_focused_entry(false), None);
        assert_eq!(view.path, PathBuf::from("root"));
    }

    #[test]
    fn folder_navigation_records_back_and_clears_forward() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir_all(&child).expect("create child directory");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.forward_stack.push(temp.path().join("forward").into());

        view.navigate_to_directory(child.clone(), HistoryMode::Record);

        assert_eq!(view.path, child);
        assert_eq!(view.back_stack, vec![temp.path().to_path_buf()]);
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn navigating_to_another_directory_resets_manual_view_override() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir_all(&child).expect("create child directory");
        fs::write(child.join("photo.jpg"), b"jpg").unwrap();
        fs::write(child.join("clip.mp4"), b"mp4").unwrap();
        fs::write(child.join("scan.png"), b"png").unwrap();
        fs::write(child.join("poster.webp"), b"webp").unwrap();
        fs::write(child.join("notes.txt"), b"txt").unwrap();
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.view_mode_selection = ViewModeSelection::Manual;
        view.view_mode = FileViewMode::Details;

        view.navigate_to_directory(child, HistoryMode::Record);

        assert_eq!(view.view_mode, FileViewMode::LargeIcons);
        assert_eq!(view.view_mode_selection, ViewModeSelection::Automatic);
    }

    #[test]
    fn sidebar_navigation_records_history_and_clears_selection() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir_all(&child).expect("create child directory");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.entries = vec![FileEntry::test("selected.txt", false, Some(1), None)];
        view.select_single_index(0);

        view.navigate_to_sidebar_path(child.clone());

        assert_eq!(view.path, child);
        assert!(view.selected_paths().is_empty());
        assert_eq!(view.back_stack, vec![temp.path().to_path_buf()]);
        assert!(view.forward_stack.is_empty());
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn network_sidebar_navigation_sets_info_notice_before_background_work(
        cx: &mut gpui::TestAppContext,
    ) {
        let _guard = crate::explorer::filesystem::network_connection_test_guard();
        crate::explorer::filesystem::set_network_connection_targets_for_test(Some(vec![
            network_test_target(),
        ]));
        crate::explorer::filesystem::set_network_connector_for_test(Some(
            network_test_connector_failure,
        ));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_unloaded_with_settings_for_test(
                PathBuf::from("root"),
                Some(focus_handle),
                &crate::settings::ExplorerSettings::default(),
            )
        });
        let path = PathBuf::from(r"S:\");

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.navigate_to_sidebar_path_with_watcher(path, cx);

                assert!(view.network_connect_task.is_some());
                let notice = view.operation_notice.as_ref().expect("connecting notice");
                assert_eq!(
                    notice.kind,
                    crate::explorer::view::OperationNoticeKind::Info
                );
                assert_eq!(notice.text, "Connecting to Team Share (S:)...");
            });
        });
        cx.run_until_parked();
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn failed_network_sidebar_navigation_keeps_current_path_and_history(
        cx: &mut gpui::TestAppContext,
    ) {
        let _guard = crate::explorer::filesystem::network_connection_test_guard();
        crate::explorer::filesystem::set_network_connection_targets_for_test(Some(vec![
            network_test_target(),
        ]));
        crate::explorer::filesystem::set_network_connector_for_test(Some(
            network_test_connector_failure,
        ));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_unloaded_with_settings_for_test(
                PathBuf::from("root"),
                Some(focus_handle),
                &crate::settings::ExplorerSettings::default(),
            )
        });
        let path = PathBuf::from(r"S:\photos");

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.navigate_to_sidebar_path_with_watcher(path, cx);
            });
        });
        cx.run_until_parked();

        cx.update(|_, app| {
            view.read_with(app, |view, _| {
                assert_eq!(view.path, PathBuf::from("root"));
                assert!(view.back_stack.is_empty());
                assert!(view.forward_stack.is_empty());
                let notice = view.operation_notice.as_ref().expect("failure notice");
                assert_eq!(
                    notice.kind,
                    crate::explorer::view::OperationNoticeKind::Error
                );
                assert!(notice.text.contains("Could not connect to Team Share (S:)"));
                assert!(notice.text.contains("network path missing"));
                assert!(view.read_error.is_none());
            });
        });
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn activating_network_group_entry_connects_before_navigating(cx: &mut gpui::TestAppContext) {
        let _guard = crate::explorer::filesystem::network_connection_test_guard();
        let previous = TempDir::new();
        let network_path = previous.path().join("team-share");
        fs::create_dir(&network_path).expect("create network directory");
        crate::explorer::filesystem::set_network_connection_targets_for_test(Some(vec![
            crate::explorer::filesystem::NetworkConnectionTarget {
                label: "Team Share".to_owned(),
                remote_name: r"\\server\share".to_owned(),
                local_name: Some(network_path.display().to_string()),
            },
        ]));
        crate::explorer::filesystem::set_network_connector_for_test(Some(
            network_test_connector_success,
        ));
        let initial_path = previous.path().to_path_buf();
        let (view, cx) = cx.add_window_view({
            let initial_path = initial_path.clone();
            let network_path = network_path.clone();
            move |window, cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window);
                let mut view = ExplorerView::new_unloaded_with_settings_for_test(
                    initial_path,
                    Some(focus_handle),
                    &crate::settings::ExplorerSettings::default(),
                );
                view.sidebar_sections = SidebarSections {
                    network_drives: vec![SidebarItem {
                        label: "Team Share".to_owned(),
                        path: network_path,
                        kind: SidebarItemKind::DriveNetwork(
                            crate::explorer::filesystem::NetworkDriveState::Disconnected,
                        ),
                        configured_index: None,
                    }],
                    ..SidebarSections::default()
                };
                view.sidebar_group_view = Some(SidebarGroupViewState::new(
                    SidebarGroupKind::Network,
                    &view.sidebar_sections,
                ));
                view.rebuild_sidebar_group_entries(&[]);
                view.select_single_index(0);
                view
            }
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert_eq!(view.activate_focused_entry_with_watcher(true, cx), None);
                assert!(view.network_connect_task.is_some());
                assert_eq!(view.path, initial_path);
                assert_eq!(view.active_sidebar_group(), Some(SidebarGroupKind::Network));
                assert!(view.back_stack.is_empty());
            });
        });
        cx.run_until_parked();

        cx.update(|_, app| {
            view.read_with(app, |view, _| {
                assert_eq!(view.path, network_path);
                assert_eq!(view.active_sidebar_group(), None);
                assert_eq!(
                    view.back_stack,
                    vec![NavigationLocation::SidebarGroup(SidebarGroupKind::Network)]
                );
                assert!(view.forward_stack.is_empty());
                assert!(view.network_connect_task.is_none());
                assert!(view.operation_notice.is_none());
            });
        });
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn failed_network_group_entry_activation_keeps_group_and_history(
        cx: &mut gpui::TestAppContext,
    ) {
        let _guard = crate::explorer::filesystem::network_connection_test_guard();
        crate::explorer::filesystem::set_network_connection_targets_for_test(Some(vec![
            network_test_target(),
        ]));
        crate::explorer::filesystem::set_network_connector_for_test(Some(
            network_test_connector_failure,
        ));
        let initial_path = PathBuf::from("root");
        let network_path = PathBuf::from(r"S:\photos");
        let (view, cx) = cx.add_window_view({
            let initial_path = initial_path.clone();
            let network_path = network_path.clone();
            move |window, cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window);
                let mut view = ExplorerView::new_unloaded_with_settings_for_test(
                    initial_path,
                    Some(focus_handle),
                    &crate::settings::ExplorerSettings::default(),
                );
                view.sidebar_sections = SidebarSections {
                    network_drives: vec![SidebarItem {
                        label: "Team Share (S:)".to_owned(),
                        path: network_path,
                        kind: SidebarItemKind::DriveNetwork(
                            crate::explorer::filesystem::NetworkDriveState::Disconnected,
                        ),
                        configured_index: None,
                    }],
                    ..SidebarSections::default()
                };
                view.sidebar_group_view = Some(SidebarGroupViewState::new(
                    SidebarGroupKind::Network,
                    &view.sidebar_sections,
                ));
                view.rebuild_sidebar_group_entries(&[]);
                view
            }
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entry = view.entries[0].clone();
                assert_eq!(
                    view.handle_entry_click_with_watcher_and_directory_mode(
                        &entry,
                        2,
                        SelectionModifiers::default(),
                        DirectoryOpenMode::CurrentTab,
                        cx,
                    ),
                    None
                );
                assert!(view.network_connect_task.is_some());
                assert_eq!(view.path, initial_path);
                assert_eq!(view.active_sidebar_group(), Some(SidebarGroupKind::Network));
                assert!(view.back_stack.is_empty());
            });
        });
        cx.run_until_parked();

        cx.update(|_, app| {
            view.read_with(app, |view, _| {
                assert_eq!(view.path, initial_path);
                assert_eq!(view.active_sidebar_group(), Some(SidebarGroupKind::Network));
                assert!(view.back_stack.is_empty());
                assert!(view.forward_stack.is_empty());
                assert!(view.network_connect_task.is_none());
                let notice = view.operation_notice.as_ref().expect("failure notice");
                assert_eq!(
                    notice.kind,
                    crate::explorer::view::OperationNoticeKind::Error
                );
                assert!(notice.text.contains("Could not connect to Team Share (S:)"));
                assert!(notice.text.contains("network path missing"));
            });
        });
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn initial_network_load_starts_connection_before_directory_load(cx: &mut gpui::TestAppContext) {
        let _guard = crate::explorer::filesystem::network_connection_test_guard();
        crate::explorer::filesystem::set_network_connection_targets_for_test(Some(vec![
            network_test_target(),
        ]));
        crate::explorer::filesystem::set_network_connector_for_test(Some(
            network_test_connector_slow_failure,
        ));
        let path = PathBuf::from(r"S:\");
        let (view, cx) = cx.add_window_view({
            let path = path.clone();
            move |window, cx| {
                let focus_handle = cx.focus_handle();
                focus_handle.focus(window);
                ExplorerView::new_unloaded_with_settings_for_test(
                    path,
                    Some(focus_handle),
                    &crate::settings::ExplorerSettings::default(),
                )
            }
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert!(view.connect_network_path_with_watcher(
                    path.clone(),
                    HistoryMode::Preserve,
                    None,
                    true,
                    cx,
                ));
                assert!(view.network_connect_task.is_some());
                assert!(view.directory_load_task.is_none());
                assert_eq!(view.loading_path.as_deref(), Some(path.as_path()));
                assert_eq!(
                    view.content_branch(),
                    crate::explorer::view::ExplorerContentBranch::Loading
                );
            });
        });

        cx.run_until_parked();

        cx.update(|_, app| {
            view.read_with(app, |view, _| {
                assert_eq!(view.path, path);
                assert!(view.network_connect_task.is_none());
                assert!(view.directory_load_task.is_none());
                assert!(view.read_error.as_deref().is_some_and(|error| {
                    error.contains("Could not connect to Team Share (S:)")
                        && error.contains("network path missing")
                }));
                assert_eq!(
                    view.content_branch(),
                    crate::explorer::view::ExplorerContentBranch::Error
                );
            });
        });
    }

    #[test]
    fn back_and_forward_move_between_paths() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir_all(&child).expect("create child directory");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.navigate_to_directory(child.clone(), HistoryMode::Record);

        view.navigate_back();
        assert_eq!(view.path, temp.path());
        assert_eq!(view.selected_paths(), vec![child.clone()]);
        assert!(view.back_stack.is_empty());
        assert_eq!(view.forward_stack, vec![child.clone()]);

        view.navigate_forward();
        assert_eq!(view.path, child);
        assert!(view.selected_paths().is_empty());
        assert_eq!(view.back_stack, vec![temp.path().to_path_buf()]);
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn up_navigates_to_parent_selects_origin_and_records_history() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        let grandchild = child.join("grandchild");
        fs::create_dir_all(&grandchild).expect("create nested directories");

        let mut view = ExplorerView::new(grandchild.clone());

        view.navigate_up();

        assert_eq!(view.path, child);
        assert_eq!(view.selected_paths(), vec![grandchild.clone()]);
        assert_eq!(view.back_stack, vec![grandchild]);
        assert!(view.forward_stack.is_empty());
    }

    #[test]
    fn refresh_preserves_path_and_history() {
        let temp = TempDir::new();
        let child = temp.path().join("child");
        fs::create_dir_all(&child).expect("create child directory");
        let back = temp.path().join("back");
        let forward = temp.path().join("forward");

        let mut view = ExplorerView::new(child.clone());
        view.back_stack.push(back.clone().into());
        view.forward_stack.push(forward.clone().into());

        view.reload();

        assert_eq!(view.path, child);
        assert_eq!(view.back_stack, vec![back]);
        assert_eq!(view.forward_stack, vec![forward]);
    }
}
