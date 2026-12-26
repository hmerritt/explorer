use std::{
    any::Any,
    cell::Cell,
    collections::{BTreeSet, HashMap},
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use crate::window_chrome::TITLEBAR_HEIGHT;
use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Bounds, ClickEvent, ClipboardItem, Context,
    CursorStyle, DispatchPhase, Div, DragMoveEvent, Entity, ExternalPaths,
    ExternalPathsDragCallback, FocusHandle, Focusable, FontWeight, HitboxBehavior, Image,
    IntoElement, ListHorizontalSizingBehavior, ModifiersChangedEvent, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, NavigationDirection, ObjectFit, Pixels, Point, Render,
    ScrollWheelEvent, SharedString, TextAlign, TextRun, Window, canvas, deferred, div, font, list,
    prelude::*, px, rgb, uniform_list,
};

#[cfg(test)]
use crate::explorer::address_bar::format_address_path;
#[cfg(target_os = "windows")]
use crate::explorer::icons::drive_wsl_icon;
use crate::explorer::{
    DirectoryKind, OpenSettings,
    address_bar::{
        ADDRESS_SUGGESTION_ROW_HEIGHT, ADDRESS_SUGGESTIONS_VERTICAL_PADDING, address_text_element,
    },
    app_icons::NativeIconSize,
    breadcrumb::{
        BreadcrumbSegment, VisibleBreadcrumb, directory_bar_available_width,
        visible_breadcrumb_for_path,
    },
    clipboard::{ClipboardSummary, clipboard_summary},
    codebase_summary::{CodebaseSummary, language_segment_widths},
    columns::file_column_label,
    constants::{
        COLUMN_NAME_MIN_WIDTH, DIRECTORY_BAR_COPY_BUTTON_GAP, DIRECTORY_BAR_COPY_BUTTON_SIZE,
        DIRECTORY_BAR_ELLIPSIS, DIRECTORY_BAR_HEIGHT, DIRECTORY_BAR_HORIZONTAL_PADDING,
        DIRECTORY_BAR_RADIUS, DIRECTORY_BAR_SEGMENT_HORIZONTAL_PADDING, DIRECTORY_BAR_SEPARATOR,
        DIRECTORY_BAR_TEXT_SIZE, EMPTY_FOLDER_MESSAGE, EMPTY_FOLDER_TEXT_SIZE,
        EMPTY_FOLDER_TOP_MARGIN, FILE_ICON_SLOT_HEIGHT, FILE_ICON_SLOT_WIDTH,
        FOLDER_LOADING_MESSAGE, HEADER_HEIGHT, LARGE_ICON_SIZE, LARGE_ICON_TEXT_LINE_HEIGHT,
        LARGE_ICON_TEXT_ROWS, LARGE_ICON_TEXT_SIZE, LARGE_ICON_TEXT_TOP_GAP,
        LARGE_ICON_TILE_HEIGHT, LARGE_ICON_TILE_WIDTH, NAV_BUTTON_ACTIVE_OPACITY,
        NAV_BUTTON_HOVER_BG, NAV_BUTTON_SIZE, NAV_ICON_DISABLED_COLOR, NAV_ICON_ENABLED_COLOR,
        NAV_ICON_TEXT_SIZE, NAVBAR_HEIGHT, NAVBAR_HORIZONTAL_PADDING, NAVBAR_ITEM_GAP,
        OPEN_ERROR_HORIZONTAL_PADDING, OPEN_ERROR_VERTICAL_PADDING, RECURSIVE_SEARCH_ROW_HEIGHT,
        ROW_HEIGHT, SCROLLBAR_ARROW_HEIGHT, SCROLLBAR_GUTTER_WIDTH, SCROLLBAR_THUMB_ACTIVE_BG,
        SCROLLBAR_THUMB_BG, SCROLLBAR_THUMB_HOVER_BG, SCROLLBAR_THUMB_HOVER_WIDTH,
        SCROLLBAR_THUMB_WIDTH, SCROLLBAR_TRACK_BG, SEARCH_BAR_MAX_WIDTH, SEARCH_BAR_MIN_WIDTH,
        SEARCH_NO_MATCHES_MESSAGE, SEARCH_WORKING_MESSAGE, SIDEBAR_HORIZONTAL_PADDING,
        SIDEBAR_ICON_TEXT_GAP, SIDEBAR_ROW_HEIGHT, SIDEBAR_TEXT_SIZE, STATUS_BAR_HEIGHT,
        STATUS_BAR_HORIZONTAL_PADDING, STATUS_BAR_SEPARATOR_COLOR, STATUS_BAR_TEXT_COLOR,
        STATUS_BAR_TEXT_SIZE, UTILITY_BAR_HEIGHT, UTILITY_BAR_HORIZONTAL_PADDING,
        UTILITY_BAR_ITEM_GAP, UTILITY_BUTTON_HEIGHT, UTILITY_ICON_BUTTON_SIZE,
        UTILITY_MENU_ROW_HEIGHT, UTILITY_MENU_WIDTH,
    },
    context_menu::{
        CONTEXT_MENU_BORDER_WIDTH, CONTEXT_MENU_ROW_HEIGHT, CONTEXT_MENU_SEPARATOR_HEIGHT,
        ContextMenuCommand, ContextMenuIcon, ContextMenuIconSlot, ContextMenuItem,
        ContextMenuSource, ContextMenuState, clamped_context_menu_origin, context_menu_height,
        context_menu_item_is_visually_active, context_menu_path_is_active, context_submenu_origin,
    },
    drag_drop::{
        DragPreview, DraggedEntries, DropDestination, DropIndicator, FileOperationKind,
        drop_indicator_origin, row_drop_destination_for_entry,
    },
    entry::FileEntry,
    filesystem::{
        NetworkDriveState, drive_root_is_ejectable, path_is_same_or_descendant,
        wsl_distro_kind_for_path,
    },
    formatting::{format_size, format_timestamp},
    git_status::{GitDivergence, GitEntryMarker, GitRepositoryStatus},
    icons::{
        ARCHIVE_FILE_ICON, COPY_AS_PATH_ICON, COPY_ICON, CUT_ICON, DELETE_ICON, DETAILS_ICON,
        EJECT_ICON, EXTRACT_ICON, FAVORITE_PIN_REMOVE_ICON, FTP_CONNECT_ICON, GIT_BRANCH_ICON,
        GIT_ICON, HAMBURGER_ICON, LARGE_ICONS_ICON, MORE_ICON, MOUNT_DISC_ICON, NEW_ITEM_ICON,
        NEW_TAB_ICON, NavIcon, OPEN_WITH_ICON, PASTE_ICON, POWER_RENAME_ICON, PROPERTIES_ICON,
        RENAME_ICON, RUN_ELEVATED_ICON, SETTINGS_ICON, SHORTCUT_ICON, SORT_CHEVRON_DOWN_ICON,
        SORT_CHEVRON_UP_ICON, SORT_ICON, directory_kind_icon, directory_kind_icon_sized,
        directory_shortcut_icon, directory_shortcut_icon_sized, drive_disc_icon_for_path,
        drive_disc_icon_sized_for_path, drive_icon, drive_windows_icon, drive_wsl_icon_for_path,
        drive_wsl_icon_sized_for_path, drives_group_icon, executable_icon_sized, file_icon,
        file_icon_for_path, file_icon_sized, folder_icon, folder_icon_sized, google_drive_icon,
        google_drive_icon_sized, image_icon, large_file_icon_for_path_sized,
        large_home_folder_icon, nav_icon_font, network_drive_icon, network_drive_icon_sized,
        network_group_icon, onedrive_icon, onedrive_icon_sized, pinned_group_icon,
        portable_device_icon, portable_device_icon_sized,
    },
    image_preview::AnimatedImageSource,
    image_thumbnails::{CachedThumbnailImage, HoverImagePreviewLookup},
    large_icons::{
        LargeIconLayout, LargeIconLayoutCacheKey, large_icon_filename_lines,
        large_icon_filename_rows, large_icon_filename_text_width, large_icon_max_tile_height,
    },
    mouse_selection::{
        details_name_item_hit_right, local_point, selection_box_bounds, viewport_size,
    },
    navigation::{DirectoryOpenMode, HistoryMode},
    recursive_search::RecursiveSearchProgressSnapshot,
    rename::{
        ActiveTextInput, large_icon_rename_overlay, rename_text_element,
        wrapped_rename_text_element,
    },
    scrollbar::{
        ScrollbarArrow, scrollbar_arrow_button, scrollbar_corner, scrollbar_header_spacer,
    },
    search::{IndexNotice, search_text_element},
    selection::SelectionModifiers,
    sidebar::{
        SidebarDragIdentity, SidebarItem, SidebarItemKind, sidebar_hidden_item, sidebar_order_item,
    },
    sidebar_group_view::{DriveCapacity, drive_capacity_text, used_capacity_fraction},
    sidebar_tree::{SidebarTreeKey, sidebar_item_can_expand, sidebar_tree_roots},
    text_hover_preview::{
        HoverPreviewKind, TEXT_HOVER_PREVIEW_LINE_HEIGHT, TEXT_HOVER_PREVIEW_PADDING,
        TEXT_HOVER_PREVIEW_TEXT_SIZE, TextHoverPreviewContent, TextHoverPreviewLookup,
        hover_preview_kind, text_hover_preview_line_limit,
    },
    tooltip::{clipboard_status_popup, clipboard_status_popup_preferred_width, explorer_tooltip},
    video_hover_preview::VideoHoverPreviewLookup,
    view::{
        ExplorerContentBranch, ExplorerView, ExplorerViewEvent, FileColumnResizeResult,
        ImageHoverPreview, OperationNotice, OperationNoticeKind, UtilityMenu,
        normalized_sidebar_width_f32,
    },
};
use crate::loaders::{LinearProgressStyle, linear_indeterminate};
use crate::settings::{
    FileColumnKind, FileSortColumn, FileSortSettings, FileViewMode, SearchMode, SettingsState,
    SidebarGroupKind, SortDirection,
};
use thousands::Separable;

const NAME_CELL_LEFT_PADDING: f32 = 16.0;
const NAME_ICON_TEXT_GAP: f32 = 8.0;
const DETAILS_ROW_HORIZONTAL_BORDER_ALLOWANCE: f32 = 2.0;
const NAME_TEXT_SIZE: f32 = 12.0;
const CUT_ITEM_OPACITY: f32 = 0.7;
const FILE_ENTRY_BG: u32 = 0xffffff;
const FILE_ENTRY_SELECTED_BG: u32 = 0xcce8ff;
const FILE_ENTRY_INACTIVE_SELECTED_BG: u32 = 0xe8e8e8;
const FILE_ENTRY_INACTIVE_SELECTED_BORDER: u32 = 0xcccccc;
const FILE_ENTRY_HOVER_BG: u32 = 0xe5f3ff;
const TEXT_CELL_HORIZONTAL_PADDING: f32 = 8.0;
const TEXT_CELL_TEXT_COLOR: u32 = 0x595959;
const NAME_TRUNCATION_SUFFIX: &str = "…";
const DROP_INDICATOR_TEXT_SIZE: f32 = 12.0;
const DROP_INDICATOR_BLUE: u32 = 0x0078d7;
const DROP_INDICATOR_TEXT_COLOR: u32 = 0x1f1f1f;
const DROP_INDICATOR_TARGET_MAX_WIDTH: f32 = 180.0;
const SIDEBAR_ITEM_GAP: f32 = 4.0;
const SIDEBAR_ROW_BG: u32 = 0xffffff;
const SIDEBAR_ROW_CURRENT_BG: u32 = 0xcce8ff;
const SIDEBAR_ROW_HOVER_BG: u32 = 0xe5f3ff;
const SIDEBAR_RESIZE_HIT_WIDTH: f32 = 6.0;
const SIDEBAR_GROUP_VIEW_PADDING: f32 = 20.0;
const SIDEBAR_GROUP_VIEW_GAP: f32 = 12.0;
const SIDEBAR_GROUP_DRIVE_TILE_WIDTH: f32 = 280.0;
const SIDEBAR_GROUP_DRIVE_TILE_HEIGHT: f32 = 76.0;
const SIDEBAR_GROUP_DRIVE_ICON_SIZE: f32 = 48.0;
const SIDEBAR_GROUP_DRIVE_DETAILS_GAP: f32 = 10.0;
const SIDEBAR_GROUP_CAPACITY_BAR_WIDTH: f32 = 196.0;
const SIDEBAR_GROUP_CAPACITY_BAR_HEIGHT: f32 = 10.0;
const SIDEBAR_GROUP_CAPACITY_BLUE: u32 = 0x0078d4;
const SIDEBAR_GROUP_CAPACITY_RED: u32 = 0xc42b1c;
const SIDEBAR_GROUP_CAPACITY_GREY: u32 = 0xe5e5e5;
const FILE_COLUMN_RESIZE_HIT_WIDTH: f32 = 6.0;
const FILE_COLUMN_HEADER_HOVER_BG: u32 = 0xd9ebf9;
const FILE_SORT_CHEVRON_ICON_SIZE: f32 = 11.0;
const FILE_SORT_CHEVRON_RIGHT_OFFSET: f32 = FILE_COLUMN_RESIZE_HIT_WIDTH + 2.0;
const FILE_SORT_CHEVRON_RESERVED_WIDTH: f32 =
    FILE_SORT_CHEVRON_RIGHT_OFFSET + FILE_SORT_CHEVRON_ICON_SIZE + 2.0;
const CODEBASE_MAKEUP_BAR_WIDTH: f32 = 120.0;
const CODEBASE_MAKEUP_BAR_HEIGHT: f32 = 8.0;
const CODEBASE_MAKEUP_BAR_RADIUS: f32 = 6.0;
const CODEBASE_MAKEUP_SEPARATOR_WIDTH: f32 = 2.0;
const CODEBASE_MAKEUP_SEPARATOR_COLOR: u32 = 0x3d444d;
const STATUS_BAR_GIT_ICON_SIZE: f32 = 14.0;
const STATUS_BAR_GIT_ITEM_GAP: f32 = 4.0;
const STATUS_BAR_CLIPBOARD_MAX_WIDTH: f32 = 320.0;
const CLIPBOARD_STATUS_POPUP_SHOW_DELAY: Duration = Duration::from_millis(250);
const CLIPBOARD_STATUS_POPUP_MIN_WIDTH: f32 = 360.0;
const CLIPBOARD_STATUS_POPUP_MAX_WIDTH: f32 = CLIPBOARD_STATUS_POPUP_MIN_WIDTH * 2.0;
const CLIPBOARD_STATUS_POPUP_MAX_HEIGHT: f32 = 300.0;
const CLIPBOARD_STATUS_POPUP_RIGHT_INSET: f32 = STATUS_BAR_HORIZONTAL_PADDING;
const CLIPBOARD_STATUS_POPUP_STATUS_GAP: f32 = 8.0;
const CLIPBOARD_STATUS_POPUP_TOP_INSET: f32 = 16.0;
const DIRECTORY_COPY_ADDRESS_FADE_MS: u64 = 50;
const SIDEBAR_UTILITIES_FADE_MS: u64 = 80;
const IMAGE_HOVER_PREVIEW_OFFSET_X: f32 = 4.0;
const IMAGE_HOVER_PREVIEW_OFFSET_Y: f32 = 4.0;
const IMAGE_HOVER_PREVIEW_RADIUS: f32 = 15.0;

#[derive(Default)]
pub(super) struct PreviewGeometry {
    interactive_epub: Option<Bounds<Pixels>>,
    // All panes in the active tab, including headers, empty space and scrollbars.
    panes: Option<Bounds<Pixels>>,
    pointer: Option<Point<Pixels>>,
    focused: Option<(usize, Bounds<Pixels>)>,
    measured: Option<(usize, Bounds<Pixels>)>,
}

impl PreviewGeometry {
    fn pointer_in_panes(&self) -> bool {
        self.panes
            .zip(self.pointer)
            .is_some_and(|(area, point)| area.contains(&point))
    }

    fn set_pointer(&mut self, pointer: Option<Point<Pixels>>) -> bool {
        let inside = self.pointer_in_panes();
        self.pointer = pointer;
        inside != self.pointer_in_panes()
    }
}

enum PreviewAnchor {
    Mouse(Point<Pixels>),
    Keyboard {
        item: Bounds<Pixels>,
        pane: Bounds<Pixels>,
    },
}

enum SidebarItemPresentation {
    Row {
        content_indent: f32,
        nested: bool,
        chevron: Option<(SidebarTreeKey, bool)>,
    },
    UtilityIcon,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct CodebaseMakeupSegment {
    left: f32,
    width: f32,
    color: u32,
    round_left: bool,
    round_right: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct ClipboardStatusPopupLayout {
    width: f32,
    max_height: f32,
    right: f32,
    bottom: f32,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct FileColumnHeaderDrag {
    kind: FileColumnKind,
}

struct FileColumnHeaderDragPreview {
    label: SharedString,
    width: f32,
}

impl Render for FileColumnHeaderDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .items_start()
            .h(px(HEADER_HEIGHT))
            .w(px(self.width))
            .pl(px(8.0))
            .pt(px(8.0))
            .border_1()
            .border_color(rgb(0x7aa7d9))
            .bg(rgb(0xf7fbff))
            .text_size(px(12.0))
            .text_color(rgb(0x1f4e79))
            .child(self.label.clone())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct SidebarItemDrag {
    identity: SidebarDragIdentity,
    label: SharedString,
    path: PathBuf,
    kind: SidebarItemKind,
}

struct SidebarItemDragPreview {
    label: SharedString,
    path: PathBuf,
    kind: SidebarItemKind,
    width: f32,
    font: gpui::Font,
}

impl Render for SidebarItemDragPreview {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .font(self.font.clone())
            .flex()
            .flex_row()
            .items_center()
            .h(px(SIDEBAR_ROW_HEIGHT))
            .w(px((self.width - 16.0).max(0.0)))
            .px(px(SIDEBAR_HORIZONTAL_PADDING))
            .rounded(px(4.0))
            .bg(rgb(0xffffff))
            .border_1()
            .border_color(rgb(0x8a8a8a))
            .shadow_md()
            .child(sidebar_item_kind_icon_for_path(self.kind, &self.path))
            .child(
                div()
                    .min_w(px(0.0))
                    .ml(px(SIDEBAR_ICON_TEXT_GAP))
                    .truncate()
                    .text_size(px(SIDEBAR_TEXT_SIZE))
                    .child(self.label.clone()),
            )
    }
}
const UTILITY_ICON_CHEVRON_DOWN: &str = "\u{E70D}";
const UTILITY_ICON_CHECK: &str = "\u{E73E}";
const UTILITY_TEXT_BUTTON_ICON_SIZE: f32 = 16.0;
const SIDEBAR_AUTO_HIDE_MAX_WINDOW_FRACTION: f32 = 0.40;
const SIDEBAR_GROUP_CHILD_INDENT: f32 = 28.0;
const SIDEBAR_FOLDER_INDENT: f32 = 8.0;
const SIDEBAR_FOLDER_CHEVRON_WIDTH: f32 = 14.0;
const SIDEBAR_FOLDER_CHEVRON_GAP: f32 = 4.0;
const SIDEBAR_GROUP_GAP: f32 = 14.0;
const SIDEBAR_COLLAPSED_GROUP_GAP: f32 = 4.0;
const SIDEBAR_GROUP_LABEL_Y_OFFSET: f32 = 1.0;
const SIDEBAR_GROUP_CHEVRON_DOWN: &str = "\u{E70D}";
const SIDEBAR_GROUP_CHEVRON_RIGHT: &str = "\u{E76C}";
const CONTEXT_MENU_MIN_WIDTH: f32 = 170.0;
const CONTEXT_MENU_MAX_WIDTH: f32 = 280.0;
const CONTEXT_MENU_ICON_SLOT_SIZE: f32 = 14.0;
const CONTEXT_MENU_ICON_SIZE: f32 = 14.0;
const CONTEXT_MENU_CHEVRON: &str = "\u{E76C}";
const CONTEXT_MENU_TEXT_SIZE: f32 = 11.0;
const CONTEXT_MENU_ROW_OUTER_HORIZONTAL_PADDING: f32 = 0.0;
const CONTEXT_MENU_ROW_INNER_HORIZONTAL_PADDING: f32 = 18.0;
const CONTEXT_MENU_ROW_CHILD_GAP: f32 = 10.0;
const CONTEXT_MENU_TRAILING_SLOT_WIDTH: f32 = 16.0;
const CONTEXT_MENU_DETAIL_VALUE_LEFT_MARGIN: f32 = 16.0;
const RECURSIVE_SEARCH_ICON: &str = "\u{E8B7}";
const RECURSIVE_SEARCH_PATH_TEXT_SIZE: f32 = 11.0;
const RECURSIVE_SEARCH_PATH_TEXT_COLOR: u32 = 0x6f6f6f;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryClickTarget {
    Row,
    Name,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryContextMenuTarget {
    WholeEntry,
    NameCell,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CurrentFolderClickTarget {
    Background,
    EmptyFolder,
}

fn sidebar_auto_hide_is_active(sidebar_width: f32, window_width: f32) -> bool {
    sidebar_width > window_width * SIDEBAR_AUTO_HIDE_MAX_WINDOW_FRACTION
}

fn effective_sidebar_is_visible(
    sidebar_width: f32,
    window_width: f32,
    sidebar_auto_hide_expanded: bool,
) -> bool {
    !sidebar_auto_hide_is_active(sidebar_width, window_width) || sidebar_auto_hide_expanded
}

pub(super) fn effective_sidebar_layout_width(
    sidebar_width: f32,
    window_width: f32,
    sidebar_auto_hide_expanded: bool,
) -> f32 {
    if effective_sidebar_is_visible(sidebar_width, window_width, sidebar_auto_hide_expanded) {
        sidebar_width
    } else {
        0.0
    }
}

pub(super) struct ExplorerSharedChrome {
    pub(super) navbar: AnyElement,
    pub(super) utility_bar: AnyElement,
    pub(super) sidebar: Option<AnyElement>,
    pub(super) status_bar: AnyElement,
    pub(super) overlays: Vec<AnyElement>,
}

#[derive(Default)]
struct UtilityMenuBounds {
    popup: Cell<Option<Bounds<Pixels>>>,
    trigger: Cell<Option<Bounds<Pixels>>>,
}

fn address_suggestions_top(shared_chrome_hosted: bool) -> f32 {
    let host_offset = if shared_chrome_hosted {
        TITLEBAR_HEIGHT
    } else {
        0.0
    };
    host_offset + ((NAVBAR_HEIGHT - DIRECTORY_BAR_HEIGHT) / 2.0) + DIRECTORY_BAR_HEIGHT
}

impl ExplorerView {
    fn text_context_menu_contains_position(
        &self,
        input: ActiveTextInput,
        position: Point<Pixels>,
        window: &Window,
    ) -> bool {
        self.context_menu
            .as_ref()
            .is_some_and(|menu| menu.source == Some(ContextMenuSource::TextInput(input)))
            && context_menu_contains_window_position(self, position, window)
    }

    fn context_menu_uses_shared_chrome(&self) -> bool {
        self.shared_chrome_hosted
            && self.context_menu.as_ref().is_some_and(|menu| {
                matches!(
                    menu.source,
                    Some(ContextMenuSource::SidebarItem { .. })
                        | Some(ContextMenuSource::TextInput(
                            ActiveTextInput::Address | ActiveTextInput::Search
                        ))
                )
            })
    }

    fn overlay_view_size(&self, window: &Window) -> (f32, f32) {
        if self.context_menu_uses_shared_chrome() {
            return (
                f32::from(window.bounds().size.width),
                f32::from(window.bounds().size.height),
            );
        }
        let measured = (
            f32::from(self.view_size.width),
            f32::from(self.view_size.height),
        );
        if self.shared_chrome_hosted && measured.0 > 0.0 && measured.1 > 0.0 {
            measured
        } else {
            (
                f32::from(window.bounds().size.width),
                f32::from(window.bounds().size.height),
            )
        }
    }

    fn recursive_search_uses_detailed_rows(&self) -> bool {
        self.recursive_search_results_active() && self.search_mode == SearchMode::Detailed
    }

    pub(super) fn entry_row_height(&self) -> f32 {
        if self.view_mode == FileViewMode::LargeIcons {
            return LARGE_ICON_TILE_HEIGHT;
        }

        if self.recursive_search_uses_detailed_rows() {
            RECURSIVE_SEARCH_ROW_HEIGHT
        } else {
            ROW_HEIGHT
        }
    }

    fn list_viewport_width(&self, window: &Window, cx: &App) -> f32 {
        let measured_width = f32::from(self.view_size.width);
        if self.shared_chrome_hosted && measured_width > 0.0 {
            measured_width
        } else {
            let window_width = f32::from(window.bounds().size.width);
            let sidebar_width = effective_sidebar_layout_width(
                normalized_sidebar_width_f32(self.sidebar_width),
                window_width,
                self.sidebar_auto_hide_expanded,
            );
            (window_width - sidebar_width - self.details_width(window, cx).unwrap_or_default())
                .max(0.0)
        }
    }

    fn name_column_width(&self, window: &Window, cx: &App) -> f32 {
        self.effective_name_column_width(self.list_viewport_width(window, cx))
    }

    fn render_navbar(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let breadcrumb = (!self.is_sidebar_group_view()).then(|| {
            visible_breadcrumb_for_path(
                &self.path,
                &self.filesystem_name,
                directory_bar_available_width(f32::from(window.bounds().size.width)),
                &self.font,
                window,
            )
        });

        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(NAVBAR_HEIGHT))
            .w_full()
            .bg(rgb(0xf8f8f8))
            .px(px(NAVBAR_HORIZONTAL_PADDING))
            .gap(px(NAVBAR_ITEM_GAP))
            .child(nav_button(
                "back",
                NavIcon::Back,
                "Back",
                self.can_go_back(),
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_context_menu();
                    this.navigate_back_with_watcher(cx);
                    cx.notify();
                }),
            ))
            .child(nav_button(
                "forward",
                NavIcon::Forward,
                "Forward",
                self.can_go_forward(),
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_context_menu();
                    this.navigate_forward_with_watcher(cx);
                    cx.notify();
                }),
            ))
            .child(nav_button(
                "up",
                NavIcon::Up,
                "Up",
                self.can_go_up(),
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_context_menu();
                    this.navigate_up_with_watcher(cx);
                    cx.notify();
                }),
            ))
            .child(nav_button(
                "refresh",
                NavIcon::Refresh,
                "Refresh",
                true,
                cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_context_menu();
                    if this.is_sidebar_group_view() {
                        this.refresh_sidebar_group_view(cx);
                    } else {
                        this.refresh_with_entry_metadata_and_search_resolution(cx);
                    }
                    cx.notify();
                }),
            ))
            .child(if self.address_bar_is_editing() {
                editable_directory_bar(self.active_address_focus_handle(), cx)
            } else {
                match breadcrumb {
                    Some(breadcrumb) => directory_bar(
                        breadcrumb,
                        self.directory_bar_hovered,
                        self.directory_bar_hover_generation,
                        cx,
                    ),
                    None => sidebar_group_directory_bar(cx),
                }
            })
            .child(self.render_search_bar(cx))
    }

    fn render_search_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        let editing = self.search_is_editing();
        let text = if self.search_query().is_empty() {
            self.search_placeholder()
        } else {
            self.search_query().to_owned()
        };

        div()
            .id("search-bar")
            .on_mouse_down(MouseButton::Right, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(|this, event: &MouseUpEvent, window, cx| {
                    open_text_context_menu_from_event(
                        this,
                        ActiveTextInput::Search,
                        event,
                        window,
                        cx,
                    );
                    cx.stop_propagation();
                }),
            )
            .debug_selector(|| "search-bar".to_owned())
            .key_context("ExplorerSearchInput")
            .on_action(cx.listener(Self::handle_move_up))
            .on_action(cx.listener(Self::handle_move_down))
            .on_action(cx.listener(Self::handle_search_edit))
            .on_action(cx.listener(Self::handle_recursive_search_edit))
            .on_action(cx.listener(Self::handle_search_commit))
            .on_action(cx.listener(Self::handle_search_cancel))
            .on_action(cx.listener(Self::handle_search_backspace))
            .on_action(cx.listener(Self::handle_search_backspace_word))
            .on_action(cx.listener(Self::handle_search_delete))
            .on_action(cx.listener(Self::handle_search_left))
            .on_action(cx.listener(Self::handle_search_right))
            .on_action(cx.listener(Self::handle_search_select_left))
            .on_action(cx.listener(Self::handle_search_select_right))
            .on_action(cx.listener(Self::handle_search_word_left))
            .on_action(cx.listener(Self::handle_search_word_right))
            .on_action(cx.listener(Self::handle_search_select_word_left))
            .on_action(cx.listener(Self::handle_search_select_word_right))
            .on_action(cx.listener(Self::handle_search_home))
            .on_action(cx.listener(Self::handle_search_end))
            .on_action(cx.listener(Self::handle_search_select_home))
            .on_action(cx.listener(Self::handle_search_select_end))
            .on_action(cx.listener(Self::handle_search_select_all))
            .on_action(cx.listener(Self::handle_search_copy))
            .on_action(cx.listener(Self::handle_search_cut))
            .on_action(cx.listener(Self::handle_search_paste))
            .flex()
            .flex_row()
            .items_center()
            .h(px(DIRECTORY_BAR_HEIGHT))
            .w(px(SEARCH_BAR_MAX_WIDTH))
            .min_w(px(SEARCH_BAR_MIN_WIDTH))
            .overflow_hidden()
            .rounded(px(DIRECTORY_BAR_RADIUS))
            .border_b_2()
            .border_color(rgb(if editing { 0x0078d7 } else { 0xf8f8f8 }))
            .bg(rgb(0xffffff))
            .pl(px(12.0))
            .pr(px(10.0))
            .gap(px(8.0))
            .cursor(CursorStyle::IBeam)
            .text_size(px(DIRECTORY_BAR_TEXT_SIZE))
            .line_height(px(20.0))
            .text_color(rgb(if self.search_query().is_empty() && !editing {
                0x767676
            } else {
                0x1f1f1f
            }))
            .when_some(self.active_search_focus_handle().as_ref(), |this, focus| {
                this.track_focus(focus)
            })
            .when(!editing, |this| {
                this.on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.start_search_edit(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }))
            })
            .when(editing, |this| {
                this.on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        this.close_text_context_menu(ActiveTextInput::Search);
                        this.on_search_mouse_down(event);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
                    this.on_search_mouse_move(event);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseUpEvent, _, cx| {
                        this.on_search_mouse_up(event);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, event: &MouseUpEvent, window, cx| {
                        if this.text_context_menu_contains_position(
                            ActiveTextInput::Search,
                            event.position,
                            window,
                        ) {
                            return;
                        } else if this.active_text_input_is_selecting() {
                            this.on_search_mouse_up(event);
                            cx.stop_propagation();
                            cx.notify();
                        } else if this.finish_active_input_for_pointer_interaction(
                            ActiveTextInput::Search,
                            window,
                            cx,
                        ) {
                            cx.notify();
                        }
                    }),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .when(editing, |this| this.child(search_text_element(entity)))
                    .when(!editing, |this| {
                        this.truncate().child(SharedString::from(text))
                    }),
            )
            .when(
                !self.is_sidebar_group_view()
                    && !super::media::is_media(&self.path)
                    && !crate::explorer::archive_fs::is_archive_path(&self.path),
                |this| {
                    this.child(search_bar_icon_button(
                        "recursive-search-toggle",
                        RECURSIVE_SEARCH_ICON,
                        "Search subfolders",
                        self.recursive_search_is_enabled(),
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.toggle_recursive_search(cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ))
                },
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font(nav_icon_font())
                    .text_size(px(13.0))
                    .text_color(rgb(0x5f5f5f))
                    .child("\u{E721}"),
            )
            .into_any_element()
    }

    fn render_bin_utility_bar(
        &self,
        sidebar_auto_hide_active: bool,
        sidebar_visible: bool,
        menu_bounds: Option<&Rc<UtilityMenuBounds>>,
        cx: &mut Context<Self>,
    ) -> Div {
        let selected = !self.selection.selected_indices.is_empty();
        let idle = self.pending_trash_task.is_none();
        let entries = !self.all_entries.is_empty();
        div()
            .flex()
            .flex_row()
            .items_center()
            .h(px(UTILITY_BAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .bg(rgb(0xf8f8f8))
            .border_t_1()
            .border_b_1()
            .border_color(rgb(0xe9e9e9))
            .child(
                div()
                    .id("bin-utility-bar-actions")
                    .w_full()
                    .min_w(px(0.0))
                    .h_full()
                    .overflow_x_scroll()
                    .flex()
                    .flex_row()
                    .items_center()
                    .px(px(UTILITY_BAR_HORIZONTAL_PADDING))
                    .gap(px(UTILITY_BAR_ITEM_GAP))
                    .when(sidebar_auto_hide_active, |bar| {
                        bar.child(utility_icon_button(
                            "utility-sidebar-toggle",
                            HAMBURGER_ICON.clone(),
                            if sidebar_visible {
                                "Hide navigation pane"
                            } else {
                                "Show navigation pane"
                            },
                            true,
                            cx.listener(|this, _, _, cx| {
                                this.sidebar_auto_hide_expanded = !this.sidebar_auto_hide_expanded;
                                cx.notify();
                            }),
                        ))
                        .child(utility_separator())
                    })
                    .child(self.render_utility_menu_button(UtilityMenu::New, menu_bounds, cx))
                    .child(utility_separator())
                    .child(utility_icon_button(
                        "utility-bin-cut",
                        CUT_ICON.clone(),
                        "Cut",
                        selected && idle,
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.close_context_menu();
                            this.open_utility_menu = None;
                            this.cut_selected_to_clipboard(cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ))
                    .child(utility_icon_button(
                        "utility-bin-delete",
                        DELETE_ICON.clone(),
                        "Delete",
                        selected && idle,
                        cx.listener(|this, _: &ClickEvent, _, cx| {
                            this.close_context_menu();
                            this.open_utility_menu = None;
                            this.request_bin_delete(cx);
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ))
                    .child(utility_separator())
                    .child(self.render_utility_menu_button(UtilityMenu::Sort, menu_bounds, cx))
                    .child(self.render_utility_menu_button(UtilityMenu::View, menu_bounds, cx))
                    .child(utility_separator())
                    .child(self.render_properties_utility_button(cx))
                    .child(utility_separator())
                    .child(bin_action_button(
                        "utility-bin-restore",
                        "Restore",
                        selected && idle,
                        cx.listener(|this, _, _, cx| this.restore_bin_selected(cx)),
                    ))
                    .child(bin_action_button(
                        "utility-bin-restore-to",
                        "Restore to…",
                        selected && idle,
                        cx.listener(|this, _, _, cx| this.restore_bin_to_folder(cx)),
                    ))
                    .child(utility_separator())
                    .child(bin_action_button(
                        "utility-bin-empty",
                        if cfg!(target_os = "windows") {
                            "Empty Recycle Bin"
                        } else {
                            "Empty Trash"
                        },
                        entries && idle,
                        cx.listener(|this, _, _, cx| this.empty_bin(cx)),
                    )),
            )
    }

    fn render_utility_menu_button(
        &self,
        menu: UtilityMenu,
        menu_bounds: Option<&Rc<UtilityMenuBounds>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (id, icon, label) = match menu {
            UtilityMenu::New => ("utility-new", NEW_ITEM_ICON.clone(), Some("New")),
            UtilityMenu::Sort => ("utility-sort", SORT_ICON.clone(), Some("Sort")),
            UtilityMenu::View => ("utility-view", DETAILS_ICON.clone(), Some("View")),
            UtilityMenu::More => ("utility-more", MORE_ICON.clone(), None),
        };
        utility_dropdown_button(
            id,
            Some(utility_menu_image_icon(icon)),
            label,
            self.open_utility_menu == Some(menu),
            matches!(menu, UtilityMenu::New | UtilityMenu::More) || !self.is_sidebar_group_view(),
            menu_bounds,
            cx.listener(move |this, _: &ClickEvent, _, cx| {
                this.close_context_menu();
                this.cancel_pending_click_rename();
                this.open_utility_menu = (this.open_utility_menu != Some(menu)).then_some(menu);
                cx.stop_propagation();
                cx.notify();
            }),
        )
    }

    fn can_mutate_current_location(&self) -> bool {
        !self.is_sidebar_group_view()
            && crate::explorer::explorer_fs::ExplorerFs::new().can_mutate(&self.path)
    }

    fn show_toolbar_connect(&self) -> bool {
        match self.active_sidebar_group() {
            Some(group) => matches!(group, SidebarGroupKind::Network | SidebarGroupKind::Drives),
            None => {
                !self.is_trash_view()
                    && self.sidebar_sections.network_drives.iter().any(|item| {
                        if matches!(item.kind, SidebarItemKind::Media) {
                            false
                        } else if matches!(item.kind, SidebarItemKind::Remote(_)) {
                            self.path.starts_with(&item.path)
                        } else {
                            path_is_same_or_descendant(&self.path, &item.path)
                        }
                    })
            }
        }
    }

    fn open_utility_connect_dialog(&mut self, prefill_current_path: bool, cx: &mut Context<Self>) {
        self.open_utility_menu = None;
        if self.active_dialog_window.is_none() {
            let path = (prefill_current_path && !self.is_sidebar_group_view())
                .then_some(self.path.as_path());
            match super::remote_dialog::open_site_dialog(
                cx.entity(),
                self.dialog_placement,
                path,
                &self.sidebar_settings.remote,
                cx,
            ) {
                Ok(handle) => self.active_dialog_window = Some(handle),
                Err(error) => self.set_error_notice(error),
            }
        }
        cx.stop_propagation();
        cx.notify();
    }

    fn render_properties_utility_button(&self, cx: &mut Context<Self>) -> AnyElement {
        utility_icon_button(
            "utility-properties",
            PROPERTIES_ICON.clone(),
            "Properties",
            self.can_open_properties(),
            cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_context_menu();
                this.cancel_pending_click_rename();
                this.open_utility_menu = None;
                this.handle_open_properties(&super::OpenProperties, window, cx);
                cx.stop_propagation();
            }),
        )
    }

    #[cfg(target_os = "windows")]
    fn can_open_file_locksmith(&self) -> bool {
        super::file_locksmith::eligible(
            self.selection
                .selected_indices
                .iter()
                .filter_map(|index| self.entries.get(*index).map(|entry| entry.path.as_path())),
        )
    }

    fn render_utility_bar(
        &self,
        sidebar_auto_hide_active: bool,
        sidebar_visible: bool,
        menu_bounds: Option<&Rc<UtilityMenuBounds>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let commands = self.render_utility_commands(
            sidebar_auto_hide_active,
            sidebar_visible,
            menu_bounds,
            cx,
        );
        if self.is_sidebar_group_view() {
            return commands;
        }
        let icon = div()
            .w(px(16.0))
            .h(px(14.0))
            .rounded(px(2.0))
            .border_1()
            .border_color(rgb(0x0067c0))
            .flex()
            .justify_end()
            .p(px(2.0))
            .child(div().w(px(4.0)).h_full().bg(rgb(0x0067c0)));
        div()
            .flex()
            .items_center()
            .w_full()
            .flex_shrink_0()
            .bg(rgb(0xf8f8f8))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .overflow_hidden()
                    .child(commands),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .h(px(UTILITY_BAR_HEIGHT))
                    .pr(px(UTILITY_BAR_HORIZONTAL_PADDING))
                    .border_t_1()
                    .border_b_1()
                    .border_color(rgb(0xe9e9e9))
                    .child(utility_text_button_base(
                        "utility-details-pane",
                        Some(icon.into_any_element()),
                        Some("Details"),
                        self.details_pane_enabled(cx),
                        false,
                        true,
                        cx.listener(|this, _, window, cx| this.toggle_details_pane(window, cx)),
                    )),
            )
            .into_any_element()
    }

    fn render_utility_commands(
        &self,
        sidebar_auto_hide_active: bool,
        sidebar_visible: bool,
        menu_bounds: Option<&Rc<UtilityMenuBounds>>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dismissal =
            menu_bounds.map(|bounds| self.render_utility_menu_dismissal(bounds.clone(), cx));
        if self.is_trash_view() {
            return self
                .render_bin_utility_bar(sidebar_auto_hide_active, sidebar_visible, menu_bounds, cx)
                .children(dismissal)
                .into_any_element();
        }
        let has_selection = !self.selection.selected_indices.is_empty();
        let can_rename = self.can_start_selected_rename();
        let can_extract = self.selected_archive_paths().is_some();
        let can_mount = self.selected_mountable_image_path().is_some();
        let can_mutate_location = self.can_mutate_current_location();
        let can_paste = can_mutate_location && super::clipboard::clipboard_can_paste(cx);

        div()
            .id("utility-bar-actions")
            .overflow_x_scroll()
            .flex()
            .flex_row()
            .items_center()
            .h(px(UTILITY_BAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .bg(rgb(0xf8f8f8))
            .border_t_1()
            .border_b_1()
            .border_color(rgb(0xe9e9e9))
            .px(px(UTILITY_BAR_HORIZONTAL_PADDING))
            .gap(px(UTILITY_BAR_ITEM_GAP))
            .children(dismissal)
            .when(sidebar_auto_hide_active, |this| {
                this.child(utility_icon_button(
                    "utility-sidebar-toggle",
                    HAMBURGER_ICON.clone(),
                    if sidebar_visible {
                        "Hide navigation pane"
                    } else {
                        "Show navigation pane"
                    },
                    true,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.close_context_menu();
                        this.cancel_pending_click_rename();
                        this.open_utility_menu = None;
                        this.sidebar_auto_hide_expanded = !this.sidebar_auto_hide_expanded;
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
                .child(utility_separator())
            })
            .child(self.render_utility_menu_button(UtilityMenu::New, menu_bounds, cx))
            .when(self.show_toolbar_connect(), |this| {
                this.child(
                    utility_separator().debug_selector(|| "utility-new-connect-separator".into()),
                )
                .child(utility_dropdown_button(
                    "utility-connect-sftp",
                    Some(
                        gpui::img(FTP_CONNECT_ICON.clone())
                            .w(px(UTILITY_TEXT_BUTTON_ICON_SIZE))
                            .h(px(UTILITY_TEXT_BUTTON_ICON_SIZE))
                            .into_any_element(),
                    ),
                    Some("Connect"),
                    false,
                    true,
                    None,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_utility_connect_dialog(true, cx);
                    }),
                ))
            })
            .when(
                matches!(
                    self.active_sidebar_group(),
                    Some(SidebarGroupKind::Network | SidebarGroupKind::Drives)
                ) || self.is_media_view(),
                |this| {
                    this.child(utility_dropdown_button(
                        "utility-media-servers",
                        None,
                        Some("Media servers"),
                        false,
                        true,
                        None,
                        cx.listener(|this, _: &ClickEvent, _, cx| this.open_media_dialog(None, cx)),
                    ))
                },
            )
            .when(self.is_media_view(), |this| {
                let saved = self.has_media_bookmark(&self.path);
                this.child(utility_dropdown_button(
                    "utility-media-save",
                    None,
                    Some(if saved {
                        "Edit location"
                    } else {
                        "Save to Network"
                    }),
                    false,
                    true,
                    None,
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_media_dialog(Some(this.path.clone()), cx)
                    }),
                ))
            })
            .child(utility_separator())
            .child(utility_icon_button(
                "utility-cut",
                CUT_ICON.clone(),
                "Cut",
                has_selection && can_mutate_location,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.close_context_menu();
                    this.open_utility_menu = None;
                    if this.commit_active_rename_before_interaction(window, cx) {
                        this.cut_selected_to_clipboard(cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            ))
            .child(utility_icon_button(
                "utility-copy",
                COPY_ICON.clone(),
                "Copy",
                has_selection,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.close_context_menu();
                    this.open_utility_menu = None;
                    if this.commit_active_rename_before_interaction(window, cx) {
                        this.copy_selected_to_clipboard(cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            ))
            .child(utility_icon_button(
                "utility-paste",
                PASTE_ICON.clone(),
                "Paste",
                can_paste,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.close_context_menu();
                    this.open_utility_menu = None;
                    if this.commit_active_rename_before_interaction(window, cx) {
                        this.paste_clipboard(window, cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            ))
            .child(utility_icon_button(
                "utility-rename",
                RENAME_ICON.clone(),
                "Rename",
                can_rename,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.close_context_menu();
                    this.open_utility_menu = None;
                    if this.commit_active_rename_before_interaction(window, cx) {
                        this.start_rename_selected(window, cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            ))
            .child(utility_icon_button(
                "utility-delete",
                DELETE_ICON.clone(),
                "Delete",
                has_selection && can_mutate_location,
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.close_context_menu();
                    this.open_utility_menu = None;
                    if this.commit_active_rename_before_interaction(window, cx) {
                        this.trash_selected_paths(cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            ))
            .child(utility_separator())
            .child(self.render_utility_menu_button(UtilityMenu::Sort, menu_bounds, cx))
            .child(self.render_utility_menu_button(UtilityMenu::View, menu_bounds, cx))
            .child(utility_separator())
            .child(self.render_utility_menu_button(UtilityMenu::More, menu_bounds, cx))
            .when(can_extract, |this| {
                this.child(utility_separator()).child(utility_action_button(
                    "utility-extract",
                    Some(
                        gpui::img(EXTRACT_ICON.clone())
                            .w(px(UTILITY_TEXT_BUTTON_ICON_SIZE))
                            .h(px(UTILITY_TEXT_BUTTON_ICON_SIZE))
                            .into_any_element(),
                    ),
                    "Extract",
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.close_context_menu();
                        this.open_utility_menu = None;
                        if this.commit_active_rename_before_interaction(window, cx) {
                            this.extract_selected_archives(cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
            })
            .when(can_mount, |this| {
                this.child(utility_separator()).child(utility_action_button(
                    "utility-mount",
                    Some(
                        gpui::img(MOUNT_DISC_ICON.clone())
                            .w(px(UTILITY_TEXT_BUTTON_ICON_SIZE))
                            .h(px(UTILITY_TEXT_BUTTON_ICON_SIZE))
                            .into_any_element(),
                    ),
                    "Mount",
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.close_context_menu();
                        this.open_utility_menu = None;
                        if this.commit_active_rename_before_interaction(window, cx) {
                            this.mount_selected_image(cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
            })
            .into_any_element()
    }

    pub(super) fn render_shared_chrome(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ExplorerSharedChrome {
        let window_width = f32::from(window.bounds().size.width);
        let sidebar_width = normalized_sidebar_width_f32(self.sidebar_width);
        let sidebar_auto_hide_active = sidebar_auto_hide_is_active(sidebar_width, window_width);
        if !sidebar_auto_hide_active {
            self.sidebar_auto_hide_expanded = false;
        }
        let sidebar_visible = effective_sidebar_is_visible(
            sidebar_width,
            window_width,
            self.sidebar_auto_hide_expanded,
        );

        let menu_bounds = self
            .open_utility_menu
            .map(|_| Rc::new(UtilityMenuBounds::default()));
        let mut overlays = Vec::new();
        if let Some(bounds) = &menu_bounds
            && let Some(menu) = self.render_utility_menu_overlay(bounds.clone(), cx)
        {
            overlays.push(menu);
        }
        if let Some(suggestions) = self.render_address_suggestions_overlay(window, cx) {
            overlays.push(suggestions);
        }
        if self.context_menu_uses_shared_chrome()
            && let Some(menu) = self.render_context_menu_overlay(window, cx)
        {
            overlays.push(menu);
        }
        if let Some(popup) = self.render_clipboard_status_popup_overlay(window, cx) {
            overlays.push(popup);
        }

        ExplorerSharedChrome {
            navbar: self.render_navbar(window, cx).into_any_element(),
            utility_bar: self.render_utility_bar(
                sidebar_auto_hide_active,
                sidebar_visible,
                menu_bounds.as_ref(),
                cx,
            ),
            sidebar: sidebar_visible.then(|| self.render_sidebar(cx)),
            status_bar: self.render_status_bar(cx),
            overlays,
        }
    }

    fn render_utility_menu_dismissal(
        &self,
        bounds: Rc<UtilityMenuBounds>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let dismiss = cx.listener(|this, _: &MouseDownEvent, _, cx| {
            if this.open_utility_menu.take().is_some() {
                this.cancel_pending_click_rename();
                cx.notify();
            }
        });
        // Register before the pane's capture handlers, which can stop propagation
        // when starting a resize. The canvas itself adds no hitbox.
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Capture
                        || bounds
                            .popup
                            .get()
                            .is_some_and(|b| b.contains(&event.position))
                        || (event.button == MouseButton::Left
                            && bounds
                                .trigger
                                .get()
                                .is_some_and(|b| b.contains(&event.position)))
                    {
                        return;
                    }
                    dismiss(event, window, cx);
                });
            },
        )
        .absolute()
        .size(px(0.0))
        .into_any_element()
    }

    fn render_more_menu(&self, cx: &mut Context<Self>) -> Div {
        #[cfg(target_os = "windows")]
        let locksmith = cx
            .try_global::<SettingsState>()
            .is_none_or(|settings| settings.value.view.file_locksmith)
            .then(|| {
                utility_menu_row_base(
                    "utility-file-locksmith",
                    Some(utility_menu_image_icon(
                        super::icons::FILE_LOCKSMITH_ICON.clone(),
                    )),
                    "File Locksmith",
                    self.can_open_file_locksmith(),
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.close_context_menu();
                        this.open_utility_menu = None;
                        if this.commit_active_rename_before_interaction(window, cx)
                            && this.can_open_file_locksmith()
                        {
                            super::file_locksmith::open(this.selected_paths(), window, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
            });
        #[cfg(not(target_os = "windows"))]
        let locksmith: Option<AnyElement> = None;

        utility_dropdown()
            .child(utility_menu_row_base(
                "utility-power-rename",
                Some(utility_menu_image_icon(POWER_RENAME_ICON.clone())),
                "Power Rename",
                self.can_power_rename(),
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.close_context_menu();
                    this.open_utility_menu = None;
                    this.open_power_rename(window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            ))
            .children(locksmith)
            .child(utility_menu_row_base(
                "utility-properties",
                Some(utility_menu_image_icon(PROPERTIES_ICON.clone())),
                "Properties",
                self.can_open_properties(),
                cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.open_utility_menu = None;
                    this.handle_open_properties(&super::OpenProperties, window, cx);
                    cx.stop_propagation();
                    cx.notify();
                }),
            ))
    }

    fn render_sort_menu(&self, cx: &mut Context<Self>) -> Div {
        let active_column = self.header_file_sort().map(|sort| sort.column);
        let active_direction = self.active_sort_direction();
        let mut menu = utility_dropdown();
        for (id, label, column) in [
            ("utility-sort-name", "Name", FileSortColumn::Name),
            (
                "utility-sort-date-modified",
                "Date modified",
                FileSortColumn::DateModified,
            ),
            ("utility-sort-type", "Type", FileSortColumn::Type),
            ("utility-sort-size", "Size", FileSortColumn::Size),
        ] {
            menu = menu.child(utility_menu_row(
                id,
                utility_menu_checkmark("utility-sort-field", active_column == Some(column)),
                label,
                cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_utility_menu = None;
                    if this.commit_active_rename_before_interaction(window, cx) {
                        let sort = this.sort_header(column, Some(cx));
                        this.persist_view_sort(sort, cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            ));
        }
        menu = menu.child(utility_menu_separator());
        for (id, label, direction) in [
            (
                "utility-sort-ascending",
                "Ascending",
                SortDirection::Ascending,
            ),
            (
                "utility-sort-descending",
                "Descending",
                SortDirection::Descending,
            ),
        ] {
            let icon = utility_menu_checkmark(
                "utility-sort-direction",
                active_direction == Some(direction),
            );
            menu = menu.child(utility_menu_row_base(
                id,
                icon,
                label,
                active_direction.is_some(),
                cx.listener(move |this, _: &ClickEvent, window, cx| {
                    this.open_utility_menu = None;
                    if this.commit_active_rename_before_interaction(window, cx) {
                        this.set_sort_direction(direction, cx);
                    }
                    cx.stop_propagation();
                    cx.notify();
                }),
            ));
        }
        menu
    }

    fn render_utility_menu_overlay(
        &self,
        bounds: Rc<UtilityMenuBounds>,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let menu = self.open_utility_menu?;
        let menu = match menu {
            UtilityMenu::New => utility_dropdown()
                .when(self.can_mutate_current_location(), |menu| {
                    menu.child(utility_menu_row(
                        "utility-new-folder",
                        Some(folder_icon().into_any_element()),
                        "Folder",
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_utility_menu = None;
                            if this.commit_active_rename_before_interaction(window, cx) {
                                this.create_new_folder(window, cx);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ))
                    .child(utility_menu_row(
                        "utility-new-file",
                        Some(file_icon().into_any_element()),
                        "File",
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_utility_menu = None;
                            if this.commit_active_rename_before_interaction(window, cx) {
                                this.create_new_file(window, cx);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ))
                    .when(self.can_create_shortcut(), |menu| {
                        menu.child(utility_menu_row(
                            "utility-new-shortcut",
                            Some(utility_menu_image_icon(SHORTCUT_ICON.clone())),
                            "Shortcut",
                            cx.listener(|this, _: &ClickEvent, window, cx| {
                                this.open_utility_menu = None;
                                if this.commit_active_rename_before_interaction(window, cx) {
                                    this.open_create_shortcut_dialog(window, cx);
                                }
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ))
                    })
                    .child(utility_menu_separator())
                })
                .child(utility_menu_row(
                    "utility-new-connect",
                    Some(utility_menu_image_icon(FTP_CONNECT_ICON.clone())),
                    "Connect",
                    cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.open_utility_connect_dialog(false, cx);
                    }),
                )),
            UtilityMenu::Sort => self.render_sort_menu(cx),
            UtilityMenu::More => self.render_more_menu(cx),
            UtilityMenu::View => utility_dropdown()
                .child(utility_menu_row(
                    "utility-large-icons",
                    Some(utility_menu_image_icon(LARGE_ICONS_ICON.clone())),
                    "Large Icons",
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_utility_menu = None;
                        if this.commit_active_rename_before_interaction(window, cx) {
                            this.select_view_mode(FileViewMode::LargeIcons, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
                .child(utility_menu_row(
                    "utility-details",
                    Some(utility_menu_image_icon(DETAILS_ICON.clone())),
                    "Details",
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_utility_menu = None;
                        if this.commit_active_rename_before_interaction(window, cx) {
                            this.select_view_mode(FileViewMode::Details, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
                .when(!self.is_sidebar_group_view(), |menu| {
                    menu.child(utility_menu_separator())
                        .child(utility_checkbox_row(
                            "utility-show-details-pane",
                            self.details_pane_enabled(cx),
                            "Details pane",
                            cx.listener(|this, _, window, cx| this.toggle_details_pane(window, cx)),
                        ))
                })
                .when(self.has_saved_folder_view(cx), |menu| {
                    menu.child(utility_menu_row(
                        "utility-use-default-view",
                        None,
                        "Use default view",
                        cx.listener(|this, _: &ClickEvent, window, cx| {
                            this.open_utility_menu = None;
                            if this.commit_active_rename_before_interaction(window, cx) {
                                this.use_default_folder_view(cx);
                            }
                            cx.stop_propagation();
                            cx.notify();
                        }),
                    ))
                })
                .child(utility_menu_separator())
                .child(utility_checkbox_row(
                    "utility-dot-items",
                    self.show_dotfiles,
                    "Dot items",
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_utility_menu = None;
                        if this.commit_active_rename_before_interaction(window, cx) {
                            crate::settings::set_show_dotfiles(!this.show_dotfiles, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
                .child(utility_checkbox_row(
                    "utility-hidden-files",
                    self.show_hidden_files,
                    "Hidden items",
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_utility_menu = None;
                        if this.commit_active_rename_before_interaction(window, cx) {
                            crate::settings::set_show_hidden(!this.show_hidden_files, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
                .child(utility_checkbox_row(
                    "utility-folder-sizes",
                    self.show_folder_size,
                    "Folder sizes",
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_utility_menu = None;
                        if this.commit_active_rename_before_interaction(window, cx) {
                            crate::settings::set_show_folder_sizes(!this.show_folder_size, cx);
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
                .child(utility_checkbox_row(
                    "utility-file-name-extensions",
                    self.show_file_name_extensions,
                    "File name extensions",
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_utility_menu = None;
                        if this.commit_active_rename_before_interaction(window, cx) {
                            crate::settings::set_show_extensions(
                                !this.show_file_name_extensions,
                                cx,
                            );
                        }
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
                .child(utility_menu_separator())
                .child(utility_menu_row(
                    "utility-index-options",
                    None,
                    "Indexing Options…",
                    cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.open_utility_menu = None;
                        super::search_index::open(window, cx);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )),
        };

        // The deferred pass runs after the toolbar has measured its buttons,
        // including any scroll offset and platform-specific text widths.
        let overlay = canvas(
            move |_, window, cx| {
                let trigger = bounds.trigger.get()?;
                let mut menu = menu.into_any_element();
                let size = menu.layout_as_root(
                    gpui::size(
                        gpui::AvailableSpace::MaxContent,
                        gpui::AvailableSpace::MaxContent,
                    ),
                    window,
                    cx,
                );
                let left = trigger
                    .left()
                    .min(window.viewport_size().width - size.width)
                    .max(px(0.0));
                let origin = gpui::point(left, trigger.bottom() + px(4.0));
                bounds.popup.set(Some(Bounds::new(origin, size)));
                menu.prepaint_at(origin, window, cx);
                Some(menu)
            },
            |_, menu, window, cx| {
                if let Some(mut menu) = menu {
                    menu.paint(window, cx);
                }
            },
        );
        Some(deferred(overlay.absolute().size_full()).into_any_element())
    }

    fn render_context_menu_overlay(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.resource_image_leases.borrow_mut().clear();
        let native_icon_entry = self.context_menu.as_ref()?.native_icon_entry.clone();
        let native_file_icon = native_icon_entry
            .as_ref()
            .and_then(|entry| self.native_icon_for_entry(entry, NativeIconSize::Details, cx));
        let native_path_icons = {
            let mut paths = Vec::new();
            collect_context_menu_native_paths(&self.context_menu.as_ref()?.items, &mut paths);
            paths
                .into_iter()
                .filter_map(|path| {
                    self.native_icon_for_path(&path, NativeIconSize::Details, cx)
                        .map(|icon| (path, icon))
                })
                .collect::<HashMap<_, _>>()
        };
        let url_icon_paths = {
            let mut urls = Vec::new();
            collect_context_menu_url_icons(&self.context_menu.as_ref()?.items, &mut urls);
            urls.into_iter()
                .filter_map(|url| self.cached_url_icon_path(&url, cx).map(|path| (url, path)))
                .collect::<HashMap<_, _>>()
        };
        let menu = self.context_menu.as_ref()?;
        let mut menu_elements = Vec::new();

        render_context_menu_level(
            &menu.items,
            &menu.hovered_path,
            Vec::new(),
            (f32::from(menu.origin.x), f32::from(menu.origin.y)),
            self.overlay_view_size(window),
            window,
            cx,
            &mut menu_elements,
            native_file_icon.as_ref(),
            &native_path_icons,
            &url_icon_paths,
        );

        let mut overlay = div().absolute().left(px(0.0)).top(px(0.0)).size_full();

        for menu in menu_elements {
            overlay = overlay.child(menu);
        }

        Some(overlay.into_any_element())
    }

    pub(super) fn update_preview_panes(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let geometry = &mut self.preview_geometry;
        if geometry.panes.is_none() {
            geometry.pointer = Some(window.mouse_position());
        }
        if geometry.panes.replace(bounds) != Some(bounds) && self.image_hover_preview_alt {
            defer_preview_redraw(cx);
        }
    }

    fn preview_enabled(&self) -> bool {
        self.image_hover_preview_alt
            && self.context_menu.is_none()
            && self.mouse_selection_drag.is_none()
            && self.active_drop_indicator.is_none()
    }

    // Keep the arrow bindings active through unsupported files and while the
    // virtualized list is measuring a newly selected row or tile.
    fn keyboard_preview_index(&self, window: &Window, cx: &App) -> Option<usize> {
        let geometry = &self.preview_geometry;
        if !self.preview_enabled()
            || self.image_hover_preview.is_some()
            || self.is_sidebar_group_view()
            || !self.file_list_accepts_shortcuts(window)
            || !window.is_window_active()
            || cx.has_active_drag()
            || geometry.pointer_in_panes()
        {
            return None;
        }
        let ix = self.selection.focused_index?;
        (ix < self.entries.len() && self.entry_is_selected(ix)).then_some(ix)
    }

    fn preview_target(&self, window: &Window, cx: &App) -> Option<(FileEntry, PreviewAnchor)> {
        if let Some(hovered) = &self.image_hover_preview {
            return self.preview_enabled().then(|| {
                (
                    hovered.entry.clone(),
                    PreviewAnchor::Mouse(hovered.position),
                )
            });
        }

        let ix = self.keyboard_preview_index(window, cx)?;
        let geometry = &self.preview_geometry;
        let (measured_ix, item) = geometry.focused?;
        if measured_ix != ix {
            return None;
        }
        let pane = if self.shared_chrome_hosted {
            Bounds::new(self.view_origin, self.view_size)
        } else {
            geometry.panes?
        };
        Some((
            self.entries.get(ix)?.clone(),
            PreviewAnchor::Keyboard { item, pane },
        ))
    }

    pub(super) fn render_image_hover_preview_overlay(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        self.preview_geometry.interactive_epub = None;
        let target = self
            .preview_target(window, cx)
            .and_then(|(entry, anchor)| Some((hover_preview_kind(&entry)?, entry, anchor)));
        let Some((kind, entry, anchor)) = target else {
            self.animated_hover_image_cache = None;
            self.cancel_video_hover_preview(cx);
            self.cancel_text_hover_preview();
            return None;
        };
        if self
            .animated_hover_image_cache
            .as_ref()
            .is_some_and(|(_, path, _)| *path != entry.path)
        {
            self.animated_hover_image_cache = None;
        }

        let window_size = match anchor {
            PreviewAnchor::Mouse(_) => self.overlay_view_size(window),
            PreviewAnchor::Keyboard { pane, .. } => {
                (f32::from(pane.size.width), f32::from(pane.size.height))
            }
        };
        let (width, height, content) = match kind {
            HoverPreviewKind::Video => {
                self.cancel_text_hover_preview();
                match self.hover_video_preview_for_entry(&entry, cx)? {
                    VideoHoverPreviewLookup::Loading {
                        width,
                        height,
                        thumbnail,
                    } => (
                        width,
                        height,
                        image_hover_preview_loading_content(thumbnail),
                    ),
                    VideoHoverPreviewLookup::Playing(preview) => (
                        preview.width,
                        preview.height,
                        gpui::img(preview.image)
                            .size_full()
                            .object_fit(ObjectFit::Contain)
                            .rounded(px(IMAGE_HOVER_PREVIEW_RADIUS))
                            .into_any_element(),
                    ),
                    VideoHoverPreviewLookup::Failed => return None,
                }
            }
            kind @ (HoverPreviewKind::Image | HoverPreviewKind::Pdf | HoverPreviewKind::Epub) => {
                self.cancel_video_hover_preview(cx);
                self.cancel_text_hover_preview();
                match self.hover_image_preview_for_entry(&entry, cx)? {
                    HoverImagePreviewLookup::Loading {
                        width,
                        height,
                        thumbnail,
                    } => (
                        width,
                        height,
                        image_hover_preview_loading_content(thumbnail),
                    ),
                    HoverImagePreviewLookup::Ready(preview) => (
                        preview.width,
                        preview.height,
                        self.image_hover_preview_ready_content(preview, cx),
                    ),
                    HoverImagePreviewLookup::Failed if kind == HoverPreviewKind::Epub => (
                        self.media_preview_size,
                        self.media_preview_size,
                        div()
                            .debug_selector(|| "epub-hover-preview-no-cover".to_owned())
                            .flex()
                            .items_center()
                            .justify_center()
                            .size_full()
                            .p(px(12.0))
                            .text_size(px(12.0))
                            .text_color(rgb(0x595959))
                            .child("No cover available")
                            .into_any_element(),
                    ),
                    HoverImagePreviewLookup::Failed => return None,
                }
            }
            HoverPreviewKind::Text => {
                self.cancel_video_hover_preview(cx);
                let preview_size = image_hover_preview_render_size(
                    self.media_preview_size,
                    self.media_preview_size,
                    window_size,
                );
                let line_limit = text_hover_preview_line_limit(preview_size.1);
                let content = match self.hover_text_preview_for_entry(&entry, line_limit, cx)? {
                    TextHoverPreviewLookup::Loading => image_hover_preview_loading_content(None),
                    TextHoverPreviewLookup::Ready(content) => text_hover_preview_content(content),
                    TextHoverPreviewLookup::Failed => return None,
                };
                (self.media_preview_size, self.media_preview_size, content)
            }
        };
        let mut interactive = false;
        let content = if kind == HoverPreviewKind::Epub {
            let metadata = if self.thumbnail_source_policy
                == super::image_thumbnails::ThumbnailSourcePolicy::ReadSource
                && !super::portable_devices::is_portable_path(&entry.path)
            {
                super::epub_hover_preview::metadata(&entry, cx)
            } else {
                None
            };
            let progress = crate::epub_reader::progress_label(&entry.path, cx);
            interactive = progress.is_some() && matches!(anchor, PreviewAnchor::Mouse(_));
            let path = entry.path.clone();
            div()
                .relative()
                .size_full()
                .child(content)
                .when_some(metadata, |el, metadata| {
                    el.child(
                        div()
                            .absolute()
                            .top_0()
                            .w_full()
                            .p_1()
                            .text_ellipsis()
                            .bg(rgb(0xffffff))
                            .text_color(rgb(0x333333))
                            .text_size(px(12.))
                            .child(metadata),
                    )
                })
                .when_some(progress, |el, label| {
                    el.child(
                        div()
                            .id("epub-continue")
                            .debug_selector(|| "epub-continue".to_owned())
                            .absolute()
                            .bottom_0()
                            .w_full()
                            .p_1()
                            .text_size(px(12.))
                            .bg(rgb(0xffffff))
                            .text_color(rgb(0x0759b5))
                            .cursor_pointer()
                            .child(format!("Continue reading · {label}"))
                            .on_click(move |_, _, cx| {
                                let _ = crate::epub_reader::open_epub_window(path.clone(), cx);
                            }),
                    )
                })
                .into_any_element()
        } else {
            content
        };
        let preview_size = image_hover_preview_render_size(width, height, window_size);
        let (left, top) = match anchor {
            PreviewAnchor::Mouse(position) if interactive => {
                // The pointer must be able to enter the card without crossing another row.
                let local = position - self.view_origin;
                let left =
                    (f32::from(local.x) - 1.).clamp(0., (window_size.0 - preview_size.0).max(0.));
                let top =
                    (f32::from(local.y) - 1.).clamp(0., (window_size.1 - preview_size.1).max(0.));
                self.preview_geometry.interactive_epub = Some(Bounds::new(
                    self.view_origin + gpui::point(px(left), px(top)),
                    gpui::size(px(preview_size.0), px(preview_size.1)),
                ));
                (left, top)
            }
            PreviewAnchor::Mouse(position) => {
                image_hover_preview_origin(position - self.view_origin, preview_size, window_size)
            }
            PreviewAnchor::Keyboard { item, pane } => {
                let origin = keyboard_preview_origin(item, pane, preview_size) - self.view_origin;
                (f32::from(origin.x), f32::from(origin.y))
            }
        };

        Some(
            div()
                .id("image-hover-preview")
                .when(interactive, |el| {
                    el.occlude()
                        .on_hover(cx.listener(move |this, over: &bool, _, cx| {
                            if !*over && this.clear_image_hover_preview_for_entry(&entry) {
                                cx.notify();
                            }
                        }))
                })
                .debug_selector(|| "image-hover-preview".to_owned())
                .absolute()
                .left(px(left))
                .top(px(top))
                .w(px(preview_size.0))
                .h(px(preview_size.1))
                .bg(rgb(0xffffff))
                .shadow_md()
                .rounded(px(IMAGE_HOVER_PREVIEW_RADIUS))
                .overflow_hidden()
                .child(content)
                .into_any_element(),
        )
    }

    fn image_hover_preview_ready_content(
        &mut self,
        preview: CachedThumbnailImage,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if let Some(source) = preview.animated_source.clone() {
            if self
                .animated_hover_image_cache
                .as_ref()
                .is_none_or(|(key, _, _)| key != &source.cache_key)
            {
                self.animated_hover_image_cache = Some((
                    source.cache_key.clone(),
                    source.path.clone(),
                    gpui::RetainAllImageCache::new(cx),
                ));
            }
            let cache = self.animated_hover_image_cache.as_ref().unwrap().2.clone();
            return animated_gif_preview_content(
                &source,
                preview.image,
                "image-hover-preview-animated-gif",
                "image-hover-preview-animated-gif-image",
                &cache,
            );
        }

        self.animated_hover_image_cache = None;
        gpui::img(preview.image)
            .size_full()
            .object_fit(ObjectFit::Contain)
            .rounded(px(IMAGE_HOVER_PREVIEW_RADIUS))
            .into_any_element()
    }

    fn update_image_hover_preview(
        &mut self,
        entry: &FileEntry,
        position: Point<Pixels>,
        alt: bool,
    ) -> bool {
        let mut changed = self.update_image_hover_preview_alt(alt);
        if alt
            && self
                .preview_geometry
                .interactive_epub
                .is_some_and(|bounds| bounds.contains(&position))
        {
            return changed;
        }
        if hover_preview_kind(entry).is_none() {
            return self.clear_image_hover_preview() || changed;
        }

        let next = ImageHoverPreview {
            entry: entry.clone(),
            position,
        };
        if self.image_hover_preview.as_ref() != Some(&next) {
            self.image_hover_preview = Some(next);
            changed = true;
        }
        changed
    }

    fn update_image_hover_preview_alt(&mut self, alt: bool) -> bool {
        if self.image_hover_preview_alt == alt {
            return false;
        }

        self.image_hover_preview_alt = alt;
        true
    }

    pub(super) fn handle_hover_preview_modifiers(
        &mut self,
        modifiers: gpui::Modifiers,
        cx: &mut Context<Self>,
    ) {
        let mut changed = self.update_image_hover_preview_alt(modifiers.alt);
        if !modifiers.alt {
            changed |= self.cancel_video_hover_preview(cx);
            changed |= self.cancel_text_hover_preview();
        }
        if changed {
            cx.notify();
        }
    }

    pub(super) fn clear_image_hover_preview(&mut self) -> bool {
        self.animated_hover_image_cache = None;
        self.image_hover_preview.take().is_some()
    }

    fn clear_image_hover_preview_for_entry(&mut self, entry: &FileEntry) -> bool {
        if self
            .image_hover_preview
            .as_ref()
            .is_some_and(|preview| preview.entry.path == entry.path)
        {
            self.image_hover_preview = None;
            self.animated_hover_image_cache = None;
            return true;
        }

        false
    }

    fn render_address_suggestions_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let address = self.active_address_bar.as_ref()?;
        if address.suggestions.is_empty() {
            return None;
        }

        let left = NAVBAR_HORIZONTAL_PADDING + (NAV_BUTTON_SIZE * 4.0) + (NAVBAR_ITEM_GAP * 4.0);
        let width =
            (f32::from(window.bounds().size.width) - left - NAVBAR_HORIZONTAL_PADDING).max(0.0);
        let top = address_suggestions_top(self.shared_chrome_hosted);

        let mut dropdown = div()
            .w(px(width))
            .py(px(ADDRESS_SUGGESTIONS_VERTICAL_PADDING))
            .rounded(px(6.0))
            .bg(rgb(0xffffff))
            .border_1()
            .border_color(rgb(0xd8d8d8))
            .shadow_md()
            .occlude();

        let viewport_height = address.suggestions_viewport_height();
        let scroll_top = address.suggestions_scroll_top;
        let has_scrollbar = address.suggestions_scrollbar_metrics().is_some();

        let mut rows = div()
            .absolute()
            .top(px(-scroll_top))
            .left(px(0.0))
            .right(px(0.0));
        for (index, suggestion) in address.suggestions.iter().enumerate() {
            let highlighted = address.highlighted_suggestion == Some(index);
            rows = rows.child(address_suggestion_row(
                index,
                suggestion.label.clone(),
                suggestion.path.clone(),
                highlighted,
                cx,
            ));
        }

        let viewport = div()
            .relative()
            .flex_1()
            .h(px(viewport_height))
            .min_w(px(0.0))
            .overflow_hidden()
            .on_scroll_wheel(cx.listener(|this, event: &ScrollWheelEvent, _, cx| {
                let delta_y = event.delta.pixel_delta(px(ADDRESS_SUGGESTION_ROW_HEIGHT)).y;
                if let Some(address) = this.active_address_bar.as_mut() {
                    address.scroll_suggestions_by(-f32::from(delta_y));
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .child(rows);

        dropdown = dropdown.child(
            div()
                .flex()
                .flex_row()
                .h(px(viewport_height))
                .child(viewport)
                .when(has_scrollbar, |this| {
                    this.child(self.render_address_suggestions_scrollbar(cx))
                }),
        );

        Some(
            div()
                .absolute()
                .left(px(left))
                .top(px(top))
                .child(dropdown)
                .into_any_element(),
        )
    }

    fn render_address_suggestions_scrollbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(address) = self.active_address_bar.as_ref() else {
            return div().into_any_element();
        };
        let Some(metrics) = address.suggestions_scrollbar_metrics() else {
            return div().into_any_element();
        };

        let hovered_or_dragged =
            address.suggestions_scrollbar_hovered || address.suggestions_scrollbar_drag.is_some();
        let thumb_width = if hovered_or_dragged {
            SCROLLBAR_THUMB_HOVER_WIDTH
        } else {
            SCROLLBAR_THUMB_WIDTH
        };
        let thumb_right = (SCROLLBAR_GUTTER_WIDTH - thumb_width) / 2.0;
        let thumb_color = if address.suggestions_scrollbar_drag.is_some() {
            SCROLLBAR_THUMB_ACTIVE_BG
        } else if hovered_or_dragged {
            SCROLLBAR_THUMB_HOVER_BG
        } else {
            SCROLLBAR_THUMB_BG
        };
        let bottom_arrow_top = (metrics.viewport_height - SCROLLBAR_ARROW_HEIGHT).max(0.0);

        div()
            .id("address-suggestions-scrollbar")
            .relative()
            .w(px(SCROLLBAR_GUTTER_WIDTH))
            .h_full()
            .flex_shrink_0()
            .bg(rgb(SCROLLBAR_TRACK_BG))
            .cursor_default()
            .block_mouse_except_scroll()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if let Some(address) = this.active_address_bar.as_mut() {
                    address.suggestions_scrollbar_hovered = *hovered;
                    cx.notify();
                }
            }))
            .when(hovered_or_dragged, |this| {
                this.child(scrollbar_arrow_button(0.0, ScrollbarArrow::Up))
                    .child(scrollbar_arrow_button(
                        bottom_arrow_top,
                        ScrollbarArrow::Down,
                    ))
            })
            .child(
                div()
                    .absolute()
                    .top(px(metrics.thumb_top))
                    .right(px(thumb_right))
                    .w(px(thumb_width))
                    .h(px(metrics.thumb_height))
                    .rounded(px(thumb_width / 2.0))
                    .bg(rgb(thumb_color)),
            )
            .child(self.render_address_suggestions_scrollbar_hit_layer(cx))
            .into_any_element()
    }

    fn address_suggestions_contain_position(
        &self,
        position: Point<Pixels>,
        window: &Window,
    ) -> bool {
        let Some(address) = self.active_address_bar.as_ref() else {
            return false;
        };
        if address.suggestions.is_empty() {
            return false;
        }

        let left = NAVBAR_HORIZONTAL_PADDING + (NAV_BUTTON_SIZE * 4.0) + (NAVBAR_ITEM_GAP * 4.0);
        let right = f32::from(window.bounds().size.width) - NAVBAR_HORIZONTAL_PADDING;
        let top = address_suggestions_top(self.shared_chrome_hosted);
        let bottom = top
            + address.suggestions_viewport_height()
            + (ADDRESS_SUGGESTIONS_VERTICAL_PADDING * 2.0);
        let x = f32::from(position.x);
        let y = f32::from(position.y);
        x >= left && x <= right && y >= top && y <= bottom
    }

    fn render_address_suggestions_scrollbar_hit_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();

        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal).id,
            move |bounds, hitbox, window, _| {
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseDownEvent, _, window, cx| {
                        if event.button != MouseButton::Left || !hitbox.is_hovered(window) {
                            return;
                        }

                        let local_y = f32::from(event.position.y - bounds.origin.y);
                        let _ = entity.update(cx, |this, cx| {
                            let Some(address) = this.active_address_bar.as_mut() else {
                                return;
                            };
                            if let Some(metrics) = address.suggestions_scrollbar_metrics() {
                                address.handle_suggestions_scrollbar_mouse_down(local_y, metrics);
                                cx.notify();
                            }
                        });
                    }
                });

                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseMoveEvent, _, _, cx| {
                        if !event.dragging() {
                            return;
                        }

                        let local_y = f32::from(event.position.y - bounds.origin.y);
                        let _ = entity.update(cx, |this, cx| {
                            let Some(address) = this.active_address_bar.as_mut() else {
                                return;
                            };
                            if address.suggestions_scrollbar_drag.is_none() {
                                return;
                            }

                            if let Some(metrics) = address.suggestions_scrollbar_metrics() {
                                address.handle_suggestions_scrollbar_drag(local_y, metrics);
                                cx.notify();
                            }
                        });
                    }
                });

                window.on_mouse_event(move |event: &MouseUpEvent, _, _, cx| {
                    if event.button != MouseButton::Left {
                        return;
                    }

                    let _ = entity.update(cx, |this, cx| {
                        if let Some(address) = this.active_address_bar.as_mut()
                            && address.suggestions_scrollbar_drag.take().is_some()
                        {
                            cx.notify();
                        }
                    });
                });
            },
        )
        .size_full()
        .into_any_element()
    }

    fn render_header(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let scroll_left = if self.content_branch() == ExplorerContentBranch::List {
            self.visible_horizontal_scroll_offset()
        } else {
            0.0
        };
        let active_sort = self.header_file_sort();
        let mut header_row = div()
            .relative()
            .left(px(-scroll_left))
            .flex()
            .flex_row()
            .h_full()
            .w_full()
            .min_w(px(self.minimum_file_columns_width()))
            .child(name_header_cell(
                self.name_column_width(window, cx),
                self.name_column_is_manual_width(),
                cx.entity(),
                active_sort,
            ));

        if self.is_trash_view() {
            header_row = header_row.child(
                div()
                    .id("trash-header-original-location")
                    .debug_selector(|| "trash-header-original-location".into())
                    .w(px(250.0))
                    .flex_shrink_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .cursor_pointer()
                    .child("Original location")
                    .on_click(cx.listener(|this, _, _, cx| this.sort_trash_locations(cx))),
            );
        }
        for kind in self.file_columns.order.iter().copied() {
            if self.file_columns.hidden.contains(&kind) {
                continue;
            }
            header_row =
                header_row.child(self.render_file_column_header_cell(kind, active_sort, cx));
        }

        div()
            .flex()
            .flex_row()
            .h(px(HEADER_HEIGHT))
            .w_full()
            .bg(rgb(0xffffff))
            .border_b_1()
            .border_color(rgb(0xf2f2f2))
            .text_size(px(12.0))
            .text_color(rgb(0x1f4e79))
            .when(self.folder_view_enabled(cx), |header| {
                header.on_mouse_down(
                    MouseButton::Right,
                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                        let items = this
                            .file_columns
                            .order
                            .iter()
                            .copied()
                            .map(|kind| ContextMenuItem::Action {
                                id: format!("file-column-{kind:?}"),
                                icon: (!this.file_columns.hidden.contains(&kind))
                                    .then_some(ContextMenuIcon::Check),
                                label: file_column_label(kind).to_owned(),
                                command: ContextMenuCommand::ToggleFileColumn(kind),
                                enabled: true,
                            })
                            .collect();
                        this.open_utility_menu = None;
                        let origin = local_context_menu_origin(event.position, this.view_origin);
                        this.context_menu = Some(ContextMenuState::new(origin, items));
                        cx.stop_propagation();
                        cx.notify();
                    }),
                )
            })
            .child(
                div()
                    .relative()
                    .flex_1()
                    .h_full()
                    .overflow_hidden()
                    .child(header_row),
            )
            .child(scrollbar_header_spacer())
    }

    fn render_file_column_header_cell(
        &self,
        kind: FileColumnKind,
        active_sort: Option<FileSortSettings>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entity = cx.entity();
        let width = self.file_column_width(kind);
        let label = if self.is_trash_view() && kind == FileColumnKind::DateModified {
            "Date deleted"
        } else {
            file_column_label(kind)
        };
        let sort_column = file_column_sort_column(kind);
        let mut cell = header_cell(label, width, sort_column, active_sort)
            .id(file_column_header_element_id(kind))
            .debug_selector(move || file_column_header_element_id(kind).to_owned());
        if let Some(sort_column) = sort_column {
            cell = add_header_sort_click(cell, sort_column, entity.clone());
        }

        cell.on_drag(FileColumnHeaderDrag { kind }, {
            let label = SharedString::from(label);
            move |_, _, _, cx| {
                cx.new(|_| FileColumnHeaderDragPreview {
                    label: label.clone(),
                    width,
                })
            }
        })
        .on_drag_move::<FileColumnHeaderDrag>({
            let entity = entity.clone();
            move |event: &DragMoveEvent<FileColumnHeaderDrag>, _, cx| {
                let left = f32::from(event.bounds.origin.x);
                let width = f32::from(event.bounds.size.width);
                let cursor_x = f32::from(event.event.position.x);
                let before = cursor_x < left + (width / 2.0);
                let dragged = event.drag(cx).kind;

                let _ = entity.update(cx, |this, cx| {
                    if this.reorder_file_column(dragged, kind, before) {
                        this.persist_column_reorder(dragged, kind, before, cx);
                        cx.notify();
                    }
                });
            }
        })
        .child(file_column_resize_handle(kind, entity))
        .into_any_element()
    }

    fn render_sidebar(&self, cx: &mut Context<Self>) -> AnyElement {
        let sections = &self.sidebar_sections;
        let mut children = Vec::new();
        let sidebar_width = normalized_sidebar_width_f32(self.sidebar_width);
        let mut previous_group_expanded = None;

        if !sections.user_directories.is_empty()
            && !sidebar_group_is_hidden(&self.sidebar_settings, SidebarGroupKind::Pinned)
        {
            let expanded =
                sidebar_group_is_expanded(&self.sidebar_settings, SidebarGroupKind::Pinned);
            children.push(self.render_sidebar_group_header(
                SidebarGroupKind::Pinned,
                "Pinned",
                pinned_group_icon(),
                expanded,
                cx,
            ));

            if expanded {
                for (index, root @ (_, item)) in
                    sidebar_tree_roots(SidebarGroupKind::Pinned, &sections.user_directories)
                        .enumerate()
                {
                    if item.kind == SidebarItemKind::Directory(DirectoryKind::Bin)
                        || super::trash::is_root(&item.path)
                    {
                        continue;
                    }
                    children.push(
                        self.render_sidebar_insertion_zone(
                            item.configured_index
                                .unwrap_or(self.sidebar_settings.pinned.len()),
                            index,
                            SIDEBAR_ITEM_GAP,
                            cx,
                        ),
                    );
                    self.render_sidebar_branch(index, root, 0, &mut children, cx);
                }

                let final_insertion_index = sections
                    .user_directories
                    .last()
                    .and_then(|item| item.configured_index)
                    .map(|index| index + 1)
                    .unwrap_or(self.sidebar_settings.pinned.len());
                children.push(self.render_sidebar_insertion_zone(
                    final_insertion_index,
                    sections.user_directories.len(),
                    SIDEBAR_ITEM_GAP,
                    cx,
                ));
            }
            previous_group_expanded = Some(expanded);
        }

        if !sections.drives.is_empty()
            && !sidebar_group_is_hidden(&self.sidebar_settings, SidebarGroupKind::Drives)
        {
            if let Some(previous_group_expanded) = previous_group_expanded {
                children.push(sidebar_group_gap(previous_group_expanded).into_any_element());
            }
            let expanded =
                sidebar_group_is_expanded(&self.sidebar_settings, SidebarGroupKind::Drives);
            children.push(self.render_sidebar_group_header(
                SidebarGroupKind::Drives,
                "Drives",
                drives_group_icon(),
                expanded,
                cx,
            ));

            if expanded {
                children.push(sidebar_item_gap().into_any_element());
                for (index, root) in
                    sidebar_tree_roots(SidebarGroupKind::Drives, &sections.drives).enumerate()
                {
                    if index > 0 {
                        children.push(sidebar_item_gap().into_any_element());
                    }
                    self.render_sidebar_branch(index + 2_000, root, 0, &mut children, cx);
                }
            }
            previous_group_expanded = Some(expanded);
        }

        if !sections.network_drives.is_empty()
            && !sidebar_group_is_hidden(&self.sidebar_settings, SidebarGroupKind::Network)
        {
            if let Some(previous_group_expanded) = previous_group_expanded {
                children.push(sidebar_group_gap(previous_group_expanded).into_any_element());
            }
            let expanded =
                sidebar_group_is_expanded(&self.sidebar_settings, SidebarGroupKind::Network);
            children.push(self.render_sidebar_group_header(
                SidebarGroupKind::Network,
                "Network",
                network_group_icon(),
                expanded,
                cx,
            ));

            if expanded {
                children.push(sidebar_item_gap().into_any_element());
                for (index, root) in
                    sidebar_tree_roots(SidebarGroupKind::Network, &sections.network_drives)
                        .enumerate()
                {
                    if index > 0 {
                        children.push(sidebar_item_gap().into_any_element());
                    }
                    self.render_sidebar_branch(index + 3_000, root, 0, &mut children, cx);
                }
            }
            #[cfg(target_os = "windows")]
            {
                previous_group_expanded = Some(expanded);
            }
        }

        #[cfg(target_os = "windows")]
        if !sections.wsl_drives.is_empty()
            && !sidebar_group_is_hidden(&self.sidebar_settings, SidebarGroupKind::Wsl)
        {
            if let Some(previous_group_expanded) = previous_group_expanded {
                children.push(sidebar_group_gap(previous_group_expanded).into_any_element());
            }
            let expanded = sidebar_group_is_expanded(&self.sidebar_settings, SidebarGroupKind::Wsl);
            children.push(self.render_sidebar_group_header(
                SidebarGroupKind::Wsl,
                "WSL",
                drive_wsl_icon(),
                expanded,
                cx,
            ));

            if expanded {
                children.push(sidebar_item_gap().into_any_element());
                for (index, root) in
                    sidebar_tree_roots(SidebarGroupKind::Wsl, &sections.wsl_drives).enumerate()
                {
                    if index > 0 {
                        children.push(sidebar_item_gap().into_any_element());
                    }
                    self.render_sidebar_branch(index + 4_000, root, 0, &mut children, cx);
                }
            }
        }

        div()
            .id("explorer-sidebar")
            .relative()
            .flex()
            .flex_col()
            .h_full()
            .w(px(sidebar_width))
            .flex_shrink_0()
            .bg(rgb(0xffffff))
            .border_r_1()
            .border_color(rgb(0xe7e7e7))
            .pt(px(8.0))
            .overflow_hidden()
            .debug_selector(|| "explorer-sidebar".to_owned())
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if this.close_context_menu() {
                    cx.notify();
                }
            }))
            .child(
                div()
                    .id("explorer-sidebar-items")
                    .debug_selector(|| "explorer-sidebar-items".to_owned())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h(px(0.0))
                    .overflow_y_scroll()
                    .children(children),
            )
            .child(self.render_sidebar_lower_section(cx))
            .child(self.render_sidebar_resize_handle(cx))
            .into_any_element()
    }

    fn render_sidebar_lower_section(&self, cx: &mut Context<Self>) -> AnyElement {
        let buttons = div()
            .id("explorer-sidebar-utilities")
            .flex()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .ml(px(8.0))
            .child(self.render_sidebar_settings_button(cx))
            .child(self.render_sidebar_item(
                1_000_000,
                SidebarItem {
                    label: super::trash::label().into(),
                    path: super::trash::root(),
                    kind: SidebarItemKind::Directory(DirectoryKind::Bin),
                    configured_index: None,
                },
                SidebarGroupKind::Pinned,
                SidebarItemPresentation::UtilityIcon,
                cx,
            ));
        let buttons = if self.sidebar_lower_hovered {
            buttons
                .with_animation(
                    (
                        "explorer-sidebar-utilities-fade",
                        self.sidebar_lower_hover_generation,
                    ),
                    Animation::new(Duration::from_millis(SIDEBAR_UTILITIES_FADE_MS)),
                    |buttons, delta| buttons.opacity(delta),
                )
                .into_any_element()
        } else {
            buttons.opacity(0.0).into_any_element()
        };

        div()
            .id("explorer-sidebar-lower-section")
            .debug_selector(|| "explorer-sidebar-lower-section".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .w_full()
            .pt(px(24.0))
            .pb(px(8.0))
            .flex_shrink_0()
            .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
                if this.sidebar_lower_hovered != *hovered {
                    if *hovered {
                        this.sidebar_lower_hover_generation =
                            this.sidebar_lower_hover_generation.wrapping_add(1);
                    }
                    this.sidebar_lower_hovered = *hovered;
                    cx.notify();
                }
            }))
            .child(buttons)
            .into_any_element()
    }

    fn render_sidebar_settings_button(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("explorer-sidebar-settings")
            .debug_selector(|| "explorer-sidebar-settings".to_owned())
            .flex()
            .items_center()
            .justify_center()
            .w(px(SIDEBAR_ROW_HEIGHT))
            .h(px(SIDEBAR_ROW_HEIGHT))
            .flex_shrink_0()
            .rounded(px(4.0))
            .cursor_default()
            .hover(|style| style.bg(rgb(NAV_BUTTON_HOVER_BG)))
            .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
            .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                this.close_context_menu();
                this.open_utility_menu = None;
                this.handle_open_settings(&OpenSettings, window, cx);
                cx.stop_propagation();
            }))
            .tooltip(explorer_tooltip("Settings"))
            .child(gpui::img(SETTINGS_ICON.clone()).w(px(16.0)).h(px(16.0)))
            .into_any_element()
    }

    fn render_sidebar_resize_handle(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();

        div()
            .id("explorer-sidebar-resizer")
            .debug_selector(|| "explorer-sidebar-resizer".to_owned())
            .absolute()
            .top(px(0.0))
            .right(px(-(SIDEBAR_RESIZE_HIT_WIDTH / 2.0)))
            .w(px(SIDEBAR_RESIZE_HIT_WIDTH))
            .h_full()
            .cursor(CursorStyle::ResizeColumn)
            .child(
                canvas(
                    |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal).id,
                    move |_, hitbox, window, _| {
                        window.on_mouse_event({
                            let entity = entity.clone();
                            move |event: &MouseDownEvent, _, window, cx| {
                                if event.button != MouseButton::Left || !hitbox.is_hovered(window) {
                                    return;
                                }

                                let _ = entity.update(cx, |this, cx| {
                                    this.close_context_menu();
                                    this.begin_sidebar_resize(f32::from(event.position.x));
                                    cx.stop_propagation();
                                    cx.notify();
                                });
                            }
                        });

                        window.on_mouse_event({
                            let entity = entity.clone();
                            move |event: &MouseMoveEvent, _, _, cx| {
                                if event.pressed_button != Some(MouseButton::Left) {
                                    return;
                                }

                                let _ = entity.update(cx, |this, cx| {
                                    if this.sidebar_resize_drag.is_none() {
                                        return;
                                    }

                                    if this.update_sidebar_resize(f32::from(event.position.x)) {
                                        cx.notify();
                                    }
                                    cx.stop_propagation();
                                });
                            }
                        });

                        window.on_mouse_event(
                            move |event: &MouseUpEvent, _, window, cx| match event.button {
                                MouseButton::Left => {
                                    let _ = entity.update(cx, |this, cx| {
                                        let Some(width) = this.finish_sidebar_resize() else {
                                            return;
                                        };

                                        crate::settings::set_sidebar_width(width, cx);
                                        cx.stop_propagation();
                                        cx.notify();
                                    });
                                }
                                MouseButton::Right if hitbox.is_hovered(window) => {
                                    let _ = entity.update(cx, |this, cx| {
                                        this.close_context_menu();
                                        let width = this.reset_sidebar_width();
                                        crate::settings::set_sidebar_width(width, cx);
                                        cx.stop_propagation();
                                        cx.notify();
                                    });
                                }
                                _ => {}
                            },
                        );
                    },
                )
                .size_full(),
            )
            .into_any_element()
    }

    fn render_sidebar_group_header(
        &self,
        kind: SidebarGroupKind,
        label: &'static str,
        icon: AnyElement,
        expanded: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let header_id = sidebar_group_header_id(kind);
        let is_current = self.active_sidebar_group() == Some(kind);
        let chevron = if expanded {
            SIDEBAR_GROUP_CHEVRON_DOWN
        } else {
            SIDEBAR_GROUP_CHEVRON_RIGHT
        };

        div()
            .id(header_id)
            .debug_selector(move || header_id.to_owned())
            .flex()
            .flex_row()
            .items_center()
            .h(px(SIDEBAR_ROW_HEIGHT))
            .flex_shrink_0()
            .mx(px(8.0))
            .px(px(4.0))
            .rounded(px(4.0))
            .cursor_default()
            .bg(rgb(if is_current {
                SIDEBAR_ROW_CURRENT_BG
            } else {
                SIDEBAR_ROW_BG
            }))
            .when(!is_current, |this| {
                this.hover(|style| style.bg(rgb(SIDEBAR_ROW_HOVER_BG)))
            })
            .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                this.close_context_menu();
                if event.modifiers().control {
                    cx.emit(ExplorerViewEvent::OpenSidebarGroupInNewTab(kind));
                } else {
                    this.navigate_to_sidebar_group(kind, cx);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                    cx.emit(ExplorerViewEvent::OpenSidebarGroupInNewTab(kind));
                    cx.stop_propagation();
                }),
            )
            .on_mouse_up(
                MouseButton::Right,
                cx.listener(move |this, _: &MouseUpEvent, _, cx| {
                    this.toggle_sidebar_group_expanded(kind, cx);
                    cx.stop_propagation();
                }),
            )
            .child(
                div()
                    .id("chevron")
                    .debug_selector(move || format!("{header_id}-chevron"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .w(px(12.0))
                    .font(nav_icon_font())
                    .text_size(px(7.0))
                    .text_color(rgb(0x606060))
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.toggle_sidebar_group_expanded(kind, cx);
                        cx.stop_propagation();
                    }))
                    .child(chevron),
            )
            .child(div().ml(px(4.0)).child(icon))
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.0))
                    .ml(px(SIDEBAR_ICON_TEXT_GAP))
                    .relative()
                    .top(px(SIDEBAR_GROUP_LABEL_Y_OFFSET))
                    .truncate()
                    .text_size(px(SIDEBAR_TEXT_SIZE))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(rgb(0x707070))
                    .child(label),
            )
            .into_any_element()
    }

    fn toggle_sidebar_group_expanded(&mut self, kind: SidebarGroupKind, cx: &mut Context<Self>) {
        let expanded = !sidebar_group_is_expanded(&self.sidebar_settings, kind);
        if crate::settings::set_sidebar_group_expanded(kind, expanded, cx) {
            set_local_sidebar_group_expanded(
                &mut self.sidebar_settings.expanded_groups,
                kind,
                expanded,
            );
        }
        cx.notify();
    }

    fn render_sidebar_insertion_zone(
        &self,
        insertion_index: usize,
        id: usize,
        height: f32,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .id(("explorer-sidebar-insertion", id))
            .h(px(height))
            .mx(px(8.0))
            .flex_shrink_0()
            .can_drop(move |dragged_value, _, cx| {
                let Some(path) = sidebar_pin_candidate(dragged_value) else {
                    return false;
                };
                cx.try_global::<SettingsState>()
                    .is_some_and(|state| crate::settings::is_new_sidebar_pin(&path, &state.value))
            })
            .drag_over::<DraggedEntries>(|style, _, _, _| style.bg(rgb(0x0078d7)))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(0x0078d7)))
            .on_drop(cx.listener(move |this, dragged: &DraggedEntries, _, cx| {
                this.clear_drop_indicator();
                if let Some(path) = sidebar_pin_candidate(dragged) {
                    this.pin_dropped_sidebar_folder(path, insertion_index, cx);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_drop(cx.listener(move |this, paths: &ExternalPaths, _, cx| {
                this.clear_drop_indicator();
                if let Some(path) = sidebar_pin_candidate(paths) {
                    this.pin_dropped_sidebar_folder(path, insertion_index, cx);
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .into_any_element()
    }

    fn pin_dropped_sidebar_folder(
        &mut self,
        path: PathBuf,
        insertion_index: usize,
        cx: &mut Context<Self>,
    ) {
        cx.spawn(async move |this, cx| {
            let path = cx
                .background_executor()
                .spawn(async move { path.is_dir().then_some(path) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if let Some(path) = path {
                    crate::settings::pin_validated_sidebar_path(path, insertion_index, cx);
                } else {
                    view.set_error_notice("Only available folders can be pinned.");
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn render_sidebar_branch(
        &self,
        id: usize,
        (key, item): (SidebarTreeKey, &SidebarItem),
        depth: usize,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let visibility = self.entry_visibility();
        let can_expand = sidebar_item_can_expand(item);
        let chevron = can_expand
            .then(|| self.sidebar_tree.chevron(&key, visibility))
            .flatten()
            .map(|expanded| (key.clone(), expanded));
        let max_indent = (self.sidebar_width - 66.0).max(SIDEBAR_GROUP_CHILD_INDENT);
        let content_indent =
            (SIDEBAR_GROUP_CHILD_INDENT + depth as f32 * SIDEBAR_FOLDER_INDENT).min(max_indent);
        rows.push(self.render_sidebar_item(
            id,
            item.clone(),
            key.group(),
            SidebarItemPresentation::Row {
                content_indent,
                nested: depth > 0,
                chevron,
            },
            cx,
        ));
        if can_expand {
            for child in self.sidebar_tree.children(&key, visibility) {
                self.render_sidebar_branch(
                    child.row_id,
                    (key.child(&child.item.path), &child.item),
                    depth + 1,
                    rows,
                    cx,
                );
            }
        }
    }

    fn render_sidebar_item(
        &self,
        id: usize,
        item: SidebarItem,
        group: SidebarGroupKind,
        presentation: SidebarItemPresentation,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_current =
            sidebar_item_is_current(&item.path, &self.path, self.is_sidebar_group_view());
        let label = item.label.clone();
        let path = item.path.clone();
        let icon_item = item.clone();
        let configured_index = item.configured_index;
        let nested = matches!(
            &presentation,
            SidebarItemPresentation::Row { nested: true, .. }
        );
        let drag_identity = (!nested).then(|| {
            configured_index
                .map(SidebarDragIdentity::Pinned)
                .unwrap_or_else(|| SidebarDragIdentity::Ordered {
                    group,
                    item: sidebar_order_item(&item),
                })
        });
        let is_dragging = drag_identity.as_ref().is_some_and(|identity| {
            sidebar_item_is_dragging(identity, self.dragging_sidebar_item.as_ref())
        });
        let accepts_directory_drop = !super::media::is_media(&path)
            && !super::trash::is_root(&path)
            && matches!(
                item.kind,
                SidebarItemKind::Directory(_)
                    | SidebarItemKind::CustomDirectory
                    | SidebarItemKind::Drive
                    | SidebarItemKind::DriveWindows
                    | SidebarItemKind::DriveNetwork(NetworkDriveState::Connected)
                    | SidebarItemKind::Remote(NetworkDriveState::Connected)
                    | SidebarItemKind::GoogleDrive
                    | SidebarItemKind::OneDrive
                    | SidebarItemKind::DriveWsl
            );
        let is_bin = matches!(item.kind, SidebarItemKind::Directory(DirectoryKind::Bin));
        let destination = DropDestination::Directory {
            item_path: path.clone(),
            target_path: path.clone(),
        };
        let entity = cx.entity();

        let click_path = path.clone();
        let middle_click_path = path.clone();
        let context_menu_target = if nested {
            (path.clone(), None, None, None, false)
        } else {
            sidebar_context_menu_target(&item)
        };
        let context_menu_active = sidebar_context_menu_is_active(self.context_menu.as_ref(), id);
        let debug_id = match &presentation {
            SidebarItemPresentation::Row { .. } => format!("explorer-sidebar-row-{id}"),
            SidebarItemPresentation::UtilityIcon => "explorer-sidebar-bin".to_owned(),
        };
        let row = div()
            .id(("explorer-sidebar-row", id))
            .debug_selector(move || debug_id.clone())
            .flex()
            .flex_row()
            .items_center()
            .h(px(SIDEBAR_ROW_HEIGHT))
            .flex_shrink_0()
            .rounded(px(4.0))
            .cursor_default()
            .when(is_dragging, |this| this.opacity(0.4))
            .bg(rgb(sidebar_row_background_color(
                is_current,
                context_menu_active,
            )))
            .when(!is_current && !context_menu_active, |this| {
                this.hover(|style| style.bg(rgb(SIDEBAR_ROW_HOVER_BG)))
            })
            .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.close_context_menu();
                if event.modifiers().control {
                    cx.emit(ExplorerViewEvent::OpenDirectoryInNewTab(click_path.clone()));
                } else {
                    #[cfg(target_os = "windows")]
                    {
                        #[cfg(not(test))]
                        let parent = crate::explorer::windows_shell::parent_hwnd(window);
                        #[cfg(test)]
                        let parent = {
                            let _ = window;
                            None
                        };
                        this.navigate_to_sidebar_path_with_watcher_and_parent(
                            click_path.clone(),
                            parent,
                            cx,
                        );
                    }
                    #[cfg(not(target_os = "windows"))]
                    {
                        let _ = window;
                        this.navigate_to_sidebar_path_with_watcher(click_path.clone(), cx);
                    }
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_down(
                MouseButton::Middle,
                cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                    cx.emit(ExplorerViewEvent::OpenDirectoryInNewTab(
                        middle_click_path.clone(),
                    ));
                    cx.stop_propagation();
                    cx.notify();
                }),
            );
        let mut row = match presentation {
            SidebarItemPresentation::Row {
                content_indent,
                chevron,
                ..
            } => row
                .mx(px(8.0))
                .px(px(SIDEBAR_HORIZONTAL_PADDING))
                .child(
                    div()
                        .w(px(content_indent
                            - SIDEBAR_FOLDER_CHEVRON_WIDTH
                            - SIDEBAR_FOLDER_CHEVRON_GAP))
                        .flex_shrink_0(),
                )
                .child(
                    div()
                        .id("chevron")
                        .w(px(SIDEBAR_FOLDER_CHEVRON_WIDTH))
                        .mr(px(SIDEBAR_FOLDER_CHEVRON_GAP))
                        .h_full()
                        .flex_shrink_0()
                        .when_some(chevron, |this, (key, expanded)| {
                            this.debug_selector(move || {
                                format!("explorer-sidebar-row-{id}-chevron")
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .font(nav_icon_font())
                            .text_size(px(7.0))
                            .text_color(rgb(0x606060))
                            .on_click(cx.listener(move |view, _: &ClickEvent, _, cx| {
                                view.toggle_sidebar_folder(key.clone(), cx);
                                cx.stop_propagation();
                            }))
                            .child(if expanded {
                                SIDEBAR_GROUP_CHEVRON_DOWN
                            } else {
                                SIDEBAR_GROUP_CHEVRON_RIGHT
                            })
                        }),
                )
                .child(sidebar_item_icon(&icon_item))
                .child(
                    div()
                        .debug_selector(move || format!("explorer-sidebar-row-{id}-label"))
                        .flex_1()
                        .min_w(px(0.0))
                        .ml(px(SIDEBAR_ICON_TEXT_GAP))
                        .truncate()
                        .text_size(px(SIDEBAR_TEXT_SIZE))
                        .text_color(rgb(0x1f1f1f))
                        .child(SharedString::from(label)),
                ),
            SidebarItemPresentation::UtilityIcon => row
                .w(px(SIDEBAR_ROW_HEIGHT))
                .flex_shrink_0()
                .justify_center()
                .tooltip(explorer_tooltip(label))
                .child(sidebar_group_item_icon_sized(&icon_item, 16.0)),
        };

        let (context_path, context_configured_index, hide_item, open_icon_kind, can_eject) =
            context_menu_target;
        row = row.on_mouse_up(
            MouseButton::Right,
            cx.listener(move |this, event: &MouseUpEvent, window, cx| {
                open_sidebar_context_menu_from_event(
                    this,
                    event,
                    context_path.clone(),
                    id,
                    context_configured_index,
                    hide_item.clone(),
                    open_icon_kind,
                    can_eject,
                    window,
                    cx,
                );
            }),
        );

        if let Some(drag_identity) = drag_identity {
            let drag_label = SharedString::from(item.label.clone());
            let drag_path = item.path.clone();
            let drag_kind = item.kind;
            let target_drag_identity = drag_identity.clone();
            row = row
                .on_mouse_up(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        if this.dragging_sidebar_item.take().is_some() {
                            cx.notify();
                        }
                    }),
                )
                .on_mouse_up_out(
                    MouseButton::Left,
                    cx.listener(|this, _: &MouseUpEvent, _, cx| {
                        if this.dragging_sidebar_item.take().is_some() {
                            cx.notify();
                        }
                    }),
                )
                .on_drag(
                    SidebarItemDrag {
                        identity: drag_identity,
                        label: drag_label,
                        path: drag_path,
                        kind: drag_kind,
                    },
                    {
                        let entity = entity.clone();
                        move |drag, _, _, cx| {
                            let width = entity.update(cx, |this, cx| {
                                this.dragging_sidebar_item = Some(drag.identity.clone());
                                cx.notify();
                                this.sidebar_width
                            });
                            let font = entity.read(cx).font.clone();
                            cx.new(move |_| SidebarItemDragPreview {
                                label: drag.label.clone(),
                                path: drag.path.clone(),
                                kind: drag.kind,
                                width,
                                font,
                            })
                        }
                    },
                )
                .on_drag_move::<SidebarItemDrag>({
                    let entity = entity.clone();
                    move |event: &DragMoveEvent<SidebarItemDrag>, _, cx| {
                        if !event.bounds.contains(&event.event.position) {
                            return;
                        }
                        let top = f32::from(event.bounds.origin.y);
                        let height = f32::from(event.bounds.size.height);
                        let cursor_y = f32::from(event.event.position.y);
                        let before = cursor_y < top + (height / 2.0);
                        let fallback_source = event.drag(cx).identity.clone();

                        let _ = entity.update(cx, |this, cx| {
                            let source = this
                                .dragging_sidebar_item
                                .clone()
                                .unwrap_or(fallback_source);
                            match (&source, &target_drag_identity) {
                                (
                                    SidebarDragIdentity::Pinned(source_index),
                                    SidebarDragIdentity::Pinned(target_index),
                                ) => {
                                    if let Some(new_index) = crate::settings::reorder_sidebar_item(
                                        *source_index,
                                        *target_index,
                                        before,
                                        cx,
                                    ) {
                                        this.dragging_sidebar_item =
                                            Some(SidebarDragIdentity::Pinned(new_index));
                                        cx.notify();
                                    }
                                }
                                (
                                    SidebarDragIdentity::Ordered {
                                        group: source_group,
                                        item: source_item,
                                    },
                                    SidebarDragIdentity::Ordered {
                                        group: target_group,
                                        item: target_item,
                                    },
                                ) if source_group == target_group => {
                                    let visible_items =
                                        crate::explorer::sidebar_group_view::sidebar_group_items(
                                            *source_group,
                                            &this.sidebar_sections,
                                        )
                                        .iter()
                                        .map(sidebar_order_item)
                                        .collect::<Vec<_>>();
                                    if crate::settings::reorder_sidebar_group_item(
                                        *source_group,
                                        source_item,
                                        target_item,
                                        before,
                                        &visible_items,
                                        cx,
                                    ) {
                                        cx.notify();
                                    }
                                }
                                _ => {}
                            }
                        });
                    }
                });
        }

        if accepts_directory_drop {
            row = row
                .can_drop({
                    let destination = destination.clone();
                    let entity = entity.clone();
                    move |dragged_value, window, cx| {
                        entity.update(cx, |this, _| {
                            this.can_drop_value_nonblocking(
                                dragged_value,
                                &destination,
                                window.modifiers(),
                            )
                        })
                    }
                })
                .drag_over::<DraggedEntries>(|style, _, _, _| {
                    style.bg(rgb(0xe5f3ff)).border_color(rgb(0x0078d7))
                })
                .drag_over::<ExternalPaths>(|style, _, _, _| {
                    style.bg(rgb(0xe5f3ff)).border_color(rgb(0x0078d7))
                })
                .on_drag_move::<DraggedEntries>({
                    let destination = destination.clone();
                    let entity = entity.clone();
                    move |event: &DragMoveEvent<DraggedEntries>, window, cx| {
                        update_drag_cursor_if_hovered(&entity, event, &destination, window, cx);
                    }
                })
                .on_drag_move::<ExternalPaths>({
                    let destination = destination.clone();
                    let entity = entity.clone();
                    move |event: &DragMoveEvent<ExternalPaths>, window, cx| {
                        update_drag_cursor_if_hovered(&entity, event, &destination, window, cx);
                    }
                })
                .on_drop(cx.listener({
                    let destination = destination.clone();
                    move |this, dragged: &DraggedEntries, window, cx| {
                        this.clear_drop_indicator();
                        this.drop_internal_entries_and_open_dialog(
                            dragged,
                            destination.clone(),
                            window.modifiers(),
                            cx,
                        );
                        cx.stop_propagation();
                        cx.notify();
                    }
                }))
                .on_drop(cx.listener({
                    let destination = destination.clone();
                    move |this, paths: &ExternalPaths, window, cx| {
                        this.clear_drop_indicator();
                        this.drop_external_payload_and_open_dialog(
                            paths,
                            destination.clone(),
                            window.modifiers(),
                            window,
                            cx,
                        );
                        cx.stop_propagation();
                        cx.notify();
                    }
                }));
        }

        if is_bin {
            row = row
                .can_drop({
                    let entity = entity.clone();
                    move |dragged_value, _, cx| {
                        entity.update(cx, |this, _| this.can_trash_drop_value(dragged_value))
                    }
                })
                .drag_over::<DraggedEntries>(|style, _, _, _| {
                    style.bg(rgb(0xe5f3ff)).border_color(rgb(0x0078d7))
                })
                .drag_over::<ExternalPaths>(|style, _, _, _| {
                    style.bg(rgb(0xe5f3ff)).border_color(rgb(0x0078d7))
                })
                .on_drop(cx.listener(|this, dragged: &DraggedEntries, _, cx| {
                    this.clear_drop_indicator();
                    this.request_trash_paths_with_confirmation(dragged.paths.clone(), cx);
                    cx.stop_propagation();
                    cx.notify();
                }))
                .on_drop(cx.listener(|this, paths: &ExternalPaths, _, cx| {
                    this.clear_drop_indicator();
                    this.request_trash_paths_with_confirmation(paths.paths().to_vec(), cx);
                    cx.stop_propagation();
                    cx.notify();
                }));
        }

        row.into_any_element()
    }

    fn render_row(&mut self, ix: usize, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let entry = self.entries[ix].clone();
        let git_marker = self
            .git_entry_status
            .as_ref()
            .and_then(|status| status.markers.get(&entry.path).copied());
        let app_icon = self.native_icon_for_entry(&entry, NativeIconSize::Details, cx);
        #[cfg(feature = "benchmarks")]
        if app_icon.is_some() {
            crate::performance::ui::rendered_native_icon(&entry.path);
        }
        let is_visually_selected = self.entry_is_visually_selected(ix);
        let is_visually_hovered = self.entry_is_visually_hovered(&entry);
        let context_menu_active = self.context_menu.is_some();
        let is_cut = self.entry_is_cut(&entry.path);
        let can_start_selected_drag = self.can_start_item_drag_for_index(ix);
        let can_start_individual_drag = self.can_start_individual_item_drag_for_index(ix);
        let destination = row_drop_destination_for_entry(&entry);
        let entity = cx.entity();

        let mut row = div()
            .id(("explorer-entry", ix))
            .debug_selector(move || format!("explorer-entry-{ix}"))
            .relative()
            .flex()
            .flex_row()
            .items_center()
            .h(px(self.entry_row_height()))
            .w_full()
            .min_w(px(self.minimum_file_columns_width()))
            .bg(rgb(file_entry_background_color(
                is_visually_selected,
                is_visually_hovered,
                context_menu_active,
                self.pane_active,
            )))
            .border_1()
            .border_color(rgb(0xffffff))
            // .border_color(rgb(0x949494))
            .cursor_default()
            .when(is_cut, |this| this.opacity(CUT_ITEM_OPACITY));
        row = add_entry_hover_preview(row, entry.clone(), cx);
        row = add_entry_primary_click(row, entry.clone(), EntryClickTarget::Row, cx);
        row = add_entry_context_menu(row, entry.clone(), EntryContextMenuTarget::WholeEntry, cx);
        row = add_entry_middle_click(row, entry.clone(), cx);
        row = add_drop_handlers(
            row,
            destination,
            entry.is_directory_like(),
            entity.clone(),
            cx,
        );

        let mut non_name_cells = self
            .file_columns
            .order
            .iter()
            .copied()
            .filter(|kind| !self.file_columns.hidden.contains(kind))
            .map(|kind| {
                let cell = file_column_cell(
                    cx,
                    kind,
                    &entry,
                    self.file_column_width(kind),
                    &self.date_format,
                    &self.font,
                    window,
                )
                .id((file_column_entry_drag_element_id(kind), ix))
                .debug_selector(move || {
                    format!("{}-{ix}", file_column_entry_drag_element_id(kind))
                });
                if can_start_selected_drag {
                    add_selected_entry_drag(cell, true, ix, entity.clone()).into_any_element()
                } else {
                    add_individual_entry_drag(cell, can_start_individual_drag, ix, entity.clone())
                        .into_any_element()
                }
            })
            .collect::<Vec<_>>();
        if self.is_trash_view() {
            let cell = text_cell(
                super::trash::cached(&entry.path)
                    .map(|e| e.original_location())
                    .unwrap_or_else(|| "Unknown".into()),
                250.0,
                false,
                &self.font,
                window,
            )
            .id(("trash-original-location", ix));
            non_name_cells.insert(
                0,
                if can_start_selected_drag {
                    add_selected_entry_drag(cell, true, ix, entity.clone()).into_any_element()
                } else {
                    add_individual_entry_drag(cell, can_start_individual_drag, ix, entity.clone())
                        .into_any_element()
                },
            );
        }
        let name_cell = if self.rename_is_active_for_path(&entry.path) {
            rename_name_cell(
                &entry,
                app_icon,
                self.active_rename_focus_handle(),
                self.name_column_width(window, cx),
                self.name_column_is_manual_width(),
                cx,
            )
            .into_any_element()
        } else {
            let recursive_results_active = self.recursive_search_results_active();
            let show_full_path = self.recursive_search_uses_detailed_rows();
            let name_widths = details_name_widths(
                &entry,
                self.show_file_name_extensions,
                show_full_path,
                self.name_column_width(window, cx),
                &self.font,
                window,
            );
            let name_is_manual_width = self.name_column_is_manual_width();
            let name_physical_text_width =
                details_name_physical_text_width(name_widths, name_is_manual_width);
            let name_visual = name_cell_visual(
                ix,
                &entry,
                app_icon,
                self.show_file_name_extensions,
                show_full_path,
                name_widths,
                name_physical_text_width,
                &self.font,
                window,
            );
            let name_hit_target = name_cell_hit_target(name_widths)
                .id(("explorer-entry-name-hit", ix))
                .when(self.selection.focused_index == Some(ix), |this| {
                    this.child(measure_preview_anchor(ix, cx.entity()))
                })
                .debug_selector(move || format!("explorer-entry-name-hit-{ix}"));
            let name_hit_target = name_hit_target.when_some(
                recursive_result_path_tooltip(&entry, recursive_results_active),
                |this, tooltip| this.tooltip(explorer_tooltip(tooltip)),
            );
            let name_hit_target =
                add_entry_mouse_down_selection(name_hit_target, entry.clone(), cx);
            let name_hit_target =
                add_entry_primary_click(name_hit_target, entry.clone(), EntryClickTarget::Name, cx);
            let name_hit_target = add_entry_middle_click(name_hit_target, entry.clone(), cx);
            let name_hit_target = add_entry_context_menu(
                name_hit_target,
                entry.clone(),
                EntryContextMenuTarget::WholeEntry,
                cx,
            );
            let name_hit_target = add_selected_entry_drag(
                name_hit_target,
                can_start_selected_drag,
                ix,
                entity.clone(),
            );
            let name_hit_target = add_individual_entry_drag(
                name_hit_target,
                can_start_individual_drag,
                ix,
                entity.clone(),
            );

            let name_cell =
                name_cell_container(self.name_column_width(window, cx), name_is_manual_width)
                    .id(("explorer-entry-name", ix))
                    .debug_selector(move || format!("explorer-entry-name-{ix}"));
            let name_cell = add_selected_entry_drag(name_cell, can_start_selected_drag, ix, entity);
            let name_cell = add_entry_context_menu(
                name_cell,
                entry.clone(),
                EntryContextMenuTarget::NameCell,
                cx,
            );
            let name_content = div()
                .relative()
                .h_full()
                .w(px(details_name_content_width(name_physical_text_width)))
                .flex_shrink_0()
                .child(name_visual)
                .child(name_hit_target);
            name_cell.child(name_content).into_any_element()
        };

        let mut row = row.child(name_cell);
        for cell in non_name_cells {
            row = row.child(cell);
        }
        if let Some(marker) = git_marker {
            row = row.child(git_entry_marker_strip(marker));
        }
        row.into_any_element()
    }

    fn render_large_icon_row(
        &mut self,
        row_ix: usize,
        layout: LargeIconLayout,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(row_layout) = layout.row_bounds(row_ix) else {
            return div().into_any_element();
        };
        #[cfg(test)]
        {
            self.large_icon_row_render_count += 1;
        }
        let start = row_ix * layout.columns;
        let end = (start + layout.columns).min(self.entries.len());
        self.prefetch_index(start, end, cx);
        let mut row = div()
            .flex()
            .flex_row()
            .items_start()
            .gap(px(layout.column_gap))
            .h(px(row_layout.height
                + if layout.row_for_index(self.entries.len().saturating_sub(1)) == row_ix {
                    self.large_icon_rename_tail
                } else {
                    0.0
                }))
            .w_full();

        for ix in start..end {
            let tile_height = layout
                .tile_height(ix)
                .unwrap_or_else(large_icon_max_tile_height);
            row = row.child(self.render_large_icon_tile(ix, tile_height, window, cx));
        }

        row.into_any_element()
    }

    fn render_large_icon_tile(
        &mut self,
        ix: usize,
        tile_height: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let entry = self.entries[ix].clone();
        let git_marker = self
            .git_entry_status
            .as_ref()
            .and_then(|status| status.markers.get(&entry.path).copied());
        let image_thumbnail = self.image_thumbnail_for_entry(&entry, cx);
        #[cfg(feature = "benchmarks")]
        if super::image_thumbnails::entry_may_have_hover_image_preview(&entry) {
            crate::performance::ui::rendered_image_tile(&entry.path, image_thumbnail.is_some());
        }
        let app_icon = if image_thumbnail.is_none() {
            self.native_icon_for_entry(&entry, NativeIconSize::LargeIcons, cx)
        } else {
            None
        };
        #[cfg(feature = "benchmarks")]
        if app_icon.is_some() {
            crate::performance::ui::rendered_native_icon(&entry.path);
        }
        let is_selected = self.entry_is_selected(ix);
        let is_hovered = self.entry_is_hovered(&entry);
        let context_menu_active = self.context_menu.is_some();
        let is_cut = self.entry_is_cut(&entry.path);
        let name_click_entry = entry.clone();
        let can_start_selected_drag = self.can_start_item_drag_for_index(ix);
        let can_start_individual_drag = self.can_start_individual_item_drag_for_index(ix);
        let destination = row_drop_destination_for_entry(&entry);
        let entity = cx.entity();

        let rename_is_active = self.rename_is_active_for_path(&entry.path);
        let name = if rename_is_active {
            div()
                .w(px(large_icon_filename_text_width()))
                .h(px((tile_height
                    - LARGE_ICON_SIZE
                    - LARGE_ICON_TEXT_TOP_GAP)
                    .max(0.0)))
                .into_any_element()
        } else {
            large_icon_filename(
                ix,
                &entry,
                self.show_file_name_extensions,
                &self.font,
                name_click_entry,
                window,
                cx,
            )
        };
        let path_tooltip = recursive_result_path_tooltip(
            &entry,
            self.recursive_search_results_active() && !rename_is_active,
        );

        let mut tile = div()
            .id(("explorer-large-icon-entry", ix))
            .when(self.selection.focused_index == Some(ix), |this| {
                this.child(measure_preview_anchor(ix, cx.entity()))
            })
            .debug_selector(move || format!("explorer-large-icon-entry-{ix}"))
            .relative()
            .flex()
            .flex_col()
            .items_center()
            .w(px(LARGE_ICON_TILE_WIDTH))
            .h(px(tile_height))
            .max_h(px(large_icon_max_tile_height()))
            .flex_shrink_0()
            .border_1()
            .border_color(rgb(file_entry_tile_border_color(
                is_selected,
                self.pane_active,
            )))
            .bg(rgb(file_entry_background_color(
                is_selected,
                is_hovered,
                context_menu_active,
                self.pane_active,
            )))
            .cursor_default()
            .when(is_cut, |this| this.opacity(CUT_ITEM_OPACITY));
        tile = add_entry_hover_preview(tile, entry.clone(), cx);
        tile = add_entry_primary_click(tile, entry.clone(), EntryClickTarget::Row, cx);
        tile = add_entry_context_menu(tile, entry.clone(), EntryContextMenuTarget::WholeEntry, cx);
        tile = add_entry_middle_click(tile, entry.clone(), cx);
        tile = add_drop_handlers(
            tile,
            destination,
            entry.is_directory_like(),
            entity.clone(),
            cx,
        );
        tile = if can_start_selected_drag {
            add_selected_entry_drag(tile, true, ix, entity.clone())
        } else {
            add_individual_entry_drag(tile, can_start_individual_drag, ix, entity.clone())
        };

        let mut tile = tile.child(
            div()
                .id(("explorer-large-icon-tooltip-target", ix))
                .debug_selector(move || format!("explorer-large-icon-tooltip-target-{ix}"))
                .flex()
                .flex_col()
                .items_center()
                .when_some(path_tooltip, |this, tooltip| {
                    this.tooltip(explorer_tooltip(tooltip))
                })
                .child(large_entry_icon(&entry, image_thumbnail, app_icon))
                .child(div().mt(px(LARGE_ICON_TEXT_TOP_GAP)).child(name)),
        );
        if let Some(marker) = git_marker {
            tile = tile.child(git_entry_marker_strip(marker));
        }
        tile.into_any_element()
    }

    fn render_large_icons(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        #[cfg(test)]
        {
            self.large_icon_row_render_count = 0;
        }
        let viewport_width =
            (self.list_viewport_width(window, cx) - SCROLLBAR_GUTTER_WIDTH).max(0.0);
        let shift = self.index_grid_shift();
        let layout_key = LargeIconLayoutCacheKey::new(
            self.visible_entries_revision,
            self.entries.len(),
            viewport_width,
            self.show_file_name_extensions,
            &self.font,
        );
        let viewport_height = f32::from(self.large_icon_list_state.viewport_bounds().size.height);
        let mut scroll_top = self.large_icon_layout.as_ref().map_or(0.0, |layout| {
            layout.scroll_top(self.large_icon_list_state.logical_scroll_top())
        });

        if self.large_icon_layout_key.as_ref() != Some(&layout_key)
            || self.large_icon_layout.is_none()
        {
            let layout = if let Some(previous) = self.large_icon_layout.as_ref().filter(|_| {
                self.large_icon_layout_key
                    .as_ref()
                    .is_some_and(|key| key.same_filename_metrics(&layout_key))
            }) {
                previous.with_viewport_width(viewport_width)
            } else {
                let heights = self.large_icon_filename_cache.tile_heights(
                    &self.entries,
                    self.show_file_name_extensions,
                    &self.font,
                    window.text_system(),
                );
                LargeIconLayout::from_measured_heights(heights, viewport_width)
            };
            if shift != 0
                && let Some(previous) = &self.large_icon_layout
            {
                let old_index =
                    self.large_icon_list_state.logical_scroll_top().item_ix * previous.columns;
                let new_index = old_index.saturating_add_signed(shift);
                if let (Some((_, old_y, _, _)), Some((_, new_y, _, _))) = (
                    previous.index_bounds(old_index),
                    layout.index_bounds(new_index),
                ) {
                    scroll_top += new_y - old_y;
                }
            }
            self.large_icon_list_state
                .reset_with_sizes(layout.row_sizes(viewport_width));
            self.large_icon_rename_tail = 0.0;
            scroll_top =
                scroll_top.clamp(0.0, (layout.content_height() - viewport_height).max(0.0));
            self.large_icon_list_state
                .scroll_to(layout.scroll_offset(scroll_top));
            self.large_icon_layout = Some(layout);
            self.large_icon_layout_key = Some(layout_key);
        }
        let layout = self
            .large_icon_layout
            .clone()
            .expect("large icon layout is initialized before rendering");

        if viewport_height > 0.0
            && let Some(path) = self.pending_delete_reveal.borrow_mut().take()
            && let Some(ix) = self.entry_index_by_path(&path)
            && self.selection.focused_index == Some(ix)
        {
            let scroll_top = layout
                .scroll_top_revealing_index(scroll_top, viewport_height, ix)
                .clamp(0.0, (layout.content_height() - viewport_height).max(0.0));
            self.large_icon_list_state
                .scroll_to(layout.scroll_offset(scroll_top));
        }

        let rename_overlay = self.active_rename.as_ref().and_then(|rename| {
            let ix = self.entry_index_by_path(&rename.original_path)?;
            let rows = large_icon_filename_rows(&rename.content, &self.font, window.text_system());
            Some((ix, rows))
        });
        let extra = rename_overlay.as_ref().map_or(0.0, |(ix, rows)| {
            let (_, top, _, _) = layout.index_bounds(*ix).expect("rename tile");
            (top + 1.0
                + LARGE_ICON_SIZE
                + LARGE_ICON_TEXT_TOP_GAP
                + rows.len() as f32 * LARGE_ICON_TEXT_LINE_HEIGHT
                + 2.0
                - layout.content_height())
            .max(0.0)
        });
        if extra != self.large_icon_rename_tail {
            self.large_icon_rename_tail = extra;
            self.large_icon_list_state
                .reset_with_sizes(layout.row_sizes_with_tail(viewport_width, extra));
            scroll_top = scroll_top.clamp(
                0.0,
                (layout.content_height() + extra - viewport_height).max(0.0),
            );
            self.large_icon_list_state
                .scroll_to(layout.scroll_offset_with_tail(scroll_top));
        }
        if let Some((ix, rows)) = &rename_overlay {
            let rename = self.active_rename.as_mut().expect("rename overlay");
            let cursor = rename.cursor_offset();
            let (_, top, _, _) = layout.index_bounds(*ix).expect("rename tile");
            let editor_top = top + 1.0 + LARGE_ICON_SIZE + LARGE_ICON_TEXT_TOP_GAP - 2.0;
            let row = rename.wrapped_cursor_row(rows);
            if viewport_height > 0.0
                && rename.last_wrapped_reveal.as_ref().is_none_or(
                    |(content, offset, old_row, old_top, old_height)| {
                        content != &rename.content
                            || *offset != cursor
                            || *old_row != row
                            || *old_top != editor_top
                            || *old_height != viewport_height
                    },
                )
            {
                let editor_height = rows.len() as f32 * LARGE_ICON_TEXT_LINE_HEIGHT + 4.0;
                let (reveal_top, reveal_bottom) = if editor_height <= viewport_height {
                    (editor_top, editor_top + editor_height)
                } else {
                    let caret_top = editor_top + 2.0 + row as f32 * LARGE_ICON_TEXT_LINE_HEIGHT;
                    (caret_top, caret_top + LARGE_ICON_TEXT_LINE_HEIGHT)
                };
                if reveal_top < scroll_top {
                    scroll_top = reveal_top;
                } else if reveal_bottom > scroll_top + viewport_height {
                    scroll_top = reveal_bottom - viewport_height;
                }
                scroll_top = scroll_top.clamp(
                    0.0,
                    (layout.content_height() + extra - viewport_height).max(0.0),
                );
                self.large_icon_list_state
                    .scroll_to(layout.scroll_offset_with_tail(scroll_top));
                rename.last_wrapped_reveal = Some((
                    rename.content.clone(),
                    cursor,
                    row,
                    editor_top,
                    viewport_height,
                ));
            }
        }
        let overlay = rename_overlay.map(|(ix, rows)| {
            large_icon_rename_overlay(
                large_icon_rename_input(
                    self.active_rename_focus_handle(),
                    &self.font,
                    rows.len(),
                    cx,
                ),
                layout.clone(),
                ix,
                self.large_icon_list_state.clone(),
            )
        });
        div().flex().flex_col().size_full().overflow_hidden().child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .overflow_hidden()
                .child(
                    add_current_folder_drop_handlers(
                        div()
                            .id("explorer-list-background")
                            .relative()
                            .flex_1()
                            .h_full()
                            .overflow_hidden(),
                        CurrentFolderClickTarget::Background,
                        cx,
                    )
                    .child(self.render_mouse_selection_hit_layer(cx))
                    .child(
                        list(
                            self.large_icon_list_state.clone(),
                            cx.processor(move |this, row_ix: usize, window, cx| {
                                this.render_large_icon_row(row_ix, layout.clone(), window, cx)
                            }),
                        )
                        .size_full(),
                    )
                    .child(self.render_mouse_selection_box())
                    .when_some(overlay, |pane, overlay| pane.child(overlay)),
                )
                .child(self.render_scrollbar(cx)),
        )
    }

    fn render_sidebar_group_view(&mut self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(group) = self.sidebar_group_view.as_ref() else {
            return div().into_any_element();
        };
        let kind = group.kind;
        let items = self
            .entries
            .iter()
            .filter_map(|entry| {
                group.item_for_path(&entry.path).cloned().map(|item| {
                    let capacity = group.capacities.get(&entry.path).copied();
                    (entry.clone(), item, capacity)
                })
            })
            .collect::<Vec<_>>();

        let tile_width = if kind == SidebarGroupKind::Pinned {
            LARGE_ICON_TILE_WIDTH
        } else {
            SIDEBAR_GROUP_DRIVE_TILE_WIDTH
        };
        let viewport_width = (self.list_viewport_width(window, cx)
            - SIDEBAR_GROUP_VIEW_PADDING * 2.0)
            .max(tile_width);
        let columns = ((viewport_width + SIDEBAR_GROUP_VIEW_GAP)
            / (tile_width + SIDEBAR_GROUP_VIEW_GAP))
            .floor()
            .max(1.0) as usize;
        self.large_icon_layout = Some(LargeIconLayout::from_tile_heights(
            columns,
            SIDEBAR_GROUP_VIEW_GAP,
            vec![
                if kind == SidebarGroupKind::Pinned {
                    LARGE_ICON_TILE_HEIGHT
                } else {
                    SIDEBAR_GROUP_DRIVE_TILE_HEIGHT
                };
                items.len()
            ],
        ));

        if items.is_empty() {
            let message = if self.search_is_active() {
                SEARCH_NO_MATCHES_MESSAGE
            } else {
                "This group is empty."
            };
            return div()
                .size_full()
                .child(self.render_empty_folder(message, cx))
                .into_any_element();
        }

        let children = items
            .into_iter()
            .enumerate()
            .map(|(ix, (entry, item, capacity))| {
                if kind == SidebarGroupKind::Pinned {
                    self.render_sidebar_group_large_icon(ix, entry, item, cx)
                } else {
                    self.render_sidebar_group_drive_tile(ix, entry, item, capacity, cx)
                }
            })
            .collect::<Vec<_>>();

        div()
            .id("explorer-sidebar-group-view")
            .debug_selector(|| "explorer-sidebar-group-view".to_owned())
            .size_full()
            .overflow_y_scroll()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.close_context_menu();
                this.clear_selection();
                cx.notify();
            }))
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_wrap()
                    .items_start()
                    .content_start()
                    .gap(px(SIDEBAR_GROUP_VIEW_GAP))
                    .p(px(SIDEBAR_GROUP_VIEW_PADDING))
                    .children(children),
            )
            .into_any_element()
    }

    fn render_sidebar_group_large_icon(
        &mut self,
        ix: usize,
        entry: FileEntry,
        item: SidebarItem,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.entry_is_selected(ix);
        let icon = match item.kind {
            SidebarItemKind::Directory(kind) => large_home_folder_icon(kind),
            _ => None,
        }
        .unwrap_or_else(|| sidebar_group_item_icon_sized(&item, LARGE_ICON_SIZE));
        let mut tile = div()
            .id(("explorer-sidebar-group-entry", ix))
            .debug_selector(move || format!("explorer-sidebar-group-entry-{ix}"))
            .flex()
            .flex_col()
            .items_center()
            .justify_start()
            .w(px(LARGE_ICON_TILE_WIDTH))
            .h(px(LARGE_ICON_TILE_HEIGHT))
            .pt(px(4.0))
            .border_1()
            .border_color(rgb(file_entry_tile_border_color(
                selected,
                self.pane_active,
            )))
            .bg(rgb(file_entry_background_color(
                selected,
                false,
                false,
                self.pane_active,
            )))
            .when(!selected, |this| {
                this.hover(|style| style.bg(rgb(FILE_ENTRY_HOVER_BG)))
            })
            .cursor_default()
            .child(icon)
            .child(
                div()
                    .mt(px(LARGE_ICON_TEXT_TOP_GAP))
                    .w_full()
                    .px(px(4.0))
                    .overflow_hidden()
                    .text_center()
                    .text_size(px(LARGE_ICON_TEXT_SIZE))
                    .line_height(px(LARGE_ICON_TEXT_LINE_HEIGHT))
                    .child(SharedString::from(item.label)),
            );
        tile = add_entry_primary_click(tile, entry.clone(), EntryClickTarget::Row, cx);
        tile = add_entry_context_menu(tile, entry.clone(), EntryContextMenuTarget::WholeEntry, cx);
        tile = add_entry_middle_click(tile, entry, cx);
        tile.into_any_element()
    }

    fn render_sidebar_group_drive_tile(
        &mut self,
        ix: usize,
        entry: FileEntry,
        item: SidebarItem,
        capacity: Option<DriveCapacity>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.entry_is_selected(ix);
        let mut tile = div()
            .id(("explorer-sidebar-group-drive", ix))
            .debug_selector(move || format!("explorer-sidebar-group-drive-{ix}"))
            .flex()
            .flex_row()
            .items_center()
            .w(px(SIDEBAR_GROUP_DRIVE_TILE_WIDTH))
            .h(px(SIDEBAR_GROUP_DRIVE_TILE_HEIGHT))
            .px(px(8.0))
            .border_1()
            .border_color(rgb(file_entry_tile_border_color(
                selected,
                self.pane_active,
            )))
            .bg(rgb(file_entry_background_color(
                selected,
                false,
                false,
                self.pane_active,
            )))
            .when(!selected, |this| {
                this.hover(|style| style.bg(rgb(FILE_ENTRY_HOVER_BG)))
            })
            .cursor_default()
            .child(sidebar_group_item_icon_sized(
                &item,
                SIDEBAR_GROUP_DRIVE_ICON_SIZE,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .min_w(px(0.0))
                    .ml(px(SIDEBAR_GROUP_DRIVE_DETAILS_GAP))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(rgb(0x1f1f1f))
                            .child(SharedString::from(item.label)),
                    )
                    .when_some(capacity, |this, capacity| {
                        let used_width =
                            SIDEBAR_GROUP_CAPACITY_BAR_WIDTH * used_capacity_fraction(capacity);
                        this.child(
                            div()
                                .debug_selector(move || {
                                    format!("explorer-sidebar-group-capacity-{ix}")
                                })
                                .relative()
                                .w(px(SIDEBAR_GROUP_CAPACITY_BAR_WIDTH))
                                .h(px(SIDEBAR_GROUP_CAPACITY_BAR_HEIGHT))
                                .mt(px(6.0))
                                .bg(rgb(SIDEBAR_GROUP_CAPACITY_GREY))
                                .border_1()
                                .border_color(rgb(0xb8b8b8))
                                .child(
                                    div()
                                        .absolute()
                                        .left(px(0.0))
                                        .top(px(0.0))
                                        .bottom(px(0.0))
                                        .w(px(used_width))
                                        .bg(rgb(drive_capacity_fill_color(capacity))),
                                ),
                        )
                        .child(
                            div()
                                .mt(px(3.0))
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(rgb(0x595959))
                                .child(SharedString::from(drive_capacity_text(capacity))),
                        )
                    }),
            );
        tile = add_entry_primary_click(tile, entry.clone(), EntryClickTarget::Row, cx);
        tile = add_entry_context_menu(tile, entry.clone(), EntryContextMenuTarget::WholeEntry, cx);
        tile = add_entry_middle_click(tile, entry, cx);
        tile.into_any_element()
    }

    fn render_list(&mut self, cx: &mut Context<Self>) -> Div {
        let has_horizontal_scrollbar = self.horizontal_scrollbar_metrics().is_some();

        div()
            .flex()
            .flex_col()
            .size_full()
            .overflow_hidden()
            .child(
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .overflow_hidden()
                    .child(
                        add_current_folder_drop_handlers(
                            div()
                                .id("explorer-list-background")
                                .relative()
                                .flex_1()
                                .h_full()
                                .overflow_hidden(),
                            CurrentFolderClickTarget::Background,
                            cx,
                        )
                        .child(self.render_mouse_selection_hit_layer(cx))
                        .child(
                            uniform_list(
                                "explorer-entries",
                                self.entries.len(),
                                cx.processor(|this, range: Range<usize>, window, cx| {
                                    this.prefetch_index(range.start, range.end, cx);
                                    let mut rows = Vec::with_capacity(range.end - range.start);
                                    for ix in range {
                                        rows.push(this.render_row(ix, window, cx));
                                    }
                                    rows
                                }),
                            )
                            .with_horizontal_sizing_behavior(
                                ListHorizontalSizingBehavior::Unconstrained,
                            )
                            .size_full()
                            .track_scroll(self.scroll_handle.clone())
                            .on_scroll_wheel(cx.listener(
                                |_: &mut Self, _: &ScrollWheelEvent, _, cx| {
                                    cx.notify();
                                },
                            )),
                        )
                        .child(self.render_mouse_selection_box()),
                    )
                    .child(self.render_scrollbar(cx)),
            )
            .when(has_horizontal_scrollbar, |this| {
                this.child(
                    div()
                        .flex()
                        .flex_row()
                        .w_full()
                        .h(px(SCROLLBAR_GUTTER_WIDTH))
                        .child(self.render_horizontal_scrollbar(cx))
                        .child(scrollbar_corner()),
                )
            })
    }

    fn render_empty_folder(&self, message: &'static str, cx: &mut Context<Self>) -> AnyElement {
        self.render_empty_folder_with_detail(Some(message), None, cx)
    }

    fn render_empty_folder_with_detail(
        &self,
        message: Option<&'static str>,
        detail: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        add_current_folder_drop_handlers(
            div()
                .id("explorer-empty-folder-drop-target")
                .debug_selector(|| "explorer-empty-folder-drop-target".to_owned())
                .size_full(),
            CurrentFolderClickTarget::EmptyFolder,
            cx,
        )
        .child(render_empty_folder_message(message, detail))
        .into_any_element()
    }

    fn set_clipboard_status_hovered(&mut self, hovered: bool, cx: &mut Context<Self>) {
        if self.clipboard_status_hovered == hovered {
            return;
        }

        self.clipboard_status_hover_generation =
            self.clipboard_status_hover_generation.wrapping_add(1);
        let generation = self.clipboard_status_hover_generation;
        self.clipboard_status_hovered = hovered;
        self.clipboard_status_popup_visible = false;

        if hovered {
            cx.spawn(async move |this, cx| {
                cx.background_executor()
                    .timer(CLIPBOARD_STATUS_POPUP_SHOW_DELAY)
                    .await;
                let _ = this.update(cx, |this, cx| {
                    if this.clipboard_status_hovered
                        && this.clipboard_status_hover_generation == generation
                        && !this.is_sidebar_group_view()
                        && clipboard_summary(cx).is_some()
                    {
                        this.clipboard_status_popup_visible = true;
                        cx.notify();
                    }
                });
            })
            .detach();
        }

        cx.notify();
    }

    fn render_clipboard_status_popup_overlay(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.clipboard_status_hovered
            || !self.clipboard_status_popup_visible
            || self.is_sidebar_group_view()
        {
            return None;
        }

        let summary = clipboard_summary(cx).cloned()?;
        let destination_label = self.address_text_for_path(&self.path);
        let can_paste = crate::explorer::explorer_fs::ExplorerFs::new().can_mutate(&self.path);
        let preferred_width = clipboard_status_popup_preferred_width(
            &summary,
            &self.path,
            &destination_label,
            can_paste,
            &self.font,
            window,
        );
        let layout = clipboard_status_popup_layout(window.viewport_size(), preferred_width);

        Some(
            div()
                .absolute()
                .right(px(layout.right))
                .bottom(px(layout.bottom))
                .child(clipboard_status_popup(
                    summary,
                    &self.path,
                    destination_label,
                    can_paste,
                    layout.width,
                    layout.max_height,
                    &self.font,
                    window,
                ))
                .into_any_element(),
        )
    }

    fn render_index_status(&self, notice: IndexNotice, cx: &mut Context<Self>) -> Div {
        let open = self.search.index_menu_open;
        let trigger = div()
            .id("index-status")
            .debug_selector(|| "index-status".into())
            .flex()
            .items_center()
            .h(px(20.0))
            .px(px(4.0))
            .gap(px(6.0))
            .rounded(px(4.0))
            .cursor_default()
            .hover(|style| style.bg(rgb(NAV_BUTTON_HOVER_BG)))
            .when(open, |button| button.bg(rgb(NAV_BUTTON_HOVER_BG)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_context_menu();
                    this.open_utility_menu = None;
                    if this.commit_active_rename_before_interaction(window, cx) {
                        this.focus_explorer(window);
                        // Outside dismissal runs in capture, before this same press reaches the button.
                        this.search.index_menu_open = !open;
                    }
                    cx.notify();
                }),
            )
            .child("Indexed")
            .child(
                div()
                    .font(nav_icon_font())
                    .text_size(px(8.0))
                    .child(if open {
                        "\u{E70E}"
                    } else {
                        UTILITY_ICON_CHEVRON_DOWN
                    }),
            );

        let status = div().relative().flex().flex_shrink_0().child(trigger);
        if !open {
            return status;
        }
        let message = match notice {
            IndexNotice::Incomplete => "Results may be incomplete",
            IndexNotice::Exclusions => {
                "Indexing rules may exclude some files and folders from these results."
            }
        };
        let menu = utility_dropdown()
            .debug_selector(|| "index-status-menu".into())
            .w(px(250.0))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.search.index_menu_open = false;
                cx.notify();
            }))
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(14.0))
                    .py(px(6.0))
                    .text_size(px(13.0))
                    .line_height(px(18.0))
                    .text_color(rgb(STATUS_BAR_TEXT_COLOR))
                    .child(message),
            )
            .child(utility_menu_separator())
            .when(notice == IndexNotice::Incomplete, |menu| {
                menu.child(utility_menu_row(
                    "index-refresh",
                    Some(utility_menu_glyph_icon(NavIcon::Refresh.glyph()).into_any_element()),
                    "Refresh index",
                    cx.listener(|view, _: &ClickEvent, _, cx| {
                        view.search.index_menu_open = false;
                        super::search_index::refresh(cx, &view.path);
                        cx.stop_propagation();
                        cx.notify();
                    }),
                ))
            })
            .child(utility_menu_row(
                "search-live",
                Some(utility_menu_glyph_icon("\u{E721}").into_any_element()),
                "Search live",
                cx.listener(|view, _: &ClickEvent, _, cx| {
                    cx.stop_propagation();
                    view.search_live(cx);
                }),
            ));
        status.child(deferred(
            gpui::anchored()
                .anchor(gpui::Corner::BottomLeft)
                .offset(gpui::point(px(0.0), px(-6.0)))
                .snap_to_window_with_margin(px(4.0))
                .child(menu),
        ))
    }

    fn render_status_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut summary = folder_status_summary(&self.entries, &self.selection.selected_indices);
        let index = self.index_summary();
        if let Some(index) = &index
            && let Some(total) = index.total
        {
            summary.total_items = count_label(total, "item", "items");
            if index.loading {
                summary.total_items.push_str(" · Loading…");
            }
        }
        let codebase_summary = self
            .codebase_summary
            .as_ref()
            .filter(|summary| summary.total_code > 0 && !summary.languages.is_empty());
        let git_status = self.git_status.as_ref();
        let clipboard_summary = (!self.is_sidebar_group_view())
            .then(|| clipboard_summary(cx).cloned())
            .flatten();
        let has_clipboard = clipboard_summary.is_some();

        div()
            .id("explorer-status-bar")
            .debug_selector(|| "explorer-status-bar".to_owned())
            .flex()
            .flex_row()
            .items_center()
            .h(px(STATUS_BAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(rgb(0xffffff))
            .px(px(STATUS_BAR_HORIZONTAL_PADDING))
            .text_size(px(STATUS_BAR_TEXT_SIZE))
            .text_color(rgb(STATUS_BAR_TEXT_COLOR))
            .child(
                div()
                    .debug_selector(|| "status-item-count".to_owned())
                    .flex_shrink_0()
                    .child(SharedString::from(summary.total_items)),
            )
            .when_some(index.and_then(|index| index.notice), |bar, notice| {
                bar.child(status_bar_separator().mr(px(4.0)))
                    .child(self.render_index_status(notice, cx))
            })
            .when_some(summary.selection_info, |this, selection_info| {
                this.child(status_bar_separator()).child(
                    div()
                        .min_w(px(0.0))
                        .truncate()
                        .child(SharedString::from(selection_info)),
                )
            })
            .child(div().w(px(12.0)).flex_shrink_0())
            .child(render_repository_status(
                codebase_summary,
                git_status,
                has_clipboard,
            ))
            .when_some(clipboard_summary, |this, clipboard_summary| {
                this.child(render_clipboard_status(clipboard_summary, cx))
            })
            .into_any_element()
    }

    fn render_mouse_selection_box(&self) -> AnyElement {
        let Some(selection_box) = self.visible_mouse_selection_box() else {
            return div().into_any_element();
        };

        let bounds = selection_box_bounds(selection_box);
        div()
            .debug_selector(|| "mouse-selection-box".to_owned())
            .absolute()
            .left(bounds.origin.x)
            .top(bounds.origin.y)
            .w(bounds.size.width)
            .h(bounds.size.height)
            .bg(rgb(0x2B80D5))
            .opacity(0.5)
            .border_2()
            .border_color(rgb(0x0078d7))
            .into_any_element()
    }

    fn details_name_item_hit_right_at_pointer(
        &self,
        local_position: Point<Pixels>,
        viewport_size: gpui::Size<Pixels>,
        window: &Window,
    ) -> Option<f32> {
        if self.view_mode == FileViewMode::LargeIcons {
            return None;
        }

        let viewport_width = f32::from(viewport_size.width);
        let name_column_width =
            self.effective_name_column_width(viewport_width + SCROLLBAR_GUTTER_WIDTH);
        let content_x = f32::from(local_position.x) + self.visible_horizontal_scroll_offset();
        if content_x < NAME_CELL_LEFT_PADDING || content_x >= name_column_width {
            return None;
        }

        let ix = self.hovered_entry_index_for_list_position(local_position, viewport_size)?;
        if self.entry_is_selected(ix) {
            return None;
        }

        let entry = self.entries.get(ix)?;
        #[cfg(test)]
        self.details_name_hit_measurement_count
            .set(self.details_name_hit_measurement_count.get() + 1);
        let show_full_path = self.recursive_search_results_active();
        let widths = details_name_widths(
            entry,
            self.show_file_name_extensions,
            show_full_path,
            name_column_width,
            &self.font,
            window,
        );
        Some(details_name_item_hit_right(
            widths.hit_text_width,
            name_column_width,
        ))
    }

    fn entry_is_hovered(&self, entry: &FileEntry) -> bool {
        self.hovered_entry_path
            .as_deref()
            .is_some_and(|path| path == entry.path.as_path())
    }

    fn details_name_whitespace_press_is_visible(&self) -> bool {
        self.details_name_whitespace_press.is_some()
            && self
                .mouse_selection_drag
                .as_ref()
                .is_none_or(|drag| !drag.active)
    }

    fn entry_is_visually_selected(&self, ix: usize) -> bool {
        self.entry_is_selected(ix)
            || (self.details_name_whitespace_press_is_visible()
                && self
                    .details_name_whitespace_press
                    .as_ref()
                    .is_some_and(|press| press.selected_indices.contains(&ix)))
    }

    fn entry_is_visually_hovered(&self, entry: &FileEntry) -> bool {
        self.entry_is_hovered(entry)
            || (self.details_name_whitespace_press_is_visible()
                && self
                    .details_name_whitespace_press
                    .as_ref()
                    .is_some_and(|press| press.path == entry.path))
    }

    fn set_hovered_entry_path(&mut self, path: Option<PathBuf>) -> bool {
        if self.hovered_entry_path == path {
            return false;
        }

        self.hovered_entry_path = path;
        true
    }

    fn set_hovered_entry(&mut self, entry: &FileEntry) -> bool {
        self.set_hovered_entry_path(Some(entry.path.clone()))
    }

    fn clear_hovered_entry(&mut self) -> bool {
        self.set_hovered_entry_path(None)
    }

    fn update_hovered_entry_for_list_position(
        &mut self,
        local_position: Point<Pixels>,
        viewport_size: gpui::Size<Pixels>,
    ) -> bool {
        let hovered_path = self
            .hovered_entry_index_for_list_position(local_position, viewport_size)
            .map(|ix| self.entries[ix].path.clone());
        self.set_hovered_entry_path(hovered_path)
    }

    fn hovered_entry_index_for_list_position(
        &self,
        local_position: Point<Pixels>,
        viewport_size: gpui::Size<Pixels>,
    ) -> Option<usize> {
        let local_x = f32::from(local_position.x);
        let local_y = f32::from(local_position.y);
        let viewport_width = f32::from(viewport_size.width);
        let viewport_height = f32::from(viewport_size.height);
        if local_x < 0.0 || local_y < 0.0 || local_x > viewport_width || local_y > viewport_height {
            return None;
        }

        let scroll_top = self
            .scrollbar_metrics()
            .map_or(0.0, |metrics| metrics.scroll_top);
        let content_y = local_y + scroll_top;
        if self.view_mode == FileViewMode::LargeIcons {
            return self.large_icon_layout.as_ref().and_then(|layout| {
                layout.index_at_content_point(local_x, content_y, self.entries.len())
            });
        }

        if content_y < 0.0 || self.entries.is_empty() {
            return None;
        }

        let ix = (content_y / self.entry_row_height()).floor() as usize;
        (ix < self.entries.len()).then_some(ix)
    }

    fn pointer_left_window(&mut self) -> bool {
        // GPUI retains the last in-window coordinates after an exit.
        let crossed = self.preview_geometry.set_pointer(None);
        let cleared_hover = self.clear_hovered_entry();
        let cleared_preview = self.clear_image_hover_preview();
        cleared_hover || cleared_preview || (crossed && self.image_hover_preview_alt)
    }

    fn render_mouse_selection_hit_layer(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();

        canvas(
            |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal).id,
            move |bounds, hitbox, window, _| {
                window.on_mouse_event({
                    let entity = entity.clone();
                    move |_: &gpui::MouseExitEvent, phase, _, cx| {
                        if phase == DispatchPhase::Capture {
                            entity.update(cx, |this, cx| {
                                if this.pointer_left_window() {
                                    cx.notify();
                                }
                            });
                        }
                    }
                });

                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseMoveEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        entity.update(cx, |this, cx| {
                            let crossed = this.preview_geometry.set_pointer(Some(event.position));
                            let changed =
                                if event.pressed_button.is_some() || !hitbox.is_hovered(window)
                                {
                                    this.clear_hovered_entry()
                                } else {
                                    this.update_hovered_entry_for_list_position(
                                        local_point(event.position, &bounds),
                                        viewport_size(&bounds),
                                    )
                                };
                            if changed || (crossed && this.image_hover_preview_alt) {
                                cx.notify();
                            }
                        });
                    }
                });

                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseDownEvent, phase, window, cx| {
                        if phase != DispatchPhase::Capture {
                            return;
                        }
                        if !matches!(event.button, MouseButton::Left | MouseButton::Right)
                            || !hitbox.is_hovered(window)
                        {
                            return;
                        }

                        let local_position = local_point(event.position, &bounds);
                        let viewport_size = viewport_size(&bounds);
                        let modifiers = SelectionModifiers::from_gpui(event.modifiers);
                        let _ = entity.update(cx, |this, cx| {
                            if context_menu_contains_window_position(this, event.position, window) {
                                return;
                            }

                            let details_name_item_hit_right = this
                                .details_name_item_hit_right_at_pointer(
                                    local_position,
                                    viewport_size,
                                    window,
                                );
                            let outcome = this
                                .begin_mouse_selection_drag_after_menu_dismissal_with_details_name_hit_target(
                                event.button,
                                local_position,
                                viewport_size,
                                modifiers,
                                details_name_item_hit_right,
                            );
                            if outcome.menu_closed || outcome.selection_started {
                                cx.notify();
                            }
                        });
                    }
                });

                window.on_mouse_event({
                    let entity = entity.clone();
                    move |event: &MouseMoveEvent, _, _, cx| {
                        if !matches!(
                            event.pressed_button,
                            Some(MouseButton::Left | MouseButton::Right)
                        ) {
                            return;
                        }

                        let local_position = local_point(event.position, &bounds);
                        let viewport_size = viewport_size(&bounds);
                        let _ = entity.update(cx, |this, cx| {
                            if this
                                .mouse_selection_drag
                                .as_ref()
                                .is_none_or(|drag| Some(drag.button) != event.pressed_button)
                            {
                                return;
                            }

                            this.update_mouse_selection_drag(local_position, viewport_size);
                            cx.notify();
                        });
                    }
                });

                window.on_mouse_event(move |event: &MouseUpEvent, _, window, cx| {
                    if !matches!(event.button, MouseButton::Left | MouseButton::Right) {
                        return;
                    }

                    let _ = entity.update(cx, |this, cx| {
                        if this
                            .mouse_selection_drag
                            .as_ref()
                            .is_some_and(|drag| drag.button == event.button)
                        {
                            this.update_mouse_selection_drag(
                                local_point(event.position, &bounds),
                                viewport_size(&bounds),
                            );
                        }
                        let activated = this.end_mouse_selection_drag(event.button);
                        if activated && event.button == MouseButton::Right {
                            if this.selection.selected_indices.is_empty() {
                                open_current_folder_context_menu_from_event(
                                    this, event, window, cx,
                                );
                            } else {
                                open_selected_entries_context_menu_from_event(
                                    this, event, window, cx,
                                );
                            }
                        }
                        cx.notify();
                    });
                });
            },
        )
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .w_full()
        .h_full()
        .into_any_element()
    }
}

fn sidebar_group_directory_bar(cx: &mut Context<ExplorerView>) -> AnyElement {
    div()
        .id("directory-bar")
        .debug_selector(|| "directory-bar".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .h(px(DIRECTORY_BAR_HEIGHT))
        .flex_1()
        .overflow_hidden()
        .rounded(px(DIRECTORY_BAR_RADIUS))
        .bg(rgb(0xfdfdfd))
        .px(px(DIRECTORY_BAR_HORIZONTAL_PADDING))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.start_address_bar_edit(window, cx);
            cx.stop_propagation();
            cx.notify();
        }))
        .into_any_element()
}

fn search_bar_icon_button(
    id: &'static str,
    icon: &'static str,
    tooltip: &'static str,
    active: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .w(px(22.0))
        .h(px(22.0))
        .rounded(px(4.0))
        .cursor_default()
        .when(active, |this| this.bg(rgb(0xe5f3ff)))
        .hover(|style| style.bg(rgb(NAV_BUTTON_HOVER_BG)))
        .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(on_click)
        .tooltip(explorer_tooltip(tooltip))
        .child(
            div()
                .font(nav_icon_font())
                .text_size(px(13.0))
                .text_color(rgb(if active { 0x0078d7 } else { 0x5f5f5f }))
                .child(icon),
        )
        .into_any_element()
}

impl ExplorerView {
    fn render_pane_body(&mut self, window: &Window, cx: &mut Context<Self>) -> Div {
        div()
            .when(!self.shared_chrome_hosted, |body| {
                let view = cx.entity();
                body.on_children_prepainted(move |children, window, cx| {
                    if let Some(bounds) = children.into_iter().reduce(|a, b| a.union(&b)) {
                        view.update(cx, |view, cx| view.update_preview_panes(bounds, window, cx));
                    }
                })
            })
            .flex()
            .flex_col()
            .flex_1()
            .min_w(px(0.0))
            .h_full()
            .w_full()
            .overflow_hidden()
            .when(
                !self.is_sidebar_group_view()
                    && self.view_mode == FileViewMode::Details
                    && !(self.folder_view_enabled(cx)
                        && (self.folder_view_is_loading(cx)
                            || self.content_branch() == ExplorerContentBranch::Loading)),
                |this| this.child(self.render_header(window, cx)),
            )
            .child(
                if self.is_sidebar_group_view() {
                    div().child(self.render_sidebar_group_view(window, cx))
                } else {
                    match self.content_branch() {
                        ExplorerContentBranch::Error => div().child(
                            div()
                                .p_4()
                                .text_size(px(14.0))
                                .text_color(rgb(0x6f1d1d))
                                .child(self.read_error.clone().unwrap_or_default())
                                .when(self.is_media_view(), |this| {
                                    use super::remote_dialog::remote_button;
                                    this.child(div().mt_3().flex().gap_2().text_color(rgb(0x202020))
                                        .child(remote_button("media-retry", "Retry")
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.refresh_with_entry_metadata_resolution(cx);
                                            })))
                                        .when_some(super::media::server_root(&self.path), |row, root| {
                                            row.child(remote_button("media-root", "Open server root").px_2()
                                                .on_click(cx.listener(move |view, _, _, cx| {
                                                    view.navigate_to_directory_with_watcher(root.clone(), HistoryMode::Record, cx);
                                                })))
                                        }))
                                }),
                        ),
                        ExplorerContentBranch::Loading => {
                            div().child(self.render_empty_folder(FOLDER_LOADING_MESSAGE, cx))
                        }
                        ExplorerContentBranch::Empty => {
                            div().child(self.render_empty_folder(EMPTY_FOLDER_MESSAGE, cx))
                        }
                        ExplorerContentBranch::SearchWorking => {
                            div().child(self.render_empty_folder_with_detail(
                                None,
                                Some(search_working_detail(self.recursive_search_progress())),
                                cx,
                            ))
                        }
                        ExplorerContentBranch::NoSearchMatches => {
                            div().child(self.render_empty_folder(SEARCH_NO_MATCHES_MESSAGE, cx))
                        }
                        ExplorerContentBranch::List => {
                            if self.view_mode == FileViewMode::LargeIcons {
                                div().child(self.render_large_icons(window, cx))
                            } else {
                                div().child(self.render_list(cx))
                            }
                        }
                    }
                }
                .id("explorer-scroll")
                .debug_selector(|| "explorer-scroll".into())
                .flex_1()
                .w_full()
                .overflow_hidden(),
            )
            .when_some(self.operation_notice.as_ref(), |this, notice| {
                this.child(render_operation_notice(notice))
            })
            // The first page can be visible while the index is still finding matches.
            .when(
                self.recursive_search_is_working()
                    || self
                        .index_summary()
                        .is_some_and(|index| index.total.is_none()),
                |this| {
                    this.child(linear_indeterminate(
                        "recursive-search-linear-progress",
                        LinearProgressStyle::explorer_copy_green(),
                    ))
                },
            )
            .when(!self.shared_chrome_hosted, |this| {
                this.child(self.render_transfers(cx))
                    .child(self.render_status_bar(cx))
            })
    }
}

impl Render for ExplorerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Windows refreshes on pointer leave without sending MouseExitEvent.
        // On macOS is_window_hovered reports activation instead of pointer ownership.
        #[cfg(any(target_os = "windows", target_os = "linux"))]
        {
            let hovered = window.is_window_hovered();
            if self.window_was_hovered && !hovered {
                self.pointer_left_window();
            }
            self.window_was_hovered = hovered;
        }

        self.rendered_image_leases.borrow_mut().clear();
        self.icon_demand = Default::default();
        let focus_handle = self.focus_handle(cx);
        let key_context =
            if self.is_sidebar_group_view() || self.view_mode == FileViewMode::LargeIcons {
                crate::explorer::EXPLORER_LARGE_ICONS_KEY_CONTEXT
            } else {
                "Explorer"
            };
        let mut key_context = gpui::KeyContext::parse(key_context).expect("valid Explorer context");
        if self.keyboard_preview_index(window, cx).is_some() {
            key_context.add("preview_navigation");
        }
        let entity = cx.entity();
        let window_width = f32::from(window.bounds().size.width);
        let sidebar_width = normalized_sidebar_width_f32(self.sidebar_width);
        let sidebar_auto_hide_active = sidebar_auto_hide_is_active(sidebar_width, window_width);
        if !sidebar_auto_hide_active {
            self.sidebar_auto_hide_expanded = false;
        }
        let sidebar_visible = effective_sidebar_is_visible(
            sidebar_width,
            window_width,
            self.sidebar_auto_hide_expanded,
        );
        if (self.is_sidebar_group_view() || clipboard_summary(cx).is_none())
            && (self.clipboard_status_hovered || self.clipboard_status_popup_visible)
        {
            self.clipboard_status_hover_generation =
                self.clipboard_status_hover_generation.wrapping_add(1);
            self.clipboard_status_hovered = false;
            self.clipboard_status_popup_visible = false;
        }
        let context_menu_overlay = if self.context_menu_uses_shared_chrome() {
            None
        } else {
            self.render_context_menu_overlay(window, cx)
        };
        let menu_bounds = (!self.shared_chrome_hosted && self.open_utility_menu.is_some())
            .then(|| Rc::new(UtilityMenuBounds::default()));

        div()
            .key_context(key_context)
            .track_focus(&focus_handle)
            .on_key_down(cx.listener(Self::handle_type_to_search))
            .on_action(cx.listener(Self::handle_move_large_icon_left))
            .on_action(cx.listener(Self::handle_move_large_icon_right))
            .on_action(cx.listener(Self::handle_move_large_icon_up))
            .on_action(cx.listener(Self::handle_move_large_icon_down))
            .on_action(cx.listener(Self::handle_extend_large_icon_left))
            .on_action(cx.listener(Self::handle_extend_large_icon_right))
            .on_action(cx.listener(Self::handle_extend_large_icon_up))
            .on_action(cx.listener(Self::handle_extend_large_icon_down))
            .on_action(cx.listener(Self::handle_move_up))
            .on_action(cx.listener(Self::handle_move_down))
            .on_action(cx.listener(Self::handle_extend_up))
            .on_action(cx.listener(Self::handle_extend_down))
            .on_action(cx.listener(Self::handle_move_home))
            .on_action(cx.listener(Self::handle_move_end))
            .on_action(cx.listener(Self::handle_extend_home))
            .on_action(cx.listener(Self::handle_extend_end))
            .on_action(cx.listener(Self::handle_go_back))
            .on_action(cx.listener(Self::handle_go_forward))
            .on_action(cx.listener(Self::handle_go_up))
            .on_action(cx.listener(Self::handle_cancel_drag))
            .on_action(cx.listener(Self::handle_open_selected))
            .on_action(cx.listener(Self::handle_open_selected_in_new_tab))
            .on_action(cx.listener(Self::handle_open_properties))
            .on_action(
                cx.listener(|this, _: &super::ToggleDetailsPane, window, cx| {
                    this.toggle_details_pane(window, cx)
                }),
            )
            .on_action(cx.listener(Self::handle_open_settings))
            .on_action(cx.listener(Self::handle_enter_selected))
            .on_action(cx.listener(Self::handle_enter_selected_in_new_tab))
            .on_action(cx.listener(Self::handle_refresh))
            .on_action(cx.listener(Self::handle_select_all))
            .on_action(cx.listener(Self::handle_copy_selected))
            .on_action(cx.listener(Self::handle_cut_selected))
            .on_action(cx.listener(Self::handle_paste_clipboard))
            .on_action(cx.listener(Self::handle_undo_file_operation))
            .on_action(cx.listener(Self::handle_trash_selected))
            .on_action(cx.listener(Self::handle_permanently_delete_selected))
            .on_action(cx.listener(Self::handle_create_new_folder))
            .on_action(cx.listener(Self::handle_create_new_file))
            .on_action(cx.listener(Self::handle_rename_selected))
            .on_action(cx.listener(Self::handle_rename_commit))
            .on_action(cx.listener(Self::handle_rename_cancel))
            .on_action(cx.listener(Self::handle_rename_backspace))
            .on_action(cx.listener(Self::handle_rename_backspace_word))
            .on_action(cx.listener(Self::handle_rename_delete))
            .on_action(cx.listener(Self::handle_rename_left))
            .on_action(cx.listener(Self::handle_rename_right))
            .on_action(cx.listener(Self::handle_rename_select_left))
            .on_action(cx.listener(Self::handle_rename_select_right))
            .on_action(cx.listener(Self::handle_rename_word_left))
            .on_action(cx.listener(Self::handle_rename_word_right))
            .on_action(cx.listener(Self::handle_rename_select_word_left))
            .on_action(cx.listener(Self::handle_rename_select_word_right))
            .on_action(cx.listener(Self::handle_rename_home))
            .on_action(cx.listener(Self::handle_rename_end))
            .on_action(cx.listener(Self::handle_rename_select_home))
            .on_action(cx.listener(Self::handle_rename_select_end))
            .on_action(cx.listener(Self::handle_rename_select_all))
            .on_action(cx.listener(Self::handle_rename_copy))
            .on_action(cx.listener(Self::handle_rename_cut))
            .on_action(cx.listener(Self::handle_rename_paste))
            .on_action(cx.listener(Self::handle_rename_noop))
            .on_action(cx.listener(Self::handle_rename_up))
            .on_action(cx.listener(Self::handle_rename_down))
            .on_action(cx.listener(Self::handle_rename_select_up))
            .on_action(cx.listener(Self::handle_rename_select_down))
            .on_action(cx.listener(Self::handle_rename_line_home))
            .on_action(cx.listener(Self::handle_rename_line_end))
            .on_action(cx.listener(Self::handle_rename_select_line_home))
            .on_action(cx.listener(Self::handle_rename_select_line_end))
            .on_action(cx.listener(Self::handle_text_input_undo))
            .on_action(cx.listener(Self::handle_text_input_redo))
            .on_action(cx.listener(Self::handle_address_edit))
            .on_action(cx.listener(Self::handle_address_commit))
            .on_action(cx.listener(Self::handle_address_cancel))
            .on_action(cx.listener(Self::handle_address_backspace))
            .on_action(cx.listener(Self::handle_address_backspace_word))
            .on_action(cx.listener(Self::handle_address_delete))
            .on_action(cx.listener(Self::handle_address_left))
            .on_action(cx.listener(Self::handle_address_right))
            .on_action(cx.listener(Self::handle_address_select_left))
            .on_action(cx.listener(Self::handle_address_select_right))
            .on_action(cx.listener(Self::handle_address_word_left))
            .on_action(cx.listener(Self::handle_address_word_right))
            .on_action(cx.listener(Self::handle_address_select_word_left))
            .on_action(cx.listener(Self::handle_address_select_word_right))
            .on_action(cx.listener(Self::handle_address_home))
            .on_action(cx.listener(Self::handle_address_end))
            .on_action(cx.listener(Self::handle_address_select_home))
            .on_action(cx.listener(Self::handle_address_select_end))
            .on_action(cx.listener(Self::handle_address_select_all))
            .on_action(cx.listener(Self::handle_address_copy))
            .on_action(cx.listener(Self::handle_address_cut))
            .on_action(cx.listener(Self::handle_address_paste))
            .on_action(cx.listener(Self::handle_address_suggestion_up))
            .on_action(cx.listener(Self::handle_address_suggestion_down))
            .on_action(cx.listener(Self::handle_address_accept_suggestion))
            .on_action(cx.listener(Self::handle_search_edit))
            .on_action(cx.listener(Self::handle_recursive_search_edit))
            .on_action(cx.listener(Self::handle_search_commit))
            .on_action(cx.listener(Self::handle_search_cancel))
            .on_action(cx.listener(Self::handle_search_backspace))
            .on_action(cx.listener(Self::handle_search_backspace_word))
            .on_action(cx.listener(Self::handle_search_delete))
            .on_action(cx.listener(Self::handle_search_left))
            .on_action(cx.listener(Self::handle_search_right))
            .on_action(cx.listener(Self::handle_search_select_left))
            .on_action(cx.listener(Self::handle_search_select_right))
            .on_action(cx.listener(Self::handle_search_word_left))
            .on_action(cx.listener(Self::handle_search_word_right))
            .on_action(cx.listener(Self::handle_search_select_word_left))
            .on_action(cx.listener(Self::handle_search_select_word_right))
            .on_action(cx.listener(Self::handle_search_home))
            .on_action(cx.listener(Self::handle_search_end))
            .on_action(cx.listener(Self::handle_search_select_home))
            .on_action(cx.listener(Self::handle_search_select_end))
            .on_action(cx.listener(Self::handle_search_select_all))
            .on_action(cx.listener(Self::handle_search_copy))
            .on_action(cx.listener(Self::handle_search_cut))
            .on_action(cx.listener(Self::handle_search_paste))
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Back),
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.navigate_back_with_watcher(cx);
                    cx.notify();
                }),
            )
            .on_mouse_down(
                MouseButton::Navigate(NavigationDirection::Forward),
                cx.listener(|this, _: &MouseDownEvent, _, cx| {
                    this.navigate_forward_with_watcher(cx);
                    cx.notify();
                }),
            )
            .on_modifiers_changed(cx.listener(|this, event: &ModifiersChangedEvent, _, cx| {
                let drop_indicator_changed = this.update_drop_indicator_modifiers(event.modifiers);
                this.handle_hover_preview_modifiers(event.modifiers, cx);
                if drop_indicator_changed {
                    cx.notify();
                }
            }))
            .on_drag_move::<DraggedEntries>({
                let entity = cx.entity();
                move |event: &DragMoveEvent<DraggedEntries>, _, cx| {
                    clear_stale_drop_indicator(&entity, event, cx);
                }
            })
            .on_drag_move::<ExternalPaths>({
                let entity = cx.entity();
                move |event: &DragMoveEvent<ExternalPaths>, _, cx| {
                    clear_stale_drop_indicator(&entity, event, cx);
                }
            })
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .on_children_prepainted(move |child_bounds, _, cx| {
                let _ = entity.update(cx, |this, cx| {
                    this.update_view_origin_from_child_bounds(&child_bounds);
                    // Virtualized lists only measure the focused item while it is visible.
                    let geometry = &mut this.preview_geometry;
                    let measured = geometry.measured.take();
                    if geometry.focused != measured {
                        geometry.focused = measured;
                        if this.image_hover_preview_alt {
                            defer_preview_redraw(cx);
                        }
                    }
                });
            })
            .bg(rgb(0xffffff))
            .text_color(rgb(0x000000))
            .overflow_hidden()
            .when(!self.shared_chrome_hosted, |this| {
                this.child(self.render_navbar(window, cx))
                    .child(self.render_utility_bar(
                        sidebar_auto_hide_active,
                        sidebar_visible,
                        menu_bounds.as_ref(),
                        cx,
                    ))
            })
            .child(if self.shared_chrome_hosted {
                self.render_pane_body(window, cx)
            } else {
                div()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .w_full()
                    .overflow_hidden()
                    .when(sidebar_visible, |this| this.child(self.render_sidebar(cx)))
                    .child(self.render_pane_body(window, cx))
                    .children(self.render_details_pane(window, cx))
            })
            .when(!self.shared_chrome_hosted, |this| {
                this.when_some(
                    self.render_clipboard_status_popup_overlay(window, cx),
                    |this, popup| this.child(popup),
                )
            })
            .when_some(context_menu_overlay, |this, menu| this.child(menu))
            .when_some(
                self.render_image_hover_preview_overlay(window, cx),
                |this, preview| this.child(preview),
            )
            .when(!self.shared_chrome_hosted, |this| {
                this.when_some(
                    menu_bounds.and_then(|bounds| self.render_utility_menu_overlay(bounds, cx)),
                    |this, menu| this.child(menu),
                )
                .when_some(
                    self.render_address_suggestions_overlay(window, cx),
                    |this, menu| this.child(menu),
                )
            })
    }
}

pub(super) fn render_drop_indicator(
    indicator: DropIndicator,
    font: &gpui::Font,
    window: &Window,
) -> AnyElement {
    let origin = drop_indicator_origin(indicator.mouse_position);
    let (icon, action_label) = match indicator.operation {
        FileOperationKind::Move => (NavIcon::Forward.glyph(), "Move to"),
        FileOperationKind::Copy => ("\u{E710}", "Copy to"),
        FileOperationKind::Link => ("\u{E71B}", "Create link in"),
    };
    let target_width = drop_indicator_target_width(measure_drop_indicator_target_text(
        &indicator.target_label,
        font,
        window,
    ));
    let target_label =
        truncated_drop_indicator_target_label(&indicator.target_label, target_width, font, window);

    div()
        .id("drop-indicator")
        .debug_selector(|| "drop-indicator".to_owned())
        .font(font.clone())
        .absolute()
        .left(px(origin.0))
        .top(px(origin.1))
        .flex()
        .items_center()
        .h(px(26.0))
        .px(px(8.0))
        .gap(px(4.0))
        .rounded(px(3.0))
        .bg(rgb(0xffffff))
        .border_1()
        .border_color(rgb(0x8a8a8a))
        .shadow_md()
        .text_size(px(DROP_INDICATOR_TEXT_SIZE))
        .child(
            div()
                .font(nav_icon_font())
                .text_size(px(DROP_INDICATOR_TEXT_SIZE))
                .text_color(rgb(DROP_INDICATOR_BLUE))
                .child(icon),
        )
        .child(
            div()
                .flex_shrink_0()
                .text_color(rgb(DROP_INDICATOR_BLUE))
                .child(action_label),
        )
        .child(
            div()
                .w(px(target_width))
                .min_w(px(0.0))
                .truncate()
                .text_color(rgb(DROP_INDICATOR_TEXT_COLOR))
                .child(target_label),
        )
        .into_any_element()
}

fn measure_drop_indicator_target_text(text: &str, font: &gpui::Font, window: &Window) -> f32 {
    if text.is_empty() {
        return 0.0;
    }

    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: rgb(DROP_INDICATOR_TEXT_COLOR).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };

    f32::from(
        window
            .text_system()
            .layout_line(text, px(DROP_INDICATOR_TEXT_SIZE), &[run], None)
            .width,
    )
}

fn drop_indicator_target_width(natural_width: f32) -> f32 {
    natural_width.min(DROP_INDICATOR_TARGET_MAX_WIDTH).max(0.0)
}

fn truncated_drop_indicator_target_label(
    text: &str,
    available_width: f32,
    target_font: &gpui::Font,
    window: &Window,
) -> SharedString {
    let mut runs = vec![TextRun {
        len: text.len(),
        font: target_font.clone(),
        color: rgb(DROP_INDICATOR_TEXT_COLOR).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }];

    window
        .text_system()
        .line_wrapper(target_font.clone(), px(DROP_INDICATOR_TEXT_SIZE))
        .truncate_line(
            SharedString::from(text.to_owned()),
            px(available_width),
            NAME_TRUNCATION_SUFFIX,
            &mut runs,
        )
}

fn sidebar_group_gap(previous_group_expanded: bool) -> Div {
    let gap = if previous_group_expanded {
        SIDEBAR_GROUP_GAP
    } else {
        SIDEBAR_COLLAPSED_GROUP_GAP
    };
    div().h(px(gap)).flex_shrink_0()
}

fn sidebar_item_gap() -> Div {
    div().h(px(SIDEBAR_ITEM_GAP)).flex_shrink_0()
}

fn sidebar_group_header_id(kind: SidebarGroupKind) -> &'static str {
    match kind {
        SidebarGroupKind::Pinned => "explorer-sidebar-group-pinned",
        SidebarGroupKind::Drives => "explorer-sidebar-group-drives",
        SidebarGroupKind::Network => "explorer-sidebar-group-network",
        SidebarGroupKind::Wsl => "explorer-sidebar-group-wsl",
    }
}

fn sidebar_group_is_expanded(
    settings: &crate::settings::SidebarSettings,
    kind: SidebarGroupKind,
) -> bool {
    settings.expanded_groups.contains(&kind)
}

fn sidebar_group_is_hidden(
    settings: &crate::settings::SidebarSettings,
    kind: SidebarGroupKind,
) -> bool {
    settings.hide_groups.contains(&kind)
}

fn set_local_sidebar_group_expanded(
    groups: &mut Vec<SidebarGroupKind>,
    kind: SidebarGroupKind,
    expanded: bool,
) -> bool {
    if expanded {
        if groups.contains(&kind) {
            false
        } else {
            groups.push(kind);
            true
        }
    } else {
        let len = groups.len();
        groups.retain(|group| *group != kind);
        groups.len() != len
    }
}

fn sidebar_pin_candidate(dragged_value: &dyn Any) -> Option<PathBuf> {
    let paths = if let Some(dragged) = dragged_value.downcast_ref::<DraggedEntries>() {
        if dragged.folder_count != 1 {
            return None;
        }
        &dragged.paths
    } else if let Some(paths) = dragged_value.downcast_ref::<ExternalPaths>() {
        paths.paths()
    } else {
        return None;
    };

    let [path] = paths else {
        return None;
    };
    Some(path.clone())
}

#[cfg(test)]
fn sidebar_pin_path_from_value(dragged_value: &dyn Any) -> Option<PathBuf> {
    sidebar_pin_candidate(dragged_value).filter(|path| path.is_dir())
}

fn sidebar_item_is_dragging(
    identity: &SidebarDragIdentity,
    dragging: Option<&SidebarDragIdentity>,
) -> bool {
    dragging == Some(identity)
}

fn sidebar_context_menu_target(
    item: &SidebarItem,
) -> (
    PathBuf,
    Option<usize>,
    Option<crate::settings::SidebarHiddenItem>,
    Option<DirectoryKind>,
    bool,
) {
    let open_icon_kind = match item.kind {
        SidebarItemKind::Directory(kind) => Some(kind),
        SidebarItemKind::CustomDirectory => crate::explorer::resolve_directory_kind(&item.path),
        SidebarItemKind::Drive => Some(DirectoryKind::Drive),
        SidebarItemKind::DriveWindows => Some(DirectoryKind::DriveWindows),
        SidebarItemKind::DriveNetwork(_) => Some(DirectoryKind::Drive),
        SidebarItemKind::Media | SidebarItemKind::Remote(_) => None,
        SidebarItemKind::GoogleDrive => None,
        SidebarItemKind::OneDrive => None,
        SidebarItemKind::PortableDevice => Some(DirectoryKind::Drive),
        SidebarItemKind::DriveWsl => Some(DirectoryKind::DriveWsl),
    };
    let can_eject = match item.kind {
        SidebarItemKind::Drive | SidebarItemKind::DriveNetwork(NetworkDriveState::Connected) => {
            drive_root_is_ejectable(&item.path)
        }
        _ => false,
    };
    (
        item.path.clone(),
        item.configured_index,
        sidebar_hidden_item(item),
        open_icon_kind,
        can_eject,
    )
}

fn sidebar_context_menu_is_active(
    context_menu: Option<&crate::explorer::context_menu::ContextMenuState>,
    row_id: usize,
) -> bool {
    matches!(
        context_menu.and_then(|menu| menu.source),
        Some(ContextMenuSource::SidebarItem { row_id: active_id }) if active_id == row_id
    )
}

fn drive_capacity_fill_color(capacity: DriveCapacity) -> u32 {
    if u128::from(capacity.available_bytes) * 100 < u128::from(capacity.total_bytes) * 12 {
        SIDEBAR_GROUP_CAPACITY_RED
    } else {
        SIDEBAR_GROUP_CAPACITY_BLUE
    }
}

fn sidebar_row_background_color(is_current: bool, context_menu_active: bool) -> u32 {
    if is_current {
        SIDEBAR_ROW_CURRENT_BG
    } else if context_menu_active {
        SIDEBAR_ROW_HOVER_BG
    } else {
        SIDEBAR_ROW_BG
    }
}

fn sidebar_item_is_current(
    item_path: &Path,
    current_path: &Path,
    sidebar_group_view: bool,
) -> bool {
    !sidebar_group_view && item_path == current_path
}

fn entry_row_hover_enabled(is_selected: bool, context_menu_active: bool) -> bool {
    !is_selected && !context_menu_active
}

fn file_entry_background_color(
    is_selected: bool,
    is_hovered: bool,
    context_menu_active: bool,
    pane_active: bool,
) -> u32 {
    if is_selected {
        if pane_active {
            FILE_ENTRY_SELECTED_BG
        } else {
            FILE_ENTRY_INACTIVE_SELECTED_BG
        }
    } else if is_hovered && entry_row_hover_enabled(is_selected, context_menu_active) {
        FILE_ENTRY_HOVER_BG
    } else {
        FILE_ENTRY_BG
    }
}

fn file_entry_tile_border_color(is_selected: bool, pane_active: bool) -> u32 {
    if !is_selected {
        0xffffff
    } else if pane_active {
        0x000000
    } else {
        FILE_ENTRY_INACTIVE_SELECTED_BORDER
    }
}

fn sidebar_item_icon(item: &SidebarItem) -> AnyElement {
    sidebar_item_kind_icon_for_path(item.kind, &item.path)
}

fn sidebar_group_item_icon_sized(item: &SidebarItem, size: f32) -> AnyElement {
    match item.kind {
        SidebarItemKind::Directory(kind) => directory_kind_icon_sized(kind, size),
        SidebarItemKind::CustomDirectory => folder_icon_sized(size).into_any_element(),
        SidebarItemKind::Drive if drive_root_is_ejectable(&item.path) => {
            drive_disc_icon_sized_for_path(&item.path, size)
        }
        SidebarItemKind::Drive => directory_kind_icon_sized(DirectoryKind::Drive, size),
        SidebarItemKind::DriveWindows => {
            directory_kind_icon_sized(DirectoryKind::DriveWindows, size)
        }
        SidebarItemKind::DriveNetwork(state) => network_drive_icon_sized(state, size),
        SidebarItemKind::Media => network_drive_icon_sized(NetworkDriveState::Connected, size),
        SidebarItemKind::Remote(state) => network_drive_icon_sized(state, size),
        SidebarItemKind::GoogleDrive => google_drive_icon_sized(size),
        SidebarItemKind::OneDrive => onedrive_icon_sized(size),
        SidebarItemKind::PortableDevice => portable_device_icon_sized(size).into_any_element(),
        SidebarItemKind::DriveWsl => drive_wsl_icon_sized_for_path(&item.path, size),
    }
}

fn sidebar_item_kind_icon_for_path(kind: SidebarItemKind, path: &Path) -> AnyElement {
    match kind {
        SidebarItemKind::Directory(kind) => directory_kind_icon(kind),
        SidebarItemKind::CustomDirectory => folder_icon().into_any_element(),
        SidebarItemKind::Drive if drive_root_is_ejectable(path) => drive_disc_icon_for_path(path),
        SidebarItemKind::Drive => drive_icon().into_any_element(),
        SidebarItemKind::DriveWindows => drive_windows_icon().into_any_element(),
        SidebarItemKind::DriveNetwork(state) => network_drive_icon(state).into_any_element(),
        SidebarItemKind::Media => {
            network_drive_icon(NetworkDriveState::Connected).into_any_element()
        }
        SidebarItemKind::Remote(state) => network_drive_icon(state).into_any_element(),
        SidebarItemKind::GoogleDrive => google_drive_icon(),
        SidebarItemKind::OneDrive => onedrive_icon(),
        SidebarItemKind::PortableDevice => portable_device_icon().into_any_element(),
        SidebarItemKind::DriveWsl => drive_wsl_icon_for_path(path).into_any_element(),
    }
}

impl Focusable for ExplorerView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle
            .clone()
            .expect("ExplorerView must be constructed with a FocusHandle before rendering")
    }
}

fn render_empty_folder_message(message: Option<&'static str>, detail: Option<String>) -> Div {
    div()
        .flex()
        .flex_col()
        .w_full()
        .mt(px(EMPTY_FOLDER_TOP_MARGIN))
        .text_center()
        .text_size(px(EMPTY_FOLDER_TEXT_SIZE))
        .text_color(rgb(0x9a9a9a))
        .when_some(message, |this, message| this.child(message))
        .when_some(detail, |this, detail| {
            this.child(div().child(SharedString::from(detail)))
        })
}

fn search_working_detail(progress: RecursiveSearchProgressSnapshot) -> String {
    match progress {
        RecursiveSearchProgressSnapshot::Scanning(count) => {
            format!("Scanning {}...", count.separate_with_commas())
        }
        RecursiveSearchProgressSnapshot::Searching(Some(count)) => {
            format!("Searching {}...", count.separate_with_commas())
        }
        RecursiveSearchProgressSnapshot::Searching(None) => SEARCH_WORKING_MESSAGE.to_owned(),
    }
}

fn render_operation_notice(notice: &OperationNotice) -> AnyElement {
    let (bg, border, text, selector) = operation_notice_style(notice.kind);
    div()
        .id("operation-notice")
        .debug_selector(move || selector.to_owned())
        .w_full()
        .py(px(OPEN_ERROR_VERTICAL_PADDING))
        .px(px(OPEN_ERROR_HORIZONTAL_PADDING))
        .bg(rgb(bg))
        .border_b_1()
        .border_color(rgb(border))
        .text_size(px(12.0))
        .text_color(rgb(text))
        .child(SharedString::from(notice.text.clone()))
        .into_any_element()
}

fn operation_notice_style(kind: OperationNoticeKind) -> (u32, u32, u32, &'static str) {
    match kind {
        OperationNoticeKind::Error => (0xfff4f4, 0xf1c7c7, 0x6f1d1d, "operation-notice-error"),
        OperationNoticeKind::Info => (0xf5f5f5, 0xd9d9d9, 0x404040, "operation-notice-info"),
        OperationNoticeKind::Success => (0xf1fbf2, 0xb8dfbd, 0x166b25, "operation-notice-success"),
    }
}

fn local_context_menu_origin(
    window_position: Point<Pixels>,
    view_origin: Point<Pixels>,
) -> Point<Pixels> {
    window_position - view_origin
}

fn image_hover_preview_render_size(width: u32, height: u32, window_size: (f32, f32)) -> (f32, f32) {
    let width = width.max(1) as f32;
    let height = height.max(1) as f32;
    let max_width = window_size.0.max(1.0);
    let max_height = window_size.1.max(1.0);
    let scale = (max_width / width).min(max_height / height).min(1.0);

    ((width * scale).max(1.0), (height * scale).max(1.0))
}

fn image_hover_preview_loading_content(
    thumbnail: Option<crate::explorer::image_thumbnails::CachedThumbnailImage>,
) -> AnyElement {
    if let Some(thumbnail) = thumbnail {
        return div()
            .relative()
            .size_full()
            .child(
                gpui::img(thumbnail.image)
                    .debug_selector(|| "image-hover-preview-loading-thumbnail".to_owned())
                    .size_full()
                    .object_fit(ObjectFit::Cover)
                    .rounded(px(IMAGE_HOVER_PREVIEW_RADIUS)),
            )
            .child(
                div()
                    .debug_selector(|| "image-hover-preview-loading-progress".to_owned())
                    .absolute()
                    .left(px(IMAGE_HOVER_PREVIEW_RADIUS / 2.))
                    .right(px(IMAGE_HOVER_PREVIEW_RADIUS / 2.))
                    .bottom(px(0.0))
                    .rounded(px(IMAGE_HOVER_PREVIEW_RADIUS))
                    .child(image_hover_preview_loading_progress()),
            )
            .into_any_element();
    }

    div()
        .flex()
        .flex_col()
        .size_full()
        .child(
            div()
                .debug_selector(|| "image-hover-preview-loading-label".to_owned())
                .flex()
                .flex_1()
                .items_center()
                .justify_center()
                .text_size(px(12.0))
                .text_color(rgb(0x5f5f5f))
                .child("Loading..."),
        )
        .child(
            div()
                .debug_selector(|| "image-hover-preview-loading-progress".to_owned())
                .w_full()
                .flex_shrink_0()
                .child(image_hover_preview_loading_progress()),
        )
        .into_any_element()
}

fn animated_gif_preview_content(
    source: &AnimatedImageSource,
    fallback_image: Arc<gpui::RenderImage>,
    wrapper_selector: &'static str,
    image_id: &'static str,
    cache: &Entity<gpui::RetainAllImageCache>,
) -> AnyElement {
    let loading_image = fallback_image.clone();
    let fallback_image_for_error = fallback_image;
    div()
        .debug_selector(move || wrapper_selector.to_owned())
        .size_full()
        .child(
            gpui::img(source.path.clone())
                .image_cache(cache)
                .id(image_id)
                .size_full()
                .object_fit(ObjectFit::Contain)
                .rounded(px(IMAGE_HOVER_PREVIEW_RADIUS))
                .with_loading(move || {
                    gpui::img(loading_image.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .rounded(px(IMAGE_HOVER_PREVIEW_RADIUS))
                        .into_any_element()
                })
                .with_fallback(move || {
                    gpui::img(fallback_image_for_error.clone())
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .rounded(px(IMAGE_HOVER_PREVIEW_RADIUS))
                        .into_any_element()
                }),
        )
        .into_any_element()
}

fn text_hover_preview_content(content: TextHoverPreviewContent) -> AnyElement {
    let mut body = div()
        .debug_selector(|| "text-hover-preview-content".to_owned())
        .flex()
        .flex_col()
        .size_full()
        .p(px(TEXT_HOVER_PREVIEW_PADDING))
        .overflow_hidden()
        .font(text_hover_preview_font())
        .text_size(px(TEXT_HOVER_PREVIEW_TEXT_SIZE))
        .text_color(rgb(0x1f1f1f));

    for (index, line) in content.lines.into_iter().enumerate() {
        body = body.child(
            div()
                .debug_selector(move || format!("text-hover-preview-line-{index}"))
                .w_full()
                .h(px(TEXT_HOVER_PREVIEW_LINE_HEIGHT))
                .flex_shrink_0()
                .overflow_hidden()
                .whitespace_nowrap()
                .line_height(px(TEXT_HOVER_PREVIEW_LINE_HEIGHT))
                .child(SharedString::from(line.text)),
        );
    }

    body.into_any_element()
}

fn text_hover_preview_font() -> gpui::Font {
    if cfg!(target_os = "windows") {
        font("Consolas")
    } else if cfg!(target_os = "macos") {
        font("SF Mono")
    } else {
        font("DejaVu Sans Mono")
    }
}

fn image_hover_preview_loading_progress() -> impl IntoElement {
    linear_indeterminate(
        "image-hover-preview-loading-progress-bar",
        LinearProgressStyle::explorer_copy_green(),
    )
}

// GPUI ignores invalidations during prepaint. Redraw once layout has committed
// the new anchor so a held Alt preview follows selection without another event.
fn defer_preview_redraw(cx: &mut Context<ExplorerView>) {
    let id = cx.entity_id();
    cx.defer(move |app| app.notify(id));
}

fn measure_preview_anchor(ix: usize, view: Entity<ExplorerView>) -> impl IntoElement {
    canvas(
        move |bounds, window, cx| {
            let visible = bounds.intersect(&window.content_mask().bounds);
            if !visible.is_empty() {
                view.update(cx, |view, _| {
                    view.preview_geometry.measured = Some((ix, visible))
                });
            }
        },
        |_, _, _, _| {},
    )
    .absolute()
    .top(px(0.0))
    .left(px(0.0))
    .size_full()
}

fn keyboard_preview_origin(
    item: Bounds<Pixels>,
    pane: Bounds<Pixels>,
    size: (f32, f32),
) -> Point<Pixels> {
    let (width, height) = (px(size.0), px(size.1));
    let right = item.right() + px(IMAGE_HOVER_PREVIEW_OFFSET_X);
    let left = item.left() - px(IMAGE_HOVER_PREVIEW_OFFSET_X) - width;
    let below = item.bottom() + px(IMAGE_HOVER_PREVIEW_OFFSET_Y);
    let above = item.top() - px(IMAGE_HOVER_PREVIEW_OFFSET_Y) - height;
    let (x, y) = if right + width <= pane.right() {
        (right, item.top())
    } else if left >= pane.left() {
        (left, item.top())
    } else if below + height <= pane.bottom() || item.center().y <= pane.center().y {
        (item.left(), below)
    } else {
        (item.left(), above)
    };
    gpui::point(
        x.clamp(pane.left(), (pane.right() - width).max(pane.left())),
        y.clamp(pane.top(), (pane.bottom() - height).max(pane.top())),
    )
}

fn image_hover_preview_origin(
    position: Point<Pixels>,
    preview_size: (f32, f32),
    window_size: (f32, f32),
) -> (f32, f32) {
    let max_x = (window_size.0 - preview_size.0).max(0.0);
    let max_y = (window_size.1 - preview_size.1).max(0.0);
    let left = f32::from(position.x) + IMAGE_HOVER_PREVIEW_OFFSET_X;
    let top = f32::from(position.y) + IMAGE_HOVER_PREVIEW_OFFSET_Y;

    (left.clamp(0.0, max_x), top.clamp(0.0, max_y))
}

fn context_menu_contains_window_position(
    this: &ExplorerView,
    window_position: Point<Pixels>,
    window: &Window,
) -> bool {
    let Some(menu) = this.context_menu.as_ref() else {
        return false;
    };

    let position = if this.context_menu_uses_shared_chrome() {
        window_position
    } else {
        local_context_menu_origin(window_position, this.view_origin)
    };

    context_menu_level_contains_position(
        &menu.items,
        &menu.hovered_path,
        &[],
        (f32::from(menu.origin.x), f32::from(menu.origin.y)),
        this.overlay_view_size(window),
        (f32::from(position.x), f32::from(position.y)),
        window,
    )
}

fn context_menu_level_contains_position(
    items: &[ContextMenuItem],
    hovered_path: &[usize],
    path_prefix: &[usize],
    origin: (f32, f32),
    window_size: (f32, f32),
    position: (f32, f32),
    window: &Window,
) -> bool {
    let menu_width = context_menu_width(items, window);
    let menu_height = context_menu_height(items);
    let (left, top) = clamped_context_menu_origin(origin, (menu_width, menu_height), window_size);
    if position.0 >= left
        && position.0 <= left + menu_width
        && position.1 >= top
        && position.1 <= top + menu_height
    {
        return true;
    }

    for (index, item) in items.iter().enumerate() {
        let mut path = path_prefix.to_vec();
        path.push(index);
        let ContextMenuItem::Submenu { children, .. } = item else {
            continue;
        };
        if !context_menu_path_is_active(hovered_path, &path) {
            continue;
        }

        let child_origin = context_submenu_origin(
            (left, top),
            menu_width,
            &items[..index],
            context_menu_width(children, window),
            window_size.0,
        );
        return context_menu_level_contains_position(
            children,
            hovered_path,
            &path,
            child_origin,
            window_size,
            position,
            window,
        );
    }

    false
}

impl ExplorerView {
    fn update_view_origin_from_child_bounds(&mut self, child_bounds: &[Bounds<Pixels>]) {
        if self.context_menu.is_some() {
            return;
        }

        if let Some(first_child) = child_bounds.first() {
            self.view_origin = first_child.origin;
            self.view_size = first_child.size;
        }
    }
}

fn open_text_context_menu_from_event(
    this: &mut ExplorerView,
    input: ActiveTextInput,
    event: &MouseUpEvent,
    window: &mut Window,
    cx: &mut Context<ExplorerView>,
) {
    let origin = if this.shared_chrome_hosted && input != ActiveTextInput::Rename {
        event.position
    } else {
        local_context_menu_origin(event.position, this.view_origin)
    };
    this.open_text_context_menu(input, origin, window, cx);
}

fn open_current_folder_context_menu_from_event(
    this: &mut ExplorerView,
    event: &MouseUpEvent,
    window: &mut Window,
    cx: &mut Context<ExplorerView>,
) {
    let can_paste = super::clipboard::clipboard_can_paste(cx);
    let origin = local_context_menu_origin(event.position, this.view_origin);
    if this.open_folder_context_menu(origin, can_paste, window, cx) {
        cx.notify();
    }
    cx.stop_propagation();
}

fn open_entry_context_menu_from_event(
    this: &mut ExplorerView,
    event: &MouseUpEvent,
    entry: &FileEntry,
    window: &mut Window,
    cx: &mut Context<ExplorerView>,
) {
    this.set_hovered_entry(entry);
    let origin = local_context_menu_origin(event.position, this.view_origin);
    if this.open_entry_context_menu(origin, entry, window, cx) {
        cx.notify();
    }
    cx.stop_propagation();
}

fn open_selected_entries_context_menu_from_event(
    this: &mut ExplorerView,
    event: &MouseUpEvent,
    window: &mut Window,
    cx: &mut Context<ExplorerView>,
) {
    let origin = local_context_menu_origin(event.position, this.view_origin);
    if this.open_selected_entries_context_menu(origin, window, cx) {
        cx.notify();
    }
    cx.stop_propagation();
}

fn open_sidebar_context_menu_from_event(
    this: &mut ExplorerView,
    event: &MouseUpEvent,
    path: PathBuf,
    row_id: usize,
    configured_index: Option<usize>,
    hide_item: Option<crate::settings::SidebarHiddenItem>,
    open_icon_kind: Option<DirectoryKind>,
    can_eject: bool,
    window: &mut Window,
    cx: &mut Context<ExplorerView>,
) {
    let origin = if this.shared_chrome_hosted {
        event.position
    } else {
        local_context_menu_origin(event.position, this.view_origin)
    };
    if this.open_sidebar_context_menu(
        origin,
        path,
        row_id,
        configured_index,
        hide_item,
        open_icon_kind,
        can_eject,
        window,
        cx,
    ) {
        cx.notify();
    }
    cx.stop_propagation();
}

fn add_entry_primary_click(
    element: gpui::Stateful<Div>,
    entry: FileEntry,
    target: EntryClickTarget,
    cx: &mut Context<ExplorerView>,
) -> gpui::Stateful<Div> {
    element.on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
        if !is_normal_entry_click(event) {
            cx.stop_propagation();
            return;
        }

        this.close_context_menu();
        this.clear_details_name_whitespace_press();
        if this.suppress_next_click() {
            this.cancel_pending_click_rename();
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if target == EntryClickTarget::Row
            && !this.commit_active_rename_before_interaction(window, cx)
        {
            cx.stop_propagation();
            cx.notify();
            return;
        }

        if is_mouse_entry_click(event) {
            this.set_hovered_entry(&entry);
        }

        let click_count = this.normalize_entry_click_count(&entry, event.click_count());
        if is_alt_entry_double_click(event, click_count) {
            this.handle_entry_properties_click(&entry, selection_modifiers_for_click(event));
            this.open_selected_properties(window, cx);
            cx.stop_propagation();
            cx.notify();
            return;
        }

        let directory_open_mode = directory_open_mode_for_entry_click(event, click_count);
        let action = match target {
            EntryClickTarget::Row => this.handle_entry_click_with_watcher_and_directory_mode(
                &entry,
                click_count,
                selection_modifiers_for_click(event),
                directory_open_mode,
                cx,
            ),
            EntryClickTarget::Name => this.handle_entry_name_click(
                &entry,
                click_count,
                selection_modifiers_for_click(event),
                directory_open_mode,
                window,
                cx,
            ),
        };
        if let Some(action) = action {
            this.perform_entry_action(action, window, cx);
        }
        cx.stop_propagation();
        cx.notify();
    }))
}

fn add_entry_mouse_down_selection(
    element: gpui::Stateful<Div>,
    entry: FileEntry,
    cx: &mut Context<ExplorerView>,
) -> gpui::Stateful<Div> {
    element.on_mouse_down(
        MouseButton::Left,
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            this.close_context_menu();
            if !this.commit_active_rename_before_interaction(window, cx) {
                cx.stop_propagation();
                cx.notify();
                return;
            }

            this.set_hovered_entry(&entry);
            this.apply_entry_mouse_down_selection(
                &entry,
                SelectionModifiers::from_gpui(event.modifiers),
            );
            cx.stop_propagation();
            cx.notify();
        }),
    )
}

fn add_entry_hover_preview(
    element: gpui::Stateful<Div>,
    entry: FileEntry,
    cx: &mut Context<ExplorerView>,
) -> gpui::Stateful<Div> {
    #[cfg(feature = "benchmarks")]
    let element = crate::performance::ui::track_entry_bounds(element, &entry.path);
    let move_entry = entry.clone();
    element
        .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
            let changed = if event.pressed_button.is_some() {
                this.cancel_video_hover_preview(cx);
                this.cancel_text_hover_preview();
                this.clear_image_hover_preview()
            } else {
                this.update_image_hover_preview(&move_entry, event.position, event.modifiers.alt)
            };
            if changed {
                cx.notify();
            }
        }))
        .on_hover(cx.listener(move |this, hovered: &bool, window, cx| {
            if !*hovered
                && !this
                    .preview_geometry
                    .interactive_epub
                    .is_some_and(|bounds| bounds.contains(&window.mouse_position()))
                && this.clear_image_hover_preview_for_entry(&entry)
            {
                this.cancel_video_hover_preview(cx);
                this.cancel_text_hover_preview();
                cx.notify();
            }
        }))
}

fn add_entry_context_menu(
    element: gpui::Stateful<Div>,
    entry: FileEntry,
    target: EntryContextMenuTarget,
    cx: &mut Context<ExplorerView>,
) -> gpui::Stateful<Div> {
    element.on_mouse_up(
        MouseButton::Right,
        cx.listener(move |this, event: &MouseUpEvent, window, cx| match target {
            EntryContextMenuTarget::WholeEntry => {
                open_entry_context_menu_from_event(this, event, &entry, window, cx);
            }
            EntryContextMenuTarget::NameCell => {
                let clicked_index = this.entry_index_by_path(&entry.path);
                if clicked_index.is_some_and(|ix| this.entry_is_selected(ix)) {
                    open_entry_context_menu_from_event(this, event, &entry, window, cx);
                } else {
                    open_current_folder_context_menu_from_event(this, event, window, cx);
                }
            }
        }),
    )
}

fn add_entry_middle_click(
    element: gpui::Stateful<Div>,
    entry: FileEntry,
    cx: &mut Context<ExplorerView>,
) -> gpui::Stateful<Div> {
    element.on_mouse_down(
        MouseButton::Middle,
        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
            if !this.commit_active_rename_before_interaction(window, cx) {
                cx.stop_propagation();
                cx.notify();
                return;
            }

            this.set_hovered_entry(&entry);
            if let Some(path) = this
                .handle_entry_middle_click(&entry, SelectionModifiers::from_gpui(event.modifiers))
            {
                this.open_archive_targets(
                    vec![(path, super::archive_fs::is_archive_entry(&entry))],
                    true,
                    cx,
                );
            }
            cx.stop_propagation();
            cx.notify();
        }),
    )
}

fn add_selected_entry_drag(
    element: gpui::Stateful<Div>,
    can_start: bool,
    ix: usize,
    entity: Entity<ExplorerView>,
) -> gpui::Stateful<Div> {
    if !can_start {
        return element;
    }

    let factory_entity = entity.clone();
    element.on_drag_with_external_paths_callback_factory(
        move |_, cx| {
            let dragged = factory_entity.update(cx, |this, _| {
                this.can_start_item_drag_for_index(ix)
                    .then(|| this.dragged_entries_for_index(ix))
                    .flatten()
            })?;
            let external_paths = dragged.external_paths();
            let completion_callback = external_paths_drag_completion_callback(
                factory_entity.clone(),
                dragged.paths.clone(),
            );
            Some((dragged, external_paths, completion_callback))
        },
        {
            let entity = entity.clone();
            move |dragged: &DraggedEntries, cursor_offset, _, cx| {
                entity.update(cx, |this, _| {
                    this.mouse_down_entry_selection = None;
                    this.cancel_mouse_selection_drag();
                });
                let font = entity.read(cx).font.clone();
                cx.new(|_| DragPreview::new(dragged, cursor_offset, font))
            }
        },
    )
}

fn add_individual_entry_drag(
    element: gpui::Stateful<Div>,
    can_start: bool,
    ix: usize,
    entity: Entity<ExplorerView>,
) -> gpui::Stateful<Div> {
    if !can_start {
        return element;
    }

    let factory_entity = entity.clone();
    element.on_drag_with_external_paths_callback_factory(
        move |_, cx| {
            let dragged = factory_entity.update(cx, |this, _| {
                (this.mouse_selection_drag.is_none() && this.entries.get(ix).is_some())
                    .then(|| this.dragged_entry_for_index(ix))
                    .flatten()
            })?;
            let external_paths = dragged.external_paths();
            let completion_callback = external_paths_drag_completion_callback(
                factory_entity.clone(),
                dragged.paths.clone(),
            );
            Some((dragged, external_paths, completion_callback))
        },
        move |dragged: &DraggedEntries, cursor_offset, _, cx| {
            entity.update(cx, |this, _| {
                this.begin_individual_item_drag(dragged);
            });
            let font = entity.read(cx).font.clone();
            cx.new(|_| DragPreview::new(dragged, cursor_offset, font))
        },
    )
}

fn external_paths_drag_completion_callback(
    entity: Entity<ExplorerView>,
    paths: Vec<PathBuf>,
) -> ExternalPathsDragCallback {
    Box::new(move |result, cx| {
        entity.update(cx, |this, cx| {
            this.complete_external_paths_drag(&paths, result, cx);
        });
    })
}

fn add_drop_handlers(
    element: gpui::Stateful<Div>,
    destination: DropDestination,
    highlights_target: bool,
    entity: Entity<ExplorerView>,
    cx: &mut Context<ExplorerView>,
) -> gpui::Stateful<Div> {
    let element = element
        .on_drag_move::<DraggedEntries>({
            let destination = destination.clone();
            let entity = entity.clone();
            move |event: &DragMoveEvent<DraggedEntries>, window, cx| {
                update_drag_cursor_if_hovered(&entity, event, &destination, window, cx);
            }
        })
        .on_drag_move::<ExternalPaths>({
            let destination = destination.clone();
            let entity = entity.clone();
            move |event: &DragMoveEvent<ExternalPaths>, window, cx| {
                update_drag_cursor_if_hovered(&entity, event, &destination, window, cx);
            }
        })
        .can_drop({
            let destination = destination.clone();
            let entity = entity.clone();
            move |dragged_value, window, cx| {
                entity.update(cx, |this, _| {
                    this.can_drop_value_nonblocking(dragged_value, &destination, window.modifiers())
                })
            }
        });

    let element = if highlights_target {
        element
            .drag_over::<DraggedEntries>(|style, _, _, _| {
                style.bg(rgb(0xe5f3ff)).border_color(rgb(0x0078d7))
            })
            .drag_over::<ExternalPaths>(|style, _, _, _| {
                style.bg(rgb(0xe5f3ff)).border_color(rgb(0x0078d7))
            })
    } else {
        element
            .drag_over::<DraggedEntries>(|style, _, _, _| style.bg(rgb(0xf7fbff)))
            .drag_over::<ExternalPaths>(|style, _, _, _| style.bg(rgb(0xf7fbff)))
    };

    element
        .on_drop(cx.listener({
            let destination = destination.clone();
            move |this, dragged: &DraggedEntries, window, cx| {
                this.clear_drop_indicator();
                this.drop_internal_entries_and_open_dialog(
                    dragged,
                    destination.clone(),
                    window.modifiers(),
                    cx,
                );
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .on_drop(cx.listener({
            let destination = destination.clone();
            move |this, paths: &ExternalPaths, window, cx| {
                this.clear_drop_indicator();
                this.drop_external_payload_and_open_dialog(
                    paths,
                    destination.clone(),
                    window.modifiers(),
                    window,
                    cx,
                );
                cx.stop_propagation();
                cx.notify();
            }
        }))
}

fn add_current_folder_drop_handlers(
    element: gpui::Stateful<Div>,
    target: CurrentFolderClickTarget,
    cx: &mut Context<ExplorerView>,
) -> gpui::Stateful<Div> {
    let entity = cx.entity();
    add_drop_handlers(
        element,
        DropDestination::CurrentDirectory,
        false,
        entity,
        cx,
    )
    .on_mouse_up(
        MouseButton::Right,
        cx.listener(|this, event: &MouseUpEvent, window, cx| {
            open_current_folder_context_menu_from_event(this, event, window, cx);
        }),
    )
    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
        if !event.standard_click() {
            cx.stop_propagation();
            return;
        }

        match target {
            CurrentFolderClickTarget::Background => {
                this.cancel_pending_transfer_reveal();
                this.close_context_menu();
                if this.suppress_next_click() {
                    this.cancel_pending_click_rename();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }

                if !this.commit_active_rename_before_interaction(window, cx) {
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }

                this.clear_selection();
                this.clear_hovered_entry();
                this.close_context_menu();
            }
            CurrentFolderClickTarget::EmptyFolder => {
                this.cancel_pending_transfer_reveal();
                this.close_context_menu();
                if this.commit_active_rename_before_interaction(window, cx) {
                    this.clear_selection();
                    this.clear_hovered_entry();
                }
            }
        }
        cx.stop_propagation();
        cx.notify();
    }))
}

fn bin_action_button(
    id: &'static str,
    label: &'static str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .flex_shrink_0()
        .child(utility_text_button_base(
            id,
            None,
            Some(label),
            false,
            false,
            enabled,
            on_click,
        ))
        .into_any_element()
}

fn utility_dropdown_button(
    id: &'static str,
    left_icon: Option<AnyElement>,
    label: Option<&'static str>,
    is_open: bool,
    enabled: bool,
    menu_bounds: Option<&Rc<UtilityMenuBounds>>,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    utility_text_button_base(id, left_icon, label, is_open, true, enabled, on_click)
        .when(label.is_none(), |button| {
            button.tooltip(explorer_tooltip("See more"))
        })
        .when_some(
            menu_bounds.filter(|_| is_open && enabled),
            |button, bounds| {
                let bounds = bounds.clone();
                button.relative().child(
                    canvas(
                        move |trigger, window, _| {
                            let trigger = trigger.intersect(&window.content_mask().bounds);
                            bounds.trigger.set((!trigger.is_empty()).then_some(trigger));
                        },
                        |_, _, _, _| {},
                    )
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full(),
                )
            },
        )
        .into_any_element()
}

fn utility_action_button(
    id: &'static str,
    left_icon: Option<AnyElement>,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    utility_text_button_base(id, left_icon, Some(label), false, false, true, on_click)
        .into_any_element()
}

fn utility_text_button_base(
    id: &'static str,
    left_icon: Option<AnyElement>,
    label: Option<&'static str>,
    is_open: bool,
    show_chevron: bool,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .flex_row()
        .items_center()
        .justify_center()
        .px(px(8.0))
        .h(px(UTILITY_BUTTON_HEIGHT))
        .flex_shrink_0()
        .gap(px(6.0))
        .rounded(px(4.0))
        .cursor_default()
        .bg(if is_open {
            rgb(0xe5f3ff)
        } else {
            rgb(0xf8f8f8)
        })
        .when(enabled, |this| {
            this.hover(|style| style.bg(rgb(NAV_BUTTON_HOVER_BG)))
                .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
                .on_click(on_click)
        })
        .when(!enabled, |this| this.opacity(0.4))
        .when_some(left_icon, |this, icon| this.child(icon))
        .when_some(label, |this, label| {
            this.child(
                div()
                    .text_size(px(12.0))
                    .text_color(rgb(0x1f1f1f))
                    .child(label),
            )
        })
        .when(show_chevron && label.is_some(), |this| {
            this.child(
                div()
                    .font(nav_icon_font())
                    .text_size(px(7.0))
                    .mt(px(2.0))
                    .text_color(rgb(0x505050))
                    .child(UTILITY_ICON_CHEVRON_DOWN),
            )
        })
}

fn utility_icon_button(
    id: &'static str,
    icon: Arc<Image>,
    tooltip: &'static str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .items_center()
        .justify_center()
        .w(px(UTILITY_ICON_BUTTON_SIZE))
        .h(px(UTILITY_ICON_BUTTON_SIZE))
        .flex_shrink_0()
        .rounded(px(4.0))
        .cursor_default()
        .when(enabled, |this| {
            this.hover(|style| style.bg(rgb(NAV_BUTTON_HOVER_BG)))
                .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
                .on_click(on_click)
        })
        .tooltip(explorer_tooltip(tooltip))
        .child(
            gpui::img(icon)
                .w(px(16.0))
                .h(px(16.0))
                .when(enabled && id == "utility-properties", |this| {
                    this.opacity(0.75)
                })
                .when(!enabled, |this| this.opacity(0.4)),
        )
        .into_any_element()
}

fn utility_separator() -> Div {
    div()
        .h(px(22.0))
        .w(px(1.0))
        .mx(px(0.0))
        .flex_shrink_0()
        .bg(rgb(0xd8d8d8))
}

fn utility_dropdown() -> Div {
    div()
        .debug_selector(|| "utility-menu".into())
        .w(px(UTILITY_MENU_WIDTH))
        .py(px(4.0))
        .rounded(px(6.0))
        .bg(rgb(0xffffff))
        .border_1()
        .border_color(rgb(0xd8d8d8))
        .shadow_md()
        .occlude()
}

fn utility_menu_separator() -> Div {
    div()
        .h(px(9.0))
        .mx(px(10.0))
        .flex()
        .items_center()
        .child(div().h(px(1.0)).w_full().bg(rgb(0xe5e5e5)))
}

fn context_menu_dropdown(width: f32) -> Div {
    div()
        .debug_selector(|| "context-menu".to_owned())
        .w(px(width))
        .rounded(px(6.0))
        .bg(rgb(0xffffff))
        .border(px(CONTEXT_MENU_BORDER_WIDTH))
        .border_color(rgb(0xd8d8d8))
        .shadow_md()
        .occlude()
        .on_any_mouse_down(|_, _, cx| {
            cx.stop_propagation();
        })
}

fn render_context_menu_level(
    items: &[ContextMenuItem],
    hovered_path: &[usize],
    path_prefix: Vec<usize>,
    origin: (f32, f32),
    window_size: (f32, f32),
    window: &Window,
    cx: &mut Context<ExplorerView>,
    elements: &mut Vec<AnyElement>,
    native_file_icon: Option<&Arc<gpui::RenderImage>>,
    native_path_icons: &HashMap<PathBuf, Arc<gpui::RenderImage>>,
    url_icon_paths: &HashMap<String, PathBuf>,
) {
    let menu_width = context_menu_width(items, window);
    let menu_height = context_menu_height(items);
    let (left, top) = clamped_context_menu_origin(origin, (menu_width, menu_height), window_size);
    let mut menu = context_menu_dropdown(menu_width)
        .absolute()
        .left(px(left))
        .top(px(top));
    let mut active_submenu = None;

    for (index, item) in items.iter().enumerate() {
        let mut path = path_prefix.clone();
        path.push(index);

        if let ContextMenuItem::Submenu { children, .. } = item
            && context_menu_path_is_active(hovered_path, &path)
        {
            active_submenu = Some((children.as_slice(), path.clone(), index));
        }

        menu = menu.child(render_context_menu_item(
            item,
            path,
            hovered_path,
            cx,
            native_file_icon,
            native_path_icons,
            url_icon_paths,
        ));
    }

    elements.push(menu.into_any_element());

    if let Some((children, child_path, index)) = active_submenu {
        let child_origin = context_submenu_origin(
            (left, top),
            menu_width,
            &items[..index],
            context_menu_width(children, window),
            window_size.0,
        );

        render_context_menu_level(
            children,
            hovered_path,
            child_path,
            child_origin,
            window_size,
            window,
            cx,
            elements,
            native_file_icon,
            native_path_icons,
            url_icon_paths,
        );
    }
}

fn render_context_menu_item(
    item: &ContextMenuItem,
    path: Vec<usize>,
    hovered_path: &[usize],
    cx: &mut Context<ExplorerView>,
    native_file_icon: Option<&Arc<gpui::RenderImage>>,
    native_path_icons: &HashMap<PathBuf, Arc<gpui::RenderImage>>,
    url_icon_paths: &HashMap<String, PathBuf>,
) -> AnyElement {
    let visually_active = context_menu_item_is_visually_active(item, hovered_path, &path);

    match item {
        ContextMenuItem::Action {
            id,
            icon,
            label,
            command,
            enabled,
        } => context_menu_action_row(
            id,
            icon.clone(),
            label,
            command.clone(),
            *enabled,
            path,
            visually_active,
            cx,
            native_file_icon,
            native_path_icons,
            url_icon_paths,
        ),
        ContextMenuItem::Submenu {
            id, icon, label, ..
        } => context_menu_submenu_row(
            id,
            icon.clone(),
            label,
            path,
            visually_active,
            cx,
            native_file_icon,
            native_path_icons,
            url_icon_paths,
        ),
        ContextMenuItem::Separator => context_menu_separator().into_any_element(),
        ContextMenuItem::Detail {
            label,
            value,
            icon_slot,
        } => context_menu_detail_row(
            label,
            value,
            *icon_slot,
            path,
            visually_active,
            cx,
            native_path_icons,
            url_icon_paths,
        ),
    }
}

fn context_menu_action_row(
    id: &str,
    icon: Option<ContextMenuIcon>,
    label: &str,
    command: ContextMenuCommand,
    enabled: bool,
    path: Vec<usize>,
    visually_active: bool,
    cx: &mut Context<ExplorerView>,
    native_file_icon: Option<&Arc<gpui::RenderImage>>,
    native_path_icons: &HashMap<PathBuf, Arc<gpui::RenderImage>>,
    url_icon_paths: &HashMap<String, PathBuf>,
) -> AnyElement {
    context_menu_row_base(
        id,
        icon,
        ContextMenuIconSlot::Reserve,
        path,
        visually_active,
        cx,
        native_file_icon,
        native_path_icons,
        url_icon_paths,
    )
    .child(context_menu_label(label, true))
    .when(!enabled, |this| this.opacity(0.45))
    .when(enabled, |this| {
        this.on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
            this.execute_context_menu_command(command.clone(), window, cx);
            cx.stop_propagation();
            cx.notify();
        }))
    })
    .child(context_menu_trailing_slot(None))
    .into_any_element()
}

fn context_menu_submenu_row(
    id: &str,
    icon: Option<ContextMenuIcon>,
    label: &str,
    path: Vec<usize>,
    visually_active: bool,
    cx: &mut Context<ExplorerView>,
    native_file_icon: Option<&Arc<gpui::RenderImage>>,
    native_path_icons: &HashMap<PathBuf, Arc<gpui::RenderImage>>,
    url_icon_paths: &HashMap<String, PathBuf>,
) -> AnyElement {
    context_menu_row_base(
        id,
        icon,
        ContextMenuIconSlot::Reserve,
        path,
        visually_active,
        cx,
        native_file_icon,
        native_path_icons,
        url_icon_paths,
    )
    .child(context_menu_label(label, true))
    .child(context_menu_trailing_slot(Some(CONTEXT_MENU_CHEVRON)))
    .into_any_element()
}

fn context_menu_detail_row(
    label: &'static str,
    value: &str,
    icon_slot: ContextMenuIconSlot,
    path: Vec<usize>,
    visually_active: bool,
    cx: &mut Context<ExplorerView>,
    native_path_icons: &HashMap<PathBuf, Arc<gpui::RenderImage>>,
    url_icon_paths: &HashMap<String, PathBuf>,
) -> AnyElement {
    let id = match label {
        "Created" => "context-menu-created",
        "Modified" => "context-menu-modified",
        _ => "context-menu-detail",
    };

    context_menu_row_base(
        id,
        None,
        icon_slot,
        path,
        visually_active,
        cx,
        None,
        native_path_icons,
        url_icon_paths,
    )
    .child(context_menu_label(label, false))
    .child(
        div()
            .debug_selector(|| "context-menu-detail-value".to_owned())
            .ml(px(CONTEXT_MENU_DETAIL_VALUE_LEFT_MARGIN))
            .min_w(px(0.0))
            .flex_1()
            .truncate()
            .text_align(TextAlign::Right)
            .text_size(px(CONTEXT_MENU_TEXT_SIZE))
            .text_color(rgb(0x595959))
            .opacity(0.8)
            .child(SharedString::from(value.to_owned())),
    )
    .into_any_element()
}

fn context_menu_row_base(
    id: &str,
    icon: Option<ContextMenuIcon>,
    icon_slot: ContextMenuIconSlot,
    path: Vec<usize>,
    visually_active: bool,
    cx: &mut Context<ExplorerView>,
    native_file_icon: Option<&Arc<gpui::RenderImage>>,
    native_path_icons: &HashMap<PathBuf, Arc<gpui::RenderImage>>,
    url_icon_paths: &HashMap<String, PathBuf>,
) -> gpui::Stateful<Div> {
    let id = id.to_owned();
    div()
        .id(SharedString::from(id.clone()))
        .debug_selector(move || id.clone())
        .flex()
        .flex_row()
        .items_center()
        .h(px(CONTEXT_MENU_ROW_HEIGHT))
        .mx(px(CONTEXT_MENU_ROW_OUTER_HORIZONTAL_PADDING / 2.0))
        .px(px(CONTEXT_MENU_ROW_INNER_HORIZONTAL_PADDING / 2.0))
        .gap(px(CONTEXT_MENU_ROW_CHILD_GAP))
        .cursor_default()
        .when(visually_active, |this| this.bg(rgb(0xe5f3ff)))
        .on_hover(cx.listener(move |this, hovered: &bool, _, cx| {
            if *hovered {
                this.set_context_menu_hovered_path(path.clone());
                cx.notify();
            }
        }))
        .when(icon_slot == ContextMenuIconSlot::Reserve, |this| {
            this.child(context_menu_icon_slot(
                icon,
                native_file_icon,
                native_path_icons,
                url_icon_paths,
                cx,
            ))
        })
}

fn context_menu_label(label: &str, flexible: bool) -> Div {
    div()
        .when(flexible, |this| this.flex_1().min_w(px(0.0)))
        .when(!flexible, |this| this.flex_shrink_0())
        .truncate()
        .text_size(px(CONTEXT_MENU_TEXT_SIZE))
        .text_color(rgb(0x1f1f1f))
        .child(SharedString::from(label.to_owned()))
}

fn context_menu_width(items: &[ContextMenuItem], window: &Window) -> f32 {
    let natural_width = items
        .iter()
        .map(|item| context_menu_item_width(item, window))
        .fold(0.0, f32::max);

    context_menu_width_for_natural_width(natural_width)
}

fn context_menu_width_for_natural_width(natural_width: f32) -> f32 {
    natural_width
        .max(CONTEXT_MENU_MIN_WIDTH)
        .min(CONTEXT_MENU_MAX_WIDTH)
}

fn context_menu_item_width(item: &ContextMenuItem, window: &Window) -> f32 {
    match item {
        ContextMenuItem::Action { label, .. } => {
            context_menu_action_width_for_text_width(context_menu_text_width(label, window))
        }
        ContextMenuItem::Submenu { label, .. } => {
            context_menu_action_width_for_text_width(context_menu_text_width(label, window))
        }
        ContextMenuItem::Detail {
            label,
            value,
            icon_slot,
        } => context_menu_detail_width_for_text_widths(
            context_menu_text_width(label, window),
            context_menu_text_width(value, window),
            *icon_slot,
        ),
        ContextMenuItem::Separator => 0.0,
    }
}

fn context_menu_action_width_for_text_width(text_width: f32) -> f32 {
    context_menu_row_horizontal_chrome(ContextMenuIconSlot::Reserve, 2)
        + text_width
        + CONTEXT_MENU_TRAILING_SLOT_WIDTH
}

fn context_menu_detail_width_for_text_widths(
    label_width: f32,
    value_width: f32,
    icon_slot: ContextMenuIconSlot,
) -> f32 {
    context_menu_row_horizontal_chrome(icon_slot, 2)
        + label_width
        + CONTEXT_MENU_DETAIL_VALUE_LEFT_MARGIN
        + value_width
}

fn context_menu_row_horizontal_chrome(icon_slot: ContextMenuIconSlot, child_count: usize) -> f32 {
    let (icon_width, total_child_count) = match icon_slot {
        ContextMenuIconSlot::Reserve => (CONTEXT_MENU_ICON_SLOT_SIZE, child_count + 1),
        ContextMenuIconSlot::Collapse => (0.0, child_count),
    };
    let child_gaps = total_child_count.saturating_sub(1) as f32 * CONTEXT_MENU_ROW_CHILD_GAP;

    CONTEXT_MENU_ROW_OUTER_HORIZONTAL_PADDING
        + CONTEXT_MENU_ROW_INNER_HORIZONTAL_PADDING
        + CONTEXT_MENU_BORDER_WIDTH * 2.0
        + child_gaps
        + icon_width
}

fn context_menu_text_width(text: &str, window: &Window) -> f32 {
    if text.is_empty() {
        return 0.0;
    }

    let style = window.text_style();
    let run = TextRun {
        len: text.len(),
        font: style.font(),
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };

    f32::from(
        window
            .text_system()
            .layout_line(text, px(CONTEXT_MENU_TEXT_SIZE), &[run], None)
            .width
            .ceil(),
    )
}

fn context_menu_separator() -> Div {
    div()
        .h(px(CONTEXT_MENU_SEPARATOR_HEIGHT))
        .mx(px(10.0))
        .flex()
        .items_center()
        .child(div().h(px(1.0)).w_full().bg(rgb(0xe5e5e5)))
}

fn context_menu_icon_slot(
    icon: Option<ContextMenuIcon>,
    native_file_icon: Option<&Arc<gpui::RenderImage>>,
    native_path_icons: &HashMap<PathBuf, Arc<gpui::RenderImage>>,
    url_icon_paths: &HashMap<String, PathBuf>,
    cx: &mut Context<ExplorerView>,
) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(CONTEXT_MENU_ICON_SLOT_SIZE))
        .h(px(CONTEXT_MENU_ICON_SLOT_SIZE))
        .flex_shrink_0()
        .when_some(
            icon.and_then(|icon| {
                context_menu_icon_element(
                    icon,
                    native_file_icon,
                    native_path_icons,
                    url_icon_paths,
                    cx,
                )
            }),
            |this, icon| this.child(icon),
        )
}

fn context_menu_icon_element(
    icon: ContextMenuIcon,
    native_file_icon: Option<&Arc<gpui::RenderImage>>,
    native_path_icons: &HashMap<PathBuf, Arc<gpui::RenderImage>>,
    url_icon_paths: &HashMap<String, PathBuf>,
    cx: &mut Context<ExplorerView>,
) -> Option<AnyElement> {
    Some(match icon {
        ContextMenuIcon::Check => utility_menu_glyph_icon(UTILITY_ICON_CHECK).into_any_element(),
        ContextMenuIcon::Cut => gpui::img(CUT_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Copy => gpui::img(COPY_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::CopyAsPath => gpui::img(COPY_AS_PATH_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Paste => gpui::img(PASTE_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Delete => gpui::img(DELETE_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Rename => gpui::img(RENAME_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::New => gpui::img(NEW_ITEM_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Properties => gpui::img(PROPERTIES_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::RunElevated => gpui::img(RUN_ELEVATED_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Compress => gpui::img(ARCHIVE_FILE_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Extract => gpui::img(EXTRACT_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Mount => gpui::img(MOUNT_DISC_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::File => file_icon_sized(CONTEXT_MENU_ICON_SIZE).into_any_element(),
        ContextMenuIcon::NativeFile => native_file_icon
            .map(|icon| image_icon(icon.clone(), CONTEXT_MENU_ICON_SIZE, CONTEXT_MENU_ICON_SIZE))
            .unwrap_or_else(|| file_icon_sized(CONTEXT_MENU_ICON_SIZE).into_any_element()),
        ContextMenuIcon::Folder => folder_icon_sized(CONTEXT_MENU_ICON_SIZE).into_any_element(),
        ContextMenuIcon::FolderKind(kind) => kind
            .map(|kind| directory_kind_icon_sized(kind, CONTEXT_MENU_ICON_SIZE))
            .unwrap_or_else(|| folder_icon_sized(CONTEXT_MENU_ICON_SIZE).into_any_element()),
        ContextMenuIcon::FolderKindForPath { path, kind } => {
            if matches!(kind, Some(DirectoryKind::Drive))
                && super::portable_devices::is_portable_path(&path)
            {
                portable_device_icon_sized(CONTEXT_MENU_ICON_SIZE).into_any_element()
            } else if matches!(kind, Some(DirectoryKind::DriveWsl)) {
                drive_wsl_icon_sized_for_path(&path, CONTEXT_MENU_ICON_SIZE)
            } else if matches!(kind, Some(DirectoryKind::Drive)) && drive_root_is_ejectable(&path) {
                drive_disc_icon_sized_for_path(&path, CONTEXT_MENU_ICON_SIZE)
            } else {
                kind.map(|kind| directory_kind_icon_sized(kind, CONTEXT_MENU_ICON_SIZE))
                    .unwrap_or_else(|| folder_icon_sized(CONTEXT_MENU_ICON_SIZE).into_any_element())
            }
        }
        ContextMenuIcon::ImagePath(path) => {
            context_menu_image_path_icon(path, ContextMenuIconImageFallback::None, cx)
        }
        ContextMenuIcon::ImagePathWithExecutableFallback(path) => {
            context_menu_image_path_icon(path, ContextMenuIconImageFallback::Executable, cx)
        }
        ContextMenuIcon::ImageUrl(url) => url_icon_paths
            .get(&url)
            .map(|path| {
                context_menu_image_path_icon(path.clone(), ContextMenuIconImageFallback::None, cx)
            })
            .unwrap_or_else(|| div().into_any_element()),
        ContextMenuIcon::ImageUrlWithExecutableFallback(url) => url_icon_paths
            .get(&url)
            .map(|path| {
                context_menu_image_path_icon(
                    path.clone(),
                    ContextMenuIconImageFallback::Executable,
                    cx,
                )
            })
            .unwrap_or_else(|| executable_icon_sized(CONTEXT_MENU_ICON_SIZE).into_any_element()),
        ContextMenuIcon::NativePath(path) => native_path_icons
            .get(&path)
            .map(|icon| image_icon(icon.clone(), CONTEXT_MENU_ICON_SIZE, CONTEXT_MENU_ICON_SIZE))
            .unwrap_or_else(|| executable_icon_sized(CONTEXT_MENU_ICON_SIZE).into_any_element()),
        ContextMenuIcon::NativePathOptional(path) => native_path_icons
            .get(&path)
            .map(|icon| image_icon(icon.clone(), CONTEXT_MENU_ICON_SIZE, CONTEXT_MENU_ICON_SIZE))
            .unwrap_or_else(|| div().into_any_element()),
        ContextMenuIcon::NewTab => gpui::img(NEW_TAB_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::OpenWith => gpui::img(OPEN_WITH_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::OpenLocation => gpui::img(SHORTCUT_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Eject => gpui::img(EJECT_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
        ContextMenuIcon::Unpin => gpui::img(FAVORITE_PIN_REMOVE_ICON.clone())
            .w(px(CONTEXT_MENU_ICON_SIZE))
            .h(px(CONTEXT_MENU_ICON_SIZE))
            .into_any_element(),
    })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ContextMenuIconImageFallback {
    None,
    Executable,
}

fn context_menu_image_path_icon(
    path: PathBuf,
    fallback: ContextMenuIconImageFallback,
    cx: &mut Context<ExplorerView>,
) -> AnyElement {
    let owner = cx.entity().downgrade();
    gpui::img(super::resource_images::source(path.into(), owner, cx))
        .w(px(CONTEXT_MENU_ICON_SIZE))
        .h(px(CONTEXT_MENU_ICON_SIZE))
        .with_fallback(move || match fallback {
            ContextMenuIconImageFallback::None => div().into_any_element(),
            ContextMenuIconImageFallback::Executable => {
                executable_icon_sized(CONTEXT_MENU_ICON_SIZE).into_any_element()
            }
        })
        .into_any_element()
}

fn collect_context_menu_native_paths(items: &[ContextMenuItem], paths: &mut Vec<PathBuf>) {
    for item in items {
        match item {
            ContextMenuItem::Action {
                icon:
                    Some(
                        ContextMenuIcon::NativePath(path)
                        | ContextMenuIcon::NativePathOptional(path),
                    ),
                ..
            } => paths.push(path.clone()),
            ContextMenuItem::Submenu { icon, children, .. } => {
                if let Some(
                    ContextMenuIcon::NativePath(path) | ContextMenuIcon::NativePathOptional(path),
                ) = icon
                {
                    paths.push(path.clone());
                }
                collect_context_menu_native_paths(children, paths);
            }
            _ => {}
        }
    }
}

fn collect_context_menu_url_icons(items: &[ContextMenuItem], urls: &mut Vec<String>) {
    for item in items {
        match item {
            ContextMenuItem::Action {
                icon:
                    Some(
                        ContextMenuIcon::ImageUrl(url)
                        | ContextMenuIcon::ImageUrlWithExecutableFallback(url),
                    ),
                ..
            } => urls.push(url.clone()),
            ContextMenuItem::Submenu { icon, children, .. } => {
                if let Some(
                    ContextMenuIcon::ImageUrl(url)
                    | ContextMenuIcon::ImageUrlWithExecutableFallback(url),
                ) = icon
                {
                    urls.push(url.clone());
                }
                collect_context_menu_url_icons(children, urls);
            }
            _ => {}
        }
    }
}

fn context_menu_trailing_slot(glyph: Option<&'static str>) -> Div {
    div()
        .ml_auto()
        .flex()
        .items_center()
        .justify_center()
        .w(px(CONTEXT_MENU_TRAILING_SLOT_WIDTH))
        .h(px(16.0))
        .flex_shrink_0()
        .font(nav_icon_font())
        .text_size(px(12.0))
        .text_color(rgb(0x1f1f1f))
        .when_some(glyph, |this, glyph| this.child(glyph))
}

fn utility_menu_row(
    id: &'static str,
    icon: Option<AnyElement>,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    utility_menu_row_base(id, icon, label, true, on_click).into_any_element()
}

fn utility_menu_row_base(
    id: &'static str,
    icon: Option<AnyElement>,
    label: &'static str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::Stateful<Div> {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .flex_row()
        .items_center()
        .h(px(UTILITY_MENU_ROW_HEIGHT))
        .mx(px(4.0))
        .px(px(8.0))
        .gap(px(8.0))
        .rounded(px(4.0))
        // GPUI includes both edges, so the lower row owns the shared pixel.
        .occlude()
        .cursor_default()
        .when(enabled, |row| {
            row.hover(|style| style.bg(rgb(0xe5f3ff)))
                .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
                .on_click(on_click)
        })
        .when(!enabled, |row| row.opacity(0.4))
        .child(utility_menu_icon_slot(icon))
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(12.0))
                .text_color(rgb(0x1f1f1f))
                .child(label),
        )
}

fn utility_menu_image_icon(icon: Arc<Image>) -> AnyElement {
    gpui::img(icon).w(px(16.0)).h(px(16.0)).into_any_element()
}

fn address_suggestion_row(
    index: usize,
    label: String,
    path: PathBuf,
    highlighted: bool,
    cx: &mut Context<ExplorerView>,
) -> AnyElement {
    div()
        .id(("address-suggestion", index))
        .debug_selector(move || format!("address-suggestion-{index}"))
        .flex()
        .flex_row()
        .items_center()
        .h(px(30.0))
        .mx(px(4.0))
        .px(px(8.0))
        .gap(px(10.0))
        .rounded(px(4.0))
        .cursor_default()
        .bg(if highlighted {
            rgb(0xcce8ff)
        } else {
            rgb(0xffffff)
        })
        .when(!highlighted, |this| {
            this.hover(|style| style.bg(rgb(0xe5f3ff)))
        })
        .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(move |this, _: &MouseDownEvent, window, cx| {
                this.navigate_to_address_suggestion_path(path.clone(), window, cx);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .truncate()
                .text_size(px(12.0))
                .text_color(rgb(0x1f1f1f))
                .child(SharedString::from(label)),
        )
        .into_any_element()
}

fn utility_checkbox_row(
    id: &'static str,
    checked: bool,
    label: &'static str,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    utility_menu_row(id, utility_menu_checkmark(id, checked), label, on_click)
}

fn utility_menu_checkmark(id: &'static str, checked: bool) -> Option<AnyElement> {
    checked.then(|| {
        utility_menu_glyph_icon(UTILITY_ICON_CHECK)
            .debug_selector(move || format!("{id}-mark"))
            .into_any_element()
    })
}

fn utility_menu_icon_slot(icon: Option<AnyElement>) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(22.0))
        .h(px(22.0))
        .flex_shrink_0()
        .when_some(icon, |this, icon| this.child(icon))
}

fn utility_menu_glyph_icon(icon: &'static str) -> Div {
    div()
        .flex()
        .items_center()
        .justify_center()
        .w(px(16.0))
        .h(px(16.0))
        .font(nav_icon_font())
        .text_size(px(13.0))
        .text_color(rgb(0x1f1f1f))
        .child(icon)
}

fn nav_button(
    id: &'static str,
    icon: NavIcon,
    tooltip: &'static str,
    enabled: bool,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(id)
        .debug_selector(move || id.to_owned())
        .flex()
        .items_center()
        .justify_center()
        .w(px(NAV_BUTTON_SIZE))
        .h(px(NAV_BUTTON_SIZE))
        .rounded(px(4.0))
        .cursor_default()
        .when(enabled, |this| {
            this.hover(|style| style.bg(rgb(NAV_BUTTON_HOVER_BG)))
                .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
                .on_click(on_click)
        })
        .tooltip(explorer_tooltip(tooltip))
        .child(
            div()
                .font(nav_icon_font())
                .text_size(px(NAV_ICON_TEXT_SIZE))
                .text_color(if enabled {
                    rgb(NAV_ICON_ENABLED_COLOR)
                } else {
                    rgb(NAV_ICON_DISABLED_COLOR)
                })
                .child(icon.glyph()),
        )
        .into_any_element()
}

fn directory_bar(
    breadcrumb: VisibleBreadcrumb,
    hovered: bool,
    hover_generation: usize,
    cx: &mut Context<ExplorerView>,
) -> AnyElement {
    div()
        .id("directory-bar")
        .debug_selector(|| "directory-bar".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .h(px(DIRECTORY_BAR_HEIGHT))
        .flex_1()
        .overflow_hidden()
        .rounded(px(DIRECTORY_BAR_RADIUS))
        .bg(rgb(0xfdfdfd))
        .px(px(DIRECTORY_BAR_HORIZONTAL_PADDING))
        .text_size(px(DIRECTORY_BAR_TEXT_SIZE))
        .text_color(rgb(0x1f1f1f))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.start_address_bar_edit(window, cx);
            cx.stop_propagation();
            cx.notify();
        }))
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            if this.directory_bar_hovered != *hovered {
                if *hovered {
                    this.directory_bar_hover_generation =
                        this.directory_bar_hover_generation.wrapping_add(1);
                }
                this.directory_bar_hovered = *hovered;
                cx.notify();
            }
        }))
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .flex_1()
                .min_w(px(0.0))
                .overflow_hidden()
                .children(directory_bar_children(breadcrumb, cx))
                .child(div().flex_1().min_w(px(0.0))),
        )
        .child(directory_copy_address_button(hovered, hover_generation, cx))
        .into_any_element()
}

fn directory_copy_address_button(
    visible: bool,
    fade_generation: usize,
    cx: &mut Context<ExplorerView>,
) -> AnyElement {
    let button = div()
        .id("directory-copy-address")
        .debug_selector(|| "directory-copy-address".to_owned())
        .flex()
        .items_center()
        .justify_center()
        .w(px(DIRECTORY_BAR_COPY_BUTTON_SIZE))
        .h(px(DIRECTORY_BAR_COPY_BUTTON_SIZE))
        .ml(px(DIRECTORY_BAR_COPY_BUTTON_GAP))
        .flex_shrink_0()
        .rounded(px(4.0))
        .cursor_default()
        .hover(|style| style.bg(rgb(NAV_BUTTON_HOVER_BG)))
        .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.close_context_menu();
            this.open_utility_menu = None;
            if this.commit_active_rename_before_interaction(window, cx) {
                crate::explorer::clipboard::write_to_clipboard_and_refresh(
                    ClipboardItem::new_string(this.address_text_for_path(&this.path)),
                    cx,
                );
            }
            cx.stop_propagation();
            cx.notify();
        }))
        .tooltip(explorer_tooltip("Copy address"))
        .child(gpui::img(COPY_ICON.clone()).w(px(16.0)).h(px(16.0)));

    if visible {
        button
            .with_animation(
                ("directory-copy-address-fade", fade_generation),
                Animation::new(Duration::from_millis(DIRECTORY_COPY_ADDRESS_FADE_MS)),
                |button, delta| button.opacity(delta),
            )
            .into_any_element()
    } else {
        button.opacity(0.0).into_any_element()
    }
}

#[cfg(test)]
fn copied_directory_address(path: &std::path::Path) -> String {
    format_address_path(path, crate::settings::AddressSlash::Forward)
}

fn editable_directory_bar(
    focus_handle: Option<FocusHandle>,
    cx: &mut Context<ExplorerView>,
) -> AnyElement {
    let entity = cx.entity();

    div()
        .id("directory-bar-input")
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_up(
            MouseButton::Right,
            cx.listener(|this, event: &MouseUpEvent, window, cx| {
                open_text_context_menu_from_event(
                    this,
                    ActiveTextInput::Address,
                    event,
                    window,
                    cx,
                );
                cx.stop_propagation();
            }),
        )
        .debug_selector(|| "directory-bar-input".to_owned())
        .key_context("ExplorerAddressInput")
        .on_action(cx.listener(ExplorerView::handle_address_edit))
        .on_action(cx.listener(ExplorerView::handle_address_commit))
        .on_action(cx.listener(ExplorerView::handle_address_cancel))
        .on_action(cx.listener(ExplorerView::handle_address_backspace))
        .on_action(cx.listener(ExplorerView::handle_address_backspace_word))
        .on_action(cx.listener(ExplorerView::handle_address_delete))
        .on_action(cx.listener(ExplorerView::handle_address_left))
        .on_action(cx.listener(ExplorerView::handle_address_right))
        .on_action(cx.listener(ExplorerView::handle_address_select_left))
        .on_action(cx.listener(ExplorerView::handle_address_select_right))
        .on_action(cx.listener(ExplorerView::handle_address_word_left))
        .on_action(cx.listener(ExplorerView::handle_address_word_right))
        .on_action(cx.listener(ExplorerView::handle_address_select_word_left))
        .on_action(cx.listener(ExplorerView::handle_address_select_word_right))
        .on_action(cx.listener(ExplorerView::handle_address_home))
        .on_action(cx.listener(ExplorerView::handle_address_end))
        .on_action(cx.listener(ExplorerView::handle_address_select_home))
        .on_action(cx.listener(ExplorerView::handle_address_select_end))
        .on_action(cx.listener(ExplorerView::handle_address_select_all))
        .on_action(cx.listener(ExplorerView::handle_address_copy))
        .on_action(cx.listener(ExplorerView::handle_address_cut))
        .on_action(cx.listener(ExplorerView::handle_address_paste))
        .on_action(cx.listener(ExplorerView::handle_address_suggestion_up))
        .on_action(cx.listener(ExplorerView::handle_address_suggestion_down))
        .on_action(cx.listener(ExplorerView::handle_address_accept_suggestion))
        .flex()
        .flex_row()
        .items_center()
        .h(px(DIRECTORY_BAR_HEIGHT))
        .flex_1()
        .overflow_hidden()
        .rounded(px(DIRECTORY_BAR_RADIUS))
        .border_b_2()
        .border_color(rgb(0x0078d7))
        .bg(rgb(0xffffff))
        .px(px(DIRECTORY_BAR_HORIZONTAL_PADDING))
        .cursor(CursorStyle::IBeam)
        .text_size(px(DIRECTORY_BAR_TEXT_SIZE))
        .line_height(px(20.0))
        .text_color(rgb(0x1f1f1f))
        .when_some(focus_handle.as_ref(), |this, focus_handle| {
            this.track_focus(focus_handle)
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.close_text_context_menu(ActiveTextInput::Address);
                this.on_address_mouse_down(event);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            this.on_address_mouse_move(event);
            cx.stop_propagation();
            cx.notify();
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, _, cx| {
                this.on_address_mouse_up(event);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, window, cx| {
                if this.text_context_menu_contains_position(
                    ActiveTextInput::Address,
                    event.position,
                    window,
                ) {
                    return;
                } else if this.active_text_input_is_selecting() {
                    this.on_address_mouse_up(event);
                    cx.stop_propagation();
                    cx.notify();
                } else if this.address_suggestions_contain_position(event.position, window) {
                    return;
                } else if this.finish_active_input_for_pointer_interaction(
                    ActiveTextInput::Address,
                    window,
                    cx,
                ) {
                    cx.notify();
                }
            }),
        )
        .child(address_text_element(entity))
        .into_any_element()
}

fn directory_bar_children(
    breadcrumb: VisibleBreadcrumb,
    cx: &mut Context<ExplorerView>,
) -> Vec<AnyElement> {
    let mut children = Vec::new();

    if breadcrumb.show_ellipsis {
        children.push(directory_bar_fixed_label(DIRECTORY_BAR_ELLIPSIS).into_any_element());
        if !breadcrumb.segments.is_empty() {
            children.push(directory_bar_separator().into_any_element());
        }
    }

    let segment_count = breadcrumb.segments.len();
    for (index, segment) in breadcrumb.segments.into_iter().enumerate() {
        let is_last = index + 1 == segment_count;
        children.push(directory_bar_label(segment, index, cx));
        if !is_last {
            children.push(directory_bar_separator().into_any_element());
        }
    }

    children
}

fn directory_bar_fixed_label(label: &'static str) -> Div {
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_size(px(DIRECTORY_BAR_TEXT_SIZE))
        .text_color(rgb(0x1f1f1f))
        .child(label)
}

fn directory_bar_label(
    segment: BreadcrumbSegment,
    index: usize,
    cx: &mut Context<ExplorerView>,
) -> AnyElement {
    let target = segment.target;
    let label = segment.label;
    let debug_label = label.clone();
    let navigation_target = target.clone();
    let new_tab_target = target.clone();
    let destination = DropDestination::Directory {
        item_path: target.clone(),
        target_path: target,
    };
    let entity = cx.entity();

    div()
        .id(("breadcrumb-segment", index))
        .debug_selector(move || format!("breadcrumb-segment-{debug_label}"))
        .min_w(px(0.0))
        .whitespace_nowrap()
        .text_size(px(DIRECTORY_BAR_TEXT_SIZE))
        .text_color(rgb(0x1f1f1f))
        .px(px(DIRECTORY_BAR_SEGMENT_HORIZONTAL_PADDING))
        .rounded(px(6.0))
        .cursor_default()
        .hover(|style| style.bg(rgb(NAV_BUTTON_HOVER_BG)))
        .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
        .can_drop({
            let destination = destination.clone();
            let entity = entity.clone();
            move |dragged_value, window, cx| {
                entity.update(cx, |this, _| {
                    this.can_drop_value_nonblocking(dragged_value, &destination, window.modifiers())
                })
            }
        })
        .drag_over::<DraggedEntries>(|style, _, _, _| {
            style.bg(rgb(0xe5f3ff)).border_color(rgb(0x0078d7))
        })
        .drag_over::<ExternalPaths>(|style, _, _, _| {
            style.bg(rgb(0xe5f3ff)).border_color(rgb(0x0078d7))
        })
        .on_drag_move::<DraggedEntries>({
            let destination = destination.clone();
            let entity = entity.clone();
            move |event: &DragMoveEvent<DraggedEntries>, window, cx| {
                update_drag_cursor_if_hovered(&entity, event, &destination, window, cx);
            }
        })
        .on_drag_move::<ExternalPaths>({
            let destination = destination.clone();
            let entity = entity.clone();
            move |event: &DragMoveEvent<ExternalPaths>, window, cx| {
                update_drag_cursor_if_hovered(&entity, event, &destination, window, cx);
            }
        })
        .on_drop(cx.listener({
            let destination = destination.clone();
            move |this, dragged: &DraggedEntries, window, cx| {
                this.clear_drop_indicator();
                this.drop_internal_entries_and_open_dialog(
                    dragged,
                    destination.clone(),
                    window.modifiers(),
                    cx,
                );
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .on_drop(cx.listener({
            let destination = destination.clone();
            move |this, paths: &ExternalPaths, window, cx| {
                this.clear_drop_indicator();
                this.drop_external_payload_and_open_dialog(
                    paths,
                    destination.clone(),
                    window.modifiers(),
                    window,
                    cx,
                );
                cx.stop_propagation();
                cx.notify();
            }
        }))
        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            this.navigate_to_directory_with_watcher(
                navigation_target.clone(),
                HistoryMode::Record,
                cx,
            );
            cx.stop_propagation();
            cx.notify();
        }))
        .on_mouse_down(
            MouseButton::Middle,
            cx.listener(move |_, _: &MouseDownEvent, _, cx| {
                cx.emit(ExplorerViewEvent::OpenDirectoryInNewTab(
                    new_tab_target.clone(),
                ));
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .child(SharedString::from(label))
        .flex_shrink_0()
        .into_any_element()
}

fn update_drag_cursor_if_hovered<T: 'static>(
    entity: &Entity<ExplorerView>,
    event: &DragMoveEvent<T>,
    destination: &DropDestination,
    window: &mut Window,
    cx: &mut App,
) {
    if !event.bounds.contains(&event.event.position) {
        return;
    }

    let (cursor, indicator) = entity.update(cx, |this, cx| {
        let dragged_value = event.dragged_item() as &dyn Any;
        if let Some(dragged) = dragged_value.downcast_ref::<DraggedEntries>() {
            this.request_internal_drop_feedback(
                dragged,
                destination,
                window.modifiers(),
                event.event.position,
                cx,
            )
        } else if let Some(payload) = dragged_value.downcast_ref::<ExternalPaths>() {
            this.request_external_drop_feedback(
                payload,
                destination,
                window.modifiers(),
                event.event.position,
                cx,
            )
        } else {
            (CursorStyle::OperationNotAllowed, None)
        }
    });
    cx.set_active_drag_cursor_style(cursor, window);

    entity.update(cx, |this, cx| {
        if this.active_drop_indicator != indicator {
            this.active_drop_indicator = indicator;
            cx.notify();
        }
    });
}

fn clear_stale_drop_indicator<T: 'static>(
    entity: &Entity<ExplorerView>,
    event: &DragMoveEvent<T>,
    cx: &mut App,
) {
    entity.update(cx, |this, cx| {
        if this.clear_stale_drop_indicator(event.event.position) {
            cx.notify();
        }
    });
}

fn directory_bar_separator() -> Div {
    div()
        .flex_shrink_0()
        .whitespace_nowrap()
        .text_size(px(DIRECTORY_BAR_TEXT_SIZE))
        .text_color(rgb(0x707070))
        .child(DIRECTORY_BAR_SEPARATOR)
}

fn header_cell(
    label: &'static str,
    width: f32,
    sort_column: Option<FileSortColumn>,
    active_sort: Option<FileSortSettings>,
) -> Div {
    let cell = div()
        .relative()
        .flex()
        .items_start()
        .h_full()
        .w(px(width))
        .flex_shrink_0()
        .pl(px(8.0))
        .pr(px(FILE_SORT_CHEVRON_RESERVED_WIDTH))
        .pt(px(8.0))
        .border_r_1()
        .border_color(rgb(0xe7e7e7))
        .hover(|style| style.bg(rgb(FILE_COLUMN_HEADER_HOVER_BG)));

    let cell = if sort_column.is_some() {
        cell.cursor(CursorStyle::PointingHand)
    } else {
        cell
    };

    let cell = cell.child(header_label(label));
    match (
        sort_column,
        sort_indicator_direction(sort_column, active_sort),
    ) {
        (Some(column), Some(direction)) => cell.child(sort_indicator_element(column, direction)),
        _ => cell,
    }
}

fn add_header_sort_click(
    cell: gpui::Stateful<Div>,
    column: FileSortColumn,
    entity: Entity<ExplorerView>,
) -> gpui::Stateful<Div> {
    cell.on_click(move |_: &ClickEvent, _, cx| {
        let _ = entity.update(cx, |this, cx| {
            this.close_context_menu();
            let sort = this.sort_header(column, Some(cx));
            this.persist_view_sort(sort, cx);
            cx.notify();
        });
        cx.stop_propagation();
    })
}

fn sort_indicator_direction(
    sort_column: Option<FileSortColumn>,
    active_sort: Option<FileSortSettings>,
) -> Option<SortDirection> {
    let sort_column = sort_column?;
    let active_sort = active_sort?;
    (active_sort.column == sort_column).then_some(active_sort.direction)
}

fn sort_indicator_element(column: FileSortColumn, direction: SortDirection) -> AnyElement {
    let icon = match direction {
        SortDirection::Ascending => SORT_CHEVRON_UP_ICON.clone(),
        SortDirection::Descending => SORT_CHEVRON_DOWN_ICON.clone(),
    };

    div()
        .debug_selector(move || sort_indicator_debug_selector(column).to_owned())
        .absolute()
        .top(px(0.0))
        .right(px(FILE_SORT_CHEVRON_RIGHT_OFFSET))
        .h_full()
        .w(px(FILE_SORT_CHEVRON_ICON_SIZE))
        .flex()
        .items_center()
        .justify_center()
        .child(image_icon(
            icon,
            FILE_SORT_CHEVRON_ICON_SIZE,
            FILE_SORT_CHEVRON_ICON_SIZE,
        ))
        .into_any_element()
}

fn header_label(label: &'static str) -> AnyElement {
    div()
        .flex()
        .flex_row()
        .items_center()
        .min_w(px(0.0))
        .child(label)
        .into_any_element()
}

fn sort_indicator_debug_selector(column: FileSortColumn) -> &'static str {
    match column {
        FileSortColumn::Name => "explorer-header-name-sort-chevron",
        FileSortColumn::DateModified => "explorer-header-date-modified-sort-chevron",
        FileSortColumn::Type => "explorer-header-type-sort-chevron",
        FileSortColumn::Size => "explorer-header-size-sort-chevron",
    }
}

fn file_column_sort_column(kind: FileColumnKind) -> Option<FileSortColumn> {
    match kind {
        FileColumnKind::DateModified => Some(FileSortColumn::DateModified),
        FileColumnKind::Type => Some(FileSortColumn::Type),
        FileColumnKind::Size => Some(FileSortColumn::Size),
        FileColumnKind::ReadingProgress => None,
    }
}

fn file_column_header_element_id(kind: FileColumnKind) -> &'static str {
    match kind {
        FileColumnKind::DateModified => "explorer-header-date-modified",
        FileColumnKind::Type => "explorer-header-type",
        FileColumnKind::Size => "explorer-header-size",
        FileColumnKind::ReadingProgress => "explorer-header-reading",
    }
}

fn file_column_entry_drag_element_id(kind: FileColumnKind) -> &'static str {
    match kind {
        FileColumnKind::DateModified => "explorer-entry-date-drag",
        FileColumnKind::Type => "explorer-entry-type-drag",
        FileColumnKind::Size => "explorer-entry-size-drag",
        FileColumnKind::ReadingProgress => "explorer-entry-reading-drag",
    }
}

fn file_column_resize_debug_selector(kind: FileColumnKind) -> &'static str {
    match kind {
        FileColumnKind::DateModified => "explorer-header-date-modified-resizer",
        FileColumnKind::Type => "explorer-header-type-resizer",
        FileColumnKind::Size => "explorer-header-size-resizer",
        FileColumnKind::ReadingProgress => "explorer-header-reading-resizer",
    }
}

fn file_column_resize_handle(kind: FileColumnKind, entity: Entity<ExplorerView>) -> AnyElement {
    div()
        .debug_selector(move || file_column_resize_debug_selector(kind).to_owned())
        .absolute()
        .top(px(0.0))
        .right(px(-(FILE_COLUMN_RESIZE_HIT_WIDTH / 2.0)))
        .w(px(FILE_COLUMN_RESIZE_HIT_WIDTH))
        .h_full()
        .cursor(CursorStyle::ResizeColumn)
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal).id,
                move |_, hitbox, window, _| {
                    window.on_mouse_event({
                        let entity = entity.clone();
                        move |event: &MouseDownEvent, _, window, cx| {
                            if event.button != MouseButton::Left || !hitbox.is_hovered(window) {
                                return;
                            }

                            let _ = entity.update(cx, |this, cx| {
                                this.close_context_menu();
                                this.begin_file_column_resize(kind, f32::from(event.position.x));
                                cx.stop_propagation();
                                cx.notify();
                            });
                        }
                    });

                    window.on_mouse_event({
                        let entity = entity.clone();
                        move |event: &MouseMoveEvent, _, _, cx| {
                            if event.pressed_button != Some(MouseButton::Left) {
                                return;
                            }

                            let _ = entity.update(cx, |this, cx| {
                                if this.file_column_resize_drag.is_none() {
                                    return;
                                }

                                if this.update_file_column_resize(f32::from(event.position.x)) {
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            });
                        }
                    });

                    window.on_mouse_event(move |event: &MouseUpEvent, _, window, cx| {
                        match event.button {
                            MouseButton::Left => {
                                let _ = entity.update(cx, |this, cx| {
                                    let Some(result) = this.finish_file_column_resize() else {
                                        return;
                                    };

                                    this.persist_column_resize(result, cx);
                                    cx.stop_propagation();
                                    cx.notify();
                                });
                            }
                            MouseButton::Right | MouseButton::Middle
                                if hitbox.is_hovered(window) =>
                            {
                                let _ = entity.update(cx, |this, cx| {
                                    this.close_context_menu();
                                    let (kind, width) = this.reset_file_column_width(kind);
                                    this.persist_column_resize(
                                        FileColumnResizeResult::Column(kind, width),
                                        cx,
                                    );
                                    cx.stop_propagation();
                                    cx.notify();
                                });
                            }
                            _ => {}
                        }
                    });
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn name_header_cell(
    width: f32,
    manual_width: bool,
    entity: Entity<ExplorerView>,
    active_sort: Option<FileSortSettings>,
) -> gpui::Stateful<Div> {
    let cell = div()
        .id("explorer-header-name")
        .debug_selector(|| "explorer-header-name".to_owned())
        .relative()
        .flex()
        .items_start()
        .h_full()
        .min_w(px(COLUMN_NAME_MIN_WIDTH))
        .overflow_hidden()
        .pl(px(36.0))
        .pr(px(FILE_SORT_CHEVRON_RESERVED_WIDTH))
        .pt(px(8.0))
        .border_r_1()
        .border_color(rgb(0xe7e7e7))
        .hover(|style| style.bg(rgb(FILE_COLUMN_HEADER_HOVER_BG)))
        .cursor(CursorStyle::PointingHand);
    let cell = if manual_width {
        cell.w(px(width)).flex_shrink_0()
    } else {
        cell.flex_1()
    };

    let cell = cell.child(header_label("Name"));
    let cell = if let Some(direction) =
        sort_indicator_direction(Some(FileSortColumn::Name), active_sort)
    {
        cell.child(sort_indicator_element(FileSortColumn::Name, direction))
    } else {
        cell
    };

    add_header_sort_click(cell, FileSortColumn::Name, entity.clone())
        .child(name_column_resize_handle(width, entity))
}

fn name_column_resize_handle(width: f32, entity: Entity<ExplorerView>) -> AnyElement {
    div()
        .debug_selector(|| "explorer-header-name-resizer".to_owned())
        .absolute()
        .top(px(0.0))
        .right(px(-(FILE_COLUMN_RESIZE_HIT_WIDTH / 2.0)))
        .w(px(FILE_COLUMN_RESIZE_HIT_WIDTH))
        .h_full()
        .cursor(CursorStyle::ResizeColumn)
        .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
        .child(
            canvas(
                |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal).id,
                move |_, hitbox, window, _| {
                    window.on_mouse_event({
                        let entity = entity.clone();
                        move |event: &MouseDownEvent, _, window, cx| {
                            if event.button != MouseButton::Left || !hitbox.is_hovered(window) {
                                return;
                            }

                            let _ = entity.update(cx, |this, cx| {
                                this.close_context_menu();
                                this.begin_name_column_resize(f32::from(event.position.x), width);
                                cx.stop_propagation();
                                cx.notify();
                            });
                        }
                    });

                    window.on_mouse_event({
                        let entity = entity.clone();
                        move |event: &MouseMoveEvent, _, _, cx| {
                            if event.pressed_button != Some(MouseButton::Left) {
                                return;
                            }

                            let _ = entity.update(cx, |this, cx| {
                                if this.file_column_resize_drag.is_none() {
                                    return;
                                }

                                if this.update_file_column_resize(f32::from(event.position.x)) {
                                    cx.notify();
                                }
                                cx.stop_propagation();
                            });
                        }
                    });

                    window.on_mouse_event(move |event: &MouseUpEvent, _, window, cx| {
                        match event.button {
                            MouseButton::Left => {
                                let _ = entity.update(cx, |this, cx| {
                                    let Some(result) = this.finish_file_column_resize() else {
                                        return;
                                    };

                                    this.persist_column_resize(result, cx);
                                    cx.stop_propagation();
                                    cx.notify();
                                });
                            }
                            MouseButton::Right | MouseButton::Middle
                                if hitbox.is_hovered(window) =>
                            {
                                let _ = entity.update(cx, |this, cx| {
                                    this.close_context_menu();
                                    this.reset_name_column_width();
                                    this.persist_name_width_reset(cx);
                                    cx.stop_propagation();
                                    cx.notify();
                                });
                            }
                            _ => {}
                        }
                    });
                },
            )
            .size_full(),
        )
        .into_any_element()
}

fn name_cell_container(name_column_width: f32, manual_width: bool) -> Div {
    let cell = div()
        .relative()
        .flex()
        .items_center()
        .h_full()
        .min_w(px(COLUMN_NAME_MIN_WIDTH))
        .overflow_hidden()
        .pl(px(NAME_CELL_LEFT_PADDING));
    if manual_width {
        cell.w(px(name_column_width)).flex_shrink_0()
    } else {
        cell.flex_1()
    }
}

fn name_cell_visual(
    ix: usize,
    entry: &FileEntry,
    app_icon: Option<Arc<gpui::RenderImage>>,
    show_file_name_extensions: bool,
    show_full_path: bool,
    widths: DetailsNameWidths,
    physical_text_width: f32,
    font: &gpui::Font,
    window: &Window,
) -> Div {
    let filename_text = entry.display_name_with_extensions(show_file_name_extensions);
    let filename = details_name_text(
        filename_text,
        widths.filename_text_width,
        widths.draw_text_width,
        NAME_TEXT_SIZE,
        0x000000,
        font,
        window,
    );

    let visual = div()
        .flex()
        .items_center()
        .h_full()
        .w(px(details_name_content_width(physical_text_width)))
        .flex_shrink_0()
        .overflow_hidden();

    visual
        .child(entry_icon(entry, app_icon))
        .child(if show_full_path {
            let full_path_text = entry.path.display().to_string();
            let full_path = details_name_text(
                &full_path_text,
                widths.full_path_text_width.unwrap_or(0.0),
                widths.draw_text_width,
                RECURSIVE_SEARCH_PATH_TEXT_SIZE,
                RECURSIVE_SEARCH_PATH_TEXT_COLOR,
                font,
                window,
            );

            div()
                .flex()
                .flex_col()
                .justify_center()
                .w(px(widths.draw_text_width))
                .min_w(px(0.0))
                .ml(px(NAME_ICON_TEXT_GAP))
                .text_size(px(NAME_TEXT_SIZE))
                .child(
                    div()
                        .w(px(widths.draw_text_width))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .child(filename),
                )
                .child(
                    div()
                        .id(("explorer-entry-full-path", ix))
                        .debug_selector(move || format!("explorer-entry-full-path-{ix}"))
                        .w(px(widths.draw_text_width))
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_size(px(RECURSIVE_SEARCH_PATH_TEXT_SIZE))
                        .text_color(rgb(RECURSIVE_SEARCH_PATH_TEXT_COLOR))
                        .child(full_path),
                )
        } else {
            div()
                .w(px(widths.draw_text_width))
                .min_w(px(0.0))
                .ml(px(NAME_ICON_TEXT_GAP))
                .truncate()
                .text_size(px(NAME_TEXT_SIZE))
                .child(filename)
        })
}

fn name_cell_hit_target(widths: DetailsNameWidths) -> Div {
    div()
        .absolute()
        .left(px(0.0))
        .top(px(0.0))
        .h_full()
        .w(px(details_name_content_width(widths.hit_text_width)))
}

fn recursive_result_path_tooltip(
    entry: &FileEntry,
    recursive_results_active: bool,
) -> Option<SharedString> {
    recursive_results_active.then(|| SharedString::from(entry.path.display().to_string()))
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct DetailsNameWidths {
    draw_text_width: f32,
    hit_text_width: f32,
    filename_text_width: f32,
    full_path_text_width: Option<f32>,
}

fn details_name_widths(
    entry: &FileEntry,
    show_file_name_extensions: bool,
    show_full_path: bool,
    name_column_width: f32,
    font: &gpui::Font,
    window: &Window,
) -> DetailsNameWidths {
    let available_width = if show_full_path {
        recursive_result_text_width(name_column_width)
    } else {
        available_filename_text_width(name_column_width)
    };
    let filename_width = measure_details_name_text_width(
        entry.display_name_with_extensions(show_file_name_extensions),
        NAME_TEXT_SIZE,
        0x000000,
        font,
        window,
    );
    let full_path_width = if show_full_path {
        Some(measure_details_name_text_width(
            &entry.path.display().to_string(),
            RECURSIVE_SEARCH_PATH_TEXT_SIZE,
            RECURSIVE_SEARCH_PATH_TEXT_COLOR,
            font,
            window,
        ))
    } else {
        None
    };

    details_name_width_policy(available_width, filename_width, full_path_width)
}

fn details_name_content_width(text_width: f32) -> f32 {
    (FILE_ICON_SLOT_WIDTH + NAME_ICON_TEXT_GAP + text_width.max(0.0)).max(0.0)
}

fn details_name_physical_text_width(widths: DetailsNameWidths, manual_width: bool) -> f32 {
    if manual_width || widths.full_path_text_width.is_some() {
        widths.draw_text_width
    } else {
        widths.hit_text_width
    }
}

fn details_name_width_policy(
    available_width: f32,
    filename_text_width: f32,
    full_path_text_width: Option<f32>,
) -> DetailsNameWidths {
    let available_width = available_width.max(0.0);
    let natural_width = full_path_text_width
        .map(|full_path_text_width| filename_text_width.max(full_path_text_width))
        .unwrap_or(filename_text_width)
        .max(0.0);

    DetailsNameWidths {
        draw_text_width: available_width,
        hit_text_width: natural_width.min(available_width),
        filename_text_width: filename_text_width.max(0.0),
        full_path_text_width: full_path_text_width.map(|width| width.max(0.0)),
    }
}

fn measure_details_name_text_width(
    text: &str,
    text_size: f32,
    color: u32,
    font: &gpui::Font,
    window: &Window,
) -> f32 {
    if text.is_empty() {
        return 0.0;
    }

    let run = TextRun {
        len: text.len(),
        font: font.clone(),
        color: rgb(color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    };

    f32::from(
        window
            .text_system()
            .layout_line(text, px(text_size), &[run], None)
            .width,
    )
}

fn details_name_text(
    text: &str,
    natural_width: f32,
    available_width: f32,
    text_size: f32,
    text_color: u32,
    font: &gpui::Font,
    window: &Window,
) -> SharedString {
    if natural_width <= available_width {
        SharedString::from(text.to_owned())
    } else {
        truncated_text_with_size(text, available_width, text_size, text_color, font, window)
    }
}

fn rename_name_cell(
    entry: &FileEntry,
    app_icon: Option<Arc<gpui::RenderImage>>,
    focus_handle: Option<FocusHandle>,
    name_column_width: f32,
    manual_width: bool,
    cx: &mut Context<ExplorerView>,
) -> Div {
    let entity = cx.entity();
    let input = div()
        .debug_selector(|| "rename-input".to_owned())
        .occlude()
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_up(
            MouseButton::Right,
            cx.listener(|this, event: &MouseUpEvent, window, cx| {
                open_text_context_menu_from_event(this, ActiveTextInput::Rename, event, window, cx);
                cx.stop_propagation();
            }),
        )
        .key_context("ExplorerRenameInput")
        .flex_1()
        .min_w(px(0.0))
        .h(px(20.0))
        .ml(px(NAME_ICON_TEXT_GAP))
        .px(px(2.0))
        .border_1()
        .border_color(rgb(0x0078d7))
        .bg(rgb(0xffffff))
        .cursor(CursorStyle::IBeam)
        .text_size(px(NAME_TEXT_SIZE))
        .line_height(px(16.0))
        .overflow_hidden()
        .when_some(focus_handle.as_ref(), |this, focus_handle| {
            this.track_focus(focus_handle)
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.close_text_context_menu(ActiveTextInput::Rename);
                this.on_rename_mouse_down(event);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            this.on_rename_mouse_move(event);
            cx.stop_propagation();
            cx.notify();
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, _, cx| {
                this.on_rename_mouse_up(event);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, window, cx| {
                if this.text_context_menu_contains_position(
                    ActiveTextInput::Rename,
                    event.position,
                    window,
                ) {
                    return;
                } else if this.active_text_input_is_selecting() {
                    this.on_rename_mouse_up(event);
                    cx.stop_propagation();
                    cx.notify();
                } else if this.finish_active_input_for_pointer_interaction(
                    ActiveTextInput::Rename,
                    window,
                    cx,
                ) {
                    cx.notify();
                }
            }),
        )
        .child(rename_text_element(entity));

    let cell = div()
        .flex()
        .items_center()
        .h_full()
        .min_w(px(COLUMN_NAME_MIN_WIDTH))
        .overflow_hidden()
        .pl(px(NAME_CELL_LEFT_PADDING));
    let cell = if manual_width {
        cell.w(px(name_column_width)).flex_shrink_0()
    } else {
        cell.flex_1()
    };

    cell.child(entry_icon(entry, app_icon)).child(input)
}

pub(super) fn entry_icon(
    entry: &FileEntry,
    app_icon: Option<Arc<gpui::RenderImage>>,
) -> AnyElement {
    if super::media::is_media(&entry.path) || super::remote_fs::is_remote(&entry.path) {
        if entry.uses_directory_shortcut_icon() {
            return directory_shortcut_icon().into_any_element();
        }
        if entry.is_directory_like() {
            return folder_icon().into_any_element();
        }
        if let Some(app_icon) = app_icon {
            return image_icon(app_icon, FILE_ICON_SLOT_WIDTH, FILE_ICON_SLOT_HEIGHT);
        }
        return file_icon_for_path(Path::new(&entry.name)).into_any_element();
    }
    if entry.uses_directory_shortcut_icon() {
        return directory_shortcut_icon().into_any_element();
    }

    if let Some(app_icon) = app_icon {
        return image_icon(app_icon, FILE_ICON_SLOT_WIDTH, FILE_ICON_SLOT_HEIGHT);
    }

    if entry.is_directory_like() {
        if let Some(kind) = crate::explorer::resolve_directory_kind(&entry.path) {
            match kind {
                DirectoryKind::DriveWsl => {
                    return drive_wsl_icon_sized_for_path(&entry.path, FILE_ICON_SLOT_WIDTH);
                }
                DirectoryKind::Drive if drive_root_is_ejectable(&entry.path) => {
                    return drive_disc_icon_sized_for_path(&entry.path, FILE_ICON_SLOT_WIDTH);
                }
                DirectoryKind::Drive | DirectoryKind::DriveWindows => {
                    return directory_kind_icon_sized(kind, FILE_ICON_SLOT_WIDTH);
                }
                _ => {}
            }
        } else if wsl_distro_kind_for_path(&entry.path).is_some() {
            return drive_wsl_icon_sized_for_path(&entry.path, FILE_ICON_SLOT_WIDTH);
        }

        folder_icon().into_any_element()
    } else {
        file_icon_for_path(&entry.path).into_any_element()
    }
}

fn large_entry_icon(
    entry: &FileEntry,
    image_thumbnail: Option<Arc<gpui::RenderImage>>,
    app_icon: Option<Arc<gpui::RenderImage>>,
) -> AnyElement {
    if let Some(image_thumbnail) = image_thumbnail {
        return gpui::img(image_thumbnail)
            .w(px(LARGE_ICON_SIZE))
            .h(px(LARGE_ICON_SIZE))
            .flex_shrink_0()
            .object_fit(ObjectFit::Contain)
            .into_any_element();
    }

    if super::media::is_media(&entry.path) || super::remote_fs::is_remote(&entry.path) {
        if entry.uses_directory_shortcut_icon() {
            return directory_shortcut_icon_sized(LARGE_ICON_SIZE).into_any_element();
        }
        if entry.is_directory_like() {
            return folder_icon_sized(LARGE_ICON_SIZE).into_any_element();
        }
        if let Some(app_icon) = app_icon {
            return image_icon(app_icon, LARGE_ICON_SIZE, LARGE_ICON_SIZE);
        }
        return large_file_icon_for_path_sized(Path::new(&entry.name), LARGE_ICON_SIZE)
            .into_any_element();
    }

    if entry.uses_directory_shortcut_icon() {
        return directory_shortcut_icon_sized(LARGE_ICON_SIZE).into_any_element();
    }

    if let Some(app_icon) = app_icon {
        return image_icon(app_icon, LARGE_ICON_SIZE, LARGE_ICON_SIZE);
    }

    if entry.is_directory_like() {
        if let Some(kind) = crate::explorer::resolve_directory_kind(&entry.path) {
            match kind {
                DirectoryKind::DriveWsl => {
                    return drive_wsl_icon_sized_for_path(&entry.path, LARGE_ICON_SIZE);
                }
                DirectoryKind::Drive if drive_root_is_ejectable(&entry.path) => {
                    return drive_disc_icon_sized_for_path(&entry.path, LARGE_ICON_SIZE);
                }
                DirectoryKind::Drive | DirectoryKind::DriveWindows => {
                    return directory_kind_icon_sized(kind, LARGE_ICON_SIZE);
                }
                _ => {
                    if let Some(icon) = large_home_folder_icon(kind) {
                        return icon;
                    }
                }
            }
        } else if wsl_distro_kind_for_path(&entry.path).is_some() {
            return drive_wsl_icon_sized_for_path(&entry.path, LARGE_ICON_SIZE);
        }

        folder_icon_sized(LARGE_ICON_SIZE).into_any_element()
    } else {
        large_file_icon_for_path_sized(&entry.path, LARGE_ICON_SIZE).into_any_element()
    }
}

fn large_icon_filename(
    ix: usize,
    entry: &FileEntry,
    show_file_name_extensions: bool,
    font: &gpui::Font,
    name_click_entry: FileEntry,
    window: &Window,
    cx: &mut Context<ExplorerView>,
) -> AnyElement {
    let lines = large_icon_filename_lines(
        entry.display_name_with_extensions(show_file_name_extensions),
        font,
        window.text_system(),
    );
    let name = div()
        .flex()
        .flex_col()
        .w(px(large_icon_filename_text_width()))
        .max_h(px(LARGE_ICON_TEXT_LINE_HEIGHT * LARGE_ICON_TEXT_ROWS as f32))
        .overflow_hidden()
        .text_center()
        .text_size(px(LARGE_ICON_TEXT_SIZE))
        .line_height(px(LARGE_ICON_TEXT_LINE_HEIGHT))
        .font(font.clone())
        .children(lines.into_iter().map(|line| {
            div()
                .w_full()
                .h(px(LARGE_ICON_TEXT_LINE_HEIGHT))
                .flex_shrink_0()
                .whitespace_nowrap()
                .child(line)
        }))
        .id(("explorer-large-icon-name", ix));

    add_entry_primary_click(name, name_click_entry, EntryClickTarget::Name, cx).into_any_element()
}

fn large_icon_rename_input(
    focus_handle: Option<FocusHandle>,
    font: &gpui::Font,
    rows: usize,
    cx: &mut Context<ExplorerView>,
) -> AnyElement {
    let entity = cx.entity();
    div()
        .debug_selector(|| "large-icon-rename-input".to_owned())
        .on_mouse_down(MouseButton::Right, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_mouse_up(
            MouseButton::Right,
            cx.listener(|this, event: &MouseUpEvent, window, cx| {
                open_text_context_menu_from_event(this, ActiveTextInput::Rename, event, window, cx);
                cx.stop_propagation();
            }),
        )
        .key_context("ExplorerRenameInput wrapped = true")
        .w(px(large_icon_filename_text_width() + 6.0))
        .h(px(LARGE_ICON_TEXT_LINE_HEIGHT * rows as f32 + 4.0))
        .px(px(2.0))
        .py(px(1.0))
        .occlude()
        .border_1()
        .border_color(rgb(0x0078d7))
        .bg(rgb(0xffffff))
        .cursor(CursorStyle::IBeam)
        .font(font.clone())
        .text_size(px(LARGE_ICON_TEXT_SIZE))
        .line_height(px(LARGE_ICON_TEXT_LINE_HEIGHT))
        .overflow_hidden()
        .when_some(focus_handle.as_ref(), |this, focus_handle| {
            this.track_focus(focus_handle)
        })
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, event: &MouseDownEvent, _, cx| {
                this.close_text_context_menu(ActiveTextInput::Rename);
                this.on_rename_mouse_down(event);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, cx| {
            this.on_rename_mouse_move(event);
            cx.stop_propagation();
            cx.notify();
        }))
        .on_mouse_up(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, _, cx| {
                this.on_rename_mouse_up(event);
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .on_mouse_up_out(
            MouseButton::Left,
            cx.listener(|this, event: &MouseUpEvent, window, cx| {
                if this.text_context_menu_contains_position(
                    ActiveTextInput::Rename,
                    event.position,
                    window,
                ) {
                    return;
                } else if this.active_text_input_is_selecting() {
                    this.on_rename_mouse_up(event);
                    cx.stop_propagation();
                    cx.notify();
                } else if this.finish_active_input_for_pointer_interaction(
                    ActiveTextInput::Rename,
                    window,
                    cx,
                ) {
                    cx.notify();
                }
            }),
        )
        .child(wrapped_rename_text_element(entity))
        .into_any_element()
}

fn filename_text_width(name_column_width: f32) -> f32 {
    (name_column_width - NAME_CELL_LEFT_PADDING - FILE_ICON_SLOT_WIDTH - NAME_ICON_TEXT_GAP)
        .max(0.0)
}

fn available_filename_text_width(viewport_width: f32) -> f32 {
    filename_text_width(viewport_width)
}

fn recursive_result_text_width(name_column_width: f32) -> f32 {
    (available_filename_text_width(name_column_width) - DETAILS_ROW_HORIZONTAL_BORDER_ALLOWANCE)
        .max(0.0)
}

fn truncated_text(
    text: &str,
    available_width: f32,
    text_color: u32,
    font: &gpui::Font,
    window: &Window,
) -> SharedString {
    truncated_text_with_size(
        text,
        available_width,
        NAME_TEXT_SIZE,
        text_color,
        font,
        window,
    )
}

fn truncated_text_with_size(
    text: &str,
    available_width: f32,
    text_size: f32,
    text_color: u32,
    name_font: &gpui::Font,
    window: &Window,
) -> SharedString {
    let mut runs = vec![TextRun {
        len: text.len(),
        font: name_font.clone(),
        color: rgb(text_color).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }];

    window
        .text_system()
        .line_wrapper(name_font.clone(), px(text_size))
        .truncate_line(
            SharedString::from(text.to_owned()),
            px(available_width),
            NAME_TRUNCATION_SUFFIX,
            &mut runs,
        )
}

fn text_cell_width(column_width: f32) -> f32 {
    (column_width - TEXT_CELL_HORIZONTAL_PADDING * 2.0).max(0.0)
}

fn file_column_cell(
    cx: &mut App,
    kind: FileColumnKind,
    entry: &FileEntry,
    width: f32,
    date_format: &str,
    font: &gpui::Font,
    window: &Window,
) -> Div {
    let (text, right) = match kind {
        FileColumnKind::DateModified => (
            if super::trash::is_item(&entry.path) && entry.modified.is_none() {
                "Unknown".into()
            } else {
                format_timestamp(entry.modified, date_format)
            },
            false,
        ),
        FileColumnKind::Type => (entry.type_label(), false),
        FileColumnKind::Size => (format_size(entry.size), true),
        FileColumnKind::ReadingProgress => (
            crate::epub_reader::progress_label(&entry.path, cx).unwrap_or_default(),
            true,
        ),
    };

    text_cell(text, width, right, font, window)
}

fn selection_modifiers_for_click(event: &ClickEvent) -> SelectionModifiers {
    SelectionModifiers::from_gpui(event.modifiers())
}

fn is_normal_entry_click(event: &ClickEvent) -> bool {
    match event {
        ClickEvent::Mouse(event) => event.down.button == MouseButton::Left,
        ClickEvent::Keyboard(_) => true,
    }
}

fn is_mouse_entry_click(event: &ClickEvent) -> bool {
    matches!(event, ClickEvent::Mouse(_))
}

fn is_alt_entry_double_click(event: &ClickEvent, click_count: usize) -> bool {
    match event {
        ClickEvent::Mouse(event) => {
            event.down.button == MouseButton::Left && click_count == 2 && event.up.modifiers.alt
        }
        ClickEvent::Keyboard(_) => false,
    }
}

fn directory_open_mode_for_entry_click(
    event: &ClickEvent,
    click_count: usize,
) -> DirectoryOpenMode {
    if is_secondary_entry_double_click(event, click_count) {
        DirectoryOpenMode::NewTab
    } else {
        DirectoryOpenMode::CurrentTab
    }
}

fn is_secondary_entry_double_click(event: &ClickEvent, click_count: usize) -> bool {
    match event {
        ClickEvent::Mouse(event) => {
            event.down.button == MouseButton::Left
                && click_count == 2
                && event.up.modifiers.secondary()
        }
        ClickEvent::Keyboard(_) => false,
    }
}

fn text_cell(text: String, width: f32, right: bool, font: &gpui::Font, window: &Window) -> Div {
    let text = truncated_text(
        &text,
        text_cell_width(width),
        TEXT_CELL_TEXT_COLOR,
        font,
        window,
    );

    let cell = div()
        .flex()
        .items_center()
        .h_full()
        .w(px(width))
        .flex_shrink_0()
        .overflow_hidden()
        .px(px(TEXT_CELL_HORIZONTAL_PADDING))
        .text_size(px(12.0))
        .text_color(rgb(TEXT_CELL_TEXT_COLOR))
        .child(text);

    if right {
        cell.justify_end()
    } else {
        cell.justify_start()
    }
}

// Display order is left to right. Measure the most important items first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum RepositoryItem {
    Makeup,
    Lines,
    Language,
    Commits,
    Branch,
}

fn render_repository_status(
    codebase: Option<&CodebaseSummary>,
    git: Option<&GitRepositoryStatus>,
    has_clipboard: bool,
) -> AnyElement {
    let mut items = Vec::new();
    if let Some(git) = git {
        items.push((
            RepositoryItem::Branch,
            status_bar_icon_label(
                GIT_BRANCH_ICON.clone(),
                git.branch.clone(),
                "git-branch-status",
                git_branch_tooltip(&git.branch),
            ),
        ));
        if let Some(divergence) = git.divergence {
            items.push((
                RepositoryItem::Commits,
                status_bar_icon_label(
                    GIT_ICON.clone(),
                    git_divergence_label(divergence),
                    "git-divergence-status",
                    git_divergence_tooltip(divergence),
                ),
            ));
        }
    }
    if let Some(summary) = codebase {
        let total_code = summary.total_label();
        items.push((
            RepositoryItem::Lines,
            div()
                .id("codebase-lines-of-code")
                .debug_selector(|| "codebase-lines-of-code".to_owned())
                .cursor_default()
                .tooltip(explorer_tooltip(lines_of_code_tooltip(&total_code)))
                .child(SharedString::from(total_code))
                .into_any_element(),
        ));
        if let Some(leading_language) = summary.leading_language_label() {
            items.push((
                RepositoryItem::Language,
                div()
                    .id("codebase-leading-language")
                    .debug_selector(|| "codebase-leading-language".to_owned())
                    .tooltip(explorer_tooltip(leading_language.clone()))
                    .child(SharedString::from(leading_language))
                    .into_any_element(),
            ));
        }
        items.push((
            RepositoryItem::Makeup,
            render_codebase_makeup_bar(summary).into_any_element(),
        ));
    }

    if items.is_empty() {
        return div().flex_1().into_any_element();
    }

    // The flex slot gets exactly what remains after the left labels and clipboard.
    // Measure before placing anything so resizing never uses the previous frame's width.
    canvas(
        move |bounds, window, cx| {
            let space = gpui::size(
                gpui::AvailableSpace::MaxContent,
                gpui::AvailableSpace::MaxContent,
            );
            let mut remaining = bounds.size.width;
            let mut visible = Vec::new();
            for (kind, mut item) in items {
                let size = item.layout_as_root(space, window, cx);
                if !visible.is_empty() || has_clipboard {
                    remaining -= px(STATUS_BAR_DIVIDER_WIDTH);
                }
                if size.width > remaining {
                    break;
                }
                remaining -= size.width;
                visible.push((kind, item, size));
            }

            visible.sort_unstable_by_key(|(kind, _, _)| *kind);
            let mut right = bounds.right();
            let mut elements = Vec::with_capacity(visible.len() * 2);
            for (_, mut item, size) in visible.into_iter().rev() {
                if !elements.is_empty() || has_clipboard {
                    let divider = if elements.is_empty() {
                        clipboard_status_bar_separator()
                    } else {
                        status_bar_separator().into_any_element()
                    };
                    let mut divider = div().flex().child(divider).into_any_element();
                    let divider_size = divider.layout_as_root(space, window, cx);
                    right -= divider_size.width;
                    divider.prepaint_at(
                        gpui::point(right, bounds.center().y - divider_size.height / 2.0),
                        window,
                        cx,
                    );
                    elements.push(divider);
                }
                right -= size.width;
                item.prepaint_at(
                    gpui::point(right, bounds.center().y - size.height / 2.0),
                    window,
                    cx,
                );
                elements.push(item);
            }
            elements
        },
        |_, elements, window, cx| {
            for mut element in elements {
                element.paint(window, cx);
            }
        },
    )
    .flex_1()
    .min_w(px(0.0))
    .h_full()
    .into_any_element()
}

fn render_codebase_makeup_bar(summary: &CodebaseSummary) -> Div {
    let separator_count = summary.languages.len().saturating_sub(1);
    let separator_width = CODEBASE_MAKEUP_SEPARATOR_WIDTH * separator_count as f32;
    let language_width = (CODEBASE_MAKEUP_BAR_WIDTH - separator_width).max(0.0);
    let widths = language_segment_widths(&summary.languages, summary.total_code, language_width);
    let colors = summary
        .languages
        .iter()
        .map(|language| language.color)
        .collect::<Vec<_>>();
    let segments = codebase_makeup_segments(&widths, &colors);

    div()
        .debug_selector(|| "codebase-makeup-bar".to_owned())
        .relative()
        .h(px(CODEBASE_MAKEUP_BAR_HEIGHT))
        .w(px(CODEBASE_MAKEUP_BAR_WIDTH))
        .flex_shrink_0()
        .overflow_hidden()
        .rounded(px(CODEBASE_MAKEUP_BAR_RADIUS))
        .bg(rgb(CODEBASE_MAKEUP_SEPARATOR_COLOR))
        .child(
            canvas(
                {
                    let segments = segments.clone();
                    move |_, _, _| segments
                },
                |bounds, segments, window, _| {
                    for segment in segments {
                        if segment.width <= 0.0 {
                            continue;
                        }

                        let segment_bounds = Bounds {
                            origin: gpui::point(
                                bounds.origin.x + px(segment.left),
                                bounds.origin.y,
                            ),
                            size: gpui::size(px(segment.width), bounds.size.height),
                        };
                        window.paint_quad(
                            gpui::fill(segment_bounds, rgb(segment.color)).corner_radii(
                                codebase_makeup_segment_corner_radii(&segment, bounds.size.height),
                            ),
                        );
                    }
                },
            )
            .size_full(),
        )
        .children(
            summary
                .languages
                .iter()
                .zip(segments)
                .enumerate()
                .filter_map(|(ix, (language, segment))| {
                    (segment.width > 0.0).then(|| {
                        div()
                            .id(("codebase-makeup-segment", ix))
                            .debug_selector(move || format!("codebase-makeup-segment-{ix}"))
                            .absolute()
                            .left(px(segment.left))
                            .top(px(0.0))
                            .h_full()
                            .w(px(segment.width))
                            .cursor_default()
                            .tooltip(explorer_tooltip(summary.language_tooltip(language)))
                            .into_any_element()
                    })
                }),
        )
}

fn codebase_makeup_segments(widths: &[f32], colors: &[u32]) -> Vec<CodebaseMakeupSegment> {
    let segment_count = widths.len().min(colors.len());
    let mut left = 0.0;
    let mut segments = Vec::with_capacity(segment_count);

    for ix in 0..segment_count {
        let width = widths[ix].max(0.0).round();
        segments.push(CodebaseMakeupSegment {
            left,
            width,
            color: colors[ix],
            round_left: false,
            round_right: false,
        });

        left += width;
        if ix + 1 < segment_count {
            left += CODEBASE_MAKEUP_SEPARATOR_WIDTH;
        }
    }

    let first_visible = segments.iter().position(|segment| segment.width > 0.0);
    let last_visible = segments.iter().rposition(|segment| segment.width > 0.0);
    if let Some(ix) = first_visible {
        segments[ix].round_left = true;
    }
    if let Some(ix) = last_visible {
        segments[ix].round_right = true;
    }

    segments
}

fn codebase_makeup_segment_corner_radii(
    segment: &CodebaseMakeupSegment,
    height: Pixels,
) -> gpui::Corners<Pixels> {
    let radius = px(CODEBASE_MAKEUP_BAR_RADIUS);
    gpui::Corners {
        top_left: if segment.round_left { radius } else { px(0.0) },
        top_right: if segment.round_right { radius } else { px(0.0) },
        bottom_right: if segment.round_right { radius } else { px(0.0) },
        bottom_left: if segment.round_left { radius } else { px(0.0) },
    }
    .clamp_radii_for_quad_size(gpui::size(px(segment.width), height))
}

fn git_entry_marker_strip(marker: GitEntryMarker) -> Div {
    let color = match marker {
        GitEntryMarker::New => 0x289a47,     // 36a646
        GitEntryMarker::Changed => 0xfcc629, // e69500
    };
    div()
        .debug_selector(|| "git-entry-marker-strip".to_owned())
        .absolute()
        .left(px(-1.0))
        .top(px(-1.0))
        .bottom(px(-1.0))
        .w(px(4.0))
        .bg(rgb(color))
}

fn render_clipboard_status(
    summary: ClipboardSummary,
    cx: &mut Context<ExplorerView>,
) -> AnyElement {
    div()
        .id("clipboard-status")
        .debug_selector(|| "clipboard-status".to_owned())
        .flex()
        .flex_row()
        .items_center()
        .h(px(20.0))
        .max_w(px(STATUS_BAR_CLIPBOARD_MAX_WIDTH))
        .min_w(px(0.0))
        .px(px(4.0))
        .gap(px(STATUS_BAR_GIT_ITEM_GAP))
        .rounded(px(4.0))
        .cursor_default()
        .hover(|style| style.bg(rgb(NAV_BUTTON_HOVER_BG)))
        .active(|style| style.opacity(NAV_BUTTON_ACTIVE_OPACITY))
        .on_hover(cx.listener(|this, hovered: &bool, _, cx| {
            this.set_clipboard_status_hovered(*hovered, cx);
        }))
        .on_mouse_down(MouseButton::Left, |_, _, cx| {
            cx.stop_propagation();
        })
        .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
            this.close_context_menu();
            this.open_utility_menu = None;
            if this.commit_active_rename_before_interaction(window, cx) {
                this.paste_clipboard(window, cx);
            }
            cx.stop_propagation();
            cx.notify();
        }))
        .child(
            div()
                .flex_shrink_0()
                .child(image_icon(PASTE_ICON.clone(), 14.0, 14.0)),
        )
        .child(
            div()
                .min_w(px(0.0))
                .truncate()
                .child(SharedString::from(summary.label)),
        )
        .into_any_element()
}

fn clipboard_status_popup_layout(
    viewport_size: gpui::Size<Pixels>,
    preferred_width: f32,
) -> ClipboardStatusPopupLayout {
    let viewport_width = f32::from(viewport_size.width);
    let viewport_height = f32::from(viewport_size.height);
    let bottom = STATUS_BAR_HEIGHT + CLIPBOARD_STATUS_POPUP_STATUS_GAP;
    let available_width = (viewport_width - CLIPBOARD_STATUS_POPUP_RIGHT_INSET * 2.0).max(1.0);
    let available_height = (viewport_height - bottom - CLIPBOARD_STATUS_POPUP_TOP_INSET).max(1.0);

    ClipboardStatusPopupLayout {
        width: preferred_width
            .max(CLIPBOARD_STATUS_POPUP_MIN_WIDTH)
            .min(CLIPBOARD_STATUS_POPUP_MAX_WIDTH)
            .min(available_width),
        max_height: CLIPBOARD_STATUS_POPUP_MAX_HEIGHT.min(available_height),
        right: CLIPBOARD_STATUS_POPUP_RIGHT_INSET,
        bottom,
    }
}

fn status_bar_icon_label(
    icon: Arc<Image>,
    label: String,
    debug_selector: &'static str,
    tooltip: SharedString,
) -> AnyElement {
    div()
        .id(debug_selector)
        .debug_selector(move || debug_selector.to_owned())
        .flex()
        .flex_row()
        .items_center()
        .gap(px(STATUS_BAR_GIT_ITEM_GAP))
        .cursor_default()
        .child(image_icon(
            icon,
            STATUS_BAR_GIT_ICON_SIZE,
            STATUS_BAR_GIT_ICON_SIZE,
        ))
        .child(SharedString::from(label))
        .tooltip(explorer_tooltip(tooltip))
        .into_any_element()
}

fn git_divergence_label(divergence: GitDivergence) -> String {
    format!(
        "{} / {}",
        divergence.outgoing.separate_with_commas(),
        divergence.incoming.separate_with_commas()
    )
}

fn git_branch_tooltip(branch: &str) -> SharedString {
    SharedString::from(format!("Current Branch: {branch}"))
}

fn git_divergence_tooltip(divergence: GitDivergence) -> SharedString {
    SharedString::from(format!(
        "{} outgoing / {} incoming commits",
        divergence.outgoing.separate_with_commas(),
        divergence.incoming.separate_with_commas()
    ))
}

fn lines_of_code_tooltip(total_code: &str) -> SharedString {
    SharedString::from(format!("{total_code} Lines of Code"))
}

const STATUS_BAR_DIVIDER_MARGIN: f32 = 12.0;
const STATUS_BAR_DIVIDER_WIDTH: f32 = STATUS_BAR_DIVIDER_MARGIN * 2.0 + 1.0;

fn status_bar_separator() -> Div {
    div()
        .h(px(14.0))
        .w(px(1.0))
        .mx(px(STATUS_BAR_DIVIDER_MARGIN))
        .flex_shrink_0()
        .bg(rgb(STATUS_BAR_SEPARATOR_COLOR))
}

fn clipboard_status_bar_separator() -> AnyElement {
    status_bar_separator()
        .id("clipboard-status-divider")
        .debug_selector(|| "clipboard-status-divider".to_owned())
        .into_any_element()
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FolderStatusSummary {
    total_items: String,
    selection_info: Option<String>,
}

fn folder_status_summary(
    entries: &[FileEntry],
    selected_indices: &BTreeSet<usize>,
) -> FolderStatusSummary {
    let total_items = count_label(entries.len(), "item", "items");
    let mut folder_count = 0;
    let mut file_count = 0;
    let mut file_size = 0;

    for ix in selected_indices {
        let Some(entry) = entries.get(*ix) else {
            continue;
        };

        if entry.is_directory_like() {
            folder_count += 1;
        } else {
            file_count += 1;
            file_size += entry.size.unwrap_or(0);
        }
    }

    let selection_info = match (folder_count, file_count) {
        (0, 0) => None,
        (0, files) => Some(format!(
            "{} selected  {}",
            count_label(files, "file", "files"),
            format_size(Some(file_size))
        )),
        (folders, 0) => Some(format!(
            "{} selected",
            count_label(folders, "folder", "folders")
        )),
        (folders, files) => Some(format!(
            "{}, {} selected",
            count_label(folders, "folder", "folders"),
            count_label(files, "file", "files")
        )),
    };

    FolderStatusSummary {
        total_items,
        selection_info,
    }
}

fn count_label(count: usize, singular: &str, plural: &str) -> String {
    let name = if count == 1 { singular } else { plural };
    let count_friendly = count.separate_with_commas();
    format!("{count_friendly} {name}")
}

#[cfg(test)]
mod tests {

    use std::{
        collections::BTreeSet,
        fs,
        io::Cursor,
        path::{Path, PathBuf},
        time::Duration,
    };

    use gpui::{
        AppContext, Bounds, ClickEvent, ClipboardItem, ExternalPaths, Image, ImageFormat,
        KeyboardClickEvent, Modifiers, MouseButton, MouseClickEvent, MouseDownEvent, MouseUpEvent,
        Pixels, Point, SharedString,
    };
    use pdf_oxide::{api::PdfBuilder, writer::PageSize};

    use crate::explorer::context_menu::{
        ContextMenuCommand, ContextMenuIconSlot, ContextMenuItem, ContextMenuSource,
        ContextMenuState,
    };
    use crate::explorer::{
        DirectoryKind,
        address_bar::folder_suggestions_for_input,
        clipboard::{
            ClipboardMetric, ClipboardSummaryDetails, FileClipboard, FileClipboardOperation,
            clipboard_item_for_files, clipboard_summary, initialize_clipboard_summary,
            write_to_clipboard_and_refresh,
        },
        codebase_summary::{CodebaseLanguageSummary, CodebaseSummary},
        constants::{
            COLUMN_NAME_MIN_WIDTH, COLUMN_TYPE_WIDTH, EMPTY_FOLDER_MESSAGE, EMPTY_FOLDER_TEXT_SIZE,
            EMPTY_FOLDER_TOP_MARGIN, EXPLORER_COPY_GREEN, FILE_ICON_SLOT_WIDTH, MB_BYTES,
            NAV_BUTTON_ACTIVE_OPACITY, UTILITY_BAR_HORIZONTAL_PADDING,
        },
        entry::FileEntry,
        filesystem::NetworkDriveState,
        git_status::{GitDivergence, GitRepositoryStatus},
        navigation::DirectoryOpenMode,
        selection::SelectionModifiers,
        sidebar::{SidebarDragIdentity, SidebarItem, SidebarItemKind, SidebarSections},
        sidebar_group_view::DriveCapacity,
        test_support::{TempDir, selected_names, test_view_entity, test_view_entity_at_path},
        view::{ExplorerView, OperationNoticeKind, ViewModeSelection},
    };

    use super::{
        CLIPBOARD_STATUS_POPUP_SHOW_DELAY, CODEBASE_MAKEUP_BAR_WIDTH,
        CODEBASE_MAKEUP_SEPARATOR_WIDTH, CONTEXT_MENU_MAX_WIDTH, CONTEXT_MENU_MIN_WIDTH,
        CUT_ITEM_OPACITY, ClipboardStatusPopupLayout, CodebaseMakeupSegment,
        DETAILS_ROW_HORIZONTAL_BORDER_ALLOWANCE, DIRECTORY_BAR_HEIGHT,
        DROP_INDICATOR_TARGET_MAX_WIDTH, DetailsNameWidths, FILE_COLUMN_HEADER_HOVER_BG,
        FILE_ENTRY_BG, FILE_ENTRY_HOVER_BG, FILE_ENTRY_INACTIVE_SELECTED_BG,
        FILE_ENTRY_INACTIVE_SELECTED_BORDER, FILE_ENTRY_SELECTED_BG, FILE_SORT_CHEVRON_ICON_SIZE,
        IMAGE_HOVER_PREVIEW_OFFSET_X, IMAGE_HOVER_PREVIEW_OFFSET_Y, ImageHoverPreview,
        NAME_CELL_LEFT_PADDING, NAME_ICON_TEXT_GAP, NAVBAR_HEIGHT, RECURSIVE_SEARCH_ROW_HEIGHT,
        ROW_HEIGHT, RecursiveSearchProgressSnapshot, SIDEBAR_COLLAPSED_GROUP_GAP,
        SIDEBAR_GROUP_GAP, SIDEBAR_ITEM_GAP, TITLEBAR_HEIGHT, address_suggestions_top,
        available_filename_text_width, clipboard_status_popup_layout, codebase_makeup_segments,
        context_menu_action_width_for_text_width, context_menu_detail_width_for_text_widths,
        context_menu_text_width, context_menu_width, context_menu_width_for_natural_width,
        copied_directory_address, details_name_physical_text_width, details_name_width_policy,
        directory_open_mode_for_entry_click, drive_capacity_fill_color,
        drop_indicator_target_width, effective_sidebar_is_visible, effective_sidebar_layout_width,
        entry_row_hover_enabled, file_entry_background_color, file_entry_tile_border_color,
        filename_text_width, folder_status_summary, format_address_path, git_branch_tooltip,
        git_divergence_label, git_divergence_tooltip, image_hover_preview_origin,
        image_hover_preview_render_size, is_alt_entry_double_click, is_normal_entry_click,
        is_secondary_entry_double_click, lines_of_code_tooltip,
        open_current_folder_context_menu_from_event, operation_notice_style,
        recursive_result_path_tooltip, recursive_result_text_width, search_working_detail,
        selection_modifiers_for_click, sidebar_auto_hide_is_active, sidebar_context_menu_is_active,
        sidebar_context_menu_target, sidebar_group_is_expanded, sidebar_item_is_current,
        sidebar_item_is_dragging, sidebar_pin_path_from_value, sidebar_row_background_color,
        sort_indicator_direction, text_cell_width,
    };
    use crate::settings::{
        AddressSlash, FileSortColumn, FileSortSettings, FileViewMode, SearchMode, SettingsState,
        SidebarGroupKind, SidebarHiddenItem, SidebarOrderItem, SortDirection,
    };

    fn entry_names(view: &ExplorerView) -> Vec<String> {
        view.entries
            .iter()
            .map(|entry| entry.name.clone())
            .collect()
    }

    #[test]
    fn drive_capacity_fill_turns_red_only_below_twelve_percent_free() {
        let color = |available_bytes| {
            drive_capacity_fill_color(DriveCapacity {
                total_bytes: 10_000,
                available_bytes,
            })
        };
        assert_eq!(color(0), 0xc42b1c);
        assert_eq!(color(1_199), 0xc42b1c);
        assert_eq!(color(1_200), 0x0078d4);
        assert_eq!(color(1_201), 0x0078d4);
    }

    #[test]
    fn drive_capacity_fill_detects_one_byte_below_threshold_on_large_drives() {
        let unit = u64::MAX / 100;
        let capacity = DriveCapacity {
            total_bytes: 100 * unit,
            available_bytes: 12 * unit - 1,
        };
        assert_eq!(drive_capacity_fill_color(capacity), 0xc42b1c);
    }

    #[test]
    fn hosted_address_suggestions_start_below_the_shared_address_bar() {
        let standalone_top = address_suggestions_top(false);
        let hosted_top = address_suggestions_top(true);

        assert_eq!(hosted_top - standalone_top, TITLEBAR_HEIGHT);
        assert_eq!(
            standalone_top,
            ((NAVBAR_HEIGHT - DIRECTORY_BAR_HEIGHT) / 2.0) + DIRECTORY_BAR_HEIGHT
        );
        assert!(hosted_top >= TITLEBAR_HEIGHT + DIRECTORY_BAR_HEIGHT);
    }

    #[gpui::test]
    fn standalone_address_suggestions_render_below_the_address_input(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        fs::create_dir(temp.path().join("child")).expect("create suggested directory");
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                assert!(view.start_address_bar_edit(window, cx));
                view.active_address_bar
                    .as_mut()
                    .expect("active address edit")
                    .suggestions = folder_suggestions_for_input("", temp.path(), true);
                cx.notify();
            });
        });
        cx.run_until_parked();

        let input = cx
            .debug_bounds("directory-bar-input")
            .expect("address input bounds");
        let suggestion = cx
            .debug_bounds("address-suggestion-0")
            .expect("address suggestion bounds");
        assert!(suggestion.origin.y >= input.bottom());
    }

    fn hovered_entry_name(view: &ExplorerView) -> Option<String> {
        view.hovered_entry_path
            .as_ref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy().into_owned())
    }

    fn test_view_entity_with_mode<'a>(
        cx: &'a mut gpui::TestAppContext,
        file_names: &[&str],
        mode: FileViewMode,
    ) -> (
        TempDir,
        gpui::Entity<ExplorerView>,
        &'a mut gpui::VisualTestContext,
    ) {
        let temp = TempDir::new();
        for file_name in file_names {
            fs::write(temp.path().join(file_name), b"file").expect("create test file");
        }

        let mut settings = crate::settings::ExplorerSettings::default();
        settings.view.sort = FileSortSettings {
            column: FileSortColumn::Name,
            direction: SortDirection::Ascending,
        };
        settings.view.mode = mode;
        settings.view.mode_media = mode;
        cx.set_global(SettingsState::for_test(settings.clone()));

        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings)
        });
        (temp, view, cx)
    }

    #[gpui::test]
    fn large_icon_grid_virtualizes_and_reuses_metrics(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity_with_mode(cx, &[], FileViewMode::LargeIcons);
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.all_entries = (0..10_000)
                    .map(|ix| {
                        let name = if ix % 7 == 0 {
                            format!("résumé-文件-{ix}-a longer filename that wraps.txt")
                        } else {
                            format!("item-{ix}.txt")
                        };
                        crate::explorer::entry::FileEntry::test(&name, false, Some(1), None)
                    })
                    .collect::<Vec<_>>()
                    .into();
                view.entries = view.all_entries.to_vec();
                view.invalidate_visible_entries();
                cx.notify();
            })
        });
        run_until_debug_bounds(cx, "explorer-large-icon-entry-0");
        let measurements = cx.update(|_, app| {
            view.update(app, |view, _| {
                assert!(
                    view.large_icon_row_render_count < 32,
                    "constructed {} rows",
                    view.large_icon_row_render_count
                );
                let layout = view.large_icon_layout.as_ref().unwrap();
                let extent = view.large_icon_list_state.max_offset_for_scrollbar().height;
                let viewport = view.large_icon_list_state.viewport_bounds().size.height;
                assert!(
                    (f32::from(extent + viewport) - layout.content_height()).abs() < 0.1,
                    "extent={} viewport={} layout={} first={:?} expected={:?} columns={}",
                    f32::from(extent),
                    f32::from(viewport),
                    layout.content_height(),
                    view.large_icon_list_state.bounds_for_item(0),
                    layout.row_bounds(0),
                    layout.columns
                );
                view.large_icon_filename_cache.measurement_count()
            })
        });
        assert_eq!(measurements, 10_000);

        // Both unchanged redraws and geometry-only resize reuse all filename metrics.
        cx.refresh().unwrap();
        cx.run_until_parked();
        cx.simulate_resize(gpui::size(gpui::px(900.), gpui::px(700.)));
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert_eq!(
                    view.large_icon_filename_cache.measurement_count(),
                    measurements
                );
                assert!(view.large_icon_row_render_count < 32);
                let layout = view.large_icon_layout.as_ref().unwrap();
                let height = f32::from(view.large_icon_list_state.viewport_bounds().size.height);
                view.set_scroll_offset(layout.content_height() - height);
                cx.notify();
            })
        });
        run_until_debug_bounds(cx, "explorer-large-icon-entry-9999");
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert!(view.large_icon_row_render_count < 32);
                assert_eq!(
                    view.large_icon_filename_cache.measurement_count(),
                    measurements
                );
                view.entries.reverse();
                view.invalidate_visible_entries();
                view.scroll_to_top();
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                assert_eq!(
                    view.large_icon_filename_cache.measurement_count(),
                    measurements
                );
                view.entries[0].name = "renamed filename.txt".into();
                view.invalidate_visible_entries();
                cx.notify();
            })
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, _| {
                assert_eq!(
                    view.large_icon_filename_cache.measurement_count(),
                    measurements + 1
                );
            })
        });
    }

    #[gpui::test]
    fn large_icon_shift_actions_extend_ranges_and_scroll_focus(cx: &mut gpui::TestAppContext) {
        use crate::explorer::{
            ExtendLargeIconDown, ExtendLargeIconLeft, ExtendLargeIconRight, ExtendLargeIconUp,
        };

        let names = (0..180)
            .map(|ix| format!("item-{ix:03}.txt"))
            .collect::<Vec<_>>();
        let refs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let (_temp, view, cx) = test_view_entity_with_mode(cx, &refs, FileViewMode::LargeIcons);
        run_until_debug_bounds(cx, "explorer-large-icon-entry-0");
        let columns = cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.select_single_index(1);
                cx.notify();
                view.large_icon_layout.as_ref().unwrap().columns
            })
        });

        cx.dispatch_action(ExtendLargeIconRight);
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.selection.selected_indices, (1..=2).collect());
        });
        cx.dispatch_action(ExtendLargeIconLeft);
        cx.dispatch_action(ExtendLargeIconDown);
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.selection.focused_index, Some(1 + columns));
            assert_eq!(view.selection.selected_indices, (1..=1 + columns).collect());
        });
        cx.dispatch_action(ExtendLargeIconUp);
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.selection.focused_index, Some(1));
            assert_eq!(view.selection.selected_indices, [1].into_iter().collect());
        });

        for _ in 0..12 {
            cx.dispatch_action(ExtendLargeIconDown);
        }
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            let last = view.entries.len() - 1;
            let last_row = last / columns;
            let focused = (1 + 12.min(last_row) * columns).min(last);
            assert_eq!(view.selection.anchor_index, Some(1));
            assert_eq!(view.selection.focused_index, Some(focused));
            assert_eq!(view.selection.selected_indices, (1..=focused).collect());
            let metrics = view.scrollbar_metrics().unwrap();
            assert!(metrics.scroll_top > 0.0);
            let (_, top, _, height) = view
                .large_icon_layout
                .as_ref()
                .unwrap()
                .index_bounds(focused)
                .unwrap();
            assert!(top >= metrics.scroll_top - 0.1);
            assert!(top + height <= metrics.scroll_top + metrics.viewport_height + 0.1);
        });
    }

    fn assert_delete_preserves_scrolled_position(
        cx: &mut gpui::TestAppContext,
        mode: FileViewMode,
        trash: bool,
        row_boundary: bool,
    ) {
        let names = (0..180)
            .map(|ix| {
                if ix % 3 == 0 {
                    format!("item-{ix:03}-a longer filename that wraps across several lines.txt")
                } else {
                    format!("item-{ix:03}.txt")
                }
            })
            .collect::<Vec<_>>();
        let refs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let (_temp, view, cx) = test_view_entity_with_mode(cx, &refs, mode);
        run_until_debug_bounds(
            cx,
            if mode == FileViewMode::LargeIcons {
                "explorer-large-icon-entry-0"
            } else {
                "explorer-entry-0"
            },
        );
        let (target, before) = cx.update(|_, app| {
            view.update(app, |view, cx| {
                let (target, scroll_top) = if mode == FileViewMode::LargeIcons {
                    let layout = view.large_icon_layout.as_ref().unwrap();
                    (
                        7 * layout.columns + usize::from(!row_boundary),
                        layout.row_bounds(5).unwrap().top + 19.0,
                    )
                } else {
                    (40, 30.0 * view.entry_row_height() + 7.0)
                };
                view.set_scroll_offset(scroll_top);
                cx.notify();
                (target, scroll_top)
            })
        });
        cx.run_until_parked();

        // Repeat from the replacement selection to cover consecutive deletions.
        for _ in 0..2 {
            let (deleted, next) = cx.update(|_, app| {
                view.update(app, |view, cx| {
                    let deleted = view.entries[target].path.clone();
                    let next = view.entries[target + 1].path.clone();
                    view.restore_selection_from_paths(std::slice::from_ref(&deleted));
                    if trash {
                        view.trash_selected_paths(cx);
                    } else {
                        view.pending_permanent_delete =
                            Some(crate::explorer::view::PendingPermanentDelete {
                                paths: vec![deleted.clone()],
                            });
                        view.confirm_pending_permanent_delete(cx);
                        cx.notify();
                    }
                    (deleted, next)
                })
            });
            cx.run_until_parked();
            assert!(!deleted.exists());
            cx.read_entity(&view, |view, _| {
                assert_eq!(view.selected_paths(), vec![next]);
                crate::explorer::test_support::assert_approx_eq(
                    view.scrollbar_metrics().unwrap().scroll_top,
                    before,
                );
                assert!(view.pending_delete_reveal.borrow().is_none());
            });
        }
    }

    #[gpui::test]
    fn large_icon_permanent_delete_preserves_position(cx: &mut gpui::TestAppContext) {
        assert_delete_preserves_scrolled_position(cx, FileViewMode::LargeIcons, false, false);
    }

    #[gpui::test]
    fn large_icon_trash_preserves_position_at_row_boundary(cx: &mut gpui::TestAppContext) {
        assert_delete_preserves_scrolled_position(cx, FileViewMode::LargeIcons, true, true);
    }

    #[gpui::test]
    fn details_permanent_delete_preserves_position(cx: &mut gpui::TestAppContext) {
        assert_delete_preserves_scrolled_position(cx, FileViewMode::Details, false, false);
    }

    #[gpui::test]
    fn large_icon_delete_clamps_position_when_final_row_disappears(cx: &mut gpui::TestAppContext) {
        let names = (0..180)
            .map(|ix| format!("item-{ix:03}.txt"))
            .collect::<Vec<_>>();
        let refs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let (_temp, view, cx) = test_view_entity_with_mode(cx, &refs, FileViewMode::LargeIcons);
        run_until_debug_bounds(cx, "explorer-large-icon-entry-0");
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.set_scroll_offset(view.scrollbar_metrics().unwrap().scroll_max);
                cx.notify();
            });
        });
        cx.run_until_parked();
        let previous = cx.update(|_, app| {
            view.update(app, |view, cx| {
                let layout = view.large_icon_layout.as_ref().unwrap();
                let first = (layout.row_count() - 1) * layout.columns;
                let previous = view.entries[first - 1].path.clone();
                let paths = view.entries[first..]
                    .iter()
                    .map(|entry| entry.path.clone())
                    .collect();
                view.pending_permanent_delete =
                    Some(crate::explorer::view::PendingPermanentDelete { paths });
                view.confirm_pending_permanent_delete(cx);
                cx.notify();
                previous
            })
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.selected_paths(), vec![previous]);
            let metrics = view.scrollbar_metrics().unwrap();
            assert!(metrics.scroll_top > 0.0);
            crate::explorer::test_support::assert_approx_eq(metrics.scroll_top, metrics.scroll_max);
        });
    }

    #[gpui::test]
    fn large_icon_delete_only_item_clears_selection(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) =
            test_view_entity_with_mode(cx, &["only.txt"], FileViewMode::LargeIcons);
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.select_single_index(0);
                view.pending_permanent_delete =
                    Some(crate::explorer::view::PendingPermanentDelete {
                        paths: view.selected_paths(),
                    });
                view.confirm_pending_permanent_delete(cx);
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(view.entries.is_empty());
            assert!(view.selected_paths().is_empty());
        });
    }

    fn recursive_result_test_view<'a>(
        cx: &'a mut gpui::TestAppContext,
        search_mode: SearchMode,
        view_mode: FileViewMode,
    ) -> (
        TempDir,
        PathBuf,
        gpui::Entity<ExplorerView>,
        &'a mut gpui::VisualTestContext,
    ) {
        let temp = TempDir::new();
        let nested_dir = temp.path().join("nested").join("folder");
        fs::create_dir_all(&nested_dir).expect("create recursive result directory");
        let result_path = nested_dir.join("matching-file.txt");
        fs::write(&result_path, b"file").expect("create recursive result file");
        let entry = FileEntry::from_path(result_path.clone()).expect("recursive result entry");

        let mut settings = crate::settings::ExplorerSettings::default();
        settings.view.mode = view_mode;
        settings.view.mode_media = view_mode;
        settings.view.search_mode = search_mode;
        cx.set_global(SettingsState::for_test(settings.clone()));

        let root = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(root, Some(focus_handle), &settings)
        });
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.search.content = "matching".to_owned();
                view.search.recursive_enabled = true;
                view.search.recursive_results_active = true;
                view.entries = vec![entry];
                cx.notify();
            });
        });

        (temp, result_path, view, cx)
    }

    fn add_hover_preview_test_view<'a>(
        cx: &'a mut gpui::TestAppContext,
        path: PathBuf,
        mode: FileViewMode,
    ) -> (gpui::Entity<ExplorerView>, &'a mut gpui::VisualTestContext) {
        cx.update(|app| {
            crate::explorer::image_thumbnails::initialize_for_test(app);
        });
        let mut settings = crate::settings::ExplorerSettings::default();
        // Geometry assertions use a fixed fixture size independent of the default.
        settings.view.media_preview_size = 400;
        settings.view.sort = FileSortSettings {
            column: FileSortColumn::Name,
            direction: SortDirection::Ascending,
        };
        settings.view.mode = mode;
        settings.view.mode_media = mode;
        cx.set_global(SettingsState::for_test(settings.clone()));

        cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.observe_image_thumbnail_cache(cx);
            view
        })
    }

    fn write_test_png(path: &Path) {
        write_test_png_with_dimensions(path, 8, 4);
    }

    fn write_test_png_with_dimensions(path: &Path, width: u32, height: u32) {
        fs::write(path, test_png_bytes(width, height)).expect("write test png");
    }

    fn test_png_bytes(width: u32, height: u32) -> Vec<u8> {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            width,
            height,
            image::Rgba([220, 40, 80, 255]),
        ));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode test png");
        bytes
    }

    fn write_test_pdf_with_page_size(path: &Path, width: f32, height: f32) {
        let mut pdf = PdfBuilder::new()
            .page_size(PageSize::Custom(width, height))
            .margin(20.0)
            .from_text("PDF hover preview")
            .expect("create test PDF");
        pdf.save(path).expect("write test PDF");
    }

    fn write_test_gif_with_dimensions(path: &Path, width: u32, height: u32) {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            encoder
                .set_repeat(image::codecs::gif::Repeat::Infinite)
                .expect("set gif repeat");
            for rgba in [[220, 40, 80, 255], [40, 140, 220, 255]] {
                encoder
                    .encode_frame(image::Frame::from_parts(
                        image::RgbaImage::from_pixel(width, height, image::Rgba(rgba)),
                        0,
                        0,
                        image::Delay::from_numer_denom_ms(80, 1),
                    ))
                    .expect("encode test gif frame");
            }
        }
        fs::write(path, bytes).expect("write test gif");
    }

    fn hover_selector(
        cx: &mut gpui::VisualTestContext,
        selector: &'static str,
        modifiers: Modifiers,
    ) -> Point<Pixels> {
        cx.run_until_parked();
        let position = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} bounds"))
            .center();
        cx.simulate_modifiers_change(modifiers);
        cx.run_until_parked();
        cx.simulate_mouse_move(position, Option::<MouseButton>::None, modifiers);
        position
    }

    fn run_until_image_hover_preview(cx: &mut gpui::VisualTestContext) -> Bounds<Pixels> {
        for _ in 0..5 {
            cx.run_until_parked();
            if let Some(bounds) = cx.debug_bounds("image-hover-preview") {
                return bounds;
            }
        }

        panic!("image hover preview should be visible");
    }

    fn run_until_image_hover_preview_size(
        cx: &mut gpui::VisualTestContext,
        expected: (f32, f32),
    ) -> Bounds<Pixels> {
        for _ in 0..20 {
            cx.run_until_parked();
            if let Some(bounds) = cx.debug_bounds("image-hover-preview")
                && bounds.size.width == gpui::px(expected.0)
                && bounds.size.height == gpui::px(expected.1)
            {
                return bounds;
            }
        }

        panic!("image hover preview should reach size {expected:?}");
    }

    fn run_until_debug_bounds(
        cx: &mut gpui::VisualTestContext,
        selector: &'static str,
    ) -> Bounds<Pixels> {
        for _ in 0..10 {
            cx.run_until_parked();
            if let Some(bounds) = cx.debug_bounds(selector) {
                return bounds;
            }
        }

        panic!("{selector} should be visible");
    }

    fn run_until_text_hover_preview_ready(
        view: &gpui::Entity<ExplorerView>,
        cx: &mut gpui::VisualTestContext,
    ) {
        for _ in 0..10 {
            cx.run_until_parked();
            if cx.read_entity(view, |view, _| {
                view.text_hover_preview_content_for_test().is_some()
            }) {
                return;
            }
        }

        panic!("text hover preview should be ready");
    }

    fn alt_modifiers() -> Modifiers {
        Modifiers {
            alt: true,
            ..Modifiers::default()
        }
    }

    fn secondary_modifiers() -> Modifiers {
        Modifiers {
            control: !cfg!(target_os = "macos"),
            platform: cfg!(target_os = "macos"),
            ..Modifiers::default()
        }
    }

    #[test]
    fn nav_button_active_opacity_dims_button() {
        assert_eq!(NAV_BUTTON_ACTIVE_OPACITY, 0.7);
        assert!(NAV_BUTTON_ACTIVE_OPACITY < 1.0);
    }

    #[gpui::test]
    fn file_item_hover_tracks_only_latest_mouse_moved_entry(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let first = run_until_debug_bounds(cx, "explorer-entry-0").center();
        let second = run_until_debug_bounds(cx, "explorer-entry-1").center();

        cx.simulate_mouse_move(first, Option::<MouseButton>::None, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view).as_deref(), Some("a.txt"));
        });

        cx.simulate_mouse_move(second, Option::<MouseButton>::None, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view).as_deref(), Some("b.txt"));
        });
    }

    #[gpui::test]
    fn window_exit_clears_item_hover_and_preserves_selection(cx: &mut gpui::TestAppContext) {
        for (mode, first_id, second_id) in [
            (
                FileViewMode::Details,
                "explorer-entry-0",
                "explorer-entry-1",
            ),
            (
                FileViewMode::LargeIcons,
                "explorer-large-icon-entry-0",
                "explorer-large-icon-entry-1",
            ),
        ] {
            let (_temp, view, cx) = test_view_entity_with_mode(cx, &["a.txt", "b.txt"], mode);
            let first = run_until_debug_bounds(cx, first_id).center();
            let second = run_until_debug_bounds(cx, second_id).center();
            cx.simulate_click(first, Modifiers::default());
            cx.simulate_mouse_move(first, None, Modifiers::default());
            cx.run_until_parked();
            cx.read_entity(&view, |view, _| {
                assert_eq!(hovered_entry_name(view).as_deref(), Some("a.txt"));
                assert!(view.entry_is_selected(0));
            });

            cx.simulate_event(gpui::MouseExitEvent {
                position: first,
                ..Default::default()
            });
            cx.run_until_parked();
            cx.read_entity(&view, |view, _| {
                assert_eq!(hovered_entry_name(view), None);
                assert!(view.entry_is_visually_selected(0));
            });

            cx.simulate_mouse_move(second, None, Modifiers::default());
            cx.run_until_parked();
            cx.read_entity(&view, |view, _| {
                assert_eq!(hovered_entry_name(view).as_deref(), Some("b.txt"));
                assert!(view.entry_is_selected(0));
            });
        }
    }

    #[cfg(any(target_os = "windows", target_os = "linux"))]
    #[gpui::test]
    fn window_hover_loss_clears_item_without_mouse_exit_event(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt"]);
        let first = run_until_debug_bounds(cx, "explorer-entry-0").center();
        cx.simulate_mouse_move(first, None, Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, app| {
            // The GPUI test window always reports unhovered. Seed the previous frame.
            assert!(!window.is_window_hovered());
            view.update(app, |view, _| {
                assert_eq!(hovered_entry_name(view).as_deref(), Some("a.txt"));
                view.window_was_hovered = true;
            });
            window.refresh();
        });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| assert_eq!(hovered_entry_name(view), None));
    }

    #[gpui::test]
    fn utility_menu_blocks_hover_only_where_it_covers_a_details_row(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) =
            test_view_entity_with_mode(cx, &["a.txt", "b.txt"], FileViewMode::Details);
        cx.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(600.0)));
        let trigger = run_until_debug_bounds(cx, "utility-view").center();
        cx.simulate_click(trigger, Modifiers::default());
        let popup = run_until_debug_bounds(cx, "utility-menu");
        let row = run_until_debug_bounds(cx, "explorer-entry-1");
        let covered = gpui::point(popup.center().x, row.center().y);
        let exposed = gpui::point(popup.right() + gpui::px(8.0), row.center().y);
        assert!(popup.contains(&covered) && row.contains(&covered) && row.contains(&exposed));

        for (position, expected) in [
            (exposed, Some("b.txt")),
            (covered, None),
            (exposed, Some("b.txt")),
        ] {
            cx.simulate_mouse_move(position, None, Modifiers::default());
            cx.run_until_parked();
            cx.read_entity(&view, |view, _| {
                assert_eq!(hovered_entry_name(view).as_deref(), expected);
                assert!(view.open_utility_menu.is_some());
            });
        }
    }

    #[gpui::test]
    fn utility_menu_blocks_hover_and_selection_on_a_covered_large_icon(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = test_view_entity_with_mode(
            cx,
            &["a.txt", "b.txt", "c.txt", "d.txt"],
            FileViewMode::LargeIcons,
        );
        cx.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(600.0)));
        let trigger = run_until_debug_bounds(cx, "utility-view").center();
        cx.simulate_click(trigger, Modifiers::default());
        let popup = run_until_debug_bounds(cx, "utility-menu");
        let details = run_until_debug_bounds(cx, "utility-details");
        let dot_items = run_until_debug_bounds(cx, "utility-dot-items");
        let separator_y = (details.bottom() + dot_items.top()) / 2.0;
        let tiles = [
            "explorer-large-icon-entry-0",
            "explorer-large-icon-entry-1",
            "explorer-large-icon-entry-2",
            "explorer-large-icon-entry-3",
        ]
        .map(|selector| run_until_debug_bounds(cx, selector));
        let covered = tiles
            .iter()
            .find_map(|tile| {
                let overlap = tile.intersect(&popup);
                let point = gpui::point(overlap.center().x, separator_y);
                (!overlap.is_empty() && overlap.contains(&point)).then_some(point)
            })
            .expect("a tile behind the menu separator");
        let (exposed, exposed_name) = tiles
            .iter()
            .map(Bounds::center)
            .zip(["a.txt", "b.txt", "c.txt", "d.txt"])
            .find(|(center, _)| !popup.contains(center))
            .expect("an exposed tile center");

        cx.simulate_mouse_move(exposed, None, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view).as_deref(), Some(exposed_name));
        });

        cx.simulate_mouse_move(covered, None, Modifiers::default());
        cx.simulate_mouse_down(covered, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view), None);
            assert!(selected_names(view).is_empty());
            assert!(view.mouse_selection_drag.is_none());
            assert!(view.open_utility_menu.is_some());
        });
        cx.simulate_mouse_up(covered, MouseButton::Left, Modifiers::default());

        cx.simulate_click(exposed, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec![exposed_name]);
            assert!(view.open_utility_menu.is_none());
        });
    }

    #[gpui::test]
    fn clicking_entry_replaces_stale_hover_with_clicked_selection(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let first = run_until_debug_bounds(cx, "explorer-entry-0").center();
        let second = run_until_debug_bounds(cx, "explorer-entry-1").center();

        cx.simulate_mouse_move(first, Option::<MouseButton>::None, Modifiers::default());
        cx.simulate_mouse_down(second, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(second, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view).as_deref(), Some("b.txt"));
            assert_eq!(selected_names(view), vec!["b.txt"]);
        });
    }

    #[gpui::test]
    fn right_clicking_entry_replaces_stale_hover_with_context_menu_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let first = run_until_debug_bounds(cx, "explorer-entry-0").center();
        let second = run_until_debug_bounds(cx, "explorer-entry-name-hit-1").center();

        cx.simulate_mouse_move(first, Option::<MouseButton>::None, Modifiers::default());
        cx.simulate_mouse_down(second, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(second, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view).as_deref(), Some("b.txt"));
            assert_eq!(selected_names(view), vec!["b.txt"]);
            assert!(view.context_menu.is_some());
        });
    }

    #[gpui::test]
    fn moving_over_blank_list_space_clears_entry_hover(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let first = run_until_debug_bounds(cx, "explorer-entry-0").center();
        let second_bounds = run_until_debug_bounds(cx, "explorer-entry-1");
        let blank = gpui::point(first.x, second_bounds.bottom() + gpui::px(16.0));

        cx.simulate_mouse_move(first, Option::<MouseButton>::None, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view).as_deref(), Some("a.txt"));
        });

        cx.simulate_mouse_move(blank, Option::<MouseButton>::None, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view), None);
        });
    }

    #[gpui::test]
    fn moving_over_large_icon_gap_clears_entry_hover(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) =
            test_view_entity_with_mode(cx, &["a.txt", "b.txt", "c.txt"], FileViewMode::LargeIcons);
        let first_bounds = run_until_debug_bounds(cx, "explorer-large-icon-entry-0");
        let second_bounds = run_until_debug_bounds(cx, "explorer-large-icon-entry-1");
        let first = first_bounds.center();
        assert_eq!(first_bounds.top(), second_bounds.top());
        assert!(first_bounds.right() < second_bounds.left());

        cx.simulate_mouse_move(first, Option::<MouseButton>::None, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view).as_deref(), Some("a.txt"));
        });

        let gap = gpui::point(
            first_bounds.right() + (second_bounds.left() - first_bounds.right()) / 2.0,
            first.y,
        );
        cx.simulate_mouse_move(gap, Option::<MouseButton>::None, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(hovered_entry_name(view), None);
        });
    }

    #[gpui::test]
    fn large_icon_gap_below_short_tile_neither_hovers_nor_selects(cx: &mut gpui::TestAppContext) {
        let long_name = "b with a long filename that wraps onto multiple lines.txt";
        let (_temp, view, cx) =
            test_view_entity_with_mode(cx, &["a.txt", long_name], FileViewMode::LargeIcons);
        let short = run_until_debug_bounds(cx, "explorer-large-icon-entry-0");
        let tall = run_until_debug_bounds(cx, "explorer-large-icon-entry-1");
        assert_eq!(short.top(), tall.top());
        assert!(short.bottom() < tall.bottom());
        let y = short.bottom() + (tall.bottom() - short.bottom()) / 2.0;
        let gap = gpui::point(short.center().x, y);

        for (position, expected) in [
            (gpui::point(tall.center().x, y), Some(long_name)),
            (short.center(), Some("a.txt")),
            (gap, None),
        ] {
            cx.simulate_mouse_move(position, Option::<MouseButton>::None, Modifiers::default());
            cx.run_until_parked();
            cx.read_entity(&view, |view, _| {
                assert_eq!(hovered_entry_name(view).as_deref(), expected);
            });
        }

        cx.simulate_click(gap, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| assert!(selected_names(view).is_empty()));
    }

    #[gpui::test]
    fn details_name_hit_mouse_down_selects_immediately_without_rubber_band(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let position = run_until_debug_bounds(cx, "explorer-entry-name-hit-1").center();

        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec!["b.txt"]);
            assert!(view.mouse_selection_drag.is_none());
        });

        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn selected_details_row_mouse_down_skips_name_measurement_in_large_folder(
        cx: &mut gpui::TestAppContext,
    ) {
        let names = (0..256)
            .map(|ix| format!("file-{ix:03}.txt"))
            .collect::<Vec<_>>();
        let name_refs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let (_temp, view, cx) = test_view_entity(cx, &name_refs);
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.select_single_index(0);
                cx.notify();
            });
        });
        let position = run_until_debug_bounds(cx, "explorer-entry-name-hit-0").center();

        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec!["file-000.txt"]);
            assert_eq!(view.details_name_hit_measurement_count.get(), 0);
        });
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn unselected_details_row_mouse_down_measures_only_clicked_name_in_large_folder(
        cx: &mut gpui::TestAppContext,
    ) {
        let names = (0..256)
            .map(|ix| format!("file-{ix:03}.txt"))
            .collect::<Vec<_>>();
        let name_refs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let (_temp, view, cx) = test_view_entity(cx, &name_refs);
        let position = run_until_debug_bounds(cx, "explorer-entry-name-hit-0").center();

        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec!["file-000.txt"]);
            assert_eq!(view.details_name_hit_measurement_count.get(), 1);
        });
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn blank_details_name_space_measures_only_its_row_in_large_folder(
        cx: &mut gpui::TestAppContext,
    ) {
        let names = (0..256)
            .map(|ix| format!("file-{ix:03}.txt"))
            .collect::<Vec<_>>();
        let name_refs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let (_temp, view, cx) = test_view_entity(cx, &name_refs);
        let name_bounds = run_until_debug_bounds(cx, "explorer-entry-name-0");
        let hit_bounds = run_until_debug_bounds(cx, "explorer-entry-name-hit-0");
        let position = gpui::point(hit_bounds.right() + gpui::px(12.0), hit_bounds.center().y);
        assert!(position.x < name_bounds.right());

        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.details_name_hit_measurement_count.get(), 1);
            assert!(view.mouse_selection_drag.is_some());
        });
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn details_name_hit_drag_selects_unselected_item_without_rubber_band(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let start = run_until_debug_bounds(cx, "explorer-entry-name-hit-1").center();
        let end = gpui::point(start.x + gpui::px(18.0), start.y + gpui::px(6.0));

        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec!["b.txt"]);
            assert!(view.mouse_selection_drag.is_none());
            assert_eq!(view.test_drag_payload_build_count(), 1);
        });

        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn multi_selection_drag_payload_is_built_once_after_drag_activation(
        cx: &mut gpui::TestAppContext,
    ) {
        let names = (0..64)
            .map(|ix| format!("file-{ix:03}.txt"))
            .collect::<Vec<_>>();
        let name_refs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let (_temp, view, cx) = test_view_entity(cx, &name_refs);

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.replace_selection_with_indices((0..view.entries.len()).collect());
                cx.notify();
            });
        });
        let start = run_until_debug_bounds(cx, "explorer-entry-name-hit-0").center();
        let at_threshold = gpui::point(start.x + gpui::px(2.0), start.y);
        let activated = gpui::point(start.x + gpui::px(3.0), start.y);

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.test_drag_payload_build_count(), 0);
            assert_eq!(view.details_name_hit_measurement_count.get(), 0);
        });
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(at_threshold, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, app| {
            assert_eq!(view.test_drag_payload_build_count(), 0);
            assert!(!app.has_active_drag());
        });

        cx.simulate_mouse_move(activated, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, app| {
            assert_eq!(view.test_drag_payload_build_count(), 1);
            assert_eq!(view.details_name_hit_measurement_count.get(), 0);
            assert!(app.has_active_drag());
            assert!(
                view.drop_predicate_evaluation_count.get() <= 8,
                "drop eligibility should only be evaluated for hovered targets, got {} evaluations",
                view.drop_predicate_evaluation_count.get()
            );
        });

        for offset in [24.0, 30.0, 36.0, 42.0] {
            cx.simulate_mouse_move(
                gpui::point(start.x + gpui::px(offset), start.y + gpui::px(6.0)),
                MouseButton::Left,
                Modifiers::default(),
            );
        }
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.test_drag_payload_build_count(), 1);
        });

        cx.simulate_mouse_up(activated, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn large_icon_multi_selection_uses_the_lazy_drag_factory(cx: &mut gpui::TestAppContext) {
        let names = (0..16)
            .map(|ix| format!("file-{ix:03}.txt"))
            .collect::<Vec<_>>();
        let name_refs = names.iter().map(String::as_str).collect::<Vec<_>>();
        let (_temp, view, cx) =
            test_view_entity_with_mode(cx, &name_refs, FileViewMode::LargeIcons);
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.replace_selection_with_indices((0..view.entries.len()).collect());
                cx.notify();
            });
        });
        let start = run_until_debug_bounds(cx, "explorer-large-icon-entry-0").center();
        let activated = gpui::point(start.x + gpui::px(18.0), start.y + gpui::px(6.0));

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.test_drag_payload_build_count(), 0);
            assert_eq!(view.details_name_hit_measurement_count.get(), 0);
        });
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(activated, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.test_drag_payload_build_count(), 1);
            assert_eq!(view.details_name_hit_measurement_count.get(), 0);
        });

        cx.simulate_mouse_up(activated, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn stale_lazy_drag_factory_aborts_without_building_a_payload(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt"]);
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.select_single_index(0);
                cx.notify();
            });
        });
        let start = run_until_debug_bounds(cx, "explorer-entry-name-hit-0").center();
        let activated = gpui::point(start.x + gpui::px(18.0), start.y + gpui::px(6.0));

        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.update(|_, app| {
            view.update(app, |view, _| view.clear_selection());
        });
        cx.simulate_mouse_move(activated, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, app| {
            assert_eq!(view.test_drag_payload_build_count(), 0);
            assert!(!app.has_active_drag());
        });
        cx.simulate_mouse_up(activated, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn auto_name_column_does_not_show_horizontal_scrollbar_after_details_name_split(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = test_view_entity(
            cx,
            &[
                ".cargo",
                ".github",
                "assets",
                "benches",
                "brew",
                "docs",
                "examples",
                "src",
                "target",
                "vendor",
                "README-development.md",
            ],
        );
        run_until_debug_bounds(cx, "explorer-entry-name-0");
        for _ in 0..3 {
            cx.run_until_parked();
        }

        cx.read_entity(&view, |view, _| {
            assert!(view.file_columns.name_width.is_none());
            assert!(
                view.horizontal_scrollbar_metrics().is_none(),
                "auto Name column should not create horizontal overflow"
            );
        });
        assert!(cx.debug_bounds("explorer-horizontal-scrollbar").is_none());
    }

    #[gpui::test]
    fn recursive_auto_name_column_does_not_show_horizontal_scrollbar_for_path_results(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let nested_dir = temp
            .path()
            .join("search-results-with-a-long-parent-path")
            .join("another-long-folder-name-for-recursive-results");
        fs::create_dir_all(&nested_dir).expect("create nested recursive result directory");
        let result_path = nested_dir.join("matching-file.txt");
        fs::write(&result_path, b"file").expect("create recursive result file");
        let recursive_entry = FileEntry::from_path(result_path).expect("recursive result entry");
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.search.content = "matching".to_owned();
                view.search.recursive_enabled = true;
                view.search.recursive_results_active = true;
                view.entries = vec![recursive_entry.clone()];
                cx.notify();
            });
        });
        run_until_debug_bounds(cx, "explorer-entry-name-0");
        for _ in 0..3 {
            cx.run_until_parked();
        }

        cx.read_entity(&view, |view, _| {
            assert!(view.file_columns.name_width.is_none());
            let metrics = view.horizontal_scrollbar_metrics();
            assert!(
                metrics.is_none(),
                "recursive auto Name column should not create horizontal overflow: {metrics:?}"
            );
        });
        assert!(cx.debug_bounds("explorer-horizontal-scrollbar").is_none());
    }

    #[test]
    fn recursive_result_tooltip_uses_the_exact_full_path() {
        let temp = TempDir::new();
        let path = temp.path().join("nested").join("matching-file.txt");
        fs::create_dir_all(path.parent().unwrap()).expect("create parent directory");
        fs::write(&path, b"file").expect("create recursive result file");
        let entry = FileEntry::from_path(path.clone()).expect("recursive result entry");

        assert_eq!(
            recursive_result_path_tooltip(&entry, true),
            Some(SharedString::from(path.display().to_string()))
        );
        assert_eq!(recursive_result_path_tooltip(&entry, false), None);
    }

    #[gpui::test]
    fn detailed_recursive_results_keep_the_path_line_and_show_its_tooltip(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, _path, view, cx) =
            recursive_result_test_view(cx, SearchMode::Detailed, FileViewMode::Details);
        run_until_debug_bounds(cx, "explorer-entry-full-path-0");

        cx.read_entity(&view, |view, _| {
            assert!(view.recursive_search_uses_detailed_rows());
            assert_eq!(view.entry_row_height(), RECURSIVE_SEARCH_ROW_HEIGHT);
        });
        hover_selector_until_tooltip(cx, "explorer-entry-name-hit-0");
    }

    #[gpui::test]
    fn compact_recursive_results_hide_the_path_line_and_use_standard_rows(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, _path, view, cx) =
            recursive_result_test_view(cx, SearchMode::Compact, FileViewMode::Details);
        run_until_debug_bounds(cx, "explorer-entry-name-hit-0");

        assert!(cx.debug_bounds("explorer-entry-full-path-0").is_none());
        cx.read_entity(&view, |view, _| {
            assert!(!view.recursive_search_uses_detailed_rows());
            assert_eq!(view.entry_row_height(), ROW_HEIGHT);
        });

        let metadata_position = run_until_debug_bounds(cx, "explorer-entry-type-drag-0").center();
        cx.simulate_mouse_move(
            metadata_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.executor().advance_clock(Duration::from_millis(280));
        cx.run_until_parked();
        assert!(cx.debug_bounds("explorer-tooltip").is_none());

        hover_selector_until_tooltip(cx, "explorer-entry-name-hit-0");
    }

    #[gpui::test]
    fn git_marker_fills_left_edge_in_both_view_modes(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        git2::Repository::init(temp.path()).unwrap();
        let path = temp.path().join("new.txt");
        fs::write(&path, "new").unwrap();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.entries = vec![FileEntry::from_path(path.clone()).unwrap()];
                view.all_entries = view.entries.clone().into();
                view.read_error = None;
                view.git_entry_status = Some(super::super::git_status::GitEntryStatusSnapshot {
                    directory: temp.path().to_path_buf(),
                    markers: std::collections::HashMap::from([(
                        path.clone(),
                        super::super::git_status::GitEntryMarker::New,
                    )]),
                });
                view.view_mode = FileViewMode::Details;
                cx.notify();
            });
        });
        run_until_debug_bounds(cx, "git-entry-marker-strip");
        let row = cx.debug_bounds("explorer-entry-0").unwrap();
        let strip = cx.debug_bounds("git-entry-marker-strip").unwrap();
        assert_eq!(strip.size.width, gpui::px(4.0));
        assert_eq!(strip.size.height, row.size.height);
        assert_eq!(strip.origin.x, row.origin.x);
        assert_eq!(strip.origin.y, row.origin.y);

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.view_mode = FileViewMode::LargeIcons;
                cx.notify();
            });
        });
        run_until_debug_bounds(cx, "explorer-large-icon-entry-0");
        let tile = cx.debug_bounds("explorer-large-icon-entry-0").unwrap();
        let strip = cx.debug_bounds("git-entry-marker-strip").unwrap();
        assert_eq!(strip.size.width, gpui::px(4.0));
        assert_eq!(strip.size.height, tile.size.height);
        assert_eq!(strip.origin.x, tile.origin.x);
        assert_eq!(strip.origin.y, tile.origin.y);
    }

    #[gpui::test]
    fn recursive_large_icon_names_show_the_full_path_tooltip(cx: &mut gpui::TestAppContext) {
        let (_temp, _path, _view, cx) =
            recursive_result_test_view(cx, SearchMode::Compact, FileViewMode::LargeIcons);

        hover_selector_until_tooltip(cx, "explorer-large-icon-tooltip-target-0");
    }

    #[gpui::test]
    fn ordinary_entries_do_not_show_full_path_tooltips(cx: &mut gpui::TestAppContext) {
        let (_temp, _view, cx) = test_view_entity(cx, &["file.txt"]);
        let position = run_until_debug_bounds(cx, "explorer-entry-name-hit-0").center();
        cx.simulate_mouse_move(position, Option::<MouseButton>::None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_millis(280));
        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-tooltip").is_none());
    }

    #[gpui::test]
    fn details_blank_name_cell_drag_starts_rubber_band(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let name_bounds = run_until_debug_bounds(cx, "explorer-entry-name-0");
        let hit_bounds = run_until_debug_bounds(cx, "explorer-entry-name-hit-0");
        let start = gpui::point(hit_bounds.right() + gpui::px(12.0), hit_bounds.center().y);
        assert!(start.x < name_bounds.right());
        let end = gpui::point(start.x + gpui::px(24.0), start.y + gpui::px(8.0));

        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            let drag = view
                .mouse_selection_drag
                .as_ref()
                .expect("rubber-band drag");
            assert!(!drag.active);
            assert!(selected_names(view).is_empty());
        });

        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            let drag = view
                .mouse_selection_drag
                .as_ref()
                .expect("rubber-band drag");
            assert!(drag.active);
            assert!(drag.visible);
        });

        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn details_name_whitespace_press_preserves_previous_visual_selection(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        cx.update(|_, app| {
            view.update(app, |view, _| view.select_single_index(0));
        });

        let name_bounds = run_until_debug_bounds(cx, "explorer-entry-name-1");
        let hit_bounds = run_until_debug_bounds(cx, "explorer-entry-name-hit-1");
        let start = gpui::point(hit_bounds.right() + gpui::px(12.0), hit_bounds.center().y);
        assert!(start.x < name_bounds.right());

        cx.simulate_mouse_move(start, Option::<MouseButton>::None, Modifiers::default());
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert!(selected_names(view).is_empty());
            assert_eq!(
                view.details_name_whitespace_press
                    .as_ref()
                    .map(|press| press.selected_indices.clone()),
                Some(BTreeSet::from([0]))
            );
            assert!(view.entry_is_visually_selected(0));
            assert!(!view.entry_is_selected(0));
            assert!(view.entry_is_visually_hovered(&view.entries[1]));
            assert_eq!(
                file_entry_background_color(
                    view.entry_is_visually_selected(1),
                    view.entry_is_visually_hovered(&view.entries[1]),
                    false,
                    view.pane_active,
                ),
                FILE_ENTRY_HOVER_BG
            );
        });

        cx.simulate_mouse_up(start, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec!["b.txt"]);
            assert!(view.details_name_whitespace_press.is_none());
        });
    }

    #[gpui::test]
    fn details_name_whitespace_drag_activation_clears_pressed_visual_state(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        cx.update(|_, app| {
            view.update(app, |view, _| view.select_single_index(0));
        });

        let name_bounds = run_until_debug_bounds(cx, "explorer-entry-name-1");
        let hit_bounds = run_until_debug_bounds(cx, "explorer-entry-name-hit-1");
        let start = gpui::point(hit_bounds.right() + gpui::px(12.0), hit_bounds.center().y);
        assert!(start.x < name_bounds.right());
        let end = gpui::point(start.x + gpui::px(24.0), start.y + gpui::px(8.0));

        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.details_name_whitespace_press
                    .as_ref()
                    .map(|press| press.selected_indices.clone()),
                Some(BTreeSet::from([0]))
            );
            assert!(view.entry_is_visually_selected(0));
        });

        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert!(view.details_name_whitespace_press.is_none());
            assert!(!view.entry_is_visually_selected(0));
            assert!(!view.entry_is_visually_hovered(&view.entries[1]));
            assert!(
                view.mouse_selection_drag
                    .as_ref()
                    .is_some_and(|drag| drag.active)
            );
        });

        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());
    }

    #[gpui::test]
    fn ctrl_clicking_details_name_hit_toggles_selection_once(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        cx.update(|_, app| {
            view.update(app, |view, _| view.select_single_index(0));
        });
        let modifiers = secondary_modifiers();
        let position = run_until_debug_bounds(cx, "explorer-entry-name-hit-1").center();

        cx.simulate_mouse_down(position, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(position, MouseButton::Left, modifiers);
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec!["a.txt", "b.txt"]);
            assert!(view.mouse_down_entry_selection.is_none());
            assert!(view.details_name_hit_measurement_count.get() <= 1);
        });
    }

    #[gpui::test]
    fn shift_clicking_details_name_hit_extends_selection_once(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt", "c.txt"]);
        cx.update(|_, app| {
            view.update(app, |view, _| view.select_single_index(0));
        });
        let modifiers = Modifiers {
            shift: true,
            ..Modifiers::default()
        };
        let position = run_until_debug_bounds(cx, "explorer-entry-name-hit-2").center();

        cx.simulate_mouse_down(position, MouseButton::Left, modifiers);
        cx.simulate_mouse_up(position, MouseButton::Left, modifiers);
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec!["a.txt", "b.txt", "c.txt"]);
            assert!(view.mouse_down_entry_selection.is_none());
            assert!(view.details_name_hit_measurement_count.get() <= 1);
        });
    }

    #[gpui::test]
    fn first_clicking_unselected_details_name_hit_does_not_schedule_rename(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        let position = run_until_debug_bounds(cx, "explorer-entry-name-hit-1").center();

        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(selected_names(view), vec!["b.txt"]);
            assert!(view.pending_click_rename.is_none());
        });
    }

    #[test]
    fn cut_item_opacity_dims_rows() {
        assert_eq!(CUT_ITEM_OPACITY, 0.7);
        assert!(CUT_ITEM_OPACITY < 1.0);
    }

    #[test]
    fn file_column_header_hover_and_sort_icon_size_match_design() {
        assert_eq!(FILE_COLUMN_HEADER_HOVER_BG, 0xd9ebf9);
        assert_eq!(FILE_SORT_CHEVRON_ICON_SIZE, 11.0);
    }

    #[test]
    fn sort_indicator_direction_only_matches_active_column() {
        let sort = Some(FileSortSettings {
            column: FileSortColumn::Name,
            direction: SortDirection::Descending,
        });

        assert_eq!(
            sort_indicator_direction(Some(FileSortColumn::Name), sort),
            Some(SortDirection::Descending)
        );
        assert_eq!(
            sort_indicator_direction(Some(FileSortColumn::DateModified), sort),
            None
        );
        assert_eq!(sort_indicator_direction(None, sort), None);
        assert_eq!(
            sort_indicator_direction(Some(FileSortColumn::Name), None),
            None
        );
    }

    #[test]
    fn codebase_makeup_segments_leave_whole_pixel_separator_gaps() {
        let segments =
            codebase_makeup_segments(&[80.0, 30.0, 6.0], &[0x111111, 0x222222, 0x333333]);

        assert_eq!(
            segments,
            vec![
                CodebaseMakeupSegment {
                    left: 0.0,
                    width: 80.0,
                    color: 0x111111,
                    round_left: true,
                    round_right: false,
                },
                CodebaseMakeupSegment {
                    left: 80.0 + CODEBASE_MAKEUP_SEPARATOR_WIDTH,
                    width: 30.0,
                    color: 0x222222,
                    round_left: false,
                    round_right: false,
                },
                CodebaseMakeupSegment {
                    left: 110.0 + (CODEBASE_MAKEUP_SEPARATOR_WIDTH * 2.0),
                    width: 6.0,
                    color: 0x333333,
                    round_left: false,
                    round_right: true,
                },
            ]
        );

        let last = segments.last().expect("last segment");
        assert_eq!(last.left + last.width, CODEBASE_MAKEUP_BAR_WIDTH);
        assert!(segments.iter().all(|segment| segment.left.fract() == 0.0));
        assert!(segments.iter().all(|segment| segment.width.fract() == 0.0));
    }

    #[test]
    fn codebase_makeup_segments_single_language_covers_full_bar() {
        let segments = codebase_makeup_segments(&[CODEBASE_MAKEUP_BAR_WIDTH], &[0x3178c6]);

        assert_eq!(
            segments,
            vec![CodebaseMakeupSegment {
                left: 0.0,
                width: CODEBASE_MAKEUP_BAR_WIDTH,
                color: 0x3178c6,
                round_left: true,
                round_right: true,
            }]
        );
    }

    #[test]
    fn codebase_makeup_segments_round_first_and_last_visible_segments() {
        let segments = codebase_makeup_segments(
            &[0.0, 60.0, 56.0, 0.0],
            &[0x111111, 0x222222, 0x333333, 0x444444],
        );

        assert!(!segments[0].round_left);
        assert!(!segments[0].round_right);
        assert!(segments[1].round_left);
        assert!(!segments[1].round_right);
        assert!(!segments[2].round_left);
        assert!(segments[2].round_right);
        assert!(!segments[3].round_left);
        assert!(!segments[3].round_right);
    }

    #[test]
    fn context_menu_width_clamps_to_minimum() {
        assert_eq!(context_menu_width_for_natural_width(120.0), 170.0);
    }

    #[test]
    fn context_menu_width_preserves_natural_width_inside_bounds() {
        assert_eq!(context_menu_width_for_natural_width(220.0), 220.0);
    }

    #[test]
    fn context_menu_width_clamps_to_maximum() {
        assert_eq!(context_menu_width_for_natural_width(320.0), 280.0);
    }

    #[test]
    fn context_menu_action_and_submenu_width_account_for_all_row_chrome() {
        assert_eq!(context_menu_action_width_for_text_width(80.0), 150.0);
    }

    #[test]
    fn context_menu_collapsed_detail_width_accounts_for_label_and_value() {
        assert_eq!(
            context_menu_detail_width_for_text_widths(40.0, 100.0, ContextMenuIconSlot::Collapse),
            186.0
        );
    }

    #[test]
    fn context_menu_reserved_detail_width_accounts_for_icon_slot() {
        assert_eq!(
            context_menu_detail_width_for_text_widths(40.0, 100.0, ContextMenuIconSlot::Reserve),
            210.0
        );
    }

    #[test]
    fn paste_button_availability_accepts_supported_payloads_and_rejects_single_tokens() {
        let explorer_item = clipboard_item_for_files(&FileClipboard::new(
            FileClipboardOperation::Copy,
            vec![PathBuf::from("a.txt")],
        ))
        .expect("clipboard item");
        let image = Image::from_bytes(ImageFormat::Png, vec![1, 2, 3]);
        let image_item = ClipboardItem::new_image(&image);
        let download_item = ClipboardItem::new_string("https://example.com/archive.zip".to_owned());
        let plain_item = ClipboardItem::new_string("plain text".to_owned());
        let single_token_item = ClipboardItem::new_string("a.txt".to_owned());

        assert!(super::super::clipboard::clipboard_item_can_paste(Some(
            &explorer_item
        )));
        assert!(super::super::clipboard::clipboard_item_can_paste(Some(
            &image_item
        )));
        assert!(super::super::clipboard::clipboard_item_can_paste(Some(
            &download_item
        )));
        assert!(super::super::clipboard::clipboard_item_can_paste(Some(
            &plain_item
        )));
        assert!(!super::super::clipboard::clipboard_item_can_paste(Some(
            &single_token_item
        )));
        assert!(!super::super::clipboard::clipboard_item_can_paste(None));
    }

    #[gpui::test]
    fn context_menu_opener_uses_mouse_up_event_position(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let event_position = gpui::point(gpui::px(123.0), gpui::px(45.0));
        let event = MouseUpEvent {
            button: MouseButton::Right,
            position: event_position,
            ..MouseUpEvent::default()
        };
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(
                path,
                Some(focus_handle),
                &crate::settings::ExplorerSettings::default(),
            )
        });

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                open_current_folder_context_menu_from_event(view, &event, window, cx);
            });
        });

        cx.read_entity(&view, |view, _| {
            let menu = view.context_menu.as_ref().expect("context menu");
            assert_eq!(menu.origin, event_position);
        });
    }

    #[gpui::test]
    fn context_menu_hover_tracks_only_latest_mouse_moved_row(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(
                path,
                Some(focus_handle),
                &crate::settings::ExplorerSettings::default(),
            )
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.context_menu = Some(ContextMenuState::new(
                    gpui::point(gpui::px(20.0), gpui::px(20.0)),
                    vec![
                        ContextMenuItem::Action {
                            id: "context-menu-hover-first".to_owned(),
                            icon: None,
                            label: "First".to_owned(),
                            command: ContextMenuCommand::Paste,
                            enabled: false,
                        },
                        ContextMenuItem::Action {
                            id: "context-menu-hover-second".to_owned(),
                            icon: None,
                            label: "Second".to_owned(),
                            command: ContextMenuCommand::DeleteSelected,
                            enabled: true,
                        },
                    ],
                ));
                cx.notify();
            });
        });

        let first = run_until_debug_bounds(cx, "context-menu-hover-first").center();
        let second = run_until_debug_bounds(cx, "context-menu-hover-second").center();

        cx.simulate_mouse_move(first, Option::<MouseButton>::None, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            let menu = view.context_menu.as_ref().expect("context menu");
            assert_eq!(menu.hovered_path, vec![0]);
        });

        cx.simulate_mouse_move(second, Option::<MouseButton>::None, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            let menu = view.context_menu.as_ref().expect("context menu");
            assert_eq!(menu.hovered_path, vec![1]);
        });
    }

    #[gpui::test]
    fn context_submenus_align_with_their_rendered_parent_rows(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &[]);
        let action = |label: &str| ContextMenuItem::Action {
            id: label.to_owned(),
            icon: None,
            label: label.to_owned(),
            command: ContextMenuCommand::Paste,
            enabled: true,
        };
        let items = vec![ContextMenuItem::Submenu {
            id: "tools".into(),
            icon: None,
            label: "Tools".into(),
            children: vec![
                action("Open"),
                action("Edit"),
                ContextMenuItem::Separator,
                action("Archive"),
                ContextMenuItem::Submenu {
                    id: "photo".into(),
                    icon: None,
                    label: "Photo".into(),
                    children: vec![action("Paint"), action("Photoshop")],
                },
            ],
        }];
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.context_menu = Some(ContextMenuState::new(
                    gpui::point(gpui::px(20.0), gpui::px(20.0)),
                    items,
                ));
                cx.notify();
            });
        });

        for (parent, first_child) in [("tools", "Open"), ("photo", "Paint")] {
            let row = run_until_debug_bounds(cx, parent);
            cx.simulate_mouse_move(row.center(), None, Modifiers::default());
            let first = run_until_debug_bounds(cx, first_child);
            let submenu = cx.debug_bounds("context-menu").expect("open submenu");
            assert_eq!(submenu.top(), row.top(), "{parent}");
            assert_eq!(first.top(), submenu.top() + gpui::px(1.0));

            cx.update(|window, app| {
                let contains = |y| {
                    super::context_menu_contains_window_position(
                        view.read(app),
                        gpui::point(first.center().x, y),
                        window,
                    )
                };
                assert!(!contains(submenu.top() - gpui::px(1.0)));
                assert!(contains(submenu.top()));
                assert!(contains(submenu.bottom() - gpui::px(1.0)));
                assert!(!contains(submenu.bottom() + gpui::px(1.0)));
            });
        }

        let photo = run_until_debug_bounds(cx, "photo");
        let paint = run_until_debug_bounds(cx, "Paint");
        cx.simulate_mouse_move(
            gpui::point(paint.center().x, photo.center().y),
            None,
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            let menu = view.context_menu.as_ref().expect("context menu");
            assert_eq!(menu.hovered_path, [0, 4, 0]);
        });
    }

    #[gpui::test]
    fn context_submenu_fits_against_the_bottom_and_flips_left(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &[]);
        let mut items =
            crate::explorer::context_menu::folder_context_menu_items_from_times(false, None, None);
        items.retain(|item| matches!(item, ContextMenuItem::Submenu { .. }));
        let size = cx.update(|window, app| {
            let size = window.bounds().size;
            view.update(app, |view, cx| {
                view.context_menu = Some(ContextMenuState::new(
                    gpui::point(size.width, size.height),
                    items,
                ));
                cx.notify();
            });
            size
        });

        let parent = run_until_debug_bounds(cx, "context-menu-new");
        cx.simulate_mouse_move(parent.center(), None, Modifiers::default());
        let child = run_until_debug_bounds(cx, "context-menu-new-file");
        let submenu = cx.debug_bounds("context-menu").expect("New submenu");
        assert!(child.right() <= parent.left());
        assert!(submenu.top() < parent.top());
        assert_eq!(submenu.bottom(), size.height);
    }

    #[gpui::test]
    fn context_menu_detail_value_receives_its_natural_width(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let value = "January 2, 2026, 10:30 AM";
        let items = vec![ContextMenuItem::Detail {
            label: "Created",
            value: value.to_owned(),
            icon_slot: ContextMenuIconSlot::Collapse,
        }];
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(
                path,
                Some(focus_handle),
                &crate::settings::ExplorerSettings::default(),
            )
        });
        let expected_value_width = cx.update(|window, _| context_menu_text_width(value, window));

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.context_menu = Some(ContextMenuState::new(
                    gpui::point(gpui::px(20.0), gpui::px(20.0)),
                    items,
                ));
                cx.notify();
            });
        });
        cx.run_until_parked();

        let menu_width = f32::from(
            cx.debug_bounds("context-menu")
                .expect("context menu bounds")
                .size
                .width,
        );
        let value_width = f32::from(
            cx.debug_bounds("context-menu-detail-value")
                .expect("detail value bounds")
                .size
                .width,
        );

        assert!(menu_width > CONTEXT_MENU_MIN_WIDTH);
        assert!(menu_width < CONTEXT_MENU_MAX_WIDTH);
        assert_eq!(value_width, expected_value_width);
    }

    #[gpui::test]
    fn context_menu_levels_calculate_widths_independently(cx: &mut gpui::TestAppContext) {
        let child_items = vec![ContextMenuItem::Action {
            id: "context-menu-child".to_owned(),
            icon: None,
            label: "A significantly wider submenu action".to_owned(),
            command: crate::explorer::context_menu::ContextMenuCommand::Paste,
            enabled: true,
        }];
        let root_items = vec![ContextMenuItem::Submenu {
            id: "context-menu-root".to_owned(),
            icon: None,
            label: "New".to_owned(),
            children: child_items.clone(),
        }];
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        let (root_width, child_width) = cx.update(|window, _| {
            (
                context_menu_width(&root_items, window),
                context_menu_width(&child_items, window),
            )
        });

        assert_eq!(root_width, CONTEXT_MENU_MIN_WIDTH);
        assert!(child_width > root_width);
        assert!(child_width <= CONTEXT_MENU_MAX_WIDTH);
    }

    #[test]
    fn sidebar_pin_drop_accepts_exactly_one_directory() {
        let temp = TempDir::new();
        let directory = temp.path().join("directory");
        let file = temp.path().join("file.txt");
        fs::create_dir(&directory).unwrap();
        fs::write(&file, "file").unwrap();

        assert_eq!(
            sidebar_pin_path_from_value(&ExternalPaths::new(vec![directory.clone()])),
            Some(directory.clone())
        );
        assert_eq!(
            sidebar_pin_path_from_value(&ExternalPaths::new(vec![file])),
            None
        );
        assert_eq!(
            sidebar_pin_path_from_value(&ExternalPaths::new(vec![
                directory.clone(),
                directory.clone(),
            ])),
            None
        );
        assert_eq!(
            sidebar_pin_path_from_value(&ExternalPaths::new(Vec::new())),
            None
        );
    }

    #[test]
    fn only_sidebar_item_matching_active_drag_is_dimmed() {
        let first = SidebarDragIdentity::Pinned(2);
        let second = SidebarDragIdentity::Pinned(1);
        assert!(sidebar_item_is_dragging(&first, Some(&first)));
        assert!(!sidebar_item_is_dragging(&first, Some(&second)));
        assert!(!sidebar_item_is_dragging(&first, None));
    }

    #[test]
    fn sidebar_context_menu_target_supports_all_sidebar_item_kinds() {
        let path = PathBuf::from("/custom");
        let custom = SidebarItem {
            label: "Custom".to_owned(),
            path: path.clone(),
            kind: SidebarItemKind::CustomDirectory,
            configured_index: Some(3),
        };
        let builtin_configured = SidebarItem {
            label: "Downloads".to_owned(),
            path: path.join("downloads"),
            kind: SidebarItemKind::Directory(DirectoryKind::Downloads),
            configured_index: Some(1),
        };
        let custom_unconfigured = SidebarItem {
            label: "Custom".to_owned(),
            path: PathBuf::from("/other"),
            kind: SidebarItemKind::CustomDirectory,
            configured_index: None,
        };
        let drive = SidebarItem {
            label: "Drive".to_owned(),
            path: PathBuf::from("/"),
            kind: SidebarItemKind::Drive,
            configured_index: None,
        };
        let windows_drive = SidebarItem {
            label: "Windows".to_owned(),
            path: PathBuf::from("C:\\"),
            kind: SidebarItemKind::DriveWindows,
            configured_index: None,
        };
        let network_drive = SidebarItem {
            label: "Team Share (S:)".to_owned(),
            path: PathBuf::from(r"S:\"),
            kind: SidebarItemKind::DriveNetwork(NetworkDriveState::Disconnected),
            configured_index: None,
        };
        let wsl_drive = SidebarItem {
            label: "Ubuntu".to_owned(),
            path: PathBuf::from("\\\\wsl.localhost\\Ubuntu\\"),
            kind: SidebarItemKind::DriveWsl,
            configured_index: None,
        };

        assert_eq!(
            sidebar_context_menu_target(&custom),
            (path.clone(), Some(3), None, None, false)
        );
        assert_eq!(
            sidebar_context_menu_target(&builtin_configured),
            (
                path.join("downloads"),
                Some(1),
                None,
                Some(DirectoryKind::Downloads),
                false
            )
        );
        assert_eq!(
            sidebar_context_menu_target(&custom_unconfigured),
            (
                PathBuf::from("/other"),
                None,
                Some(SidebarHiddenItem::Path(PathBuf::from("/other"))),
                None,
                false
            )
        );
        assert_eq!(
            sidebar_context_menu_target(&drive),
            (
                PathBuf::from("/"),
                None,
                Some(SidebarHiddenItem::Path(PathBuf::from("/"))),
                Some(DirectoryKind::Drive),
                false
            )
        );
        assert_eq!(
            sidebar_context_menu_target(&windows_drive),
            (
                PathBuf::from("C:\\"),
                None,
                Some(SidebarHiddenItem::Path(PathBuf::from("C:\\"))),
                Some(DirectoryKind::DriveWindows),
                false
            )
        );
        assert_eq!(
            sidebar_context_menu_target(&network_drive),
            (
                PathBuf::from(r"S:\"),
                None,
                Some(SidebarHiddenItem::Path(PathBuf::from(r"S:\"))),
                Some(DirectoryKind::Drive),
                false
            )
        );
        assert_eq!(
            sidebar_context_menu_target(&wsl_drive),
            (
                PathBuf::from("\\\\wsl.localhost\\Ubuntu\\"),
                None,
                Some(SidebarHiddenItem::Path(PathBuf::from(
                    "\\\\wsl.localhost\\Ubuntu\\",
                ))),
                Some(DirectoryKind::DriveWsl),
                false
            )
        );
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn sidebar_context_menu_target_marks_visible_mounted_drives_ejectable() {
        let path = if cfg!(target_os = "macos") {
            PathBuf::from("/Volumes/Backup")
        } else {
            PathBuf::from("/media/alex/Backup")
        };
        let drive = SidebarItem {
            label: "Backup".to_owned(),
            path: path.clone(),
            kind: SidebarItemKind::Drive,
            configured_index: None,
        };

        assert_eq!(
            sidebar_context_menu_target(&drive),
            (
                path.clone(),
                None,
                Some(SidebarHiddenItem::Path(path)),
                Some(DirectoryKind::Drive),
                true
            )
        );
    }

    #[test]
    fn sidebar_context_menu_active_matches_row_source() {
        let menu = ContextMenuState::new_with_source(
            gpui::point(gpui::px(0.0), gpui::px(0.0)),
            Vec::new(),
            ContextMenuSource::SidebarItem { row_id: 2_000 },
        );

        assert!(sidebar_context_menu_is_active(Some(&menu), 2_000));
        assert!(!sidebar_context_menu_is_active(Some(&menu), 1_000));
        assert!(!sidebar_context_menu_is_active(None, 2_000));
    }

    #[test]
    fn sidebar_context_menu_background_matches_windows_hover_precedence() {
        assert_eq!(sidebar_row_background_color(false, false), 0xffffff);
        assert_eq!(sidebar_row_background_color(false, true), 0xe5f3ff);
        assert_eq!(sidebar_row_background_color(true, false), 0xcce8ff);
        assert_eq!(sidebar_row_background_color(true, true), 0xcce8ff);
    }

    #[test]
    fn sidebar_item_current_state_is_suppressed_by_virtual_group_location() {
        let path = Path::new("C:/Users/Ada/Downloads");

        assert!(sidebar_item_is_current(path, path, false));
        assert!(!sidebar_item_is_current(path, path, true));
        assert!(!sidebar_item_is_current(
            Path::new("C:/Users/Ada/Documents"),
            path,
            false,
        ));
    }

    #[test]
    fn sidebar_auto_hide_helpers_use_strict_forty_percent_threshold() {
        assert!(!sidebar_auto_hide_is_active(320.0, 800.0));
        assert!(sidebar_auto_hide_is_active(320.0, 799.0));
        assert!(effective_sidebar_is_visible(320.0, 800.0, false));
        assert!(!effective_sidebar_is_visible(320.0, 799.0, false));
        assert!(effective_sidebar_is_visible(320.0, 799.0, true));
        assert_eq!(effective_sidebar_layout_width(320.0, 799.0, false), 0.0);
        assert_eq!(effective_sidebar_layout_width(320.0, 799.0, true), 320.0);
    }

    #[gpui::test]
    fn sidebar_render_uses_configured_width(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            view.sidebar_width = 312.0;
            view
        });

        cx.run_until_parked();

        let sidebar_width = f32::from(
            cx.debug_bounds("explorer-sidebar")
                .expect("sidebar bounds")
                .size
                .width,
        );
        assert_eq!(sidebar_width, 312.0);
        assert!(cx.debug_bounds("explorer-sidebar-resizer").is_some());
    }

    #[gpui::test]
    fn sidebar_renders_drive_group_header_collapsed_by_default(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let drive_path = temp.path().join("drive");
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                drives: vec![SidebarItem {
                    label: "Drive".to_owned(),
                    path: drive_path,
                    kind: SidebarItemKind::Drive,
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        let sidebar = cx.debug_bounds("explorer-sidebar").expect("sidebar bounds");
        let drive_group = cx
            .debug_bounds("explorer-sidebar-group-drives")
            .expect("drive group bounds");
        let drive_group_top_offset = f32::from(drive_group.origin.y) - f32::from(sidebar.origin.y);

        assert!(
            (drive_group_top_offset - 8.0).abs() <= 1.0,
            "drive group should start at the sidebar top padding, got {drive_group_top_offset}"
        );
        let bin = cx
            .debug_bounds("explorer-sidebar-bin")
            .expect("bin button bounds");
        assert!(bin.origin.y > drive_group.origin.y);
        assert!(cx.debug_bounds("explorer-sidebar-row-1000000").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-row-2000").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-group-pinned").is_none());
    }

    #[gpui::test]
    fn sidebar_renders_network_group_below_drives_and_tracks_expansion(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        settings.sidebar.expanded_groups = vec![SidebarGroupKind::Network];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                drives: vec![SidebarItem {
                    label: "Drive".to_owned(),
                    path: PathBuf::from(r"C:\"),
                    kind: SidebarItemKind::DriveWindows,
                    configured_index: None,
                }],
                network_drives: vec![SidebarItem {
                    label: "Team Share (S:)".to_owned(),
                    path: PathBuf::from(r"S:\"),
                    kind: SidebarItemKind::DriveNetwork(NetworkDriveState::Disconnected),
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        let drives = cx
            .debug_bounds("explorer-sidebar-group-drives")
            .expect("drives group bounds");
        let network = cx
            .debug_bounds("explorer-sidebar-group-network")
            .expect("network group bounds");
        assert!(network.origin.y > drives.origin.y);
        assert!(cx.debug_bounds("explorer-sidebar-row-2000").is_none());
        let network_row = cx
            .debug_bounds("explorer-sidebar-row-3000")
            .expect("network row bounds");
        let bin = cx
            .debug_bounds("explorer-sidebar-bin")
            .expect("bin button bounds");
        assert!(bin.origin.y > network_row.origin.y);
    }

    #[gpui::test]
    fn sidebar_hide_groups_omit_headers_and_rows_without_affecting_other_groups(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let pinned_path = temp.path().join("pinned");
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = vec![pinned_path.clone()];
        settings.sidebar.expanded_groups = vec![
            SidebarGroupKind::Pinned,
            SidebarGroupKind::Drives,
            SidebarGroupKind::Network,
        ];
        settings.sidebar.hide_groups = vec![SidebarGroupKind::Pinned, SidebarGroupKind::Network];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                user_directories: vec![SidebarItem {
                    label: "Pinned".to_owned(),
                    path: pinned_path,
                    kind: SidebarItemKind::CustomDirectory,
                    configured_index: Some(0),
                }],
                drives: vec![SidebarItem {
                    label: "Drive".to_owned(),
                    path: PathBuf::from(r"C:\"),
                    kind: SidebarItemKind::DriveWindows,
                    configured_index: None,
                }],
                network_drives: vec![SidebarItem {
                    label: "Team Share (S:)".to_owned(),
                    path: PathBuf::from(r"S:\"),
                    kind: SidebarItemKind::DriveNetwork(NetworkDriveState::Connected),
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar-group-pinned").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-row-0").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-group-drives").is_some());
        assert!(cx.debug_bounds("explorer-sidebar-row-2000").is_some());
        assert!(cx.debug_bounds("explorer-sidebar-group-network").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-row-3000").is_none());
    }

    #[gpui::test]
    fn sidebar_group_gap_after_expanded_group_is_14px(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let pinned_path = temp.path().join("pinned");
        let drive_path = temp.path().join("drive");
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        settings.sidebar.expanded_groups = vec![SidebarGroupKind::Pinned];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                user_directories: vec![SidebarItem {
                    label: "Pinned".to_owned(),
                    path: pinned_path,
                    kind: SidebarItemKind::CustomDirectory,
                    configured_index: Some(0),
                }],
                drives: vec![SidebarItem {
                    label: "Drive".to_owned(),
                    path: drive_path,
                    kind: SidebarItemKind::Drive,
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        let pinned_group = cx
            .debug_bounds("explorer-sidebar-group-pinned")
            .expect("pinned group bounds");
        let pinned_row = cx
            .debug_bounds("explorer-sidebar-row-0")
            .expect("pinned row bounds");
        let drive_group = cx
            .debug_bounds("explorer-sidebar-group-drives")
            .expect("drives group bounds");
        let header_gap = f32::from(pinned_row.origin.y)
            - (f32::from(pinned_group.origin.y) + f32::from(pinned_group.size.height));
        let trailing_gap = f32::from(drive_group.origin.y)
            - (f32::from(pinned_row.origin.y) + f32::from(pinned_row.size.height));
        let group_gap = trailing_gap - SIDEBAR_ITEM_GAP;

        assert!(
            (header_gap - SIDEBAR_ITEM_GAP).abs() <= 1.0,
            "expanded header and first row should be separated by {SIDEBAR_ITEM_GAP}px, got {header_gap}"
        );
        assert!(
            (group_gap - SIDEBAR_GROUP_GAP).abs() <= 1.0,
            "expanded group trailing gap should be {SIDEBAR_GROUP_GAP}px, got {group_gap}"
        );
        assert!(cx.debug_bounds("explorer-sidebar-row-2000").is_none());
    }

    #[gpui::test]
    fn sidebar_group_gap_after_collapsed_group_is_4px(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let pinned_path = temp.path().join("pinned");
        let drive_path = temp.path().join("drive");
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        settings.sidebar.expanded_groups = Vec::new();
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                user_directories: vec![SidebarItem {
                    label: "Pinned".to_owned(),
                    path: pinned_path,
                    kind: SidebarItemKind::CustomDirectory,
                    configured_index: Some(0),
                }],
                drives: vec![SidebarItem {
                    label: "Drive".to_owned(),
                    path: drive_path,
                    kind: SidebarItemKind::Drive,
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        let pinned_group = cx
            .debug_bounds("explorer-sidebar-group-pinned")
            .expect("pinned group bounds");
        let drive_group = cx
            .debug_bounds("explorer-sidebar-group-drives")
            .expect("drives group bounds");
        let group_gap = f32::from(drive_group.origin.y)
            - (f32::from(pinned_group.origin.y) + f32::from(pinned_group.size.height));

        assert!(
            (group_gap - SIDEBAR_COLLAPSED_GROUP_GAP).abs() <= 1.0,
            "collapsed group trailing gap should be {SIDEBAR_COLLAPSED_GROUP_GAP}px, got {group_gap}"
        );
        assert!(cx.debug_bounds("explorer-sidebar-row-0").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-row-2000").is_none());
    }

    #[gpui::test]
    fn sidebar_pinned_group_is_expanded_by_default(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let pinned_path = temp.path().join("pinned");
        fs::create_dir(&pinned_path).unwrap();
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = vec![pinned_path.clone()];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings)
        });

        cx.run_until_parked();

        let pinned_group = cx
            .debug_bounds("explorer-sidebar-group-pinned")
            .expect("pinned group bounds");
        let pinned_row = cx
            .debug_bounds("explorer-sidebar-row-0")
            .expect("pinned row bounds");
        let header_gap = f32::from(pinned_row.origin.y)
            - (f32::from(pinned_group.origin.y) + f32::from(pinned_group.size.height));

        assert!(
            (header_gap - SIDEBAR_ITEM_GAP).abs() <= 1.0,
            "pinned header and first row should be separated by {SIDEBAR_ITEM_GAP}px, got {header_gap}"
        );
    }

    #[gpui::test]
    fn sidebar_expanded_drive_group_header_gap_matches_item_gap(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let drive_path = temp.path().join("drive");
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        settings.sidebar.expanded_groups = vec![SidebarGroupKind::Drives];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                drives: vec![SidebarItem {
                    label: "Drive".to_owned(),
                    path: drive_path,
                    kind: SidebarItemKind::Drive,
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        let drive_group = cx
            .debug_bounds("explorer-sidebar-group-drives")
            .expect("drive group bounds");
        let drive_row = cx
            .debug_bounds("explorer-sidebar-row-2000")
            .expect("drive row bounds");
        let header_gap = f32::from(drive_row.origin.y)
            - (f32::from(drive_group.origin.y) + f32::from(drive_group.size.height));

        assert!(
            (header_gap - SIDEBAR_ITEM_GAP).abs() <= 1.0,
            "drive header and first row should be separated by {SIDEBAR_ITEM_GAP}px, got {header_gap}"
        );
    }

    #[gpui::test]
    fn dragging_drive_row_reorders_and_persists_group_order(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let first_drive = temp.path().join("first-drive");
        let second_drive = temp.path().join("second-drive");
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        settings.sidebar.expanded_groups = vec![SidebarGroupKind::Drives];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                drives: vec![
                    SidebarItem {
                        label: "First".to_owned(),
                        path: first_drive,
                        kind: SidebarItemKind::Drive,
                        configured_index: None,
                    },
                    SidebarItem {
                        label: "Second".to_owned(),
                        path: second_drive,
                        kind: SidebarItemKind::Drive,
                        configured_index: None,
                    },
                ],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();
        let first = cx
            .debug_bounds("explorer-sidebar-row-2000")
            .expect("first drive row bounds");
        let second = cx
            .debug_bounds("explorer-sidebar-row-2001")
            .expect("second drive row bounds");
        let start = second.center();
        let activate = gpui::point(start.x + gpui::px(10.0), start.y);
        let target = gpui::point(first.center().x, first.origin.y + gpui::px(2.0));
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(activate, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(target, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(target, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        let expected = cx.read_entity(&view, |view, _| {
            vec![
                SidebarOrderItem::Path(view.sidebar_sections.drives[1].path.clone()),
                SidebarOrderItem::Path(view.sidebar_sections.drives[0].path.clone()),
            ]
        });
        assert_eq!(
            cx.read(|cx| cx
                .global::<SettingsState>()
                .value
                .sidebar
                .order
                .drives
                .clone()),
            expected
        );
        cx.read_entity(&view, |view, _| {
            assert!(view.dragging_sidebar_item.is_none());
        });
    }

    #[gpui::test]
    fn clicking_sidebar_group_chevron_and_right_clicking_header_toggle_expansion(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let drive_path = temp.path().join("drive");
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                drives: vec![SidebarItem {
                    label: "Drive".to_owned(),
                    path: drive_path.clone(),
                    kind: SidebarItemKind::Drive,
                    configured_index: None,
                }],
                network_drives: vec![SidebarItem {
                    label: "Share".to_owned(),
                    path: drive_path.with_file_name("share"),
                    kind: SidebarItemKind::DriveNetwork(NetworkDriveState::Disconnected),
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();
        assert!(cx.debug_bounds("explorer-sidebar-row-2000").is_none());
        let network_header = "explorer-sidebar-group-network";
        let collapsed_network_top = cx.debug_bounds(network_header).unwrap().origin.y;
        let header = "explorer-sidebar-group-drives";
        let chevron = "explorer-sidebar-group-drives-chevron";
        for (button, target, expanded) in [
            (MouseButton::Left, chevron, true),
            (MouseButton::Left, chevron, false),
            (MouseButton::Right, header, true),
            (MouseButton::Right, chevron, false),
        ] {
            let position = cx
                .debug_bounds(target)
                .expect("click target bounds")
                .center();
            cx.simulate_mouse_down(position, button, Modifiers::default());
            cx.simulate_mouse_up(position, button, Modifiers::default());
            cx.run_until_parked();

            cx.read_entity(&view, |view, _| {
                assert_eq!(view.active_sidebar_group(), None);
                assert_eq!(
                    sidebar_group_is_expanded(&view.sidebar_settings, SidebarGroupKind::Drives),
                    expanded
                );
            });
            cx.read(|cx| {
                assert_eq!(
                    sidebar_group_is_expanded(
                        &cx.global::<SettingsState>().value.sidebar,
                        SidebarGroupKind::Drives,
                    ),
                    expanded
                );
            });
            // GPUI can retain debug bounds for removed elements. Check the layout of
            // the Network header below the drive row to verify that it was removed.
            let network_top = cx.debug_bounds(network_header).unwrap().origin.y;
            if expanded {
                let drive = cx.debug_bounds("explorer-sidebar-row-2000").unwrap();
                assert!(network_top > drive.bottom());
            } else {
                assert_eq!(network_top, collapsed_network_top);
            }
        }
    }

    #[gpui::test]
    fn sidebar_folder_chevrons_expand_nested_rows_without_navigating(
        cx: &mut gpui::TestAppContext,
    ) {
        use crate::explorer::constants::{FILE_ICON_SIZE, SIDEBAR_ICON_TEXT_GAP};
        use crate::explorer::sidebar_tree::sidebar_tree_roots;
        use gpui::px;

        let temp = TempDir::new();
        let initial = temp.path().to_path_buf();
        let root = initial.join("Pinned folder");
        let child = root.join("Child");
        let grandchild = child.join("Grandchild");
        let sibling = root.join("Sibling");
        std::fs::create_dir_all(&grandchild).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = vec![root.clone()];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let start = initial.clone();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            ExplorerView::new_with_settings_for_test(start, Some(focus), &settings)
        });
        cx.run_until_parked();

        let click = |cx: &mut gpui::VisualTestContext, selector: &'static str, button| {
            let position = cx.debug_bounds(selector).expect(selector).center();
            cx.simulate_mouse_down(position, button, Modifiers::default());
            cx.simulate_mouse_up(position, button, Modifiers::default());
            cx.run_until_parked();
        };
        click(cx, "explorer-sidebar-row-0-chevron", MouseButton::Left);
        let (root_key, child_id, sibling_id) = cx.read_entity(&view, |view, _| {
            assert_eq!(view.path(), initial);
            assert!(view.back_stack.is_empty());
            let (root_key, _) = sidebar_tree_roots(
                SidebarGroupKind::Pinned,
                &view.sidebar_sections.user_directories,
            )
            .next()
            .unwrap();
            let children = view
                .sidebar_tree
                .children(&root_key, view.entry_visibility());
            assert_eq!(children.len(), 2);
            assert_eq!(children[0].item.path, child);
            assert_eq!(children[1].item.path, sibling);
            (root_key, children[0].row_id, children[1].row_id)
        });
        let child_row = format!("explorer-sidebar-row-{child_id}").leak();
        let sibling_row = format!("explorer-sidebar-row-{sibling_id}").leak();
        let root_row_bounds = cx.debug_bounds("explorer-sidebar-row-0").unwrap();
        let child_row_bounds = cx.debug_bounds(child_row).unwrap();
        assert_eq!(child_row_bounds.origin.y, root_row_bounds.bottom());
        assert_eq!(
            cx.debug_bounds(sibling_row).unwrap().origin.y,
            child_row_bounds.bottom()
        );

        let child_chevron = format!("explorer-sidebar-row-{child_id}-chevron").leak();
        let child_bounds = cx.debug_bounds(child_chevron).unwrap();
        let root_bounds = cx.debug_bounds("explorer-sidebar-row-0-chevron").unwrap();
        let child_label = format!("explorer-sidebar-row-{child_id}-label").leak();
        let child_label_bounds = cx.debug_bounds(child_label).unwrap();
        let root_label_bounds = cx.debug_bounds("explorer-sidebar-row-0-label").unwrap();
        assert_eq!(child_bounds.origin.x - root_bounds.origin.x, px(8.0));
        assert_eq!(
            child_label_bounds.origin.x - root_label_bounds.origin.x,
            px(8.0)
        );
        assert_eq!(child_bounds.size.width, px(14.0));
        assert_eq!(
            child_label_bounds.origin.x
                - child_bounds.right()
                - px(FILE_ICON_SIZE + SIDEBAR_ICON_TEXT_GAP),
            px(4.0)
        );
        click(cx, child_chevron, MouseButton::Left);

        let child_key = root_key.child(&child);
        let grandchild_id = cx.read_entity(&view, |view, _| {
            assert_eq!(view.path(), initial);
            assert!(view.back_stack.is_empty());
            let children = view
                .sidebar_tree
                .children(&child_key, view.entry_visibility());
            assert_eq!(children[0].item.path, grandchild);
            children[0].row_id
        });
        let grandchild_row = format!("explorer-sidebar-row-{grandchild_id}").leak();
        let grandchild_row_bounds = cx.debug_bounds(grandchild_row).unwrap();
        assert_eq!(
            grandchild_row_bounds.origin.y,
            cx.debug_bounds(child_row).unwrap().bottom()
        );
        assert_eq!(
            cx.debug_bounds(sibling_row).unwrap().origin.y,
            grandchild_row_bounds.bottom()
        );

        click(cx, "explorer-sidebar-row-0-chevron", MouseButton::Left);
        cx.read_entity(&view, |view, _| {
            assert!(
                view.sidebar_tree
                    .children(&root_key, view.entry_visibility())
                    .is_empty()
            );
        });
        click(cx, "explorer-sidebar-row-0-chevron", MouseButton::Left);
        cx.read_entity(&view, |view, _| {
            let children = view
                .sidebar_tree
                .children(&child_key, view.entry_visibility());
            assert_eq!(children[0].row_id, grandchild_id);
        });

        click(cx, grandchild_row, MouseButton::Right);
        cx.read_entity(&view, |view, _| {
            let menu = view.context_menu.as_ref().unwrap();
            assert_eq!(menu.items.len(), 2);
            assert!(matches!(&menu.items[0], ContextMenuItem::Action {
                command: ContextMenuCommand::OpenDirectory { path }, ..
            } if path == &grandchild));
            assert!(matches!(&menu.items[1], ContextMenuItem::Action {
                command: ContextMenuCommand::OpenDirectoryInNewTab { path }, ..
            } if path == &grandchild));
        });
        click(cx, "explorer-sidebar-row-0", MouseButton::Right);
        cx.read_entity(&view, |view, _| {
            let menu = view.context_menu.as_ref().unwrap();
            assert!(menu.items.iter().any(|item| matches!(
                item,
                ContextMenuItem::Action {
                    command: ContextMenuCommand::UnpinSidebar {
                        configured_index: 0
                    },
                    ..
                }
            )));
        });
        cx.update_entity(&view, |view, cx| {
            view.close_context_menu();
            cx.notify();
        });
        cx.run_until_parked();
        click(cx, grandchild_row, MouseButton::Left);
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.path(), grandchild);
            assert_eq!(view.back_stack.len(), 1);
        });
    }

    #[gpui::test]
    fn sidebar_folder_rows_scroll_independently_of_the_bottom_controls(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let root = path.join("Pinned folder");
        for index in 0..40 {
            std::fs::create_dir_all(root.join(format!("Folder {index}"))).unwrap();
        }
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = vec![root];
        cx.set_global(SettingsState::for_test(settings.clone()));
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus = cx.focus_handle();
            focus.focus(window);
            ExplorerView::new_with_settings_for_test(path, Some(focus), &settings)
        });
        cx.run_until_parked();
        let chevron = cx
            .debug_bounds("explorer-sidebar-row-0-chevron")
            .unwrap()
            .center();
        cx.simulate_mouse_down(chevron, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(chevron, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        let row = "explorer-sidebar-row-0";
        let row_before = cx.debug_bounds(row).unwrap();
        let settings_button = "explorer-sidebar-settings";
        let settings_before = cx.debug_bounds(settings_button).unwrap();
        let position = cx.debug_bounds("explorer-sidebar-items").unwrap().center();
        cx.simulate_mouse_move(position, None::<MouseButton>, Modifiers::default());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(gpui::px(0.0), gpui::px(-120.0))),
            ..Default::default()
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds(row).unwrap().origin.y < row_before.origin.y);
        assert_eq!(cx.debug_bounds(settings_button).unwrap(), settings_before);
    }

    #[gpui::test]
    fn left_clicking_sidebar_group_header_opens_group_without_expanding(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let drive_path = temp.path().join("drive");
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                drives: vec![SidebarItem {
                    label: "Drive".to_owned(),
                    path: drive_path,
                    kind: SidebarItemKind::Drive,
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();
        let position = cx
            .debug_bounds("explorer-sidebar-group-drives")
            .expect("drive group bounds")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar-group-view").is_some());
        assert!(cx.debug_bounds("explorer-sidebar-group-drive-0").is_some());
        assert!(cx.debug_bounds("explorer-sidebar-row-2000").is_none());
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.active_sidebar_group(), Some(SidebarGroupKind::Drives));
            assert_eq!(view.tab_label(), "Drives");
            assert!(!view.can_go_up());
            assert!(
                !view
                    .sidebar_settings
                    .expanded_groups
                    .contains(&SidebarGroupKind::Drives)
            );
        });

        let address_position = cx
            .debug_bounds("directory-bar")
            .expect("blank directory bar bounds")
            .center();
        cx.simulate_mouse_down(address_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(address_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            let address = view.active_address_bar.as_ref().expect("address edit");
            assert_eq!(address.content, "");
            assert!(address.suggestions.is_empty());
        });
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn sidebar_wsl_group_renders_on_windows(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        settings.sidebar.expanded_groups = vec![SidebarGroupKind::Wsl];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                wsl_drives: vec![SidebarItem {
                    label: "Ubuntu".to_owned(),
                    path: PathBuf::from("\\\\wsl.localhost\\Ubuntu\\"),
                    kind: SidebarItemKind::DriveWsl,
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar-group-wsl").is_some());
        let wsl_row = cx
            .debug_bounds("explorer-sidebar-row-4000")
            .expect("WSL row bounds");
        let bin = cx
            .debug_bounds("explorer-sidebar-bin")
            .expect("bin button bounds");
        assert!(bin.origin.y > wsl_row.origin.y);
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn sidebar_hidden_wsl_group_is_omitted_on_windows(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        settings.sidebar.expanded_groups = vec![SidebarGroupKind::Wsl];
        settings.sidebar.hide_groups = vec![SidebarGroupKind::Wsl];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                wsl_drives: vec![SidebarItem {
                    label: "Ubuntu".to_owned(),
                    path: PathBuf::from("\\\\wsl.localhost\\Ubuntu\\"),
                    kind: SidebarItemKind::DriveWsl,
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar-group-wsl").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-row-4000").is_none());
        let bin = cx
            .debug_bounds("explorer-sidebar-bin")
            .expect("bin stays available when all groups are hidden or empty");
        let settings = cx
            .debug_bounds("explorer-sidebar-settings")
            .expect("settings button bounds");
        assert_eq!(bin.origin.y, settings.origin.y);
        assert!(bin.origin.x > settings.origin.x);
    }

    #[cfg(not(target_os = "windows"))]
    #[gpui::test]
    fn sidebar_wsl_group_is_omitted_off_windows(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = Vec::new();
        settings.sidebar.expanded_groups = vec![SidebarGroupKind::Wsl];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                wsl_drives: vec![SidebarItem {
                    label: "Ubuntu".to_owned(),
                    path: PathBuf::from("\\\\wsl.localhost\\Ubuntu\\"),
                    kind: SidebarItemKind::DriveWsl,
                    configured_index: None,
                }],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar-group-wsl").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-row-4000").is_none());
    }

    #[gpui::test]
    fn sidebar_macos_locations_render_as_configured_pins(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let applications_path = temp.path().join("Applications");
        let bin_path = temp.path().join(".Trash");
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.sidebar.pinned = vec![applications_path.clone(), bin_path.clone()];
        settings.sidebar.expanded_groups = vec![SidebarGroupKind::Pinned];
        cx.set_global(SettingsState::for_test(settings.clone()));

        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.sidebar_sections = SidebarSections {
                user_directories: vec![
                    SidebarItem {
                        label: "Applications".to_owned(),
                        path: applications_path,
                        kind: SidebarItemKind::Directory(DirectoryKind::Applications),
                        configured_index: Some(0),
                    },
                    SidebarItem {
                        label: "Bin".to_owned(),
                        path: bin_path,
                        kind: SidebarItemKind::Directory(DirectoryKind::Bin),
                        configured_index: Some(1),
                    },
                ],
                ..SidebarSections::default()
            };
            view
        });

        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar-group-pinned").is_some());
        assert!(cx.debug_bounds("explorer-sidebar-row-0").is_some());
        assert!(cx.debug_bounds("explorer-sidebar-row-1").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-row-1000000").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-bin").is_some());
        assert!(cx.debug_bounds("explorer-sidebar-group-macos").is_none());
    }

    #[gpui::test]
    fn sidebar_settings_button_renders_in_bottom_section(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.run_until_parked();

        let sidebar = cx.debug_bounds("explorer-sidebar").expect("sidebar bounds");
        let lower = cx
            .debug_bounds("explorer-sidebar-lower-section")
            .expect("sidebar lower section bounds");
        let button = cx
            .debug_bounds("explorer-sidebar-settings")
            .expect("settings button bounds");

        let sidebar_bottom = f32::from(sidebar.origin.y) + f32::from(sidebar.size.height);
        let lower_bottom = f32::from(lower.origin.y) + f32::from(lower.size.height);
        let button_left = f32::from(button.origin.x) - f32::from(sidebar.origin.x);

        assert!((sidebar_bottom - lower_bottom).abs() <= 1.0);
        assert!((f32::from(lower.size.height) - 62.0).abs() <= 1.0);
        let button_bottom = f32::from(button.origin.y) + f32::from(button.size.height);
        assert!((sidebar_bottom - button_bottom - 8.0).abs() <= 1.0);
        assert!((f32::from(button.size.width) - 30.0).abs() <= 1.0);
        assert!((f32::from(button.size.height) - 30.0).abs() <= 1.0);
        assert!(button_left <= 12.0);
        let bin = cx
            .debug_bounds("explorer-sidebar-bin")
            .expect("bin button bounds");
        let items = cx
            .debug_bounds("explorer-sidebar-items")
            .expect("sidebar navigation bounds");
        let button_gap =
            f32::from(bin.origin.x) - (f32::from(button.origin.x) + f32::from(button.size.width));
        assert!((button_gap - 8.0).abs() <= 1.0);
        assert_eq!(bin.origin.y, button.origin.y);
        assert_eq!(bin.size, button.size);
        assert!(bin.origin.y >= items.origin.y + items.size.height);
        assert!(cx.debug_bounds("explorer-sidebar-row-1000000").is_none());
    }

    #[gpui::test]
    fn sidebar_utility_buttons_fade_restarts_on_lower_section_hover(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(!view.sidebar_lower_hovered);
            assert_eq!(view.sidebar_lower_hover_generation, 0);
        });

        let lower = cx
            .debug_bounds("explorer-sidebar-lower-section")
            .expect("sidebar lower section bounds");
        // This point is in the extra 16px above the previous hover region.
        let lower_position = Point::new(lower.center().x, lower.origin.y + gpui::px(8.0));
        let button = cx
            .debug_bounds("explorer-sidebar-settings")
            .expect("settings button bounds");
        assert!(lower_position.y < button.origin.y - gpui::px(8.0));
        cx.simulate_mouse_move(
            lower_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(view.sidebar_lower_hovered);
            assert_eq!(view.sidebar_lower_hover_generation, 1);
        });

        for selector in ["explorer-sidebar-settings", "explorer-sidebar-bin"] {
            let position = cx
                .debug_bounds(selector)
                .expect("utility button bounds")
                .center();
            cx.simulate_mouse_move(position, Option::<MouseButton>::None, Modifiers::default());
            cx.run_until_parked();
            cx.read_entity(&view, |view, _| {
                assert!(view.sidebar_lower_hovered);
                assert_eq!(view.sidebar_lower_hover_generation, 1);
            });
        }

        let outside_position = cx
            .debug_bounds("back")
            .expect("back button bounds")
            .center();
        cx.simulate_mouse_move(
            outside_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(!view.sidebar_lower_hovered);
            assert_eq!(view.sidebar_lower_hover_generation, 1);
        });

        cx.simulate_mouse_move(
            lower_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(view.sidebar_lower_hovered);
            assert_eq!(view.sidebar_lower_hover_generation, 2);
        });
    }

    #[gpui::test]
    fn sidebar_bin_button_opens_bin_and_its_context_menu(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.run_until_parked();
        let position = cx
            .debug_bounds("explorer-sidebar-bin")
            .expect("bin button")
            .center();
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_click(position, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| assert!(view.is_trash_view()));
        cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            let menu = view.context_menu.as_ref().expect("bin context menu");
            assert_eq!(
                menu.source,
                Some(ContextMenuSource::SidebarItem { row_id: 1_000_000 })
            );
            assert!(menu.items.iter().any(|item| matches!(
                item,
                ContextMenuItem::Action {
                    command: ContextMenuCommand::EmptyBin,
                    ..
                }
            )));
        });
    }

    #[gpui::test]
    fn sidebar_bin_button_keeps_new_tab_shortcuts(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        let mut events = cx.events(&view);
        cx.run_until_parked();
        let position = cx
            .debug_bounds("explorer-sidebar-bin")
            .expect("bin button")
            .center();
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.run_until_parked();
        cx.simulate_click(
            position,
            Modifiers {
                control: true,
                ..Modifiers::default()
            },
        );
        cx.run_until_parked();
        assert_eq!(
            events.try_recv().expect("Ctrl-click event"),
            crate::explorer::view::ExplorerViewEvent::OpenDirectoryInNewTab(
                crate::explorer::trash::root()
            )
        );
        cx.simulate_mouse_down(position, MouseButton::Middle, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Middle, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            events.try_recv().expect("middle-click event"),
            crate::explorer::view::ExplorerViewEvent::OpenDirectoryInNewTab(
                crate::explorer::trash::root()
            )
        );
        cx.read_entity(&view, |view, _| assert_eq!(view.path, temp.path()));
    }

    #[gpui::test]
    fn browser_url_drop_on_empty_folder_creates_shortcut(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.run_until_parked();
        let position = run_until_debug_bounds(cx, "explorer-empty-folder-drop-target").center();
        cx.simulate_event(gpui::FileDropEvent::Entered {
            position,
            paths: ExternalPaths::from_browser_url_list("https://example.com/\nExample page")
                .unwrap(),
        });
        cx.run_until_parked();
        cx.simulate_event(gpui::FileDropEvent::Submit { position });
        cx.run_until_parked();
        let files: Vec<_> = fs::read_dir(temp.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .collect();
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].file_stem().unwrap(), "Example page");
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.operation_notice, None);
            assert!(!view.rename_is_active_for_path(&files[0]));
        });
    }

    #[gpui::test]
    fn sidebar_bin_button_file_drop_requests_confirmation(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let file = temp.path().join("keep-until-confirmed.txt");
        fs::write(&file, "test").unwrap();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.run_until_parked();
        let position = cx
            .debug_bounds("explorer-sidebar-bin")
            .expect("bin button")
            .center();
        // Enter while the utilities are hidden, just as an external drag would.
        cx.simulate_event(gpui::FileDropEvent::Entered {
            position,
            paths: ExternalPaths::new(vec![file.clone()]),
        });
        cx.run_until_parked();
        cx.simulate_event(gpui::FileDropEvent::Submit { position });
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.pending_trash
                    .as_ref()
                    .expect("trash confirmation")
                    .paths,
                vec![file.clone()]
            );
            assert!(view.pending_trash_task.is_none());
        });
        assert!(file.exists());
    }

    #[gpui::test]
    fn sidebar_settings_button_uses_open_settings_action(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());

        cx.run_until_parked();
        let lower_position = cx
            .debug_bounds("explorer-sidebar-lower-section")
            .expect("sidebar lower section bounds")
            .center();
        cx.simulate_mouse_move(
            lower_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.run_until_parked();

        let button_position = cx
            .debug_bounds("explorer-sidebar-settings")
            .expect("settings button bounds")
            .center();
        cx.simulate_mouse_down(button_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(button_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.operation_notice
                    .as_ref()
                    .map(|notice| notice.text.as_str()),
                Some("Could not open settings.json: settings file path is unavailable")
            );
        });
    }

    #[gpui::test]
    fn sidebar_stays_visible_at_exactly_forty_percent(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            view.sidebar_width = 320.0;
            view
        });

        cx.simulate_resize(gpui::size(gpui::px(800.0), gpui::px(600.0)));
        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar").is_some());
        assert!(cx.debug_bounds("explorer-sidebar-resizer").is_some());
        assert!(cx.debug_bounds("utility-sidebar-toggle").is_none());
    }

    #[gpui::test]
    fn sidebar_auto_hides_when_width_exceeds_forty_percent(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            view.sidebar_width = 320.0;
            view
        });

        cx.simulate_resize(gpui::size(gpui::px(799.0), gpui::px(600.0)));
        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar").is_none());
        assert!(cx.debug_bounds("explorer-sidebar-resizer").is_none());
        assert!(cx.debug_bounds("utility-sidebar-toggle").is_some());
    }

    #[gpui::test]
    fn hamburger_toggles_sidebar_in_auto_hide_mode(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            view.sidebar_width = 320.0;
            view
        });

        cx.simulate_resize(gpui::size(gpui::px(799.0), gpui::px(600.0)));
        cx.run_until_parked();
        let toggle_position = cx
            .debug_bounds("utility-sidebar-toggle")
            .expect("sidebar toggle bounds")
            .center();

        cx.simulate_mouse_down(toggle_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(toggle_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar").is_some());
        assert!(cx.debug_bounds("explorer-sidebar-resizer").is_some());
        cx.read_entity(&view, |view, _| assert!(view.sidebar_auto_hide_expanded));

        let toggle_position = cx
            .debug_bounds("utility-sidebar-toggle")
            .expect("sidebar toggle bounds after expanding")
            .center();
        cx.simulate_mouse_down(toggle_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(toggle_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| assert!(!view.sidebar_auto_hide_expanded));
    }

    #[gpui::test]
    fn connect_button_opens_dialog_and_can_reopen_after_close(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.navigate_to_sidebar_group(SidebarGroupKind::Drives, cx);
                cx.notify();
            });
        });
        cx.run_until_parked();

        let position = cx
            .debug_bounds("utility-connect-sftp")
            .expect("Connect button bounds")
            .center();
        assert_eq!(cx.windows().len(), 1);

        cx.simulate_click(position, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        let dialog = cx.read_entity(&view, |view, _| {
            view.active_dialog_window.expect("active Connect dialog")
        });

        cx.cx.update(|app| {
            dialog
                .update(app, |_, window, _| window.remove_window())
                .expect("close Connect dialog");
        });
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 1);
        cx.read_entity(&view, |view, _| {
            assert!(view.active_dialog_window.is_none())
        });

        cx.simulate_click(position, Modifiers::default());
        cx.run_until_parked();
        assert_eq!(cx.windows().len(), 2);
        cx.read_entity(&view, |view, _| {
            assert!(view.active_dialog_window.is_some())
        });
    }

    #[test]
    fn toolbar_connect_matches_network_roots_and_descendants() {
        let temp = TempDir::new();
        let mut view = ExplorerView::new_unloaded_with_settings_for_test(
            temp.path().to_path_buf(),
            None,
            &crate::settings::ExplorerSettings::default(),
        );
        let remote =
            super::super::remote_fs::RemoteLocation::parse("sftp://example.com/Team").unwrap();
        let roots = [
            (
                temp.path().join("share"),
                SidebarItemKind::DriveNetwork(NetworkDriveState::Connected),
            ),
            (temp.path().join("google"), SidebarItemKind::GoogleDrive),
            (temp.path().join("onedrive"), SidebarItemKind::OneDrive),
            (
                remote.provider_path(),
                SidebarItemKind::Remote(NetworkDriveState::Disconnected),
            ),
        ];
        view.sidebar_sections.network_drives = roots
            .iter()
            .map(|(path, kind)| SidebarItem {
                label: String::new(),
                path: path.clone(),
                kind: *kind,
                configured_index: None,
            })
            .collect();

        for (root, _) in roots {
            view.path = root.clone();
            assert!(view.show_toolbar_connect(), "{root:?}");
            view.path = root.join("child").join("nested");
            assert!(view.show_toolbar_connect(), "{:?}", view.path);
        }

        for path in [
            temp.path().to_path_buf(),
            temp.path().join("share-other"),
            super::super::remote_fs::RemoteLocation::parse("sftp://example.com/team")
                .unwrap()
                .provider_path(),
        ] {
            view.path = path;
            assert!(!view.show_toolbar_connect(), "{:?}", view.path);
        }

        view.path = remote.provider_path();
        for (group, visible) in [
            (SidebarGroupKind::Network, true),
            (SidebarGroupKind::Drives, true),
            (SidebarGroupKind::Pinned, false),
            (SidebarGroupKind::Wsl, false),
        ] {
            view.sidebar_group_view = Some(
                super::super::sidebar_group_view::SidebarGroupViewState::new(
                    group,
                    &view.sidebar_sections,
                ),
            );
            assert_eq!(view.show_toolbar_connect(), visible, "{group:?}");
        }
    }

    #[gpui::test]
    fn utility_menu_shared_edge_hovers_only_one_row(cx: &mut gpui::TestAppContext) {
        use gpui::prelude::*;
        use std::{cell::Cell, rc::Rc};

        #[derive(Default)]
        struct Menu([Rc<Cell<bool>>; 2]);

        impl Render for Menu {
            fn render(&mut self, _: &mut gpui::Window, _: &mut Context<Self>) -> impl IntoElement {
                super::utility_dropdown().children(["first", "second"].into_iter().enumerate().map(
                    |(index, id)| {
                        let hovered = self.0[index].clone();
                        super::utility_menu_row_base(id, None, id, true, |_, _, _| {})
                            .on_hover(move |over, _, _| hovered.set(*over))
                    },
                ))
            }
        }

        let (menu, cx) = cx.add_window_view(|_, _| Menu::default());
        let first = run_until_debug_bounds(cx, "first");
        let second = cx.debug_bounds("second").unwrap();
        assert_eq!(first.bottom(), second.top());
        for (y, expected) in [
            (first.bottom() - gpui::px(1.), [true, false]),
            (second.top(), [false, true]),
            (second.top() + gpui::px(1.), [false, true]),
        ] {
            cx.simulate_mouse_move(gpui::point(first.center().x, y), None, Modifiers::default());
            cx.run_until_parked();
            cx.read_entity(&menu, |menu, _| {
                assert_eq!([menu.0[0].get(), menu.0[1].get()], expected);
            });
        }
    }

    #[gpui::test]
    fn more_menu_replaces_toolbar_buttons_and_preserves_command_order(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt"]);
        run_until_debug_bounds(cx, "utility-more");
        for id in [
            "utility-power-rename",
            "utility-file-locksmith",
            "utility-properties",
        ] {
            assert!(cx.debug_bounds(id).is_none(), "{id}");
        }
        click_toolbar_item(cx, "utility-more");
        let rename = cx.debug_bounds("utility-power-rename").unwrap();
        let properties = cx.debug_bounds("utility-properties").unwrap();
        let lock = cx.debug_bounds("utility-file-locksmith");
        assert_eq!(lock.is_some(), cfg!(target_os = "windows"));
        if let Some(lock) = lock {
            assert_eq!(rename.bottom(), lock.top());
            assert_eq!(lock.bottom(), properties.top());
            click_toolbar_item(cx, "utility-file-locksmith");
        } else {
            assert_eq!(rename.bottom(), properties.top());
        }
        click_toolbar_item(cx, "utility-power-rename");
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.open_utility_menu, Some(super::UtilityMenu::More));
            assert!(view.can_open_properties());
        });
    }

    #[gpui::test]
    fn more_menu_keeps_properties_available_for_pinned_folders(cx: &mut gpui::TestAppContext) {
        let (temp, view, cx) = test_view_entity(cx, &[]);
        cx.update_entity(&view, |view, cx| {
            view.sidebar_sections.user_directories = vec![SidebarItem {
                label: "Pinned folder".into(),
                path: temp.path().to_owned(),
                kind: SidebarItemKind::CustomDirectory,
                configured_index: None,
            }];
            view.navigate_to_sidebar_group(SidebarGroupKind::Pinned, cx);
            view.select_all_entries();
            cx.notify();
        });
        click_toolbar_item(cx, "utility-more");
        click_toolbar_item(cx, "utility-properties");
        cx.read_entity(&view, |view, _| {
            assert!(view.open_utility_menu.is_none());
            assert_eq!(view.selected_paths(), [temp.path().to_owned()]);
        });
        assert_eq!(cx.windows().len(), 2);
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn file_locksmith_follows_settings_and_local_selection(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = test_view_entity(cx, &["a.txt", "b.txt"]);
        cx.update(|_, app| {
            app.global_mut::<SettingsState>().value.view.file_locksmith = false;
            view.update(app, |view, cx| {
                assert!(!view.can_open_file_locksmith());
                view.select_all_entries();
                assert!(view.can_open_file_locksmith());
                view.entries[1].path = PathBuf::from(r"\\server\share\b.txt");
                assert!(!view.can_open_file_locksmith());
                cx.notify();
            });
        });
        click_toolbar_item(cx, "utility-more");
        assert!(cx.debug_bounds("utility-file-locksmith").is_none());
        assert_eq!(
            cx.debug_bounds("utility-power-rename").unwrap().bottom(),
            cx.debug_bounds("utility-properties").unwrap().top()
        );
    }

    fn scroll_toolbar_right(cx: &mut gpui::VisualTestContext, width: gpui::Pixels) {
        let position = run_until_debug_bounds(cx, "utility-new").center();
        cx.simulate_mouse_move(position, None, Modifiers::default());
        cx.simulate_event(gpui::ScrollWheelEvent {
            position,
            delta: gpui::ScrollDelta::Pixels(gpui::point(-width, gpui::px(0.0))),
            ..Default::default()
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    fn narrow_toolbar_scrolls_to_more_and_keeps_menus_aligned(cx: &mut gpui::TestAppContext) {
        let (_temp, _, cx) = test_view_entity(cx, &[]);
        let width = gpui::px(400.0);
        cx.simulate_resize(gpui::size(width, gpui::px(600.0)));
        scroll_toolbar_right(cx, width);
        for id in ["utility-sort", "utility-more"] {
            let button = cx.debug_bounds(id).unwrap();
            assert!(button.right() <= width);
            click_toolbar_item(cx, id);
            let popup = cx.debug_bounds("utility-menu").unwrap();
            assert_eq!(popup.left(), button.left().min(width - popup.size.width));
        }
    }

    #[gpui::test]
    fn toolbar_menus_align_with_and_without_standalone_connect(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        for connect_visible in [false, true] {
            let path = temp.path().to_path_buf();
            let (_, cx) = cx.add_window_view(move |window, cx| {
                let focus = cx.focus_handle();
                focus.focus(window);
                let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus);
                view.sidebar_width = 320.0;
                view.sidebar_sections.network_drives.clear();
                if connect_visible {
                    view.sidebar_sections.network_drives.push(SidebarItem {
                        label: "Network drive".into(),
                        path: view.path.clone(),
                        kind: SidebarItemKind::DriveNetwork(NetworkDriveState::Connected),
                        configured_index: None,
                    });
                }
                view
            });
            for (width, toggle_visible) in [(1000.0, false), (799.0, true)] {
                cx.simulate_resize(gpui::size(gpui::px(width), gpui::px(600.0)));
                cx.run_until_parked();

                let new = cx.debug_bounds("utility-new").expect("New bounds");
                let separator = cx.debug_bounds("utility-new-connect-separator");
                let connect = cx.debug_bounds("utility-connect-sftp");
                let cut = cx.debug_bounds("utility-cut").expect("Cut bounds");
                if connect_visible {
                    let separator = separator.expect("New/Connect separator bounds");
                    let connect = connect.expect("Connect bounds");
                    assert!(new.right() < separator.left());
                    assert!(separator.right() < connect.left());
                    assert!(connect.right() < cut.left());
                } else {
                    assert!(separator.is_none());
                    assert!(connect.is_none());
                    assert!(new.right() < cut.left());
                }

                let toggle = cx.debug_bounds("utility-sidebar-toggle");
                assert_eq!(toggle.is_some(), toggle_visible);
                if let Some(toggle) = toggle {
                    assert!(toggle.right() < new.left());
                } else {
                    assert_eq!(new.left(), gpui::px(UTILITY_BAR_HORIZONTAL_PADDING));
                }

                let sort = cx.debug_bounds("utility-sort").expect("Sort bounds");
                let view_button = cx.debug_bounds("utility-view").expect("View bounds");
                let more = cx.debug_bounds("utility-more").expect("More bounds");
                let gap = gpui::px(super::UTILITY_BAR_ITEM_GAP);
                assert_eq!(view_button.left() - sort.right(), gap);
                assert_eq!(more.left() - view_button.right(), gap * 2.0 + gpui::px(1.0));
                let details = cx.debug_bounds("utility-details-pane").unwrap();
                for (selector, menu_row) in [
                    ("utility-new", "utility-new-connect"),
                    ("utility-sort", "utility-sort-name"),
                    ("utility-view", "utility-large-icons"),
                    ("utility-more", "utility-power-rename"),
                ] {
                    // The pinned Details button reduces the space for scrolling commands.
                    let mut button = cx.debug_bounds(selector).unwrap();
                    if button.right() > details.left() {
                        scroll_toolbar_right(cx, gpui::px(width));
                        assert_eq!(cx.debug_bounds("utility-details-pane").unwrap(), details);
                        button = cx.debug_bounds(selector).unwrap();
                    }
                    assert!(button.right() <= details.left());
                    cx.simulate_click(button.center(), Modifiers::default());
                    cx.run_until_parked();
                    let row = cx.debug_bounds(menu_row).expect("Menu row bounds");
                    let left = button
                        .left()
                        .min(gpui::px(width - super::UTILITY_MENU_WIDTH));
                    assert_eq!(row.left(), left + gpui::px(5.0));
                    cx.simulate_click(
                        gpui::point(gpui::px(width - 20.0), gpui::px(500.0)),
                        Modifiers::default(),
                    );
                    cx.run_until_parked();
                }
            }
        }
    }

    #[gpui::test]
    fn resizing_wide_resets_sidebar_auto_hide_override(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            view.sidebar_width = 320.0;
            view
        });

        let window_size = |width: f32| gpui::size(gpui::px(width), gpui::px(600.0));

        cx.simulate_resize(window_size(799.0));
        cx.run_until_parked();
        let toggle_position = cx
            .debug_bounds("utility-sidebar-toggle")
            .expect("sidebar toggle bounds")
            .center();
        cx.simulate_mouse_down(toggle_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(toggle_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar").is_some());
        cx.read_entity(&view, |view, _| assert!(view.sidebar_auto_hide_expanded));

        cx.simulate_resize(window_size(900.0));
        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-sidebar").is_some());
        cx.read_entity(&view, |view, _| assert!(!view.sidebar_auto_hide_expanded));

        cx.simulate_resize(window_size(799.0));
        cx.run_until_parked();

        assert!(cx.debug_bounds("utility-sidebar-toggle").is_some());
        cx.read_entity(&view, |view, _| assert!(!view.sidebar_auto_hide_expanded));
    }

    #[gpui::test]
    fn utility_menus_open_when_sidebar_toggle_is_visible(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            view.sidebar_width = 320.0;
            view
        });

        cx.simulate_resize(gpui::size(gpui::px(799.0), gpui::px(600.0)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("utility-sidebar-toggle").is_some());

        let new_position = cx
            .debug_bounds("utility-new")
            .expect("new utility button bounds")
            .center();
        cx.simulate_mouse_down(new_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(new_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("utility-new-folder").is_some());

        let dismiss_position = gpui::point(gpui::px(650.0), gpui::px(500.0));
        cx.simulate_mouse_down(dismiss_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(dismiss_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        let view_bounds = cx
            .debug_bounds("utility-view")
            .expect("view utility button bounds");
        let view_position = view_bounds.center();
        cx.simulate_mouse_down(view_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(view_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();
        let view_menu_row = cx
            .debug_bounds("utility-large-icons")
            .expect("View menu row bounds");
        assert!(
            (view_menu_row.left() - view_bounds.left()).abs() <= gpui::px(16.0),
            "View menu row: {view_menu_row:?}, View button: {view_bounds:?}"
        );
    }

    #[gpui::test]
    fn utility_mount_is_visible_only_for_single_mountable_image(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let image = temp.path().join("installer.iso");
        let text = temp.path().join("notes.txt");
        fs::write(&image, b"not a real image").expect("create image");
        fs::write(&text, b"text").expect("create text");
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());

        cx.run_until_parked();
        assert!(cx.debug_bounds("utility-mount").is_none());

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.select_single_path(&image);
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("utility-mount").is_some());

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.select_single_path(&text);
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("utility-mount").is_none());
    }

    #[gpui::test]
    fn right_clicking_sidebar_resizer_restores_and_persists_default_width(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.set_global(crate::settings::SettingsState::for_test(
            crate::settings::ExplorerSettings {
                sidebar: crate::settings::SidebarSettings {
                    width: 312,
                    ..crate::settings::SidebarSettings::default()
                },
                ..crate::settings::ExplorerSettings::default()
            },
        ));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            view.sidebar_width = 312.0;
            view.begin_sidebar_resize(312.0);
            view
        });

        cx.run_until_parked();
        let position = cx
            .debug_bounds("explorer-sidebar-resizer")
            .expect("sidebar resizer bounds")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());

        let sidebar_width = f32::from(
            cx.debug_bounds("explorer-sidebar")
                .expect("sidebar bounds")
                .size
                .width,
        );
        assert_eq!(sidebar_width, crate::settings::SIDEBAR_DEFAULT_WIDTH as f32);
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.sidebar_width,
                crate::settings::SIDEBAR_DEFAULT_WIDTH as f32
            );
            assert_eq!(view.sidebar_resize_drag, None);
        });
        assert_eq!(
            cx.read(|cx| cx
                .global::<crate::settings::SettingsState>()
                .value
                .sidebar
                .width),
            crate::settings::SIDEBAR_DEFAULT_WIDTH
        );
    }

    #[gpui::test]
    fn right_clicking_file_column_resizer_restores_and_persists_default_width(
        cx: &mut gpui::TestAppContext,
    ) {
        let mut settings = crate::settings::ExplorerSettings::default();
        settings
            .view
            .file_columns
            .widths
            .insert(crate::settings::FileColumnKind::Type, 312);
        cx.set_global(crate::settings::SettingsState::for_test(settings));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            view.file_columns
                .widths
                .insert(crate::settings::FileColumnKind::Type, 312);
            view.begin_file_column_resize(crate::settings::FileColumnKind::Type, 312.0);
            view
        });

        cx.run_until_parked();
        let position = cx
            .debug_bounds("explorer-header-type-resizer")
            .expect("type column resizer bounds")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Right, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Right, Modifiers::default());

        let default_width =
            crate::settings::default_file_column_width(crate::settings::FileColumnKind::Type);
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.file_columns.widths[&crate::settings::FileColumnKind::Type],
                default_width
            );
            assert_eq!(view.file_column_resize_drag, None);
        });
        assert_eq!(
            cx.read(|cx| cx
                .global::<crate::settings::SettingsState>()
                .value
                .view
                .file_columns
                .widths[&crate::settings::FileColumnKind::Type]),
            default_width
        );
    }

    #[gpui::test]
    fn sort_menu_tracks_headers_and_preserves_selection(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) =
            test_view_entity_with_mode(cx, &["a.txt", "b.txt", "c.txt"], FileViewMode::Details);
        cx.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(600.0)));
        cx.update(|_, app| view.update(app, |view, _| view.select_single_index(0)));
        click_toolbar_item(cx, "explorer-header-size");
        click_toolbar_item(cx, "explorer-header-size");
        click_toolbar_item(cx, "utility-sort");
        let rows = [
            "utility-sort-name",
            "utility-sort-date-modified",
            "utility-sort-type",
            "utility-sort-size",
            "utility-sort-ascending",
            "utility-sort-descending",
        ]
        .map(|id| cx.debug_bounds(id).unwrap());
        for (index, pair) in rows.windows(2).enumerate() {
            let gap = pair[1].top() - pair[0].bottom();
            assert_eq!(gap, gpui::px(if index == 3 { 9.0 } else { 0.0 }));
        }
        for (row, marker) in [
            (rows[3], "utility-sort-field-mark"),
            (rows[5], "utility-sort-direction-mark"),
        ] {
            let tick = cx.debug_bounds(marker).unwrap();
            assert_eq!(tick.size, gpui::size(gpui::px(16.0), gpui::px(16.0)));
            assert!(row.contains(&tick.center()));
        }

        for (row, direction, names) in [
            (
                "utility-sort-name",
                SortDirection::Ascending,
                ["a.txt", "b.txt", "c.txt"],
            ),
            (
                "utility-sort-name",
                SortDirection::Descending,
                ["c.txt", "b.txt", "a.txt"],
            ),
            (
                "utility-sort-descending",
                SortDirection::Descending,
                ["c.txt", "b.txt", "a.txt"],
            ),
            (
                "utility-sort-ascending",
                SortDirection::Ascending,
                ["a.txt", "b.txt", "c.txt"],
            ),
        ] {
            click_toolbar_item(cx, row);
            assert!(
                cx.debug_bounds("explorer-header-name-sort-chevron")
                    .is_some()
            );
            cx.read_entity(&view, |view, app| {
                assert!(view.open_utility_menu.is_none());
                let sort = FileSortSettings {
                    column: FileSortColumn::Name,
                    direction,
                };
                assert_eq!(view.header_file_sort(), Some(sort));
                assert_eq!(app.global::<SettingsState>().value.view.sort, sort);
                assert_eq!(entry_names(view), names);
                assert_eq!(selected_names(view), ["a.txt"]);
            });
            click_toolbar_item(cx, "utility-sort");
            let direction_row = if direction == SortDirection::Ascending {
                rows[4]
            } else {
                rows[5]
            };
            assert!(
                rows[0].contains(&cx.debug_bounds("utility-sort-field-mark").unwrap().center())
            );
            assert!(
                direction_row.contains(
                    &cx.debug_bounds("utility-sort-direction-mark")
                        .unwrap()
                        .center()
                )
            );
        }
    }

    fn click_toolbar_item(cx: &mut gpui::VisualTestContext, selector: &'static str) {
        let bounds = run_until_debug_bounds(cx, selector);
        cx.simulate_click(bounds.center(), Modifiers::default());
        cx.run_until_parked();
    }

    #[gpui::test]
    fn sort_menu_waits_for_a_field_in_recursive_results(cx: &mut gpui::TestAppContext) {
        let (_temp, _, view, cx) =
            recursive_result_test_view(cx, SearchMode::Compact, FileViewMode::LargeIcons);
        cx.simulate_resize(gpui::size(gpui::px(1000.0), gpui::px(600.0)));
        let folder_sort = cx.read_entity(&view, |view, _| view.file_sort);
        click_toolbar_item(cx, "utility-sort");
        assert!(cx.debug_bounds("utility-sort-field-mark").is_none());
        assert!(cx.debug_bounds("utility-sort-direction-mark").is_none());
        click_toolbar_item(cx, "utility-sort-descending");
        cx.read_entity(&view, |view, _| {
            assert!(view.open_utility_menu.is_some());
            assert_eq!(view.header_file_sort(), None);
        });
        click_toolbar_item(cx, "utility-sort-date-modified");
        click_toolbar_item(cx, "utility-sort");
        let date = cx.debug_bounds("utility-sort-date-modified").unwrap();
        assert!(date.contains(&cx.debug_bounds("utility-sort-field-mark").unwrap().center()));
        click_toolbar_item(cx, "utility-sort-descending");
        cx.read_entity(&view, |view, app| {
            assert_eq!(
                view.header_file_sort(),
                Some(FileSortSettings {
                    column: FileSortColumn::DateModified,
                    direction: SortDirection::Descending,
                })
            );
            assert_eq!(view.file_sort, folder_sort);
            assert_eq!(app.global::<SettingsState>().value.view.sort, folder_sort);
        });
    }

    #[gpui::test]
    fn default_name_sort_is_ascending_and_name_header_toggles(cx: &mut gpui::TestAppContext) {
        cx.set_global(SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        fs::write(temp.path().join("a.txt"), b"a").unwrap();
        fs::write(temp.path().join("b.txt"), b"b").unwrap();
        fs::write(temp.path().join("c.txt"), b"c").unwrap();
        let selected = temp.path().join("a.txt");
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(
                path,
                Some(focus_handle),
                &crate::settings::ExplorerSettings::default(),
            )
        });
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(entry_names(view), vec!["a.txt", "b.txt", "c.txt"]);
            assert_eq!(
                view.header_file_sort(),
                Some(FileSortSettings {
                    column: FileSortColumn::Name,
                    direction: SortDirection::Ascending,
                })
            );
        });
        let header_bounds = cx
            .debug_bounds("explorer-header-name")
            .expect("name header bounds");
        let chevron_bounds = cx
            .debug_bounds("explorer-header-name-sort-chevron")
            .expect("name sort chevron bounds");
        let resizer_bounds = cx
            .debug_bounds("explorer-header-name-resizer")
            .expect("name header resizer bounds");
        assert!(chevron_bounds.right() <= resizer_bounds.left());
        assert!(chevron_bounds.right() > header_bounds.right() - gpui::px(24.0));
        assert!(
            cx.debug_bounds("explorer-header-size-sort-chevron")
                .is_none()
        );
        cx.update(|_, app| {
            view.update(app, |view, _| view.select_single_path(&selected));
        });

        let position = cx
            .debug_bounds("explorer-header-name")
            .expect("name header bounds")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());

        cx.read_entity(&view, |view, _| {
            assert_eq!(entry_names(view), vec!["c.txt", "b.txt", "a.txt"]);
            assert_eq!(view.selected_paths(), vec![selected]);
        });
        assert_eq!(
            cx.read(|cx| cx.global::<SettingsState>().value.view.sort),
            FileSortSettings {
                column: FileSortColumn::Name,
                direction: SortDirection::Descending,
            }
        );
    }

    #[gpui::test]
    fn clicking_size_header_sorts_size_ascending(cx: &mut gpui::TestAppContext) {
        cx.set_global(SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        fs::write(temp.path().join("small.txt"), b"1").unwrap();
        fs::write(temp.path().join("large.txt"), b"12345").unwrap();
        fs::write(temp.path().join("middle.txt"), b"123").unwrap();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(
                path,
                Some(focus_handle),
                &crate::settings::ExplorerSettings::default(),
            )
        });
        cx.run_until_parked();

        let position = cx
            .debug_bounds("explorer-header-size")
            .expect("size header bounds")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());

        cx.read_entity(&view, |view, _| {
            assert_eq!(
                entry_names(view),
                vec!["small.txt", "middle.txt", "large.txt"]
            );
        });
        assert_eq!(
            cx.read(|cx| cx.global::<SettingsState>().value.view.sort),
            FileSortSettings {
                column: FileSortColumn::Size,
                direction: SortDirection::Ascending,
            }
        );
    }

    #[gpui::test]
    fn clicking_date_header_sorts_date_ascending(cx: &mut gpui::TestAppContext) {
        cx.set_global(SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        let old = temp.path().join("old.txt");
        let new = temp.path().join("new.txt");
        fs::write(&old, b"old").unwrap();
        fs::write(&new, b"new").unwrap();
        filetime::set_file_mtime(&old, filetime::FileTime::from_unix_time(10, 0)).unwrap();
        filetime::set_file_mtime(&new, filetime::FileTime::from_unix_time(20, 0)).unwrap();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(
                path,
                Some(focus_handle),
                &crate::settings::ExplorerSettings::default(),
            )
        });
        cx.run_until_parked();

        let position = cx
            .debug_bounds("explorer-header-date-modified")
            .expect("date header bounds")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());

        cx.read_entity(&view, |view, _| {
            assert_eq!(entry_names(view), vec!["old.txt", "new.txt"]);
        });
        assert_eq!(
            cx.read(|cx| cx.global::<SettingsState>().value.view.sort),
            FileSortSettings {
                column: FileSortColumn::DateModified,
                direction: SortDirection::Ascending,
            }
        );
    }

    #[gpui::test]
    fn clicking_type_header_sorts_type_and_toggles(cx: &mut gpui::TestAppContext) {
        cx.set_global(SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        fs::write(temp.path().join("a.md"), b"a").unwrap();
        fs::write(temp.path().join("b.txt"), b"b").unwrap();
        fs::write(temp.path().join("c.exe"), b"c").unwrap();
        let selected = temp.path().join("c.exe");
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_settings_for_test(
                path,
                Some(focus_handle),
                &crate::settings::ExplorerSettings::default(),
            )
        });
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, _| view.select_single_path(&selected));
        });

        let position = cx
            .debug_bounds("explorer-header-type")
            .expect("type header bounds")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());

        assert!(
            cx.debug_bounds("explorer-header-type-sort-chevron")
                .is_some()
        );
        cx.read_entity(&view, |view, _| {
            assert_eq!(entry_names(view), vec!["c.exe", "a.md", "b.txt"]);
            assert_eq!(view.selected_paths(), vec![selected.clone()]);
            assert_eq!(
                view.header_file_sort(),
                Some(FileSortSettings {
                    column: FileSortColumn::Type,
                    direction: SortDirection::Ascending,
                })
            );
        });
        assert_eq!(
            cx.read(|cx| cx.global::<SettingsState>().value.view.sort),
            FileSortSettings {
                column: FileSortColumn::Type,
                direction: SortDirection::Ascending,
            }
        );

        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());

        cx.read_entity(&view, |view, _| {
            assert_eq!(entry_names(view), vec!["b.txt", "a.md", "c.exe"]);
            assert_eq!(view.selected_paths(), vec![selected]);
        });
        assert_eq!(
            cx.read(|cx| cx.global::<SettingsState>().value.view.sort),
            FileSortSettings {
                column: FileSortColumn::Type,
                direction: SortDirection::Descending,
            }
        );
    }

    #[gpui::test]
    fn dragging_name_column_resizer_sets_and_persists_manual_width(cx: &mut gpui::TestAppContext) {
        cx.set_global(crate::settings::SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.run_until_parked();
        let start = cx
            .debug_bounds("explorer-header-name-resizer")
            .expect("name column resizer bounds")
            .center();
        let end = gpui::point(start.x + gpui::px(80.0), start.y);
        cx.simulate_mouse_down(start, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_move(end, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(end, MouseButton::Left, Modifiers::default());

        cx.read_entity(&view, |view, _| {
            assert!(view.file_columns.name_width.is_some_and(|width| {
                width > crate::explorer::constants::COLUMN_NAME_MIN_WIDTH as u32
            }));
            assert_eq!(view.file_column_resize_drag, None);
        });
        assert!(cx.read(|cx| {
            cx.global::<crate::settings::SettingsState>()
                .value
                .view
                .file_columns
                .name_width
                .is_some_and(|width| {
                    width > crate::explorer::constants::COLUMN_NAME_MIN_WIDTH as u32
                })
        }));
    }

    #[gpui::test]
    fn right_clicking_name_column_resizer_restores_auto_width(cx: &mut gpui::TestAppContext) {
        reset_name_column_resizer_with_button(cx, MouseButton::Right);
    }

    #[gpui::test]
    fn middle_clicking_name_column_resizer_restores_auto_width(cx: &mut gpui::TestAppContext) {
        reset_name_column_resizer_with_button(cx, MouseButton::Middle);
    }

    fn reset_name_column_resizer_with_button(cx: &mut gpui::TestAppContext, button: MouseButton) {
        let mut settings = crate::settings::ExplorerSettings::default();
        settings.view.file_columns.name_width = Some(360);
        cx.set_global(crate::settings::SettingsState::for_test(settings));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            view.file_columns.name_width = Some(360);
            view.begin_name_column_resize(360.0, 360.0);
            view
        });

        cx.run_until_parked();
        let position = cx
            .debug_bounds("explorer-header-name-resizer")
            .expect("name column resizer bounds")
            .center();
        cx.simulate_mouse_down(position, button, Modifiers::default());
        cx.simulate_mouse_up(position, button, Modifiers::default());

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.file_columns.name_width, None);
            assert_eq!(view.file_column_resize_drag, None);
        });
        assert_eq!(
            cx.read(|cx| cx
                .global::<crate::settings::SettingsState>()
                .value
                .view
                .file_columns
                .name_width),
            None
        );
    }

    #[gpui::test]
    fn middle_clicking_file_column_resizers_restores_and_persists_default_widths(
        cx: &mut gpui::TestAppContext,
    ) {
        let custom_widths = [
            (crate::settings::FileColumnKind::DateModified, 333),
            (crate::settings::FileColumnKind::Type, 312),
            (crate::settings::FileColumnKind::Size, 222),
        ];
        let mut settings = crate::settings::ExplorerSettings::default();
        for (kind, width) in custom_widths {
            settings.view.file_columns.widths.insert(kind, width);
        }
        cx.set_global(crate::settings::SettingsState::for_test(settings));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path, focus_handle);
            for (kind, width) in custom_widths {
                view.file_columns.widths.insert(kind, width);
            }
            view
        });

        cx.run_until_parked();
        for selector in [
            "explorer-header-date-modified-resizer",
            "explorer-header-type-resizer",
            "explorer-header-size-resizer",
        ] {
            let position = cx
                .debug_bounds(selector)
                .expect("file column resizer bounds")
                .center();
            cx.simulate_mouse_down(position, MouseButton::Middle, Modifiers::default());
            cx.simulate_mouse_up(position, MouseButton::Middle, Modifiers::default());
        }

        cx.read_entity(&view, |view, _| {
            for (kind, _) in custom_widths {
                assert_eq!(
                    view.file_columns.widths[&kind],
                    crate::settings::default_file_column_width(kind)
                );
            }
            assert_eq!(view.file_column_resize_drag, None);
        });
        for (kind, _) in custom_widths {
            assert_eq!(
                cx.read(|cx| cx
                    .global::<crate::settings::SettingsState>()
                    .value
                    .view
                    .file_columns
                    .widths[&kind]),
                crate::settings::default_file_column_width(kind)
            );
        }
    }

    #[test]
    fn entry_background_uses_hover_only_for_unselected_rows_without_a_context_menu() {
        assert!(entry_row_hover_enabled(false, false));
        assert!(!entry_row_hover_enabled(true, false));
        assert!(!entry_row_hover_enabled(false, true));
        assert!(!entry_row_hover_enabled(true, true));
        assert_eq!(
            file_entry_background_color(false, true, false, true),
            FILE_ENTRY_HOVER_BG
        );
        assert_eq!(
            file_entry_background_color(true, true, false, true),
            FILE_ENTRY_SELECTED_BG
        );
        assert_eq!(
            file_entry_background_color(false, true, true, true),
            FILE_ENTRY_BG
        );
        assert_eq!(
            file_entry_background_color(false, false, false, true),
            FILE_ENTRY_BG
        );
    }

    #[test]
    fn inactive_selection_colors_preserve_selection_over_hover_and_context_menus() {
        for hovered in [false, true] {
            for context_menu in [false, true] {
                assert_eq!(
                    file_entry_background_color(true, hovered, context_menu, false),
                    FILE_ENTRY_INACTIVE_SELECTED_BG
                );
                assert_eq!(
                    file_entry_background_color(true, hovered, context_menu, true),
                    FILE_ENTRY_SELECTED_BG
                );
                assert_eq!(
                    file_entry_background_color(false, hovered, context_menu, false),
                    file_entry_background_color(false, hovered, context_menu, true)
                );
            }
        }
        assert_eq!(
            file_entry_tile_border_color(true, false),
            FILE_ENTRY_INACTIVE_SELECTED_BORDER
        );
        assert_eq!(file_entry_tile_border_color(true, true), 0x000000);
        for active in [false, true] {
            assert_eq!(file_entry_tile_border_color(false, active), 0xffffff);
        }
    }

    #[gpui::test]
    fn preview_navigation_keeps_alt_held_across_unsupported_entries(cx: &mut gpui::TestAppContext) {
        cx.update(|app| app.bind_keys(crate::app::platform_key_bindings()));
        let temp = TempDir::new();
        for name in ["a.bin", "b.txt", "c.bin", "e.txt"] {
            fs::write(temp.path().join(name), name).unwrap();
        }
        write_test_png(&temp.path().join("d.png"));
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);
        cx.update(|window, _| window.activate_window());
        cx.run_until_parked();
        let alt = Modifiers {
            alt: true,
            ..Default::default()
        };
        cx.simulate_modifiers_change(alt);
        cx.simulate_keystrokes("alt-down");
        cx.read_entity(&view, |v, _| assert!(v.selection.focused_index.is_none()));
        cx.simulate_modifiers_change(Modifiers::default());
        cx.simulate_keystrokes("down");
        cx.simulate_modifiers_change(alt);
        for (key, ix, preview) in [
            ("alt-up", 0, None),
            ("alt-down", 1, Some("b.txt")),
            ("alt-down", 2, None),
            ("alt-down", 3, None),
            ("alt-down", 4, Some("e.txt")),
            ("alt-down", 4, Some("e.txt")),
        ] {
            cx.simulate_keystrokes(key);
            if ix == 3 {
                run_until_image_hover_preview_size(cx, (400., 200.));
            }
            cx.read_entity(&view, |v, _| {
                assert_eq!(v.path, temp.path());
                assert_eq!(v.selection.focused_index, Some(ix));
                assert_eq!(
                    v.text_hover_preview_path_for_test(),
                    preview.map(|n| temp.path().join(n)).as_deref()
                );
            });
        }
        cx.simulate_keystrokes("alt-up alt-up alt-up");
        run_until_text_hover_preview_ready(&view, cx);
        cx.read_entity(&view, |v, _| {
            assert_eq!(
                v.text_hover_preview_path_for_test(),
                Some(temp.path().join("b.txt").as_path())
            );
        });
        cx.simulate_modifiers_change(Modifiers::default());
        cx.read_entity(&view, |v, _| {
            assert_eq!(v.selection.focused_index, Some(1));
            assert!(v.text_hover_preview.is_none());
        });
    }

    #[gpui::test]
    fn preview_navigation_uses_grid_directions_and_key_repeat(cx: &mut gpui::TestAppContext) {
        cx.update(|app| app.bind_keys(crate::app::platform_key_bindings()));
        let files = (0..60).map(|ix| format!("{ix:02}.txt")).collect::<Vec<_>>();
        let names = files.iter().map(String::as_str).collect::<Vec<_>>();
        let (_temp, view, cx) = test_view_entity_with_mode(cx, &names, FileViewMode::LargeIcons);
        cx.update(|window, _| window.activate_window());
        cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(600.)));
        cx.run_until_parked();
        let columns = cx.read_entity(&view, |v, _| v.large_icon_layout.as_ref().unwrap().columns);
        assert!(columns > 1);
        cx.simulate_keystrokes("right");
        cx.simulate_modifiers_change(Modifiers {
            alt: true,
            ..Default::default()
        });
        let check = |ix: usize, cx: &gpui::VisualTestContext| {
            cx.read_entity(&view, |v, _| {
                assert_eq!(v.selection.focused_index, Some(ix));
                assert_eq!(
                    v.text_hover_preview_path_for_test(),
                    Some(v.entries[ix].path.as_path())
                );
            });
        };
        for (key, ix) in [
            ("alt-right", 1),
            ("alt-down", columns + 1),
            ("alt-left", columns),
            ("alt-up", 0),
        ] {
            cx.simulate_keystrokes(key);
            check(ix, cx);
        }
        for row in 1..=5 {
            cx.simulate_event(gpui::KeyDownEvent {
                keystroke: gpui::Keystroke::parse("alt-down").unwrap(),
                is_held: row > 1,
            });
            check(columns * row, cx);
        }
        cx.read_entity(&view, |v, _| {
            assert!(v.scrollbar_metrics().unwrap().scroll_top > 0.)
        });
    }

    #[gpui::test]
    fn keyboard_preview_follows_focus_and_yields_to_mouse(cx: &mut gpui::TestAppContext) {
        use crate::explorer::{MoveDown, MoveLargeIconRight};
        for (mode, selector) in [
            (FileViewMode::Details, "explorer-entry-name-hit-0"),
            (FileViewMode::LargeIcons, "explorer-large-icon-entry-0"),
        ] {
            let (temp, view, cx) =
                test_view_entity_with_mode(cx, &["a.txt", "b.txt", "c.bin"], mode);
            cx.update(|window, _| window.activate_window());
            cx.simulate_resize(gpui::size(gpui::px(1200.), gpui::px(800.)));
            let first = run_until_debug_bounds(cx, selector);
            let alt = Modifiers {
                alt: true,
                ..Default::default()
            };
            let next = |cx: &mut gpui::VisualTestContext| {
                if mode == FileViewMode::Details {
                    cx.dispatch_action(MoveDown);
                } else {
                    cx.dispatch_action(MoveLargeIconRight);
                }
                cx.run_until_parked();
            };
            let check = |cx: &mut gpui::VisualTestContext, name: Option<&str>| {
                cx.run_until_parked();
                cx.read_entity(&view, |view, _| {
                    assert_eq!(
                        view.text_hover_preview_path_for_test(),
                        name.map(|n| temp.path().join(n)).as_deref()
                    );
                });
            };

            next(cx);
            check(cx, None);
            cx.simulate_modifiers_change(alt);
            check(cx, Some("a.txt"));
            let preview = run_until_image_hover_preview(cx);
            assert!(preview.left() >= first.right() - gpui::px(1.));
            cx.simulate_modifiers_change(Modifiers::default());
            check(cx, None);
            next(cx);
            cx.simulate_modifiers_change(alt);
            check(cx, Some("b.txt"));
            cx.simulate_mouse_move(first.center(), None, alt);
            check(cx, Some("a.txt"));
            let panes = cx.read_entity(&view, |v, _| v.preview_geometry.panes.unwrap());
            let blank = gpui::point(first.center().x, panes.bottom() - gpui::px(80.));
            cx.simulate_mouse_move(blank, None, alt);
            check(cx, None);
            cx.simulate_mouse_move(gpui::point(first.center().x, gpui::px(10.)), None, alt);
            check(cx, Some("b.txt"));
            cx.simulate_mouse_move(first.center(), None, alt);
            cx.simulate_event(gpui::MouseExitEvent {
                position: first.center(),
                modifiers: alt,
                ..Default::default()
            });
            check(cx, Some("b.txt"));
            cx.simulate_modifiers_change(Modifiers::default());
            next(cx);
            cx.simulate_modifiers_change(alt);
            check(cx, None);
        }
    }

    #[gpui::test]
    fn escape_dismisses_selection_preview_without_scrolling(cx: &mut gpui::TestAppContext) {
        cx.update(|app| app.bind_keys(crate::app::platform_key_bindings()));
        let files = (0..80).map(|ix| format!("{ix:02}.txt")).collect::<Vec<_>>();
        let names = files.iter().map(String::as_str).collect::<Vec<_>>();
        for mode in [FileViewMode::Details, FileViewMode::LargeIcons] {
            let (_temp, view, cx) = test_view_entity_with_mode(cx, &names, mode);
            cx.update(|window, _| window.activate_window());
            cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(600.)));
            cx.run_until_parked();
            cx.simulate_keystrokes("down shift-end");
            cx.simulate_modifiers_change(Modifiers {
                alt: true,
                ..Default::default()
            });
            let top = cx.read_entity(&view, |v, _| {
                assert_eq!(v.selection.selected_indices.len(), names.len());
                assert!(v.text_hover_preview.is_some());
                v.scrollbar_metrics().unwrap().scroll_top
            });
            assert!(top > 0.);
            cx.simulate_keystrokes("escape");
            cx.read_entity(&view, |v, _| {
                assert_eq!(v.selection, Default::default());
                assert!(v.text_hover_preview.is_none());
                assert_eq!(v.scrollbar_metrics().unwrap().scroll_top, top);
                assert!(
                    folder_status_summary(&v.entries, &v.selection.selected_indices)
                        .selection_info
                        .is_none()
                );
            });
            cx.simulate_modifiers_change(Modifiers::default());
            cx.simulate_keystrokes("down");
            cx.read_entity(&view, |v, _| assert_eq!(selected_names(v), ["00.txt"]));
        }
    }

    #[gpui::test]
    fn keyboard_preview_uses_focused_selection_after_scrolling(cx: &mut gpui::TestAppContext) {
        let files = (0..80).map(|ix| format!("{ix:02}.txt")).collect::<Vec<_>>();
        let names = files.iter().map(String::as_str).collect::<Vec<_>>();
        for mode in [FileViewMode::Details, FileViewMode::LargeIcons] {
            let (temp, view, cx) = test_view_entity_with_mode(cx, &names, mode);
            cx.update(|window, _| window.activate_window());
            cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(600.)));
            cx.run_until_parked();
            cx.update(|_, app| {
                view.update(app, |v, cx| {
                    v.select_single_index(0);
                    v.extend_selection_to_index(79);
                    cx.notify();
                });
            });
            cx.run_until_parked();
            cx.simulate_modifiers_change(Modifiers {
                alt: true,
                ..Default::default()
            });
            let preview = run_until_image_hover_preview(cx);
            cx.read_entity(&view, |v, _| {
                assert!(v.scrollbar_metrics().unwrap().scroll_top > 0.);
                assert_eq!(
                    v.text_hover_preview_path_for_test(),
                    Some(temp.path().join("79.txt").as_path())
                );
                let pane = v.preview_geometry.panes.unwrap();
                assert_eq!(preview.intersect(&pane), preview);
                assert!(v.preview_geometry.focused.unwrap().1.center().y > pane.center().y);
            });
            cx.deactivate_window();
            cx.run_until_parked();
            cx.read_entity(&view, |v, _| assert!(v.text_hover_preview.is_none()));
        }
    }

    #[test]
    fn image_hover_preview_render_size_preserves_aspect_and_caps_to_window() {
        assert_eq!(
            image_hover_preview_render_size(400, 200, (800.0, 600.0)),
            (400.0, 200.0)
        );
        assert_eq!(
            image_hover_preview_render_size(400, 200, (300.0, 300.0)),
            (300.0, 150.0)
        );
        assert_eq!(
            image_hover_preview_render_size(1200, 600, (1600.0, 900.0)),
            (1200.0, 600.0)
        );
    }

    #[test]
    fn image_hover_preview_origin_uses_configured_bottom_right_offset() {
        assert_eq!(
            image_hover_preview_origin(
                gpui::point(gpui::px(100.0), gpui::px(100.0)),
                (200.0, 100.0),
                (800.0, 600.0),
            ),
            (
                100.0 + IMAGE_HOVER_PREVIEW_OFFSET_X,
                100.0 + IMAGE_HOVER_PREVIEW_OFFSET_Y
            )
        );
    }

    #[test]
    fn image_hover_preview_origin_clamps_inside_viewport() {
        assert_eq!(
            image_hover_preview_origin(
                gpui::point(gpui::px(295.0), gpui::px(295.0)),
                (200.0, 100.0),
                (300.0, 300.0),
            ),
            (100.0, 200.0)
        );
    }

    #[test]
    fn image_hover_preview_origin_uses_drawable_height_for_vertical_clamping() {
        assert_eq!(
            image_hover_preview_origin(
                gpui::point(gpui::px(250.0), gpui::px(280.0)),
                (200.0, 100.0),
                (800.0, 260.0),
            ),
            (250.0 + IMAGE_HOVER_PREVIEW_OFFSET_X, 160.0)
        );
    }

    #[gpui::test]
    fn alt_hover_loading_preview_uses_probed_aspect_ratio_and_bottom_progress(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        write_test_png(&temp.path().join("image.png"));
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);
        cx.run_until_parked();

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entry = view.entries[0].clone();
                view.hold_hover_image_preview_loading_for_test(&entry, cx);
                view.image_hover_preview = Some(ImageHoverPreview {
                    entry,
                    position: gpui::point(gpui::px(40.0), gpui::px(40.0)),
                });
                view.image_hover_preview_alt = true;
                cx.notify();
            });
        });
        cx.run_until_parked();

        let preview = cx
            .debug_bounds("image-hover-preview")
            .expect("loading preview bounds");
        let label = cx
            .debug_bounds("image-hover-preview-loading-label")
            .expect("loading label bounds");
        let progress = cx
            .debug_bounds("image-hover-preview-loading-progress")
            .expect("loading progress bounds");

        assert_eq!(preview.size.width, gpui::px(400.0));
        assert_eq!(preview.size.height, gpui::px(200.0));
        assert!(label.origin.y <= preview.center().y);
        assert!(label.origin.y + label.size.height >= preview.center().y);
        assert!(progress.origin.y >= preview.origin.y + preview.size.height - gpui::px(5.0));
        assert!(progress.origin.y + progress.size.height <= preview.origin.y + preview.size.height);
    }

    #[gpui::test]
    fn alt_hover_loading_preview_uses_cached_thumbnail_without_loading_text(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        write_test_png(&temp.path().join("image.png"));
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);
        cx.run_until_parked();

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entry = view.entries[0].clone();
                view.hold_hover_image_preview_loading_with_thumbnail_for_test(&entry, cx);
                view.image_hover_preview = Some(ImageHoverPreview {
                    entry,
                    position: gpui::point(gpui::px(40.0), gpui::px(40.0)),
                });
                view.image_hover_preview_alt = true;
                cx.notify();
            });
        });
        cx.run_until_parked();

        let preview = cx
            .debug_bounds("image-hover-preview")
            .expect("loading preview bounds");
        let thumbnail = cx
            .debug_bounds("image-hover-preview-loading-thumbnail")
            .expect("loading thumbnail bounds");
        let progress = cx
            .debug_bounds("image-hover-preview-loading-progress")
            .expect("loading progress bounds");

        assert_eq!(preview.size.width, gpui::px(400.0));
        assert_eq!(preview.size.height, gpui::px(200.0));
        assert_eq!(thumbnail.origin.x, preview.origin.x);
        assert_eq!(thumbnail.origin.y, preview.origin.y);
        assert_eq!(thumbnail.size.width, preview.size.width);
        assert_eq!(thumbnail.size.height, preview.size.height);
        assert!(
            cx.debug_bounds("image-hover-preview-loading-label")
                .is_none()
        );
        assert!(progress.origin.y >= preview.origin.y + preview.size.height - gpui::px(5.0));
        assert!(progress.origin.y + progress.size.height <= preview.origin.y + preview.size.height);
    }

    #[gpui::test]
    fn alt_hover_cached_loading_thumbnail_fills_portrait_preview(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_png_with_dimensions(&temp.path().join("image.png"), 4, 8);
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);
        cx.run_until_parked();

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entry = view.entries[0].clone();
                view.hold_hover_image_preview_loading_with_thumbnail_for_test(&entry, cx);
                view.image_hover_preview = Some(ImageHoverPreview {
                    entry,
                    position: gpui::point(gpui::px(40.0), gpui::px(40.0)),
                });
                view.image_hover_preview_alt = true;
                cx.notify();
            });
        });
        cx.run_until_parked();

        let preview = cx
            .debug_bounds("image-hover-preview")
            .expect("loading preview bounds");
        let thumbnail = cx
            .debug_bounds("image-hover-preview-loading-thumbnail")
            .expect("loading thumbnail bounds");

        assert_eq!(preview.size.width, gpui::px(200.0));
        assert_eq!(preview.size.height, gpui::px(400.0));
        assert_eq!(thumbnail.origin.x, preview.origin.x);
        assert_eq!(thumbnail.origin.y, preview.origin.y);
        assert_eq!(thumbnail.size.width, preview.size.width);
        assert_eq!(thumbnail.size.height, preview.size.height);
        assert!(
            cx.debug_bounds("image-hover-preview-loading-label")
                .is_none()
        );
    }

    #[gpui::test]
    fn alt_hover_image_entry_shows_preview_in_details(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_png(&temp.path().join("image.png"));
        let (_, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        let preview = run_until_image_hover_preview(cx);

        assert_eq!(preview.size.width, gpui::px(400.0));
        assert_eq!(preview.size.height, gpui::px(200.0));
    }

    #[gpui::test]
    fn alt_hover_image_entry_uses_default_media_preview_size(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_png_with_dimensions(&temp.path().join("image.png"), 8, 4);
        let settings = crate::settings::ExplorerSettings::default();
        assert_eq!(settings.view.media_preview_size, 500);
        cx.update(|app| {
            crate::explorer::image_thumbnails::initialize_for_test(app);
        });
        cx.set_global(SettingsState::for_test(settings.clone()));
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view =
                ExplorerView::new_with_settings_for_test(path, Some(focus_handle), &settings);
            view.observe_image_thumbnail_cache(cx);
            view
        });
        cx.read_entity(&view, |view, _| assert_eq!(view.media_preview_size, 500));

        hover_selector(cx, "explorer-large-icon-entry-0", alt_modifiers());
        let preview = run_until_image_hover_preview_size(cx, (500.0, 250.0));

        assert_eq!(preview.size.width, gpui::px(500.0));
        assert_eq!(preview.size.height, gpui::px(250.0));
    }

    #[gpui::test]
    fn alt_hover_pdf_entry_shows_first_page_in_details(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_pdf_with_page_size(&temp.path().join("document.pdf"), 400.0, 200.0);
        let (_, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        let preview = run_until_image_hover_preview_size(cx, (400.0, 200.0));

        assert_eq!(preview.size.width, gpui::px(400.0));
        assert_eq!(preview.size.height, gpui::px(200.0));
    }

    #[gpui::test]
    fn alt_hover_epub_loading_shows_existing_progress_indicator(cx: &mut gpui::TestAppContext) {
        use crate::explorer::epub_hover_preview::test_support::write_epub;
        let temp = TempDir::new();
        write_epub(&temp.path().join("book.epub"), "3.0", None, None);
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);
        cx.run_until_parked();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entry = view.entries[0].clone();
                view.hold_hover_image_preview_loading_for_test(&entry, cx);
            })
        });
        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        run_until_image_hover_preview_size(cx, (400.0, 400.0));
        run_until_debug_bounds(cx, "image-hover-preview-loading-progress");
        assert!(cx.debug_bounds("epub-hover-preview-no-cover").is_none());
    }

    #[gpui::test]
    fn epub_preview_stays_open_when_moving_to_continue_reading(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().join("resume.epub");
        crate::explorer::epub_hover_preview::test_support::write_epub(&path, "3.0", None, None);
        cx.update(|app| crate::epub_reader::seed_progress_for_test(&path, app));
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);
        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        let button = run_until_debug_bounds(cx, "epub-continue");
        cx.simulate_mouse_move(
            button.center(),
            Option::<MouseButton>::None,
            alt_modifiers(),
        );
        cx.run_until_parked();
        assert_eq!(cx.debug_bounds("epub-continue"), Some(button));
        cx.read_entity(&view, |view, _| {
            assert!(view.preview_enabled());
            assert_eq!(view.image_hover_preview.as_ref().unwrap().entry.path, path);
            assert!(
                view.preview_geometry
                    .interactive_epub
                    .unwrap()
                    .contains(&button.center())
            );
        });
        cx.simulate_modifiers_change(Modifiers::default());
        cx.run_until_parked();
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                assert!(!view.image_hover_preview_alt);
                assert!(
                    view.render_image_hover_preview_overlay(window, cx)
                        .is_none()
                );
            });
        });
    }

    #[gpui::test]
    fn alt_hover_epub_cover_and_placeholder_in_details(cx: &mut gpui::TestAppContext) {
        assert_epub_cover_and_placeholder_hover(
            cx,
            FileViewMode::Details,
            ["explorer-entry-0", "explorer-entry-1", "explorer-entry-2"],
        );
    }

    #[gpui::test]
    fn alt_hover_epub_cover_and_placeholder_in_large_icons(cx: &mut gpui::TestAppContext) {
        assert_epub_cover_and_placeholder_hover(
            cx,
            FileViewMode::LargeIcons,
            [
                "explorer-large-icon-entry-0",
                "explorer-large-icon-entry-1",
                "explorer-large-icon-entry-2",
            ],
        );
    }

    fn assert_epub_cover_and_placeholder_hover(
        cx: &mut gpui::TestAppContext,
        mode: FileViewMode,
        selectors: [&'static str; 3],
    ) {
        use crate::explorer::epub_hover_preview::test_support::{raster_cover, write_epub};
        use crate::explorer::image_thumbnails::HoverImagePreviewLookup;
        let temp = TempDir::new();
        write_epub(&temp.path().join("01-no-cover.epub"), "2.0", None, None);
        let bytes = raster_cover(4, 8, image::ImageFormat::Png);
        let cover_path = temp.path().join("02-cover.EPUB");
        write_epub(
            &cover_path,
            "3.0",
            Some(("cover.png", "image/png")),
            Some(("cover.png", &bytes)),
        );
        fs::write(temp.path().join("03-broken.epub"), b"not an EPUB").unwrap();
        let (view, cx) = add_hover_preview_test_view(cx, temp.path().to_path_buf(), mode);

        hover_selector(cx, selectors[0], Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("image-hover-preview").is_none());
        hover_selector(cx, selectors[0], alt_modifiers());
        run_until_debug_bounds(cx, "epub-hover-preview-no-cover");
        run_until_image_hover_preview_size(cx, (400.0, 400.0));

        hover_selector(cx, selectors[1], alt_modifiers());
        run_until_image_hover_preview_size(cx, (200.0, 400.0));
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.image_hover_preview.as_ref().unwrap().entry.path,
                cover_path
            );
        });
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entry = view.image_hover_preview.as_ref().unwrap().entry.clone();
                assert!(matches!(
                    view.hover_image_preview_for_entry(&entry, cx),
                    Some(HoverImagePreviewLookup::Ready(_))
                ));
            })
        });

        // Resizing uses the same setting and cache identity as other media previews.
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.media_preview_size = 240;
                cx.notify();
            })
        });
        run_until_image_hover_preview_size(cx, (120.0, 240.0));
        hover_selector(cx, selectors[2], alt_modifiers());
        let mut failed = false;
        for _ in 0..20 {
            cx.run_until_parked();
            failed = cx.update(|_, app| {
                view.update(app, |view, cx| {
                    let entry = view.image_hover_preview.as_ref().unwrap().entry.clone();
                    matches!(
                        view.hover_image_preview_for_entry(&entry, cx),
                        Some(HoverImagePreviewLookup::Failed)
                    )
                })
            });
            if failed {
                break;
            }
        }
        assert!(
            failed,
            "invalid EPUB should finish loading with a placeholder"
        );
        run_until_image_hover_preview_size(cx, (240.0, 240.0));

        cx.simulate_modifiers_change(Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| assert!(!view.image_hover_preview_alt));
        // GPUI retains historical debug bounds; check the current overlay directly.
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                assert!(
                    view.render_image_hover_preview_overlay(window, cx)
                        .is_none()
                );
            })
        });
    }

    #[gpui::test]
    fn releasing_alt_clears_pdf_hover_preview_modifier_state(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_pdf_with_page_size(&temp.path().join("document.pdf"), 400.0, 200.0);
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        run_until_image_hover_preview_size(cx, (400.0, 200.0));
        cx.simulate_modifiers_change(Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert!(!view.image_hover_preview_alt);
        });
        cx.update(|window, _| {
            assert!(!window.modifiers().alt);
        });
    }

    #[gpui::test]
    fn alt_hover_gif_entry_uses_animated_preview_in_details(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_gif_with_dimensions(&temp.path().join("loop.gif"), 8, 4);
        let (_, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        let preview = run_until_image_hover_preview(cx);
        run_until_debug_bounds(cx, "image-hover-preview-animated-gif");

        assert_eq!(preview.size.width, gpui::px(400.0));
        assert_eq!(preview.size.height, gpui::px(200.0));
    }

    #[gpui::test]
    fn visible_thumbnail_survives_scene_reuse_and_is_released_after_navigation(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let empty = TempDir::new();
        write_test_png(&temp.path().join("image.png"));
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::LargeIcons);
        cx.cx.update(|app| {
            crate::explorer::image_thumbnails::set_memory_limits_for_test(app, 0, 0);
        });
        // GPUI can be parked while the independent image pool is decoding.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let image = loop {
            cx.run_until_parked();
            if let Some(image) = cx.read_entity(&view, |view, _| {
                view.rendered_image_leases
                    .borrow()
                    .values()
                    .next()
                    .map(std::sync::Arc::downgrade)
            }) {
                break image;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "rendered thumbnail is leased by its view"
            );
            std::thread::sleep(std::time::Duration::from_millis(1));
        };
        for _ in 0..3 {
            cx.cx.update(crate::explorer::image_memory::trim_memory);
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert!(image.upgrade().is_some(), "visible pixels remain pinned");
        }
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.navigate_to_directory_with_watcher(
                    empty.path().to_path_buf(),
                    crate::explorer::navigation::HistoryMode::Record,
                    cx,
                );
                cx.notify();
            });
        });
        cx.run_until_parked();
        cx.update(|window, _| window.refresh());
        cx.run_until_parked();
        cx.cx.update(crate::explorer::image_memory::trim_memory);
        assert!(image.upgrade().is_none(), "obsolete pixels are released");
    }

    #[gpui::test]
    fn repeated_gif_hover_sessions_release_decoded_frames(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().join("loop.gif");
        write_test_gif_with_dimensions(&path, 8, 4);
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        for _ in 0..6 {
            hover_selector(cx, "explorer-entry-0", alt_modifiers());
            run_until_debug_bounds(cx, "image-hover-preview-animated-gif");
            let mut decoded = None;
            for _ in 0..10 {
                cx.run_until_parked();
                decoded = cx
                    .update(|window, app| {
                        let cache = view
                            .read(app)
                            .animated_hover_image_cache
                            .as_ref()
                            .unwrap()
                            .2
                            .clone();
                        cache.update(app, |cache, app| {
                            cache.load(&path.clone().into(), window, app)
                        })
                    })
                    .and_then(Result::ok);
                if decoded.is_some() {
                    break;
                }
            }
            let image = decoded.expect("animated GIF decoded");
            assert_eq!(image.frame_count(), 2);
            let weak = std::sync::Arc::downgrade(&image);
            drop(image);
            cx.simulate_modifiers_change(Modifiers::default());
            cx.run_until_parked();
            assert!(cx.read_entity(&view, |view, _| view.animated_hover_image_cache.is_none()));
            cx.update(|window, _| window.refresh());
            cx.run_until_parked();
            assert!(
                weak.upgrade().is_none(),
                "decoded frames should leave with the preview (owners: {})",
                weak.strong_count()
            );
        }
    }

    #[gpui::test]
    fn alt_hover_markdown_renders_raw_visible_lines_in_square_popup(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let lines = (0..25)
            .map(|index| {
                if index == 0 {
                    "# raw heading".to_owned()
                } else {
                    format!("line {index}")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(temp.path().join("notes.md"), lines).expect("write markdown");
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        let preview = run_until_image_hover_preview(cx);
        run_until_text_hover_preview_ready(&view, cx);
        let first_line = run_until_debug_bounds(cx, "text-hover-preview-line-0");
        let last_line = run_until_debug_bounds(cx, "text-hover-preview-line-19");

        assert_eq!(preview.size, gpui::size(gpui::px(400.0), gpui::px(400.0)));
        assert_eq!(first_line.size.height, gpui::px(18.0));
        assert_eq!(last_line.size.height, gpui::px(18.0));
        assert!(cx.debug_bounds("text-hover-preview-line-20").is_none());
        cx.read_entity(&view, |view, _| {
            let content = view
                .text_hover_preview_content_for_test()
                .expect("ready text content");
            assert_eq!(content.lines.len(), 20);
            assert_eq!(content.lines[0].text, "# raw heading");
        });
    }

    #[gpui::test]
    fn text_hover_preview_uses_viewport_clamped_height_for_line_limit(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let text = (0..25)
            .map(|index| format!("line {index}"))
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(temp.path().join("notes.txt"), text).expect("write text");
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);
        cx.simulate_resize(gpui::size(gpui::px(300.0), gpui::px(300.0)));
        cx.run_until_parked();

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.image_hover_preview = Some(ImageHoverPreview {
                    entry: view.entries[0].clone(),
                    position: gpui::point(gpui::px(295.0), gpui::px(295.0)),
                });
                view.image_hover_preview_alt = true;
                cx.notify();
            });
        });
        let preview = run_until_image_hover_preview(cx);
        run_until_text_hover_preview_ready(&view, cx);

        assert_eq!(preview.size, gpui::size(gpui::px(300.0), gpui::px(300.0)));
        cx.read_entity(&view, |view, _| {
            assert_eq!(
                view.text_hover_preview_content_for_test()
                    .expect("ready text content")
                    .lines
                    .len(),
                15
            );
        });
    }

    #[gpui::test]
    fn releasing_alt_cancels_ready_text_hover_preview(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        fs::write(temp.path().join("notes.txt"), "plain text").expect("write text");
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        run_until_text_hover_preview_ready(&view, cx);
        cx.simulate_modifiers_change(Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert!(!view.image_hover_preview_alt);
            assert!(view.text_hover_preview_path_for_test().is_none());
        });
    }

    #[gpui::test]
    fn alt_hover_switches_between_text_config_and_source_entries(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        for (name, content) in [
            ("code.rs", "fn main() {}"),
            ("config.toml", "enabled = true"),
            ("notes.txt", "plain text"),
        ] {
            fs::write(temp.path().join(name), content).expect("write preview text");
        }
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        for (index, expected_name, expected_text) in [
            (0, "code.rs", "fn main() {}"),
            (1, "config.toml", "enabled = true"),
            (2, "notes.txt", "plain text"),
        ] {
            let selector = match index {
                0 => "explorer-entry-0",
                1 => "explorer-entry-1",
                _ => "explorer-entry-2",
            };
            hover_selector(cx, selector, alt_modifiers());
            run_until_text_hover_preview_ready(&view, cx);
            cx.read_entity(&view, |view, _| {
                assert_eq!(
                    view.text_hover_preview_path_for_test()
                        .and_then(Path::file_name)
                        .and_then(|name| name.to_str()),
                    Some(expected_name)
                );
                assert_eq!(
                    view.text_hover_preview_content_for_test()
                        .and_then(|content| content.lines.first())
                        .map(|line| line.text.as_str()),
                    Some(expected_text)
                );
            });
        }
    }

    #[gpui::test]
    fn image_hover_preview_offsets_from_view_local_mouse_position(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_png(&temp.path().join("image.png"));
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        let mouse_position = hover_selector(cx, "explorer-entry-0", alt_modifiers());
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.view_origin = gpui::point(gpui::px(0.0), gpui::px(42.0));
                cx.notify();
            });
        });
        let preview = run_until_image_hover_preview(cx);

        assert_eq!(
            preview.origin.x,
            mouse_position.x + gpui::px(IMAGE_HOVER_PREVIEW_OFFSET_X)
        );
        assert_eq!(
            preview.origin.y,
            mouse_position.y - gpui::px(42.0) + gpui::px(IMAGE_HOVER_PREVIEW_OFFSET_Y)
        );
    }

    #[gpui::test]
    fn hovering_image_then_pressing_alt_shows_and_releasing_alt_hides_preview(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        write_test_png(&temp.path().join("image.png"));
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", Modifiers::default());
        cx.run_until_parked();
        assert!(cx.debug_bounds("image-hover-preview").is_none());

        cx.simulate_modifiers_change(alt_modifiers());
        assert_eq!(
            run_until_image_hover_preview(cx).size.width,
            gpui::px(400.0)
        );

        cx.simulate_modifiers_change(Modifiers::default());
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(!view.image_hover_preview_alt);
        });
        cx.update(|window, app| {
            assert!(!window.modifiers().alt);
            view.update(app, |view, cx| {
                assert!(
                    view.render_image_hover_preview_overlay(window, cx)
                        .is_none()
                );
            });
        });
        cx.simulate_modifiers_change(alt_modifiers());
        cx.run_until_parked();
        cx.update(|window, app| {
            view.update(app, |view, cx| {
                assert!(
                    view.render_image_hover_preview_overlay(window, cx)
                        .is_some()
                );
            });
        });
    }

    #[gpui::test]
    fn alt_hover_unsupported_entry_does_not_show_preview(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        fs::write(temp.path().join("archive.bin"), b"not previewable").expect("write binary");
        let (_, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        for _ in 0..3 {
            cx.run_until_parked();
        }

        assert!(cx.debug_bounds("image-hover-preview").is_none());
    }

    #[gpui::test]
    fn alt_hover_invalid_image_does_not_show_loading_preview(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        fs::write(temp.path().join("broken.png"), b"not an image").expect("write broken image");
        let (_, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        cx.run_until_parked();

        assert!(cx.debug_bounds("image-hover-preview").is_none());
    }

    #[gpui::test]
    fn alt_hover_invalid_pdf_does_not_leave_a_preview(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        fs::write(temp.path().join("broken.pdf"), b"not a PDF").expect("write broken PDF");
        let (_, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);

        hover_selector(cx, "explorer-entry-0", alt_modifiers());
        for _ in 0..5 {
            cx.run_until_parked();
        }

        assert!(cx.debug_bounds("image-hover-preview").is_none());
    }

    #[gpui::test]
    fn alt_hover_image_entry_shows_preview_in_large_icons(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_png(&temp.path().join("image.png"));
        let (_, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::LargeIcons);

        hover_selector(cx, "explorer-large-icon-entry-0", alt_modifiers());
        let preview = run_until_image_hover_preview(cx);

        assert_eq!(preview.size.width, gpui::px(400.0));
        assert_eq!(preview.size.height, gpui::px(200.0));
    }

    #[gpui::test]
    fn alt_hover_pdf_entry_shows_first_page_in_large_icons(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_pdf_with_page_size(&temp.path().join("document.pdf"), 200.0, 400.0);
        let (_, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::LargeIcons);

        hover_selector(cx, "explorer-large-icon-entry-0", alt_modifiers());
        let preview = run_until_image_hover_preview_size(cx, (200.0, 400.0));

        assert_eq!(preview.size.width, gpui::px(200.0));
        assert_eq!(preview.size.height, gpui::px(400.0));
    }

    #[gpui::test]
    fn image_hover_preview_clamps_inside_window(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        write_test_png(&temp.path().join("image.png"));
        let (view, cx) =
            add_hover_preview_test_view(cx, temp.path().to_path_buf(), FileViewMode::Details);
        cx.simulate_resize(gpui::size(gpui::px(300.0), gpui::px(300.0)));
        cx.run_until_parked();

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entry = view.entries[0].clone();
                view.image_hover_preview = Some(ImageHoverPreview {
                    entry,
                    position: gpui::point(gpui::px(295.0), gpui::px(295.0)),
                });
                view.image_hover_preview_alt = true;
                cx.notify();
            });
        });
        let preview = run_until_image_hover_preview(cx);

        assert_eq!(preview.origin.x, gpui::px(0.0));
        assert_eq!(preview.origin.y, gpui::px(150.0));
        assert_eq!(preview.size.width, gpui::px(300.0));
        assert_eq!(preview.size.height, gpui::px(150.0));
        assert!(preview.origin.x + preview.size.width <= gpui::px(300.0));
        assert!(preview.origin.y + preview.size.height <= gpui::px(300.0));
    }

    #[gpui::test]
    fn disabled_icon_button_still_shows_tooltip(cx: &mut gpui::TestAppContext) {
        cx.set_global(crate::settings::SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.run_until_parked();
        let position = cx
            .debug_bounds("back")
            .expect("back nav button bounds")
            .center();
        cx.simulate_mouse_move(position, Option::<MouseButton>::None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_millis(280));
        cx.run_until_parked();

        assert!(cx.debug_bounds("explorer-tooltip").is_some());
    }

    #[gpui::test]
    fn icon_button_tooltip_appears_below_and_right_of_cursor(cx: &mut gpui::TestAppContext) {
        cx.set_global(crate::settings::SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.run_until_parked();
        let position = cx
            .debug_bounds("utility-paste")
            .expect("paste utility button bounds")
            .center();
        cx.simulate_mouse_move(position, Option::<MouseButton>::None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_millis(280));
        cx.run_until_parked();

        let tooltip = cx
            .debug_bounds("explorer-tooltip")
            .expect("tooltip bounds after hover delay");
        assert!(tooltip.origin.x >= position.x + gpui::px(12.0));
        assert!(tooltip.origin.y >= position.y + gpui::px(18.0));
    }

    #[test]
    fn copied_directory_address_formats_platform_path() {
        #[cfg(target_os = "windows")]
        {
            assert_eq!(
                copied_directory_address(Path::new(r"C:\Users\Ada\Documents")),
                "C:/Users/Ada/Documents"
            );
            assert_eq!(
                copied_directory_address(Path::new(r"\\server\share\dir")),
                "//server/share/dir"
            );
        }

        #[cfg(not(target_os = "windows"))]
        {
            assert_eq!(
                copied_directory_address(Path::new("/Users/Ada/Documents")),
                "/Users/Ada/Documents"
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn address_path_formatting_supports_backslashes_on_windows() {
        assert_eq!(
            format_address_path(Path::new(r"C:/Users/Ada/Documents"), AddressSlash::Back),
            r"C:\Users\Ada\Documents"
        );
        assert_eq!(
            format_address_path(Path::new(r"//server/share/dir"), AddressSlash::Back),
            r"\\server\share\dir"
        );
    }

    #[gpui::test]
    fn directory_copy_address_button_copies_current_path_without_editing(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let expected = copied_directory_address(&path);
        let (view, cx) = test_view_entity_at_path(cx, path);

        cx.run_until_parked();
        let position = cx
            .debug_bounds("directory-copy-address")
            .expect("directory copy address button bounds")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        assert_eq!(
            cx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some(expected)
        );
        cx.read_entity(&view, |view, _| assert!(!view.address_bar_is_editing()));
        assert!(cx.debug_bounds("directory-bar").is_some());
        assert!(cx.debug_bounds("directory-bar-input").is_none());
    }

    #[gpui::test]
    fn directory_copy_address_button_fade_restarts_on_address_bar_hover(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, path);

        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(!view.directory_bar_hovered);
            assert_eq!(view.directory_bar_hover_generation, 0);
        });

        let directory_position = cx
            .debug_bounds("directory-bar")
            .expect("directory bar bounds")
            .center();
        cx.simulate_mouse_move(
            directory_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(view.directory_bar_hovered);
            assert_eq!(view.directory_bar_hover_generation, 1);
        });

        let outside_position = cx
            .debug_bounds("back")
            .expect("back button bounds")
            .center();
        cx.simulate_mouse_move(
            outside_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(!view.directory_bar_hovered);
            assert_eq!(view.directory_bar_hover_generation, 1);
        });

        cx.simulate_mouse_move(
            directory_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert!(view.directory_bar_hovered);
            assert_eq!(view.directory_bar_hover_generation, 2);
        });
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn directory_copy_address_button_uses_configured_backslashes_on_windows(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let expected = format_address_path(&path, AddressSlash::Back);
        let (view, cx) = test_view_entity_at_path(cx, path);

        cx.update(|_, app| {
            view.update(app, |view, _| {
                view.address_slash = AddressSlash::Back;
            });
        });
        cx.run_until_parked();
        let position = cx
            .debug_bounds("directory-copy-address")
            .expect("directory copy address button bounds")
            .center();
        cx.simulate_mouse_down(position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        assert_eq!(
            cx.read(|cx| cx.read_from_clipboard().and_then(|item| item.text())),
            Some(expected)
        );
        cx.read_entity(&view, |view, _| assert!(!view.address_bar_is_editing()));
    }

    #[gpui::test]
    fn directory_copy_address_button_is_hidden_while_editing(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = test_view_entity_at_path(cx, path);

        cx.update(|window, app| {
            view.update(app, |view, cx| {
                assert!(view.start_address_bar_edit(window, cx));
                cx.notify();
            });
        });
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| assert!(view.address_bar_is_editing()));
        assert!(cx.debug_bounds("directory-copy-address").is_none());
        assert!(cx.debug_bounds("directory-bar-input").is_some());
    }

    #[gpui::test]
    fn repository_status_fits_exactly_and_restores_each_whole_item(cx: &mut gpui::TestAppContext) {
        let (_temp, view, cx) = repository_status_view(cx);
        // Keep the sidebar collapsed across this entire resize sweep.
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.sidebar_width = 480.0;
                cx.notify();
            })
        });
        cx.simulate_resize(gpui::size(gpui::px(1000.), gpui::px(600.)));
        cx.run_until_parked();

        let priority = [
            "git-branch-status",
            "git-divergence-status",
            "codebase-lines-of-code",
            "codebase-leading-language",
            "codebase-makeup-bar",
        ];
        let full = priority.map(|id| cx.debug_bounds(id).expect(id));
        assert_eq!(full[4].size.width, gpui::px(CODEBASE_MAKEUP_BAR_WIDTH));
        for [left, right] in [[4, 2], [2, 3], [3, 1], [1, 0]] {
            assert_eq!(full[right].left() - full[left].right(), gpui::px(25.));
        }

        let mut width = cx.debug_bounds("status-item-count").unwrap().right()
            + gpui::px(12. + super::STATUS_BAR_HORIZONTAL_PADDING);
        let thresholds = std::array::from_fn::<_, 5, _>(|i| {
            if i > 0 {
                width += gpui::px(25.);
            }
            width += full[i].size.width;
            width
        });
        let mut check = |width, count| {
            cx.simulate_resize(gpui::size(width, gpui::px(600.)));
            cx.run_until_parked();
            for (i, id) in priority.iter().enumerate() {
                assert_eq!(
                    cx.debug_bounds(id).map(|bounds| bounds.size.width),
                    (i < count).then_some(full[i].size.width),
                    "{id} at {width:?}",
                );
            }
            assert_eq!(
                cx.debug_bounds("codebase-makeup-segment-0").is_some(),
                count == 5
            );
        };
        for (i, width) in thresholds.iter().copied().enumerate().rev() {
            check(width, i + 1);
            check(width - gpui::px(1.), i);
        }
        for (i, width) in thresholds.into_iter().enumerate() {
            check(width, i + 1);
        }
    }

    #[gpui::test]
    fn repository_status_uses_the_space_left_by_sidebar_selection_and_clipboard(
        cx: &mut gpui::TestAppContext,
    ) {
        let (_temp, view, cx) = repository_status_view(cx);
        cx.update(|_, app| {
            initialize_clipboard_summary(app);
            view.update(app, |view, cx| {
                view.entries = status_entries(1, 0);
                view.sidebar_width = 320.0;
                cx.notify();
            });
        });
        cx.simulate_resize(gpui::size(gpui::px(629.), gpui::px(600.)));
        cx.run_until_parked();
        assert!(cx.debug_bounds("explorer-sidebar").is_none());
        assert!(cx.debug_bounds("codebase-makeup-bar").is_some());

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.sidebar_width = 225.0;
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("explorer-sidebar").is_some());
        assert!(cx.debug_bounds("codebase-makeup-bar").is_none());
        assert!(cx.debug_bounds("codebase-lines-of-code").is_some());

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.select_single_index(0);
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("codebase-leading-language").is_none());
        assert!(cx.debug_bounds("git-branch-status").is_some());

        cx.update(|_, app| {
            write_to_clipboard_and_refresh(ClipboardItem::new_string("paste me".to_owned()), app);
            view.update(app, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status").is_some());
        assert!(cx.debug_bounds("git-divergence-status").is_none());
        assert!(cx.debug_bounds("codebase-lines-of-code").is_none());
    }

    #[gpui::test]
    fn repository_status_hides_a_long_branch_and_its_clipboard_divider(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(ClipboardItem::new_string("paste me".to_owned()), app);
        });
        let (_temp, view, cx) = repository_status_view(cx);
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.git_status.as_mut().unwrap().branch = "feature/".repeat(80);
                cx.notify();
            })
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status").is_some());
        for id in [
            "git-branch-status",
            "git-divergence-status",
            "codebase-lines-of-code",
            "codebase-leading-language",
            "codebase-makeup-bar",
            "clipboard-status-divider",
        ] {
            assert!(cx.debug_bounds(id).is_none(), "{id}");
        }
    }

    #[gpui::test]
    fn git_branch_status_shows_tooltip(cx: &mut gpui::TestAppContext) {
        assert_status_bar_tooltip(cx, "git-branch-status");
    }

    #[gpui::test]
    fn clipboard_status_is_rightmost_and_divided_from_git(cx: &mut gpui::TestAppContext) {
        cx.set_global(crate::settings::SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(ClipboardItem::new_string("paste me".to_owned()), app);
        });
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path.clone(), focus_handle);
            view.git_status = Some(GitRepositoryStatus {
                repo_root: path,
                branch: "main".to_owned(),
                divergence: None,
            });
            view
        });

        cx.run_until_parked();
        let git = cx
            .debug_bounds("git-branch-status")
            .expect("Git status bounds");
        let divider = cx
            .debug_bounds("clipboard-status-divider")
            .expect("clipboard divider bounds");
        let clipboard = cx
            .debug_bounds("clipboard-status")
            .expect("clipboard status bounds");
        assert!(git.origin.x < divider.origin.x);
        assert!(divider.origin.x < clipboard.origin.x);
    }

    #[gpui::test]
    fn clipboard_status_without_other_right_items_has_no_divider(cx: &mut gpui::TestAppContext) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(ClipboardItem::new_string("paste me".to_owned()), app);
        });
        let temp = TempDir::new();
        let (_, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());

        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status").is_some());
        assert!(cx.debug_bounds("clipboard-status-divider").is_none());
    }

    #[gpui::test]
    fn clipboard_status_shows_fixed_popup_and_pastes_into_current_folder(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(ClipboardItem::new_string("paste me".to_owned()), app);
        });
        let temp = TempDir::new();
        let destination = temp.path().to_path_buf();
        let (_, cx) = test_view_entity_at_path(cx, destination.clone());

        cx.run_until_parked();
        hover_selector_until_clipboard_popup(cx, "clipboard-status");
        let popup = cx
            .debug_bounds("clipboard-status-popup")
            .expect("clipboard popup bounds");
        let status = cx
            .debug_bounds("clipboard-status")
            .expect("clipboard status bounds");
        let status_bar = cx
            .debug_bounds("explorer-status-bar")
            .expect("status bar bounds");
        assert!(popup.size.width >= gpui::px(360.0));
        assert!(popup.size.width <= gpui::px(720.0));
        assert_eq!(popup.right(), status.right());
        assert_eq!(popup.bottom(), status_bar.origin.y - gpui::px(8.0));
        assert!(cx.debug_bounds("clipboard-popup-action").is_some());
        assert!(cx.debug_bounds("clipboard-popup-destination").is_some());
        assert!(cx.debug_bounds("clipboard-popup-text-preview").is_some());
        let position = cx
            .debug_bounds("clipboard-status")
            .expect("clipboard status bounds")
            .center();
        cx.simulate_click(position, Modifiers::default());
        cx.run_until_parked();

        assert_eq!(fs::read(destination.join("text.txt")).unwrap(), b"paste me");
    }

    #[gpui::test]
    fn clipboard_status_popup_receives_recursive_counts_and_total_size(
        cx: &mut gpui::TestAppContext,
    ) {
        let source = TempDir::new();
        let folder = source.path().join("folder");
        let nested = folder.join("nested");
        fs::create_dir(&folder).expect("create folder");
        fs::create_dir(&nested).expect("create nested folder");
        fs::write(folder.join("a.txt"), b"abc").expect("write first file");
        fs::write(nested.join("b.txt"), b"defg").expect("write nested file");
        let standalone = source.path().join("standalone.txt");
        fs::write(&standalone, b"hello").expect("write standalone file");
        let item = clipboard_item_for_files(&FileClipboard::new(
            FileClipboardOperation::Copy,
            vec![folder, standalone],
        ))
        .expect("file clipboard item");
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(item, app);
        });
        let destination = TempDir::new();
        let (_, cx) = test_view_entity_at_path(cx, destination.path().to_path_buf());

        cx.run_until_parked();
        cx.read(|app| {
            let summary = clipboard_summary(app).expect("clipboard summary");
            assert!(matches!(
                &summary.details,
                ClipboardSummaryDetails::Files {
                    folder_count: ClipboardMetric::Ready(2),
                    file_count: ClipboardMetric::Ready(3),
                    total_size: ClipboardMetric::Ready(12),
                    ..
                }
            ));
        });

        hover_selector_until_clipboard_popup(cx, "clipboard-status");
        assert!(cx.debug_bounds("clipboard-popup-operation").is_some());
        assert!(cx.debug_bounds("clipboard-popup-source").is_some());
        assert!(cx.debug_bounds("clipboard-popup-source-multiple").is_some());
        assert!(cx.debug_bounds("clipboard-popup-source-path-0").is_some());
        assert!(cx.debug_bounds("clipboard-popup-source-path-1").is_some());
        assert!(cx.debug_bounds("clipboard-popup-source-overflow").is_none());
        assert!(cx.debug_bounds("clipboard-popup-items").is_some());
        assert!(cx.debug_bounds("clipboard-popup-folder-count").is_none());
        assert!(cx.debug_bounds("clipboard-popup-file-count").is_none());
        assert!(cx.debug_bounds("clipboard-popup-total-size").is_some());
        let operation = cx
            .debug_bounds("clipboard-popup-operation")
            .expect("clipboard operation bounds");
        let destination = cx
            .debug_bounds("clipboard-popup-destination")
            .expect("clipboard destination bounds");
        let sources = cx
            .debug_bounds("clipboard-popup-source")
            .expect("clipboard sources bounds");
        let items = cx
            .debug_bounds("clipboard-popup-items")
            .expect("clipboard items bounds");
        let total_size = cx
            .debug_bounds("clipboard-popup-total-size")
            .expect("clipboard total size bounds");
        assert!(operation.origin.y < destination.origin.y);
        assert!(destination.origin.y < sources.origin.y);
        assert!(sources.origin.y < items.origin.y);
        assert!(items.origin.y < total_size.origin.y);
    }

    #[gpui::test]
    fn clipboard_status_popup_bounds_source_manifest_to_five_paths(cx: &mut gpui::TestAppContext) {
        let source = TempDir::new();
        let mut paths = Vec::new();
        for index in 0..6 {
            let path = source.path().join(format!("source-{index}.txt"));
            fs::write(&path, b"source").expect("write clipboard source");
            paths.push(path);
        }
        let hidden_folder = source.path().join("source-6-folder");
        fs::create_dir(&hidden_folder).expect("create clipboard source folder");
        paths.push(hidden_folder);
        let item =
            clipboard_item_for_files(&FileClipboard::new(FileClipboardOperation::Cut, paths))
                .expect("file clipboard item");
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(item, app);
        });
        let destination = TempDir::new();
        let (_, cx) = test_view_entity_at_path(cx, destination.path().to_path_buf());

        cx.run_until_parked();
        hover_selector_until_clipboard_popup(cx, "clipboard-status");

        assert!(cx.debug_bounds("clipboard-popup-source-multiple").is_some());
        for selector in [
            "clipboard-popup-source-path-0",
            "clipboard-popup-source-path-1",
            "clipboard-popup-source-path-2",
            "clipboard-popup-source-path-3",
            "clipboard-popup-source-path-4",
        ] {
            assert!(cx.debug_bounds(selector).is_some());
        }
        assert!(cx.debug_bounds("clipboard-popup-source-path-5").is_none());
        assert!(cx.debug_bounds("clipboard-popup-source-overflow").is_some());
        assert!(cx.debug_bounds("clipboard-popup-items").is_some());
    }

    #[gpui::test]
    fn clipboard_status_popup_expands_for_long_source_paths(cx: &mut gpui::TestAppContext) {
        let source = TempDir::new();
        let long_name = format!("{}.txt", "long-source-component-".repeat(6));
        let source_path = source.path().join(long_name);
        fs::write(&source_path, b"source").expect("write long clipboard source");
        let item = clipboard_item_for_files(&FileClipboard::new(
            FileClipboardOperation::Copy,
            vec![source_path],
        ))
        .expect("file clipboard item");
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(item, app);
        });
        let destination = TempDir::new();
        let (_, cx) = test_view_entity_at_path(cx, destination.path().to_path_buf());

        cx.run_until_parked();
        hover_selector_until_clipboard_popup(cx, "clipboard-status");

        let popup = cx
            .debug_bounds("clipboard-status-popup")
            .expect("clipboard popup bounds");
        assert_eq!(popup.size.width, gpui::px(720.0));
        assert!(cx.debug_bounds("clipboard-popup-source").is_some());
        assert!(cx.debug_bounds("clipboard-popup-source-multiple").is_none());
    }

    #[gpui::test]
    fn clipboard_status_popup_expands_non_file_payloads_from_visible_content(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(
                ClipboardItem::new_string(format!("raw clipboard text {}", "wide ".repeat(300))),
                app,
            );
        });
        let destination = TempDir::new();
        let (_, cx) = test_view_entity_at_path(cx, destination.path().to_path_buf());

        cx.run_until_parked();
        hover_selector_until_clipboard_popup(cx, "clipboard-status");

        let popup = cx
            .debug_bounds("clipboard-status-popup")
            .expect("clipboard popup bounds");
        let status = cx
            .debug_bounds("clipboard-status")
            .expect("clipboard status bounds");
        let status_bar = cx
            .debug_bounds("explorer-status-bar")
            .expect("status bar bounds");
        assert_eq!(popup.size.width, gpui::px(720.0));
        assert_eq!(popup.right(), status.right());
        assert_eq!(popup.bottom(), status_bar.origin.y - gpui::px(8.0));
        assert!(cx.debug_bounds("clipboard-popup-text-preview").is_some());
    }

    #[gpui::test]
    fn clipboard_status_popup_shows_exact_url_preview(cx: &mut gpui::TestAppContext) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(
                ClipboardItem::new_string(
                    "https://alice:secret@example.com/archive.zip?token=visible".to_owned(),
                ),
                app,
            );
        });
        let destination = TempDir::new();
        let (_, cx) = test_view_entity_at_path(cx, destination.path().to_path_buf());

        cx.run_until_parked();
        hover_selector_until_clipboard_popup(cx, "clipboard-status");

        assert!(cx.debug_bounds("clipboard-popup-url-preview").is_some());
        assert!(cx.debug_bounds("clipboard-popup-url-0").is_some());
        assert!(cx.debug_bounds("clipboard-popup-url-count").is_some());
    }

    #[gpui::test]
    fn clipboard_status_popup_renders_centered_bounded_image_preview(
        cx: &mut gpui::TestAppContext,
    ) {
        let image = Image::from_bytes(ImageFormat::Png, test_png_bytes(600, 300));
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(ClipboardItem::new_image(&image), app);
        });
        let destination = TempDir::new();
        let (_, cx) = test_view_entity_at_path(cx, destination.path().to_path_buf());

        cx.run_until_parked();
        hover_selector_until_clipboard_popup(cx, "clipboard-status");
        cx.run_until_parked();

        let popup = cx
            .debug_bounds("clipboard-status-popup")
            .expect("clipboard popup bounds");
        let preview = cx
            .debug_bounds("clipboard-popup-image-preview")
            .expect("clipboard image preview bounds");
        let size = cx
            .debug_bounds("clipboard-popup-total-size")
            .expect("clipboard image size bounds");
        assert!(cx.debug_bounds("clipboard-popup-image-format").is_none());
        assert!(preview.size.width <= popup.size.width - gpui::px(24.0));
        assert!(preview.size.height <= gpui::px(150.0));
        assert_eq!(preview.center().x, popup.center().x);
        assert!(preview.origin.y >= size.bottom());
    }

    #[gpui::test]
    fn clipboard_status_popup_omits_contents_for_video_downloads(cx: &mut gpui::TestAppContext) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(
                ClipboardItem::new_string(
                    "https://youtu.be/dQw4w9WgXcQ\nhttps://vimeo.com/76979871".to_owned(),
                ),
                app,
            );
        });
        let destination = TempDir::new();
        let (_, cx) = test_view_entity_at_path(cx, destination.path().to_path_buf());

        cx.run_until_parked();
        hover_selector_until_clipboard_popup(cx, "clipboard-status");

        assert!(cx.debug_bounds("clipboard-popup-url-count").is_none());
        assert!(cx.debug_bounds("clipboard-popup-video-site").is_some());
        assert!(cx.debug_bounds("clipboard-popup-total-size").is_some());
        assert!(cx.debug_bounds("clipboard-popup-url-preview").is_some());
    }

    #[gpui::test]
    fn clipboard_status_popup_cancels_delayed_show_and_hides_on_leave(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(ClipboardItem::new_string("paste me".to_owned()), app);
        });
        let temp = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.run_until_parked();

        let clipboard_position = cx
            .debug_bounds("clipboard-status")
            .expect("clipboard status bounds")
            .center();
        let outside_position = cx.debug_bounds("back").expect("back bounds").center();

        cx.simulate_mouse_move(
            clipboard_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.executor().advance_clock(Duration::from_millis(200));
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status-popup").is_none());

        cx.simulate_mouse_move(
            outside_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.executor().advance_clock(Duration::from_millis(100));
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status-popup").is_none());

        cx.simulate_mouse_move(
            clipboard_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.executor()
            .advance_clock(CLIPBOARD_STATUS_POPUP_SHOW_DELAY);
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status-popup").is_some());

        cx.simulate_mouse_move(
            outside_position,
            Option::<MouseButton>::None,
            Modifiers::default(),
        );
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status-popup").is_none());
        cx.read_entity(&view, |view, _| {
            assert!(!view.clipboard_status_hovered);
            assert!(!view.clipboard_status_popup_visible);
            assert_eq!(view.clipboard_status_hover_generation, 4);
        });
    }

    #[gpui::test]
    fn clipboard_status_popup_clamps_to_small_viewport(cx: &mut gpui::TestAppContext) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(
                ClipboardItem::new_string(
                    "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight".to_owned(),
                ),
                app,
            );
        });
        let temp = TempDir::new();
        let (_, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.simulate_resize(gpui::size(gpui::px(280.0), gpui::px(180.0)));
        cx.run_until_parked();

        hover_selector_until_clipboard_popup(cx, "clipboard-status");
        let popup = cx
            .debug_bounds("clipboard-status-popup")
            .expect("clipboard popup bounds");
        let status = cx
            .debug_bounds("clipboard-status")
            .expect("clipboard status bounds");
        let status_bar = cx
            .debug_bounds("explorer-status-bar")
            .expect("status bar bounds");
        assert_eq!(popup.size.width, gpui::px(248.0));
        assert!(popup.origin.x >= gpui::px(16.0));
        assert!(popup.origin.y >= gpui::px(16.0));
        assert_eq!(popup.right(), status.right());
        assert_eq!(popup.bottom(), status_bar.origin.y - gpui::px(8.0));
    }

    #[gpui::test]
    fn clipboard_status_hides_unsupported_and_sidebar_group_payloads(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(ClipboardItem::new_string("password".to_owned()), app);
        });
        let temp = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status").is_none());

        cx.update(|_, app| {
            write_to_clipboard_and_refresh(ClipboardItem::new_string("paste me".to_owned()), app);
            view.update(app, |view, cx| {
                view.navigate_to_sidebar_group(SidebarGroupKind::Pinned, cx);
                cx.notify();
            });
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status").is_none());
    }

    #[gpui::test]
    fn clipboard_status_removes_summary_for_single_token_text(cx: &mut gpui::TestAppContext) {
        cx.update(|app| {
            initialize_clipboard_summary(app);
            write_to_clipboard_and_refresh(ClipboardItem::new_string("paste me".to_owned()), app);
        });
        let temp = TempDir::new();
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status").is_some());

        cx.update(|_, app| {
            write_to_clipboard_and_refresh(ClipboardItem::new_string("password".to_owned()), app);
            assert!(clipboard_summary(app).is_none());
            view.update(app, |_, cx| cx.notify());
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("clipboard-status").is_none());
    }

    #[gpui::test]
    fn git_divergence_status_shows_tooltip(cx: &mut gpui::TestAppContext) {
        assert_status_bar_tooltip(cx, "git-divergence-status");
    }

    #[gpui::test]
    fn codebase_lines_of_code_status_shows_tooltip(cx: &mut gpui::TestAppContext) {
        assert_status_bar_tooltip(cx, "codebase-lines-of-code");
    }

    #[gpui::test]
    fn codebase_first_language_segment_shows_tooltip(cx: &mut gpui::TestAppContext) {
        assert_status_bar_tooltip(cx, "codebase-makeup-segment-0");
    }

    #[gpui::test]
    fn codebase_second_language_segment_shows_tooltip(cx: &mut gpui::TestAppContext) {
        assert_status_bar_tooltip(cx, "codebase-makeup-segment-1");
    }

    #[gpui::test]
    fn view_menu_overrides_automatic_media_view_even_when_setting_already_matches(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.set_global(crate::settings::SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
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

        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.view_mode, FileViewMode::LargeIcons);
            assert_eq!(view.view_mode_selection, ViewModeSelection::Automatic);
        });
        assert_eq!(
            cx.read(|cx| cx
                .global::<crate::settings::SettingsState>()
                .value
                .view
                .mode),
            FileViewMode::Details
        );
        let view_position = cx
            .debug_bounds("utility-view")
            .expect("view utility button bounds")
            .center();
        cx.simulate_mouse_down(view_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(view_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        let details_position = cx
            .debug_bounds("utility-details")
            .expect("details menu row bounds")
            .center();
        cx.simulate_mouse_down(details_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(details_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        cx.read_entity(&view, |view, _| {
            assert_eq!(view.view_mode, FileViewMode::Details);
            assert_eq!(view.view_mode_selection, ViewModeSelection::Manual);
        });
        assert_eq!(
            cx.read(|cx| cx
                .global::<crate::settings::SettingsState>()
                .value
                .view
                .mode),
            crate::settings::FileViewMode::Details
        );
    }

    #[gpui::test]
    fn view_menu_folder_sizes_updates_global_setting(cx: &mut gpui::TestAppContext) {
        cx.set_global(crate::settings::SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.run_until_parked();
        let view_position = cx
            .debug_bounds("utility-view")
            .expect("view utility button bounds")
            .center();
        cx.simulate_mouse_down(view_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(view_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        let extensions_bounds = cx
            .debug_bounds("utility-file-name-extensions")
            .expect("file name extensions menu row bounds");
        let folder_sizes_bounds = cx
            .debug_bounds("utility-folder-sizes")
            .expect("folder sizes menu row bounds");
        assert!(folder_sizes_bounds.origin.y < extensions_bounds.origin.y);

        let folder_sizes_position = folder_sizes_bounds.center();
        cx.simulate_mouse_down(
            folder_sizes_position,
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.simulate_mouse_up(
            folder_sizes_position,
            MouseButton::Left,
            Modifiers::default(),
        );
        cx.run_until_parked();

        assert!(cx.read(|cx| {
            cx.global::<crate::settings::SettingsState>()
                .value
                .view
                .show_folder_sizes
        }));
    }

    #[gpui::test]
    fn view_menu_dot_items_precedes_hidden_items_and_updates_setting(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.set_global(crate::settings::SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (_, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(path, focus_handle)
        });

        cx.run_until_parked();
        let view_position = cx
            .debug_bounds("utility-view")
            .expect("view utility button bounds")
            .center();
        cx.simulate_mouse_down(view_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(view_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        let dot_bounds = cx
            .debug_bounds("utility-dot-items")
            .expect("dot items menu row bounds");
        let hidden_bounds = cx
            .debug_bounds("utility-hidden-files")
            .expect("hidden items menu row bounds");
        assert!(dot_bounds.origin.y < hidden_bounds.origin.y);

        let dot_position = dot_bounds.center();
        cx.simulate_mouse_down(dot_position, MouseButton::Left, Modifiers::default());
        cx.simulate_mouse_up(dot_position, MouseButton::Left, Modifiers::default());
        cx.run_until_parked();

        assert!(!cx.read(|cx| {
            cx.global::<crate::settings::SettingsState>()
                .value
                .view
                .show_dotfiles
        }));
    }

    #[test]
    fn explorer_copy_green_matches_dialog_copy_green() {
        assert_eq!(EXPLORER_COPY_GREEN, 0x36a646);
    }

    #[test]
    fn operation_notice_styles_cover_error_info_and_success() {
        assert_eq!(
            operation_notice_style(OperationNoticeKind::Error),
            (0xfff4f4, 0xf1c7c7, 0x6f1d1d, "operation-notice-error")
        );
        assert_eq!(
            operation_notice_style(OperationNoticeKind::Info),
            (0xf5f5f5, 0xd9d9d9, 0x404040, "operation-notice-info")
        );
        assert_eq!(
            operation_notice_style(OperationNoticeKind::Success),
            (0xf1fbf2, 0xb8dfbd, 0x166b25, "operation-notice-success")
        );
    }

    #[test]
    fn empty_folder_message_uses_compact_text() {
        assert_eq!(EMPTY_FOLDER_TEXT_SIZE, 12.0);
        assert_eq!(EMPTY_FOLDER_TOP_MARGIN, 20.0);
        assert_eq!(EMPTY_FOLDER_MESSAGE, "This folder is empty.");
    }

    #[test]
    fn recursive_search_working_detail_formats_live_count() {
        assert_eq!(
            search_working_detail(RecursiveSearchProgressSnapshot::Searching(None)),
            "Searching..."
        );
        assert_eq!(
            search_working_detail(RecursiveSearchProgressSnapshot::Scanning(1_234)),
            "Scanning 1,234..."
        );
        assert_eq!(
            search_working_detail(RecursiveSearchProgressSnapshot::Searching(Some(1_234))),
            "Searching 1,234..."
        );
    }

    #[test]
    fn name_text_width_uses_name_column_width() {
        let name_column_width = 400.0;

        assert_eq!(
            available_filename_text_width(name_column_width),
            name_column_width - NAME_CELL_LEFT_PADDING - FILE_ICON_SLOT_WIDTH - NAME_ICON_TEXT_GAP
        );
    }

    #[test]
    fn name_text_width_respects_name_column_minimum() {
        assert_eq!(
            available_filename_text_width(COLUMN_NAME_MIN_WIDTH),
            COLUMN_NAME_MIN_WIDTH
                - NAME_CELL_LEFT_PADDING
                - FILE_ICON_SLOT_WIDTH
                - NAME_ICON_TEXT_GAP
        );
    }

    #[test]
    fn recursive_result_text_width_matches_name_text_width() {
        for viewport_width in [100.0, 900.0] {
            let recursive_width = recursive_result_text_width(viewport_width);

            assert_eq!(
                recursive_width,
                (available_filename_text_width(viewport_width)
                    - DETAILS_ROW_HORIZONTAL_BORDER_ALLOWANCE)
                    .max(0.0)
            );
            assert!(recursive_width > 0.0);
        }
    }

    #[test]
    fn details_name_width_policy_uses_available_width_for_short_name_drawing() {
        let widths = details_name_width_policy(300.0, 64.0, None);

        assert_eq!(widths.draw_text_width, 300.0);
        assert_eq!(widths.hit_text_width, 64.0);
        assert_eq!(widths.filename_text_width, 64.0);
        assert_eq!(widths.full_path_text_width, None);
    }

    #[test]
    fn details_name_width_policy_uses_widest_recursive_text_for_hit_target() {
        let widths = details_name_width_policy(300.0, 64.0, Some(180.0));

        assert_eq!(widths.draw_text_width, 300.0);
        assert_eq!(widths.hit_text_width, 180.0);
        assert_eq!(widths.filename_text_width, 64.0);
        assert_eq!(widths.full_path_text_width, Some(180.0));
    }

    #[test]
    fn details_name_width_policy_caps_long_name_hit_target_to_available_width() {
        let widths = details_name_width_policy(120.0, 500.0, None);

        assert_eq!(widths.draw_text_width, 120.0);
        assert_eq!(widths.hit_text_width, 120.0);
    }

    #[test]
    fn details_name_width_policy_clamps_empty_available_width() {
        let widths = details_name_width_policy(-10.0, 64.0, Some(180.0));

        assert_eq!(widths.draw_text_width, 0.0);
        assert_eq!(widths.hit_text_width, 0.0);
    }

    #[test]
    fn details_name_physical_text_width_uses_hit_width_for_auto_short_names() {
        let widths = details_name_width_policy(300.0, 64.0, None);

        assert_eq!(details_name_physical_text_width(widths, false), 64.0);
    }

    #[test]
    fn details_name_physical_text_width_caps_auto_long_names_to_available_width() {
        let widths = details_name_width_policy(120.0, 500.0, None);

        assert_eq!(details_name_physical_text_width(widths, false), 120.0);
    }

    #[test]
    fn details_name_physical_text_width_keeps_manual_name_width() {
        let widths = details_name_width_policy(300.0, 64.0, None);

        assert_eq!(details_name_physical_text_width(widths, true), 300.0);
    }

    #[test]
    fn details_name_physical_text_width_uses_draw_width_for_recursive_auto_names() {
        let widths = details_name_width_policy(300.0, 64.0, Some(140.0));

        assert_eq!(details_name_physical_text_width(widths, false), 300.0);
    }

    #[test]
    fn name_text_width_clamps_when_chrome_consumes_column() {
        assert_eq!(filename_text_width(10.0), 0.0);
    }

    #[test]
    fn details_name_width_policy_draws_to_available_width_but_hits_natural_width() {
        assert_eq!(
            details_name_width_policy(120.0, 48.0, None),
            DetailsNameWidths {
                draw_text_width: 120.0,
                hit_text_width: 48.0,
                filename_text_width: 48.0,
                full_path_text_width: None,
            }
        );
    }

    #[test]
    fn details_name_width_policy_caps_hit_width_to_available_width() {
        assert_eq!(
            details_name_width_policy(80.0, 140.0, None),
            DetailsNameWidths {
                draw_text_width: 80.0,
                hit_text_width: 80.0,
                filename_text_width: 140.0,
                full_path_text_width: None,
            }
        );
    }

    #[test]
    fn details_name_width_policy_uses_larger_recursive_path_width_for_hit_target() {
        assert_eq!(
            details_name_width_policy(160.0, 60.0, Some(140.0)),
            DetailsNameWidths {
                draw_text_width: 160.0,
                hit_text_width: 140.0,
                filename_text_width: 60.0,
                full_path_text_width: Some(140.0),
            }
        );
    }

    #[test]
    fn text_cell_width_subtracts_horizontal_padding() {
        assert_eq!(text_cell_width(COLUMN_TYPE_WIDTH), COLUMN_TYPE_WIDTH - 16.0);
    }

    #[test]
    fn text_cell_width_clamps_when_padding_consumes_column() {
        assert_eq!(text_cell_width(10.0), 0.0);
    }

    #[test]
    fn drop_indicator_target_width_uses_natural_width_under_max() {
        assert_eq!(drop_indicator_target_width(72.0), 72.0);
    }

    #[test]
    fn drop_indicator_target_width_caps_at_max() {
        assert_eq!(
            drop_indicator_target_width(DROP_INDICATOR_TARGET_MAX_WIDTH + 20.0),
            DROP_INDICATOR_TARGET_MAX_WIDTH
        );
    }

    #[test]
    fn drop_indicator_target_width_clamps_empty_width() {
        assert_eq!(drop_indicator_target_width(0.0), 0.0);
    }

    #[test]
    fn click_selection_modifiers_use_click_shift() {
        let event = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent::default(),
            up: MouseUpEvent {
                modifiers: Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                ..MouseUpEvent::default()
            },
        });

        assert_eq!(
            selection_modifiers_for_click(&event),
            SelectionModifiers {
                toggle: false,
                extend: true,
            }
        );
    }

    #[test]
    fn click_selection_modifiers_use_click_secondary_modifier() {
        let event = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent::default(),
            up: MouseUpEvent {
                modifiers: Modifiers {
                    control: true,
                    platform: cfg!(target_os = "macos"),
                    ..Modifiers::default()
                },
                ..MouseUpEvent::default()
            },
        });

        assert_eq!(
            selection_modifiers_for_click(&event),
            SelectionModifiers {
                toggle: true,
                extend: false,
            }
        );
    }

    #[test]
    fn keyboard_click_selection_modifiers_are_default() {
        let event = ClickEvent::Keyboard(KeyboardClickEvent::default());

        assert_eq!(
            selection_modifiers_for_click(&event),
            SelectionModifiers::default()
        );
    }

    #[test]
    fn normal_entry_click_accepts_left_mouse_and_keyboard_clicks() {
        let left = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                ..MouseDownEvent::default()
            },
            up: MouseUpEvent::default(),
        });
        let keyboard = ClickEvent::Keyboard(KeyboardClickEvent::default());

        assert!(is_normal_entry_click(&left));
        assert!(is_normal_entry_click(&keyboard));
    }

    #[test]
    fn normal_entry_click_rejects_middle_mouse_clicks() {
        let middle = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Middle,
                ..MouseDownEvent::default()
            },
            up: MouseUpEvent::default(),
        });

        assert!(!is_normal_entry_click(&middle));
    }

    #[test]
    fn alt_entry_double_click_detects_left_mouse_double_click() {
        let event = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                ..MouseDownEvent::default()
            },
            up: MouseUpEvent {
                modifiers: Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
                ..MouseUpEvent::default()
            },
        });

        assert!(is_alt_entry_double_click(&event, 2));
    }

    #[test]
    fn alt_entry_double_click_rejects_plain_double_click() {
        let event = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                ..MouseDownEvent::default()
            },
            up: MouseUpEvent::default(),
        });

        assert!(!is_alt_entry_double_click(&event, 2));
    }

    #[test]
    fn alt_entry_double_click_rejects_single_click() {
        let event = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                ..MouseDownEvent::default()
            },
            up: MouseUpEvent {
                modifiers: Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
                ..MouseUpEvent::default()
            },
        });

        assert!(!is_alt_entry_double_click(&event, 1));
    }

    #[test]
    fn alt_entry_double_click_rejects_non_left_clicks() {
        for button in [MouseButton::Middle, MouseButton::Right] {
            let event = ClickEvent::Mouse(MouseClickEvent {
                down: MouseDownEvent {
                    button,
                    ..MouseDownEvent::default()
                },
                up: MouseUpEvent {
                    modifiers: Modifiers {
                        alt: true,
                        ..Modifiers::default()
                    },
                    ..MouseUpEvent::default()
                },
            });

            assert!(!is_alt_entry_double_click(&event, 2));
        }
    }

    #[test]
    fn secondary_entry_double_click_detects_left_mouse_double_click() {
        let event = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                ..MouseDownEvent::default()
            },
            up: MouseUpEvent {
                modifiers: Modifiers {
                    control: !cfg!(target_os = "macos"),
                    platform: cfg!(target_os = "macos"),
                    ..Modifiers::default()
                },
                ..MouseUpEvent::default()
            },
        });

        assert!(is_secondary_entry_double_click(&event, 2));
        assert_eq!(
            directory_open_mode_for_entry_click(&event, 2),
            DirectoryOpenMode::NewTab
        );
    }

    #[test]
    fn secondary_entry_double_click_rejects_plain_or_single_clicks() {
        let plain = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                ..MouseDownEvent::default()
            },
            up: MouseUpEvent::default(),
        });
        let ctrl = ClickEvent::Mouse(MouseClickEvent {
            down: MouseDownEvent {
                button: MouseButton::Left,
                ..MouseDownEvent::default()
            },
            up: MouseUpEvent {
                modifiers: Modifiers {
                    control: !cfg!(target_os = "macos"),
                    platform: cfg!(target_os = "macos"),
                    ..Modifiers::default()
                },
                ..MouseUpEvent::default()
            },
        });

        assert!(!is_secondary_entry_double_click(&plain, 2));
        assert_eq!(
            directory_open_mode_for_entry_click(&plain, 2),
            DirectoryOpenMode::CurrentTab
        );
        assert!(!is_secondary_entry_double_click(&ctrl, 1));
        assert_eq!(
            directory_open_mode_for_entry_click(&ctrl, 1),
            DirectoryOpenMode::CurrentTab
        );
    }

    #[test]
    fn secondary_entry_double_click_rejects_non_left_clicks() {
        for button in [MouseButton::Middle, MouseButton::Right] {
            let event = ClickEvent::Mouse(MouseClickEvent {
                down: MouseDownEvent {
                    button,
                    ..MouseDownEvent::default()
                },
                up: MouseUpEvent {
                    modifiers: Modifiers {
                        control: !cfg!(target_os = "macos"),
                        platform: cfg!(target_os = "macos"),
                        ..Modifiers::default()
                    },
                    ..MouseUpEvent::default()
                },
            });

            assert!(!is_secondary_entry_double_click(&event, 2));
        }
    }

    #[test]
    fn status_summary_shows_total_items_without_selection() {
        let entries = status_entries(13, 0);
        let summary = folder_status_summary(&entries, &BTreeSet::new());

        assert_eq!(summary.total_items, "13 items");
        assert_eq!(summary.selection_info, None);
    }

    #[test]
    fn status_summary_shows_selected_files_and_total_size() {
        let mut entries = status_entries(13, 0);
        entries[0] = FileEntry::test("a.txt", false, Some(10 * MB_BYTES), None);
        entries[1] = FileEntry::test("b.txt", false, Some(15 * MB_BYTES + 818_000), None);
        let selected = BTreeSet::from([0, 1]);

        let summary = folder_status_summary(&entries, &selected);

        assert_eq!(summary.total_items, "13 items");
        assert_eq!(
            summary.selection_info,
            Some("2 files selected  25.78 MB".to_owned())
        );
    }

    #[test]
    fn status_summary_omits_size_for_mixed_folder_and_file_selection() {
        let entries = status_entries(10, 3);
        let selected = BTreeSet::from([0, 1, 10, 11, 12]);

        let summary = folder_status_summary(&entries, &selected);

        assert_eq!(summary.total_items, "13 items");
        assert_eq!(
            summary.selection_info,
            Some("3 folders, 2 files selected".to_owned())
        );
    }

    #[test]
    fn status_summary_shows_only_selected_folders() {
        let entries = status_entries(10, 3);
        let selected = BTreeSet::from([10, 11, 12]);

        let summary = folder_status_summary(&entries, &selected);

        assert_eq!(summary.total_items, "13 items");
        assert_eq!(
            summary.selection_info,
            Some("3 folders selected".to_owned())
        );
    }

    #[test]
    fn status_summary_uses_singular_labels() {
        let entries = vec![FileEntry::test("a.txt", false, Some(1), None)];
        let selected = BTreeSet::from([0]);

        let summary = folder_status_summary(&entries, &selected);

        assert_eq!(summary.total_items, "1 item");
        assert_eq!(
            summary.selection_info,
            Some("1 file selected  1 bytes".to_owned())
        );

        let entries = vec![FileEntry::test("folder", true, None, None)];
        let selected = BTreeSet::from([0]);
        let summary = folder_status_summary(&entries, &selected);

        assert_eq!(summary.total_items, "1 item");
        assert_eq!(summary.selection_info, Some("1 folder selected".to_owned()));
    }

    #[test]
    fn git_divergence_label_separates_outgoing_and_incoming_counts() {
        assert_eq!(
            git_divergence_label(GitDivergence {
                outgoing: 1_234,
                incoming: 56,
            }),
            "1,234 / 56"
        );
    }

    #[test]
    fn status_bar_tooltip_labels_use_requested_wording_and_count_formatting() {
        assert_eq!(
            git_branch_tooltip("main"),
            SharedString::from("Current Branch: main")
        );
        assert_eq!(
            git_divergence_tooltip(GitDivergence {
                outgoing: 1_234,
                incoming: 56,
            }),
            SharedString::from("1,234 outgoing / 56 incoming commits")
        );
        assert_eq!(
            lines_of_code_tooltip("12,345"),
            SharedString::from("12,345 Lines of Code")
        );
    }

    fn repository_status_view(
        cx: &mut gpui::TestAppContext,
    ) -> (
        TempDir,
        gpui::Entity<ExplorerView>,
        &mut gpui::VisualTestContext,
    ) {
        cx.set_global(crate::settings::SettingsState::for_test(
            crate::settings::ExplorerSettings::default(),
        ));
        let temp = TempDir::new();
        let path = temp.path().to_path_buf();
        let (view, cx) = cx.add_window_view(move |window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let mut view = ExplorerView::new_with_focus_handle_for_test(path.clone(), focus_handle);
            view.git_status = Some(GitRepositoryStatus {
                repo_root: path.clone(),
                branch: "main".to_owned(),
                divergence: Some(GitDivergence {
                    outgoing: 12,
                    incoming: 3,
                }),
            });
            view.codebase_summary = Some(CodebaseSummary {
                repo_root: path,
                folder: None,
                total_code: 12_345,
                languages: vec![
                    CodebaseLanguageSummary {
                        name: "Rust".to_owned(),
                        code: 10_000,
                        percentage: 81,
                        color: 0xde3c10,
                    },
                    CodebaseLanguageSummary {
                        name: "TOML".to_owned(),
                        code: 2_345,
                        percentage: 19,
                        color: 0x9c4221,
                    },
                ],
            });
            view
        });

        (temp, view, cx)
    }

    fn assert_status_bar_tooltip(cx: &mut gpui::TestAppContext, selector: &'static str) {
        let (_temp, _, cx) = repository_status_view(cx);
        cx.run_until_parked();
        hover_selector_until_tooltip(cx, selector);
    }

    fn hover_selector_until_tooltip(cx: &mut gpui::VisualTestContext, selector: &'static str) {
        assert!(
            cx.debug_bounds("explorer-tooltip").is_none(),
            "tooltip should be hidden before hovering {selector}"
        );
        let position = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} bounds"))
            .center();
        cx.simulate_mouse_move(position, Option::<MouseButton>::None, Modifiers::default());
        cx.executor().advance_clock(Duration::from_millis(280));
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("explorer-tooltip").is_some(),
            "{selector} should show tooltip after hover delay"
        );
    }

    #[test]
    fn clipboard_status_popup_layout_uses_fixed_anchor_and_clamps_dimensions() {
        assert_eq!(
            clipboard_status_popup_layout(gpui::size(gpui::px(800.0), gpui::px(600.0)), 200.0,),
            ClipboardStatusPopupLayout {
                width: 360.0,
                max_height: 300.0,
                right: 16.0,
                bottom: 32.0,
            }
        );
        assert_eq!(
            clipboard_status_popup_layout(gpui::size(gpui::px(280.0), gpui::px(180.0)), 720.0,),
            ClipboardStatusPopupLayout {
                width: 248.0,
                max_height: 132.0,
                right: 16.0,
                bottom: 32.0,
            }
        );
        assert_eq!(
            clipboard_status_popup_layout(gpui::size(gpui::px(1_000.0), gpui::px(600.0)), 512.0,)
                .width,
            512.0
        );
        assert_eq!(
            clipboard_status_popup_layout(gpui::size(gpui::px(1_000.0), gpui::px(600.0)), 900.0,)
                .width,
            720.0
        );
    }

    fn hover_selector_until_clipboard_popup(
        cx: &mut gpui::VisualTestContext,
        selector: &'static str,
    ) {
        assert!(
            cx.debug_bounds("clipboard-status-popup").is_none(),
            "clipboard popup should be hidden before hovering {selector}"
        );
        let position = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("{selector} bounds"))
            .center();
        cx.simulate_mouse_move(position, Option::<MouseButton>::None, Modifiers::default());
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("clipboard-status-popup").is_none(),
            "clipboard popup should not appear immediately"
        );
        cx.executor().advance_clock(Duration::from_millis(249));
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("clipboard-status-popup").is_none(),
            "clipboard popup should remain hidden during its hover delay"
        );
        cx.executor().advance_clock(Duration::from_millis(1));
        cx.run_until_parked();

        assert!(
            cx.debug_bounds("clipboard-status-popup").is_some(),
            "{selector} should show the rich clipboard popup after hover delay"
        );
        assert!(cx.debug_bounds("explorer-tooltip").is_none());
    }

    fn status_entries(file_count: usize, folder_count: usize) -> Vec<FileEntry> {
        let mut entries = Vec::with_capacity(file_count + folder_count);
        for ix in 0..file_count {
            entries.push(FileEntry::test(
                &format!("file-{ix}.txt"),
                false,
                Some(1),
                None,
            ));
        }
        for ix in 0..folder_count {
            entries.push(FileEntry::test(&format!("folder-{ix}"), true, None, None));
        }
        entries
    }
}

#[cfg(test)]
mod remote_icon_tests {
    use super::*;
    struct Icons;
    impl gpui::Render for Icons {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let location =
                super::super::remote_fs::RemoteLocation::parse("sftp://server/résumé.PDF").unwrap();
            let entry = FileEntry::from_provider(
                location.provider_path(),
                "résumé.PDF".into(),
                false,
                Some(12),
                None,
            );
            div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex()
                        .debug_selector(|| "remote-details-icon".into())
                        .child(entry_icon(&entry, None)),
                )
                .child(
                    div()
                        .flex()
                        .debug_selector(|| "remote-large-icon".into())
                        .child(large_entry_icon(&entry, None, None)),
                )
        }
    }
    #[gpui::test]
    fn remote_file_icons_have_visible_layout_in_both_views(cx: &mut gpui::TestAppContext) {
        let (_, cx) = cx.add_window_view(|_, _| Icons);
        cx.run_until_parked();
        let details = cx.debug_bounds("remote-details-icon").unwrap();
        let large = cx.debug_bounds("remote-large-icon").unwrap();
        assert!(details.size.height > px(0.0));
        assert!(large.size.height > details.size.height);
    }
}
