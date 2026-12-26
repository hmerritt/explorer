use std::{
    any::Any,
    collections::{HashMap, HashSet},
    ffi::OsStr,
    fs,
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
};

#[cfg(test)]
use std::sync::atomic::{AtomicUsize, Ordering};

use gpui::{
    Context, CursorStyle, Modifiers, Pixels, Point, Render, SharedString, TextRun, Window, div,
    prelude::*, px, rgb,
};

use crate::explorer::{
    entry::FileEntry,
    explorer_fs::ExplorerFs,
    filesystem::{
        PreparedFileOperation, path_volume_key, paths_are_on_same_volume,
        prepare_copy_paths_to_directory_with_copy_names, prepare_create_links_to_directory,
        prepare_move_paths_to_directory,
    },
    view::ExplorerView,
};

#[cfg(test)]
use crate::explorer::filesystem::{
    copy_paths_to_directory_with_copy_names, create_links_to_directory, move_paths_to_directory,
};

#[derive(Clone, Debug, PartialEq, Eq)]
enum ExplorerDragPayload {
    Files,
    Bin(Vec<super::trash::TrashItemId>),
}
#[derive(Clone, Debug)]
pub(super) struct DraggedEntries {
    pub(super) paths: Vec<PathBuf>,
    pub(super) source_dir: PathBuf,
    pub(super) display_name: String,
    pub(super) count: usize,
    pub(super) folder_count: usize,
    pub(super) file_count: usize,
    source_facts: Arc<InternalDragSourceFacts>,
    payload: ExplorerDragPayload,
}

impl PartialEq for DraggedEntries {
    fn eq(&self, other: &Self) -> bool {
        self.paths == other.paths
            && self.source_dir == other.source_dir
            && self.display_name == other.display_name
            && self.count == other.count
            && self.folder_count == other.folder_count
            && self.file_count == other.file_count
    }
}

impl Eq for DraggedEntries {}

#[derive(Debug)]
struct InternalDragSourceFacts {
    selected_paths: HashSet<PathBuf>,
    directory_paths: Vec<PathBuf>,
    source_dir: PathBuf,
    volume_probe_paths: Vec<PathBuf>,
    analysis: OnceLock<ResolvedInternalDragSourceFacts>,
    cached_target_facts: Mutex<HashMap<InternalDropTargetKey, CachedTargetFactsState>>,
    #[cfg(test)]
    target_fact_computations: AtomicUsize,
    #[cfg(test)]
    volume_key_computations: AtomicUsize,
}

#[derive(Debug)]
struct ResolvedInternalDragSourceFacts {
    directory_paths: DirectoryPathIndex,
    source_dir: DropPathIdentity,
    volume_keys: HashSet<String>,
}

#[derive(Clone, Debug)]
struct DropPathIdentity {
    lexical: PathBuf,
    canonical: Option<PathBuf>,
}

#[derive(Debug, Default)]
struct DirectoryPathIndex {
    lexical: HashSet<PathBuf>,
    canonical: HashSet<PathBuf>,
    lexical_without_canonical: HashSet<PathBuf>,
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
struct InternalDropTargetKey {
    destination: DropDestination,
    current_directory: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum CachedTargetFactsState {
    Pending,
    Ready(InternalDropTargetFacts),
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct InternalDropTargetFacts {
    base_valid: bool,
    same_source_destination: bool,
    destination_volume_key: Option<String>,
}

#[derive(Clone)]
struct ExternalDropRequest {
    payload: gpui::ExternalPaths,
    destination: DropDestination,
    directory: PathBuf,
}

impl ExternalDropRequest {
    fn matches(
        &self,
        payload: &gpui::ExternalPaths,
        destination: &DropDestination,
        directory: &Path,
    ) -> bool {
        self.payload.is_same_drag(payload)
            && self.destination == *destination
            && self.directory == directory
    }
}

struct ExternalDropFacts {
    valid: bool,
    same_directory: bool,
    copy_by_default: bool,
    #[cfg(target_os = "windows")]
    winscp_source: Option<Vec<u16>>,
}

#[derive(Default)]
pub(super) struct ExternalDropHover {
    pending: Option<ExternalDropRequest>,
    running: Option<ExternalDropRequest>,
    cached: Option<(ExternalDropRequest, ExternalDropFacts)>,
}

impl ExternalDropHover {
    fn facts(
        &self,
        payload: &gpui::ExternalPaths,
        destination: &DropDestination,
        directory: &Path,
    ) -> Option<&ExternalDropFacts> {
        self.cached
            .as_ref()
            .filter(|(request, _)| request.matches(payload, destination, directory))
            .map(|(_, facts)| facts)
    }
}

enum ExternalDrop {
    NativeTransfer {
        paths: Vec<PathBuf>,
        destination: PathBuf,
        move_sources: bool,
    },
    PortableTransfer {
        paths: Vec<PathBuf>,
        destination: PathBuf,
        move_sources: bool,
    },
    Local(PreparedFileOperation),
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) enum DropDestination {
    CurrentDirectory,
    Directory {
        item_path: PathBuf,
        target_path: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FileOperationKind {
    Move,
    Copy,
    Link,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct DropIndicator {
    pub(super) operation: FileOperationKind,
    pub(super) target_label: String,
    pub(super) mouse_position: Point<Pixels>,
    explicit_operation_required: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ResolvedDrop {
    Move,
    Copy,
    Link,
    Invalid,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DraggedValueDropResolution {
    resolved: ResolvedDrop,
    explicit_operation_required: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DropTargetValidity {
    valid: bool,
    explicit_operation_required: bool,
}

#[derive(Clone, Debug)]
pub(super) struct DragPreview {
    label: SharedString,
    cursor_offset: Point<Pixels>,
    font: gpui::Font,
}

const DRAG_PREVIEW_WIDTH: f32 = 160.0;
const DRAG_PREVIEW_HEIGHT: f32 = 28.0;
const DRAG_PREVIEW_VERTICAL_PADDING: f32 = 4.0;
const DRAG_PREVIEW_HORIZONTAL_PADDING: f32 = 8.0;
const DRAG_PREVIEW_CURSOR_OVERLAP: f32 = 10.0;
const DRAG_PREVIEW_TEXT_SIZE: f32 = 12.0;
const DRAG_PREVIEW_TEXT_COLOR: u32 = 0x1f1f1f;
const DRAG_PREVIEW_TRUNCATION_SUFFIX: &str = "…";

impl DragPreview {
    pub(super) fn new(
        dragged: &DraggedEntries,
        cursor_offset: Point<Pixels>,
        font: gpui::Font,
    ) -> Self {
        Self {
            label: SharedString::from(drag_preview_label(dragged)),
            cursor_offset,
            font,
        }
    }
}

impl Render for DragPreview {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl gpui::IntoElement {
        let origin = drag_preview_origin(self.cursor_offset);
        let root_width = f32::from(self.cursor_offset.x) + (DRAG_PREVIEW_WIDTH / 2.0);
        let root_height = f32::from(self.cursor_offset.y) + DRAG_PREVIEW_CURSOR_OVERLAP;
        let label = truncated_drag_preview_label(&self.label, &self.font, window);

        div()
            .font(self.font.clone())
            .relative()
            .w(px(root_width))
            .h(px(root_height))
            .child(
                div()
                    .absolute()
                    .left(px(origin.0))
                    .top(px(origin.1))
                    .w(px(DRAG_PREVIEW_WIDTH))
                    .h(px(DRAG_PREVIEW_HEIGHT))
                    .flex()
                    .items_center()
                    .px(px(DRAG_PREVIEW_HORIZONTAL_PADDING))
                    .py(px(DRAG_PREVIEW_VERTICAL_PADDING))
                    .rounded(px(3.0))
                    .bg(rgb(0xffffff))
                    .border_1()
                    .border_color(rgb(0x8a8a8a))
                    .shadow_md()
                    .text_size(px(DRAG_PREVIEW_TEXT_SIZE))
                    .text_color(rgb(DRAG_PREVIEW_TEXT_COLOR))
                    .child(div().min_w(px(0.0)).w_full().truncate().child(label)),
            )
    }
}

fn truncated_drag_preview_label(
    label: &str,
    label_font: &gpui::Font,
    window: &Window,
) -> SharedString {
    let mut runs = vec![TextRun {
        len: label.len(),
        font: label_font.clone(),
        color: rgb(DRAG_PREVIEW_TEXT_COLOR).into(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }];

    window
        .text_system()
        .line_wrapper(label_font.clone(), px(DRAG_PREVIEW_TEXT_SIZE))
        .truncate_line(
            SharedString::from(label.to_owned()),
            px(drag_preview_text_width()),
            DRAG_PREVIEW_TRUNCATION_SUFFIX,
            &mut runs,
        )
}

fn drag_preview_text_width() -> f32 {
    (DRAG_PREVIEW_WIDTH - (DRAG_PREVIEW_HORIZONTAL_PADDING * 2.0)).max(0.0)
}

pub(super) fn drag_preview_origin(cursor_offset: Point<Pixels>) -> (f32, f32) {
    (
        f32::from(cursor_offset.x) - (DRAG_PREVIEW_WIDTH / 2.0),
        f32::from(cursor_offset.y) - DRAG_PREVIEW_HEIGHT + DRAG_PREVIEW_CURSOR_OVERLAP,
    )
}

pub(super) fn drop_indicator_origin(mouse_position: Point<Pixels>) -> (f32, f32) {
    let drag_origin = drag_preview_origin(mouse_position);
    (
        f32::from(mouse_position.x),
        drag_origin.1 + DRAG_PREVIEW_HEIGHT - 1.0, // - 1.0 so there is not a double-border for each drop ui box
    )
}

impl DropDestination {
    pub(super) fn resolve(&self, current_directory: &Path) -> PathBuf {
        match self {
            Self::CurrentDirectory => current_directory.to_path_buf(),
            Self::Directory { target_path, .. } => target_path.clone(),
        }
    }

    pub(super) fn item_path(&self, current_directory: &Path) -> PathBuf {
        match self {
            Self::CurrentDirectory => current_directory.to_path_buf(),
            Self::Directory { item_path, .. } => item_path.clone(),
        }
    }
}

pub(super) fn row_drop_destination_for_entry(entry: &FileEntry) -> DropDestination {
    if entry.is_directory_like() {
        DropDestination::Directory {
            item_path: entry.path.clone(),
            target_path: entry.drop_target_path().to_path_buf(),
        }
    } else {
        DropDestination::CurrentDirectory
    }
}

impl ResolvedDrop {
    pub(super) fn operation(self) -> Option<FileOperationKind> {
        match self {
            Self::Move => Some(FileOperationKind::Move),
            Self::Copy => Some(FileOperationKind::Copy),
            Self::Link => Some(FileOperationKind::Link),
            Self::Invalid => None,
        }
    }

    pub(super) fn cursor_style(self) -> CursorStyle {
        match self {
            Self::Copy => CursorStyle::DragCopy,
            Self::Link => CursorStyle::DragLink,
            Self::Invalid => CursorStyle::OperationNotAllowed,
            Self::Move => CursorStyle::Arrow,
        }
    }
}

impl DropPathIdentity {
    fn new(path: PathBuf) -> Self {
        let canonical = fs::canonicalize(&path).ok();
        Self {
            lexical: path,
            canonical,
        }
    }

    fn matches(&self, path: &Path, canonical_path: Option<&Path>) -> bool {
        match (&self.canonical, canonical_path) {
            (Some(source), Some(target)) => source == target,
            _ => self.lexical == path,
        }
    }
}

impl DirectoryPathIndex {
    fn new(paths: impl IntoIterator<Item = PathBuf>) -> Self {
        let mut index = Self::default();
        for path in paths {
            index.lexical.insert(path.clone());
            if let Ok(canonical) = fs::canonicalize(&path) {
                index.canonical.insert(canonical);
            } else {
                index.lexical_without_canonical.insert(path);
            }
        }
        index
    }

    fn contains_same_or_ancestor(&self, path: &Path, canonical_path: Option<&Path>) -> bool {
        match canonical_path {
            Some(canonical_path) => {
                path_or_ancestor_is_in(canonical_path, &self.canonical)
                    || path_or_ancestor_is_in(path, &self.lexical_without_canonical)
            }
            None => path_or_ancestor_is_in(path, &self.lexical),
        }
    }
}

fn path_or_ancestor_is_in(path: &Path, candidates: &HashSet<PathBuf>) -> bool {
    path.ancestors()
        .any(|ancestor| candidates.contains(ancestor))
}

impl InternalDragSourceFacts {
    fn new(paths: &[PathBuf], directory_paths: Vec<PathBuf>, source_dir: &Path) -> Self {
        Self {
            selected_paths: paths.iter().cloned().collect(),
            directory_paths,
            source_dir: source_dir.to_path_buf(),
            volume_probe_paths: source_volume_probe_paths(paths, source_dir),
            analysis: OnceLock::new(),
            cached_target_facts: Mutex::new(HashMap::new()),
            #[cfg(test)]
            target_fact_computations: AtomicUsize::new(0),
            #[cfg(test)]
            volume_key_computations: AtomicUsize::new(0),
        }
    }

    fn analysis(&self) -> &ResolvedInternalDragSourceFacts {
        self.analysis.get_or_init(|| {
            #[cfg(test)]
            self.volume_key_computations.fetch_add(1, Ordering::Relaxed);
            ResolvedInternalDragSourceFacts {
                directory_paths: DirectoryPathIndex::new(self.directory_paths.clone()),
                source_dir: DropPathIdentity::new(self.source_dir.clone()),
                volume_keys: self
                    .volume_probe_paths
                    .iter()
                    .filter_map(|source| path_volume_key(source))
                    .collect(),
            }
        })
    }

    fn target_key(
        destination: &DropDestination,
        current_directory: &Path,
    ) -> InternalDropTargetKey {
        InternalDropTargetKey {
            destination: destination.clone(),
            current_directory: current_directory.to_path_buf(),
        }
    }

    fn cached_target_facts(
        &self,
        destination: &DropDestination,
        current_directory: &Path,
    ) -> Option<InternalDropTargetFacts> {
        let key = Self::target_key(destination, current_directory);
        let cache = self
            .cached_target_facts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match cache.get(&key) {
            Some(CachedTargetFactsState::Ready(facts)) => Some(facts.clone()),
            Some(CachedTargetFactsState::Pending) | None => None,
        }
    }

    fn mark_target_facts_pending(
        &self,
        destination: &DropDestination,
        current_directory: &Path,
    ) -> bool {
        let key = Self::target_key(destination, current_directory);
        let mut cache = self
            .cached_target_facts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.contains_key(&key) {
            false
        } else {
            cache.insert(key, CachedTargetFactsState::Pending);
            true
        }
    }

    fn store_target_facts(
        &self,
        destination: &DropDestination,
        current_directory: &Path,
        facts: InternalDropTargetFacts,
    ) {
        let key = Self::target_key(destination, current_directory);
        let mut cache = self
            .cached_target_facts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.insert(key, CachedTargetFactsState::Ready(facts));
    }
}

fn source_volume_probe_paths(paths: &[PathBuf], source_dir: &Path) -> Vec<PathBuf> {
    let mut parents = paths
        .iter()
        .map(|path| {
            path.parent()
                .filter(|parent| !parent.as_os_str().is_empty())
                .unwrap_or(source_dir)
                .to_path_buf()
        })
        .collect::<HashSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    parents.sort();
    parents
}

impl DraggedEntries {
    fn new(entries: Vec<&FileEntry>, source_dir: PathBuf) -> Option<Self> {
        let first = entries.first()?;
        let display_name = if super::trash::is_item(&first.path) {
            first.name.clone()
        } else {
            path_display_name(&first.path)
        };
        let count = entries.len();
        let folder_count = entries
            .iter()
            .filter(|entry| entry.is_directory_like())
            .count();
        let file_count = count - folder_count;
        let directory_paths: Vec<PathBuf> = entries
            .iter()
            .filter(|entry| entry.sorts_as_directory())
            .map(|entry| entry.path.clone())
            .collect();
        let paths: Vec<PathBuf> = entries
            .into_iter()
            .map(|entry| entry.path.clone())
            .collect();
        let source_facts = Arc::new(InternalDragSourceFacts::new(
            &paths,
            directory_paths,
            &source_dir,
        ));

        let payload = if paths.iter().all(|path| super::trash::is_item(path)) {
            ExplorerDragPayload::Bin(super::trash::ids(&paths))
        } else {
            ExplorerDragPayload::Files
        };
        Some(Self {
            payload,
            paths,
            source_dir,
            display_name,
            count,
            folder_count,
            file_count,
            source_facts,
        })
    }

    pub(super) fn external_paths(&self) -> gpui::ExternalPaths {
        if matches!(self.payload, ExplorerDragPayload::Bin(_)) {
            return gpui::ExternalPaths::internal();
        }
        if self.paths.iter().any(|path| {
            super::trash::is_item(path)
                || super::media::is_media(path)
                || super::remote_fs::is_remote(path)
                || crate::explorer::portable_devices::is_portable_path(path)
        }) {
            return gpui::ExternalPaths::new(Vec::new());
        }
        gpui::ExternalPaths::with_operations(
            self.paths.clone(),
            gpui::ExternalPathDragOperations::COPY_MOVE_LINK,
        )
    }

    fn compute_drop_target_facts(
        &self,
        destination: &DropDestination,
        current_directory: &Path,
    ) -> InternalDropTargetFacts {
        #[cfg(test)]
        self.source_facts
            .target_fact_computations
            .fetch_add(1, Ordering::Relaxed);

        let source_analysis = self.source_facts.analysis();
        let destination_item = destination.item_path(current_directory);
        let resolved_destination = destination.resolve(current_directory);
        internal_drop_target_facts(
            &destination_item,
            &resolved_destination,
            self,
            source_analysis,
        )
    }

    fn resolution_from_target_facts(
        &self,
        facts: &InternalDropTargetFacts,
        modifiers: Modifiers,
    ) -> DraggedValueDropResolution {
        let validity = if facts.base_valid {
            drop_target_validity_for_same_source_destination(
                facts.same_source_destination,
                modifiers,
            )
        } else {
            DropTargetValidity {
                valid: false,
                explicit_operation_required: false,
            }
        };
        let source_analysis = self.source_facts.analysis();
        DraggedValueDropResolution {
            resolved: resolve_drop_operation_for_internal_facts(
                modifiers,
                validity.valid,
                source_analysis,
                facts.destination_volume_key.as_deref(),
            ),
            explicit_operation_required: validity.explicit_operation_required,
        }
    }

    fn resolve_drop(
        &self,
        destination: &DropDestination,
        current_directory: &Path,
        modifiers: Modifiers,
    ) -> DraggedValueDropResolution {
        if let Some(facts) = self
            .source_facts
            .cached_target_facts(destination, current_directory)
        {
            return self.resolution_from_target_facts(&facts, modifiers);
        }

        let facts = self.compute_drop_target_facts(destination, current_directory);
        self.source_facts
            .store_target_facts(destination, current_directory, facts.clone());
        self.resolution_from_target_facts(&facts, modifiers)
    }

    fn provisional_drop_resolution(
        &self,
        destination: &DropDestination,
        current_directory: &Path,
        modifiers: Modifiers,
    ) -> DraggedValueDropResolution {
        if let Some(facts) = self
            .source_facts
            .cached_target_facts(destination, current_directory)
        {
            return self.resolution_from_target_facts(&facts, modifiers);
        }

        let destination_item = destination.item_path(current_directory);
        let resolved_destination = destination.resolve(current_directory);
        let validity = provisional_internal_drop_target_validity(
            &destination_item,
            &resolved_destination,
            self,
            modifiers,
        );
        DraggedValueDropResolution {
            resolved: resolve_provisional_internal_drop_operation(
                modifiers,
                validity.valid,
                &self.source_facts.volume_probe_paths,
                &resolved_destination,
            ),
            explicit_operation_required: validity.explicit_operation_required,
        }
    }

    fn drop_should_copy_by_default(
        source_analysis: &ResolvedInternalDragSourceFacts,
        destination_key: Option<&str>,
    ) -> bool {
        let Some(destination_key) = destination_key else {
            return false;
        };
        source_analysis
            .volume_keys
            .iter()
            .any(|source| source.as_str() != destination_key)
    }

    #[cfg(test)]
    fn test_target_fact_computations(&self) -> usize {
        self.source_facts
            .target_fact_computations
            .load(Ordering::Relaxed)
    }

    #[cfg(test)]
    fn test_volume_key_computations(&self) -> usize {
        self.source_facts
            .volume_key_computations
            .load(Ordering::Relaxed)
    }

    #[cfg(test)]
    fn test_source_analysis_initialized(&self) -> bool {
        self.source_facts.analysis.get().is_some()
    }

    #[cfg(test)]
    fn test_source_volume_probe_count(&self) -> usize {
        self.source_facts.volume_probe_paths.len()
    }

    #[cfg(test)]
    fn test_from_parts(
        paths: Vec<PathBuf>,
        source_dir: PathBuf,
        display_name: &str,
        folder_count: usize,
    ) -> Self {
        let count = paths.len();
        let directory_paths = paths.iter().filter(|path| path.is_dir()).cloned().collect();
        let source_facts = Arc::new(InternalDragSourceFacts::new(
            &paths,
            directory_paths,
            &source_dir,
        ));
        let payload = if paths.iter().all(|path| super::trash::is_item(path)) {
            ExplorerDragPayload::Bin(super::trash::ids(&paths))
        } else {
            ExplorerDragPayload::Files
        };
        Self {
            payload,
            paths,
            source_dir,
            display_name: display_name.to_owned(),
            count,
            folder_count,
            file_count: count - folder_count,
            source_facts,
        }
    }
}

impl ExplorerView {
    fn drop_resolution_for_value(
        &self,
        dragged_value: &dyn Any,
        destination: &DropDestination,
        modifiers: Modifiers,
    ) -> DraggedValueDropResolution {
        let resolved_destination = destination.resolve(&self.path);
        if let Some(dragged) = dragged_value.downcast_ref::<DraggedEntries>()
            && dragged.paths.iter().any(|p| super::trash::is_item(p))
        {
            return DraggedValueDropResolution {
                resolved: if !modifiers.control
                    && !modifiers.alt
                    && super::trash::local_destination(&resolved_destination)
                {
                    ResolvedDrop::Move
                } else {
                    ResolvedDrop::Invalid
                },
                explicit_operation_required: false,
            };
        }
        resolve_dragged_value_drop(
            dragged_value,
            destination,
            &self.path,
            &resolved_destination,
            modifiers,
        )
    }

    pub(super) fn dragged_entries_for_index(&self, ix: usize) -> Option<DraggedEntries> {
        self.entries.get(ix)?;
        if !self.entry_is_selected(ix) {
            return None;
        }

        #[cfg(test)]
        self.drag_payload_build_count
            .set(self.drag_payload_build_count.get() + 1);
        let entries = self
            .selection
            .selected_indices
            .iter()
            .filter_map(|ix| self.entries.get(*ix))
            .collect();
        DraggedEntries::new(entries, self.path.clone())
    }

    pub(super) fn dragged_entry_for_index(&self, ix: usize) -> Option<DraggedEntries> {
        let entry = self.entries.get(ix)?;
        #[cfg(test)]
        self.drag_payload_build_count
            .set(self.drag_payload_build_count.get() + 1);
        DraggedEntries::new(vec![entry], self.path.clone())
    }

    pub(super) fn can_start_item_drag_for_index(&self, ix: usize) -> bool {
        !self.is_sidebar_group_view()
            && !crate::explorer::archive_fs::is_archive_path(&self.path)
            && self.mouse_selection_drag.is_none()
            && self.entries.get(ix).is_some()
            && self.entry_is_selected(ix)
    }

    pub(super) fn can_start_individual_item_drag_for_index(&self, ix: usize) -> bool {
        !self.is_sidebar_group_view()
            && !crate::explorer::archive_fs::is_archive_path(&self.path)
            && self.mouse_selection_drag.is_none()
            && self.entries.get(ix).is_some()
            && !self.entry_is_selected(ix)
    }

    pub(super) fn begin_individual_item_drag(&mut self, dragged: &DraggedEntries) {
        self.mouse_down_entry_selection = None;
        self.cancel_mouse_selection_drag();
        self.restore_selection_from_paths(&dragged.paths);
    }

    #[cfg(test)]
    pub(super) fn test_dragged_entries_for_index(&self, ix: usize) -> Option<DraggedEntries> {
        self.dragged_entries_for_index(ix)
    }

    #[cfg(test)]
    pub(super) fn test_dragged_entry_for_index(&self, ix: usize) -> Option<DraggedEntries> {
        self.dragged_entry_for_index(ix)
    }

    #[cfg(test)]
    pub(super) fn test_drag_payload_build_count(&self) -> usize {
        self.drag_payload_build_count.get()
    }

    pub(super) fn can_drop_value(
        &self,
        dragged_value: &dyn Any,
        destination: &DropDestination,
        modifiers: Modifiers,
    ) -> bool {
        if self.is_sidebar_group_view() || !ExplorerFs::new().can_mutate(&self.path) {
            return false;
        }
        self.drop_resolution_for_value(dragged_value, destination, modifiers)
            .resolved
            .operation()
            .is_some()
    }

    pub(super) fn can_drop_value_nonblocking(
        &self,
        dragged_value: &dyn Any,
        destination: &DropDestination,
        modifiers: Modifiers,
    ) -> bool {
        #[cfg(test)]
        self.drop_predicate_evaluation_count
            .set(self.drop_predicate_evaluation_count.get() + 1);
        if self.is_sidebar_group_view() || !ExplorerFs::new().can_mutate(&self.path) {
            return false;
        }
        if dragged_value
            .downcast_ref::<DraggedEntries>()
            .is_some_and(|d| d.paths.iter().any(|p| super::trash::is_item(p)))
        {
            return self.can_drop_value(dragged_value, destination, modifiers);
        }
        if let Some(dragged) = dragged_value.downcast_ref::<DraggedEntries>() {
            return dragged
                .provisional_drop_resolution(destination, &self.path, modifiers)
                .resolved
                .operation()
                .is_some();
        }

        dragged_value
            .downcast_ref::<gpui::ExternalPaths>()
            .is_some_and(|payload| {
                self.external_drop_resolution(payload, destination, modifiers)
                    .resolved
                    .operation()
                    .is_some()
            })
    }

    pub(super) fn can_trash_drop_value(&self, dragged_value: &dyn Any) -> bool {
        if let Some(dragged) = dragged_value.downcast_ref::<DraggedEntries>() {
            return !dragged.paths.is_empty()
                && dragged.paths.iter().all(|p| {
                    !super::media::is_media(p)
                        && !super::trash::is_item(p)
                        && !super::trash::is_root(p)
                });
        }

        dragged_value
            .downcast_ref::<gpui::ExternalPaths>()
            .is_some_and(|paths| !paths.paths().is_empty())
    }

    #[cfg(test)]
    pub(super) fn drop_indicator_for_value(
        &self,
        dragged_value: &dyn Any,
        destination: &DropDestination,
        modifiers: Modifiers,
        mouse_position: Point<Pixels>,
    ) -> Option<DropIndicator> {
        let resolution = self.drop_resolution_for_value(dragged_value, destination, modifiers);
        self.drop_indicator_from_resolution(destination, resolution, mouse_position)
    }

    pub(super) fn drop_feedback_for_value(
        &self,
        dragged_value: &dyn Any,
        destination: &DropDestination,
        modifiers: Modifiers,
        mouse_position: Point<Pixels>,
    ) -> (CursorStyle, Option<DropIndicator>) {
        if self.is_sidebar_group_view() || !ExplorerFs::new().can_mutate(&self.path) {
            return (CursorStyle::OperationNotAllowed, None);
        }
        let resolution = self.drop_resolution_for_value(dragged_value, destination, modifiers);
        let cursor = resolution.resolved.cursor_style();
        let indicator =
            self.drop_indicator_from_resolution(destination, resolution, mouse_position);
        (cursor, indicator)
    }

    fn external_drop_resolution(
        &self,
        payload: &gpui::ExternalPaths,
        destination: &DropDestination,
        modifiers: Modifiers,
    ) -> DraggedValueDropResolution {
        let target = destination.resolve(&self.path);
        let facts = self
            .external_drop_hover
            .facts(payload, destination, &self.path);
        let paths = payload.paths();
        let mutable = !super::archive_fs::is_archive_path(&target)
            && !super::trash::is_root(&target)
            && !super::trash::is_item(&target);
        if !payload.urls().is_empty() {
            let resolved = if mutable
                && !super::remote_fs::is_remote(&target)
                && !super::portable_devices::is_portable_path(&target)
                && facts.is_none_or(|facts| facts.valid)
            {
                ResolvedDrop::Link
            } else {
                ResolvedDrop::Invalid
            };
            return DraggedValueDropResolution {
                resolved,
                explicit_operation_required: false,
            };
        }
        let valid = mutable
            && !paths.is_empty()
            && facts.map_or_else(
                || {
                    !paths.iter().any(|source| {
                        super::filesystem::path_is_same_or_descendant(&target, source)
                    })
                },
                |facts| facts.valid,
            );
        let same_directory = facts.map_or_else(
            || {
                paths.iter().all(|source| {
                    source.parent().is_some_and(|parent| {
                        super::filesystem::path_is_same_or_descendant(parent, &target)
                            && super::filesystem::path_is_same_or_descendant(&target, parent)
                    })
                })
            },
            |facts| facts.same_directory,
        );
        let validity = drop_target_validity_for_same_source_destination(same_directory, modifiers);
        let valid = valid && validity.valid;
        let resolved = match facts {
            Some(facts) => {
                resolve_drop_operation_with_default(modifiers, valid, || facts.copy_by_default)
            }
            None => resolve_provisional_internal_drop_operation(modifiers, valid, paths, &target),
        };
        let resolved = if super::portable_devices::is_portable_path(&target)
            && resolved == ResolvedDrop::Link
        {
            ResolvedDrop::Invalid
        } else {
            resolved
        };
        DraggedValueDropResolution {
            resolved,
            explicit_operation_required: validity.explicit_operation_required,
        }
    }

    pub(super) fn request_external_drop_feedback(
        &mut self,
        payload: &gpui::ExternalPaths,
        destination: &DropDestination,
        modifiers: Modifiers,
        mouse_position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> (CursorStyle, Option<DropIndicator>) {
        if self.is_sidebar_group_view() {
            return (CursorStyle::OperationNotAllowed, None);
        }
        let state = &mut self.external_drop_hover;
        if state.facts(payload, destination, &self.path).is_none()
            && !state
                .running
                .as_ref()
                .is_some_and(|request| request.matches(payload, destination, &self.path))
        {
            state.pending = Some(ExternalDropRequest {
                payload: payload.clone(),
                destination: destination.clone(),
                directory: self.path.clone(),
            });
            self.start_external_drop_probe(cx);
        } else {
            state.pending = None;
        }
        let resolution = self.external_drop_resolution(payload, destination, modifiers);
        (
            resolution.resolved.cursor_style(),
            self.drop_indicator_from_resolution(destination, resolution, mouse_position),
        )
    }

    fn start_external_drop_probe(&mut self, cx: &mut Context<Self>) {
        if self.external_drop_hover.running.is_some() {
            return;
        }
        let Some(request) = self.external_drop_hover.pending.take() else {
            return;
        };
        self.external_drop_hover.running = Some(request.clone());
        cx.spawn(async move |this, cx| {
            let (request, facts) = cx
                .background_executor()
                .spawn(async move {
                    let target = request.destination.resolve(&request.directory);
                    let paths = normalize_external_drop_paths(request.payload.paths());
                    let valid = if request.payload.urls().is_empty() {
                        !paths.is_empty()
                            && drop_destination_is_dir(&target)
                            && !destination_is_dragged_directory_or_descendant(&target, &paths)
                    } else {
                        url_drop_target_valid(&target)
                    };
                    let facts = ExternalDropFacts {
                        valid,
                        same_directory: valid
                            && destination_contains_all_external_path_sources(
                                &request.destination,
                                &request.directory,
                                &target,
                                &paths,
                            ),
                        copy_by_default: valid && drop_should_copy_by_default(&paths, &target),
                        #[cfg(target_os = "windows")]
                        winscp_source: if valid {
                            super::windows_shell::prepare_winscp_drop_source(&paths)
                        } else {
                            None
                        },
                    };
                    (request, facts)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                view.external_drop_hover.running = None;
                if view.path == request.directory {
                    view.external_drop_hover.cached = Some((request, facts));
                    cx.notify();
                }
                view.start_external_drop_probe(cx);
            });
        })
        .detach();
    }

    pub(super) fn request_internal_drop_feedback(
        &mut self,
        dragged: &DraggedEntries,
        destination: &DropDestination,
        modifiers: Modifiers,
        mouse_position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> (CursorStyle, Option<DropIndicator>) {
        if self.is_sidebar_group_view() {
            return (CursorStyle::OperationNotAllowed, None);
        }
        if dragged.paths.iter().any(|p| super::trash::is_item(p)) {
            return self.drop_feedback_for_value(dragged, destination, modifiers, mouse_position);
        }
        let current_directory = self.path.clone();
        let provisional =
            dragged.provisional_drop_resolution(destination, &current_directory, modifiers);

        if dragged
            .source_facts
            .mark_target_facts_pending(destination, &current_directory)
        {
            let dragged = dragged.clone();
            let destination = destination.clone();
            cx.spawn(async move |this, cx| {
                let resolver_dragged = dragged.clone();
                let resolver_destination = destination.clone();
                let resolver_current_directory = current_directory.clone();
                let facts = cx
                    .background_executor()
                    .spawn(async move {
                        resolver_dragged.compute_drop_target_facts(
                            &resolver_destination,
                            &resolver_current_directory,
                        )
                    })
                    .await;
                dragged
                    .source_facts
                    .store_target_facts(&destination, &current_directory, facts);
                let _ = this.update(cx, |_, cx| cx.notify());
            })
            .detach();
        }

        let cursor = provisional.resolved.cursor_style();
        let indicator =
            self.drop_indicator_from_resolution(destination, provisional, mouse_position);
        (cursor, indicator)
    }

    fn drop_indicator_from_resolution(
        &self,
        destination: &DropDestination,
        resolution: DraggedValueDropResolution,
        mouse_position: Point<Pixels>,
    ) -> Option<DropIndicator> {
        let operation = resolution.resolved.operation()?;

        Some(DropIndicator {
            operation,
            target_label: drop_target_display_name(destination, &self.path),
            mouse_position,
            explicit_operation_required: resolution.explicit_operation_required,
        })
    }

    pub(super) fn clear_drop_indicator(&mut self) -> bool {
        self.active_drop_indicator.take().is_some()
    }

    pub(super) fn clear_stale_drop_indicator(&mut self, mouse_position: Point<Pixels>) -> bool {
        let Some(indicator) = &self.active_drop_indicator else {
            return false;
        };

        if indicator.mouse_position == mouse_position {
            false
        } else {
            self.active_drop_indicator = None;
            true
        }
    }

    pub(super) fn update_drop_indicator_modifiers(&mut self, modifiers: Modifiers) -> bool {
        let Some(indicator) = self.active_drop_indicator.as_mut() else {
            return false;
        };

        let Some(operation) = resolve_drop_operation(modifiers, true).operation() else {
            self.active_drop_indicator = None;
            return true;
        };

        if indicator.explicit_operation_required && operation == FileOperationKind::Move {
            self.active_drop_indicator = None;
            true
        } else if indicator.operation == operation {
            false
        } else {
            indicator.operation = operation;
            true
        }
    }

    #[cfg(test)]
    pub(super) fn drop_internal_entries(
        &mut self,
        dragged: &DraggedEntries,
        destination: DropDestination,
        modifiers: Modifiers,
    ) {
        let destination_item = destination.item_path(&self.path);
        let resolved_destination = destination.resolve(&self.path);
        let source_analysis = dragged.source_facts.analysis();
        let validity = internal_drop_target_validity(
            &destination_item,
            &resolved_destination,
            dragged,
            source_analysis,
            modifiers,
        );
        if !validity.valid {
            return;
        }

        self.perform_file_drop(&dragged.paths, &resolved_destination, modifiers);
    }

    pub(super) fn drop_internal_entries_and_open_dialog(
        &mut self,
        dragged: &DraggedEntries,
        destination: DropDestination,
        modifiers: Modifiers,
        cx: &mut Context<Self>,
    ) {
        if self.is_sidebar_group_view() {
            return;
        }
        let resolved_destination = destination.resolve(&self.path);
        if super::media::is_media(&resolved_destination) {
            return;
        }
        if dragged.paths.iter().any(|p| super::media::is_media(p)) {
            if !modifiers.alt && !modifiers.shift {
                self.start_media_copy(dragged.paths.clone(), resolved_destination, cx);
            }
            return;
        }
        if let ExplorerDragPayload::Bin(ids) = &dragged.payload {
            if !modifiers.control
                && !modifiers.alt
                && super::trash::local_destination(&resolved_destination)
            {
                self.prepare_bin_recovery(
                    super::trash::RecoveryRequest {
                        ids: ids.clone(),
                        directory: Some(resolved_destination),
                    },
                    cx,
                );
            } else {
                self.set_error_notice("Recover items by moving them into a local folder.");
            }
            return;
        }
        if super::remote_fs::is_remote(&resolved_destination)
            || dragged.paths.iter().any(|p| super::remote_fs::is_remote(p))
        {
            if modifiers.alt {
                self.set_error_notice("Remote shortcut drops are not supported.".to_owned());
                return;
            }
            self.start_native_transfer(
                dragged.paths.clone(),
                resolved_destination,
                modifiers.shift && !modifiers.control,
                cx,
            );
            return;
        }
        if crate::explorer::portable_devices::is_portable_path(&resolved_destination)
            || dragged
                .paths
                .iter()
                .any(|path| crate::explorer::portable_devices::is_portable_path(path))
        {
            let operation = resolve_drop_operation_for_paths(
                modifiers,
                drop_destination_is_dir(&resolved_destination),
                &dragged.paths,
                &resolved_destination,
            );
            if operation == ResolvedDrop::Link {
                self.set_error_notice("Portable devices do not support links.".to_owned());
                return;
            }
            if matches!(operation, ResolvedDrop::Copy | ResolvedDrop::Move) {
                self.start_portable_transfer(
                    dragged.paths.clone(),
                    resolved_destination,
                    operation == ResolvedDrop::Move,
                    cx,
                );
            }
            return;
        }

        let dragged = dragged.clone();
        let current_directory = self.path.clone();
        self.queue_file_operation(
            "Transferring",
            dragged.paths.clone(),
            resolved_destination,
            move |_, _| {
                prepare_internal_file_drop(&dragged, &destination, &current_directory, modifiers)
                    .unwrap_or_else(|| Err("This drop target is no longer valid.".into()))
            },
            cx,
        );
    }

    #[cfg(test)]
    pub(super) fn drop_external_paths(
        &mut self,
        paths: &[PathBuf],
        destination: DropDestination,
        modifiers: Modifiers,
    ) {
        let paths = normalize_external_drop_paths(paths);
        if paths.is_empty() {
            return;
        }

        let resolved_destination = destination.resolve(&self.path);
        let validity = external_drop_target_validity(
            &destination,
            &self.path,
            &resolved_destination,
            &paths,
            modifiers,
        );
        if !validity.valid {
            return;
        }

        self.perform_file_drop(&paths, &resolved_destination, modifiers);
    }

    pub(super) fn drop_external_payload_and_open_dialog(
        &mut self,
        payload: &gpui::ExternalPaths,
        destination: DropDestination,
        modifiers: Modifiers,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !payload.urls().is_empty() {
            let Some(actions) = payload
                .urls()
                .iter()
                .map(|url| super::clipboard::url_action(&url.url, url.title.clone()))
                .collect::<Option<Vec<_>>>()
            else {
                return;
            };
            let target = destination.resolve(&self.path);
            self.apply_url_actions(actions, target, cx);
            // URL sources must never be deleted, including when Shift is held.
            #[cfg(target_os = "windows")]
            window.complete_external_paths_drop(1);
        }
        if !payload.paths().is_empty() {
            let modifiers = if payload.urls().is_empty() {
                modifiers
            } else {
                Modifiers {
                    control: true,
                    shift: false,
                    alt: false,
                    ..modifiers
                }
            };
            self.drop_external_payload_paths(payload, destination, modifiers, window, cx);
        }
    }

    pub(super) fn drop_external_paths_and_open_dialog(
        &mut self,
        paths: &[PathBuf],
        destination: DropDestination,
        modifiers: Modifiers,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.drop_external_payload_paths(
            &gpui::ExternalPaths::new(paths.iter().cloned()),
            destination,
            modifiers,
            window,
            cx,
        );
    }

    fn drop_external_payload_paths(
        &mut self,
        payload: &gpui::ExternalPaths,
        destination: DropDestination,
        modifiers: Modifiers,
        #[cfg_attr(not(target_os = "windows"), allow(unused_variables))] window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.is_sidebar_group_view()
            || super::media::is_media(&destination.resolve(&self.path))
            || payload.paths().is_empty()
        {
            return;
        }
        let directory = self.path.clone();
        #[cfg(target_os = "windows")]
        {
            let facts = self
                .external_drop_hover
                .facts(payload, &destination, &directory);
            let source = facts.and_then(|facts| facts.winscp_source.as_deref());
            match super::windows_shell::complete_winscp_drop(
                payload.paths(),
                &destination.resolve(&directory),
                source,
                !self.has_active_mutating_operation(),
            ) {
                super::windows_shell::WinScpDropBridgeResult::Committed => {
                    window.complete_external_paths_drop(0);
                    return;
                }
                super::windows_shell::WinScpDropBridgeResult::FailedBeforeCommit => {
                    self.set_error_notice(
                        "Could not complete the WinSCP drop. Try dropping the item again."
                            .to_owned(),
                    );
                    window.complete_external_paths_drop(0);
                    return;
                }
                super::windows_shell::WinScpDropBridgeResult::NotApplicable => {}
            }
        }

        let paths = payload.paths().to_vec();
        let target = destination.resolve(&directory);
        if !super::remote_fs::is_remote(&target)
            && !super::portable_devices::is_portable_path(&target)
        {
            self.queue_file_operation(
                "Transferring",
                paths,
                target,
                move |sources, _| match prepare_external_drop(
                    sources.to_vec(),
                    destination.clone(),
                    directory.clone(),
                    modifiers,
                )? {
                    ExternalDrop::Local(job) => Ok(job),
                    _ => Err("The drop destination changed.".into()),
                },
                cx,
            );
            return;
        }
        self.queue_external_drop(
            async move { prepare_external_drop(paths, destination, directory, modifiers) },
            cx,
        );
    }

    fn queue_external_drop(
        &mut self,
        prepare: impl Future<Output = Result<ExternalDrop, String>> + Send + 'static,
        cx: &mut Context<Self>,
    ) {
        let owner = cx.entity();
        cx.spawn(async move |this, cx| {
            let result = cx.background_executor().spawn(prepare).await;
            let _ = this.update(cx, |view, cx| {
                match result {
                    Ok(ExternalDrop::NativeTransfer {
                        paths,
                        destination,
                        move_sources,
                    }) => {
                        view.start_native_transfer(paths, destination, move_sources, cx);
                    }
                    Ok(ExternalDrop::PortableTransfer {
                        paths,
                        destination,
                        move_sources,
                    }) => {
                        view.start_portable_transfer(paths, destination, move_sources, cx);
                    }
                    Ok(ExternalDrop::Local(_)) => {
                        view.set_error_notice("The drop destination changed.")
                    }
                    Err(error) => view.set_error_notice(error),
                }
                cx.notify();
            });
            drop(owner);
        })
        .detach();
    }

    #[cfg(test)]
    fn perform_file_drop(&mut self, paths: &[PathBuf], destination: &Path, modifiers: Modifiers) {
        match resolve_drop_operation_for_paths(modifiers, destination.is_dir(), paths, destination)
        {
            ResolvedDrop::Move => {
                self.handle_file_command_result(move_paths_to_directory(paths, destination));
            }
            ResolvedDrop::Copy => {
                self.handle_file_command_result(copy_paths_to_directory_with_copy_names(
                    paths,
                    destination,
                ));
            }
            ResolvedDrop::Link => {
                self.handle_file_command_result(create_links_to_directory(paths, destination));
            }
            ResolvedDrop::Invalid => {
                self.set_error_notice("This drop target is not valid.".to_owned());
            }
        }
    }
}

fn prepare_external_drop(
    paths: Vec<PathBuf>,
    destination: DropDestination,
    directory: PathBuf,
    modifiers: Modifiers,
) -> Result<ExternalDrop, String> {
    let paths = normalize_external_drop_paths(&paths);
    let target = destination.resolve(&directory);
    let invalid = || "This drop target is no longer available or is not valid.".to_owned();
    if paths.is_empty() || super::media::is_media(&target) {
        return Err(invalid());
    }
    if super::remote_fs::is_remote(&target) {
        if !super::remote_fs::cached_is_dir(&target).unwrap_or(false)
            && !super::remote_fs::metadata(&target).is_ok_and(|metadata| metadata.is_dir())
        {
            return Err(invalid());
        }
        return Ok(ExternalDrop::NativeTransfer {
            paths,
            destination: target,
            move_sources: modifiers.shift && !modifiers.control,
        });
    }
    if !external_drop_target_validity(&destination, &directory, &target, &paths, modifiers).valid {
        return Err(invalid());
    }
    let operation = resolve_drop_operation_for_paths(modifiers, true, &paths, &target);
    if super::portable_devices::is_portable_path(&target) {
        if operation == ResolvedDrop::Link {
            return Err("Portable devices do not support links.".to_owned());
        }
        return Ok(ExternalDrop::PortableTransfer {
            paths,
            destination: target,
            move_sources: operation == ResolvedDrop::Move,
        });
    }
    match operation {
        ResolvedDrop::Move => prepare_move_paths_to_directory(&paths, &target),
        ResolvedDrop::Copy => prepare_copy_paths_to_directory_with_copy_names(&paths, &target),
        ResolvedDrop::Link => prepare_create_links_to_directory(&paths, &target),
        ResolvedDrop::Invalid => Err("This drop target is not valid.".to_owned()),
    }
    .map(ExternalDrop::Local)
}

fn prepare_internal_file_drop(
    dragged: &DraggedEntries,
    destination: &DropDestination,
    current_directory: &Path,
    modifiers: Modifiers,
) -> Option<Result<PreparedFileOperation, String>> {
    let destination_item = destination.item_path(current_directory);
    let resolved_destination = destination.resolve(current_directory);
    let source_analysis = dragged.source_facts.analysis();
    let validity = internal_drop_target_validity(
        &destination_item,
        &resolved_destination,
        dragged,
        source_analysis,
        modifiers,
    );
    if !validity.valid {
        return None;
    }

    Some(
        match resolve_drop_operation_for_internal_drag(
            modifiers,
            true,
            source_analysis,
            &resolved_destination,
        ) {
            ResolvedDrop::Move => {
                prepare_move_paths_to_directory(&dragged.paths, &resolved_destination)
            }
            ResolvedDrop::Copy => prepare_copy_paths_to_directory_with_copy_names(
                &dragged.paths,
                &resolved_destination,
            ),
            ResolvedDrop::Link => {
                prepare_create_links_to_directory(&dragged.paths, &resolved_destination)
            }
            ResolvedDrop::Invalid => return None,
        },
    )
}

pub(super) fn resolve_drop_operation(modifiers: Modifiers, valid_target: bool) -> ResolvedDrop {
    resolve_drop_operation_for_paths(modifiers, valid_target, &[], Path::new(""))
}

pub(super) fn resolve_drop_operation_for_paths(
    modifiers: Modifiers,
    valid_target: bool,
    source_paths: &[PathBuf],
    destination: &Path,
) -> ResolvedDrop {
    resolve_drop_operation_with_default(modifiers, valid_target, || {
        drop_should_copy_by_default(source_paths, destination)
    })
}

fn resolve_drop_operation_with_default(
    modifiers: Modifiers,
    valid_target: bool,
    should_copy: impl FnOnce() -> bool,
) -> ResolvedDrop {
    if !valid_target {
        return ResolvedDrop::Invalid;
    }

    if modifiers.alt || (modifiers.secondary() && modifiers.shift) {
        return ResolvedDrop::Link;
    }

    if modifiers.secondary() {
        ResolvedDrop::Copy
    } else if modifiers.shift {
        ResolvedDrop::Move
    } else if should_copy() {
        ResolvedDrop::Copy
    } else {
        ResolvedDrop::Move
    }
}

fn resolve_drop_operation_for_internal_drag(
    modifiers: Modifiers,
    valid_target: bool,
    source_analysis: &ResolvedInternalDragSourceFacts,
    destination: &Path,
) -> ResolvedDrop {
    let destination_key = path_volume_key(destination);
    resolve_drop_operation_for_internal_facts(
        modifiers,
        valid_target,
        source_analysis,
        destination_key.as_deref(),
    )
}

fn resolve_drop_operation_for_internal_facts(
    modifiers: Modifiers,
    valid_target: bool,
    source_analysis: &ResolvedInternalDragSourceFacts,
    destination_volume_key: Option<&str>,
) -> ResolvedDrop {
    if !valid_target {
        return ResolvedDrop::Invalid;
    }

    if modifiers.alt || (modifiers.secondary() && modifiers.shift) {
        return ResolvedDrop::Link;
    }

    if modifiers.secondary() {
        ResolvedDrop::Copy
    } else if modifiers.shift {
        ResolvedDrop::Move
    } else if DraggedEntries::drop_should_copy_by_default(source_analysis, destination_volume_key) {
        ResolvedDrop::Copy
    } else {
        ResolvedDrop::Move
    }
}

fn resolve_provisional_internal_drop_operation(
    modifiers: Modifiers,
    valid_target: bool,
    source_volume_paths: &[PathBuf],
    destination: &Path,
) -> ResolvedDrop {
    if !valid_target {
        return ResolvedDrop::Invalid;
    }

    if modifiers.alt || (modifiers.secondary() && modifiers.shift) {
        return ResolvedDrop::Link;
    }
    if modifiers.secondary() {
        return ResolvedDrop::Copy;
    }
    if modifiers.shift {
        return ResolvedDrop::Move;
    }

    #[cfg(windows)]
    if provisional_drop_crosses_windows_volume(source_volume_paths, destination) {
        return ResolvedDrop::Copy;
    }

    ResolvedDrop::Move
}

#[cfg(windows)]
fn provisional_drop_crosses_windows_volume(source_paths: &[PathBuf], destination: &Path) -> bool {
    let Some(destination_key) = lexical_windows_volume_key(destination) else {
        return false;
    };
    source_paths.iter().any(|source| {
        lexical_windows_volume_key(source).is_some_and(|source_key| source_key != destination_key)
    })
}

#[cfg(windows)]
fn lexical_windows_volume_key(path: &Path) -> Option<String> {
    use std::path::{Component, Prefix};

    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };
    Some(match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            char::from(letter).to_ascii_uppercase().to_string()
        }
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!(
            r"\\{}\{}",
            server.to_string_lossy().to_ascii_lowercase(),
            share.to_string_lossy().to_ascii_lowercase()
        ),
        _ => prefix.as_os_str().to_string_lossy().to_ascii_lowercase(),
    })
}

fn resolve_dragged_value_drop(
    dragged_value: &dyn Any,
    destination_kind: &DropDestination,
    current_directory: &Path,
    destination: &Path,
    modifiers: Modifiers,
) -> DraggedValueDropResolution {
    if let Some(dragged) = dragged_value.downcast_ref::<DraggedEntries>() {
        return dragged.resolve_drop(destination_kind, current_directory, modifiers);
    }

    if let Some(paths) = dragged_value.downcast_ref::<gpui::ExternalPaths>() {
        if !paths.urls().is_empty() {
            let valid = url_drop_target_valid(destination)
                && paths
                    .urls()
                    .iter()
                    .all(|url| super::clipboard::url_action(&url.url, url.title.clone()).is_some());
            return DraggedValueDropResolution {
                resolved: if valid {
                    ResolvedDrop::Link
                } else {
                    ResolvedDrop::Invalid
                },
                explicit_operation_required: false,
            };
        }
        let paths = normalize_external_drop_paths(paths.paths());
        let validity = external_drop_target_validity(
            destination_kind,
            current_directory,
            destination,
            &paths,
            modifiers,
        );
        return DraggedValueDropResolution {
            resolved: resolve_drop_operation_for_paths(
                modifiers,
                validity.valid,
                &paths,
                destination,
            ),
            explicit_operation_required: validity.explicit_operation_required,
        };
    }

    DraggedValueDropResolution {
        resolved: resolve_drop_operation_for_paths(modifiers, false, &[], destination),
        explicit_operation_required: false,
    }
}

fn url_drop_target_valid(destination: &Path) -> bool {
    destination.is_dir()
        && !super::remote_fs::is_remote(destination)
        && !super::archive_fs::is_archive_path(destination)
        && !super::portable_devices::is_portable_path(destination)
        && ExplorerFs::new().can_mutate(destination)
}

fn normalize_external_drop_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths
        .iter()
        .filter_map(|path| {
            fs::canonicalize(path)
                .ok()
                .or_else(|| path.exists().then(|| path.clone()))
        })
        .collect()
}

fn drop_should_copy_by_default(source_paths: &[PathBuf], destination: &Path) -> bool {
    !source_paths.is_empty()
        && source_paths
            .iter()
            .any(|source| !paths_are_on_same_volume(source, destination))
}

fn internal_drop_target_validity(
    destination_item: &Path,
    resolved_destination: &Path,
    dragged: &DraggedEntries,
    source_analysis: &ResolvedInternalDragSourceFacts,
    modifiers: Modifiers,
) -> DropTargetValidity {
    if crate::explorer::portable_devices::is_portable_path(resolved_destination)
        && (modifiers.alt || (modifiers.secondary() && modifiers.shift))
    {
        return DropTargetValidity {
            valid: false,
            explicit_operation_required: false,
        };
    }
    let facts = internal_drop_target_facts(
        destination_item,
        resolved_destination,
        dragged,
        source_analysis,
    );
    if !facts.base_valid {
        return DropTargetValidity {
            valid: false,
            explicit_operation_required: false,
        };
    }

    drop_target_validity_for_same_source_destination(facts.same_source_destination, modifiers)
}

fn internal_drop_target_facts(
    destination_item: &Path,
    resolved_destination: &Path,
    dragged: &DraggedEntries,
    source_analysis: &ResolvedInternalDragSourceFacts,
) -> InternalDropTargetFacts {
    if !drop_destination_is_dir(resolved_destination) {
        return InternalDropTargetFacts {
            base_valid: false,
            same_source_destination: false,
            destination_volume_key: None,
        };
    }

    let canonical_destination = fs::canonicalize(resolved_destination).ok();
    if dragged
        .source_facts
        .selected_paths
        .contains(destination_item)
        || source_analysis
            .directory_paths
            .contains_same_or_ancestor(resolved_destination, canonical_destination.as_deref())
    {
        return InternalDropTargetFacts {
            base_valid: false,
            same_source_destination: false,
            destination_volume_key: None,
        };
    }

    let same_source_destination = source_analysis
        .source_dir
        .matches(resolved_destination, canonical_destination.as_deref());
    InternalDropTargetFacts {
        base_valid: true,
        same_source_destination,
        destination_volume_key: path_volume_key(resolved_destination),
    }
}

fn provisional_internal_drop_target_validity(
    destination_item: &Path,
    resolved_destination: &Path,
    dragged: &DraggedEntries,
    modifiers: Modifiers,
) -> DropTargetValidity {
    if crate::explorer::portable_devices::is_portable_path(resolved_destination)
        && (modifiers.alt || (modifiers.secondary() && modifiers.shift))
    {
        return DropTargetValidity {
            valid: false,
            explicit_operation_required: false,
        };
    }
    if dragged
        .source_facts
        .selected_paths
        .contains(destination_item)
        || dragged
            .source_facts
            .directory_paths
            .iter()
            .any(|path| resolved_destination.starts_with(path))
    {
        return DropTargetValidity {
            valid: false,
            explicit_operation_required: false,
        };
    }

    drop_target_validity_for_same_source_destination(
        dragged.source_facts.source_dir == resolved_destination,
        modifiers,
    )
}

fn external_drop_target_validity(
    destination: &DropDestination,
    current_directory: &Path,
    resolved_destination: &Path,
    paths: &[PathBuf],
    modifiers: Modifiers,
) -> DropTargetValidity {
    if crate::explorer::portable_devices::is_portable_path(resolved_destination)
        && (modifiers.alt || (modifiers.secondary() && modifiers.shift))
    {
        return DropTargetValidity {
            valid: false,
            explicit_operation_required: false,
        };
    }
    if !drop_destination_is_dir(resolved_destination)
        || paths.is_empty()
        || destination_is_dragged_directory_or_descendant(resolved_destination, paths)
    {
        return DropTargetValidity {
            valid: false,
            explicit_operation_required: false,
        };
    }

    let same_source_destination = destination_contains_all_external_path_sources(
        destination,
        current_directory,
        resolved_destination,
        paths,
    );
    drop_target_validity_for_same_source_destination(same_source_destination, modifiers)
}

fn drop_destination_is_dir(path: &Path) -> bool {
    ExplorerFs::new().is_dir(path).unwrap_or(false)
        && (!crate::explorer::portable_devices::is_portable_path(path)
            || crate::explorer::portable_devices::capabilities(path).can_upload)
}

fn drop_target_validity_for_same_source_destination(
    same_source_destination: bool,
    modifiers: Modifiers,
) -> DropTargetValidity {
    let explicit_operation_required =
        same_source_destination && same_source_destination_explicit_operation_requested(modifiers);

    DropTargetValidity {
        valid: !same_source_destination || explicit_operation_required,
        explicit_operation_required,
    }
}

fn same_source_destination_explicit_operation_requested(modifiers: Modifiers) -> bool {
    matches!(
        resolve_drop_operation(modifiers, true),
        ResolvedDrop::Copy | ResolvedDrop::Link
    )
}

fn destination_contains_all_external_path_sources(
    destination: &DropDestination,
    current_directory: &Path,
    resolved_destination: &Path,
    paths: &[PathBuf],
) -> bool {
    let target_directory = match destination {
        DropDestination::CurrentDirectory => current_directory,
        DropDestination::Directory { .. } => resolved_destination,
    };

    !paths.is_empty()
        && paths.iter().all(|path| {
            path.parent()
                .is_some_and(|parent| paths_match_for_drop(parent, target_directory))
        })
}

fn destination_is_dragged_directory_or_descendant(destination: &Path, sources: &[PathBuf]) -> bool {
    sources
        .iter()
        .any(|source| source.is_dir() && path_is_same_or_descendant(destination, source))
}

fn path_is_same_or_descendant(path: &Path, ancestor: &Path) -> bool {
    match (fs::canonicalize(path), fs::canonicalize(ancestor)) {
        (Ok(path), Ok(ancestor)) => path.starts_with(ancestor),
        _ => path.starts_with(ancestor),
    }
}

fn paths_match_for_drop(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn path_display_name(path: &Path) -> String {
    path.file_name()
        .and_then(OsStr::to_str)
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

fn drop_target_display_name(destination: &DropDestination, current_directory: &Path) -> String {
    path_display_name(&destination.item_path(current_directory))
}

fn drag_preview_label(dragged: &DraggedEntries) -> String {
    if dragged.count == 1 {
        return dragged.display_name.clone();
    }

    let mut parts = Vec::new();
    if dragged.folder_count > 0 {
        parts.push(count_label(dragged.folder_count, "folder", "folders"));
    }
    if dragged.file_count > 0 {
        parts.push(count_label(dragged.file_count, "file", "files"));
    }
    parts.join(", ")
}

fn count_label(count: usize, singular: &str, plural: &str) -> String {
    let name = if count == 1 { singular } else { plural };
    format!("{count} {name}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::{
        constants::ROW_HEIGHT,
        entry::{DirectoryLinkKind, FileEntry, ShellShortcutTargetKind},
        selection::SelectionModifiers,
        test_support::{TempDir, selected_names, test_view_entity_at_path, test_view_with_entries},
    };
    use std::fs;

    fn shortcut_path(directory: &Path, source_name: &str, copy_number: usize) -> PathBuf {
        let suffix = if copy_number == 1 {
            " - Shortcut".to_owned()
        } else {
            format!(" - Shortcut ({copy_number})")
        };

        #[cfg(target_os = "windows")]
        {
            directory.join(format!("{source_name}{suffix}.lnk"))
        }

        #[cfg(not(target_os = "windows"))]
        {
            directory.join(format!("{source_name}{suffix}"))
        }
    }

    fn shortcut_exists(path: &Path) -> bool {
        fs::symlink_metadata(path).is_ok()
    }

    #[gpui::test]
    fn parked_drop_rejects_a_destination_removed_before_prepare(cx: &mut gpui::TestAppContext) {
        use futures::channel::oneshot;
        use gpui::AppContext as _;

        let temp = crate::explorer::test_support::TempDir::new();
        let origin = temp.path().to_path_buf();
        let source = origin.join("source.txt");
        let target = origin.join("target");
        std::fs::write(&source, b"data").unwrap();
        std::fs::create_dir(&target).unwrap();
        let (view, cx) =
            crate::explorer::test_support::test_view_entity_at_path(cx, origin.clone());
        let (release, gate) = oneshot::channel();

        let drop_source = source.clone();
        let drop_target = target.clone();
        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.queue_external_drop(
                    async move {
                        gate.await.unwrap();
                        prepare_external_drop(
                            vec![drop_source],
                            DropDestination::Directory {
                                item_path: drop_target.clone(),
                                target_path: drop_target,
                            },
                            origin,
                            Modifiers::default(),
                        )
                    },
                    cx,
                )
            })
        });
        cx.run_until_parked();
        cx.update(|_, app| view.update(app, |view, _| view.set_info_notice("Still responsive")));
        cx.read_entity(&view, |view, _| assert!(view.operation_notice.is_some()));
        std::fs::remove_dir(&target).unwrap();

        release.send(()).unwrap();
        cx.run_until_parked();
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.transfer_count, 0);
            assert!(view.operation_notice.is_some());
        });
        assert!(source.is_file());
        assert!(!target.exists());
    }

    #[test]
    fn modifiers_resolve_drag_operation() {
        assert_eq!(
            resolve_drop_operation(Modifiers::default(), true),
            ResolvedDrop::Move
        );
        assert_eq!(
            resolve_drop_operation(
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                true,
            ),
            ResolvedDrop::Move
        );
        assert_eq!(
            resolve_drop_operation(
                Modifiers {
                    control: true,
                    platform: cfg!(target_os = "macos"),
                    ..Modifiers::default()
                },
                true,
            ),
            ResolvedDrop::Copy
        );
        assert_eq!(
            resolve_drop_operation(
                Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
                true,
            ),
            ResolvedDrop::Link
        );
        assert_eq!(
            resolve_drop_operation(
                Modifiers {
                    control: true,
                    platform: cfg!(target_os = "macos"),
                    shift: true,
                    ..Modifiers::default()
                },
                true,
            ),
            ResolvedDrop::Link
        );
        assert_eq!(
            resolve_drop_operation(Modifiers::default(), false),
            ResolvedDrop::Invalid
        );
    }

    #[test]
    fn source_aware_drop_defaults_to_move_on_same_volume() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"data").expect("create source");
        fs::create_dir(&destination).expect("create destination");

        assert_eq!(
            resolve_drop_operation_for_paths(
                Modifiers::default(),
                true,
                std::slice::from_ref(&source),
                &destination,
            ),
            ResolvedDrop::Move
        );
    }

    #[cfg(windows)]
    #[test]
    fn source_aware_drop_defaults_to_copy_across_windows_volumes() {
        assert_eq!(
            resolve_drop_operation_for_paths(
                Modifiers::default(),
                true,
                &[PathBuf::from(r"C:\source\file.txt")],
                Path::new(r"D:\destination"),
            ),
            ResolvedDrop::Copy
        );
    }

    #[test]
    fn shift_forces_move_even_when_default_would_copy() {
        assert_eq!(
            resolve_drop_operation_for_paths(
                Modifiers {
                    shift: true,
                    ..Modifiers::default()
                },
                true,
                &[PathBuf::from(r"C:\source\file.txt")],
                Path::new(r"D:\destination"),
            ),
            ResolvedDrop::Move
        );
    }

    #[test]
    fn url_drops_offer_link_feedback_for_folders_and_reject_invalid_urls() {
        let temp = TempDir::new();
        let target = temp.path().join("target");
        fs::create_dir(&target).unwrap();
        let view = ExplorerView::new(temp.path().to_owned());
        let payload = gpui::ExternalPaths::from_uri_list("https://example.com/").unwrap();
        let destination = DropDestination::Directory {
            item_path: target.clone(),
            target_path: target,
        };
        let indicator = view
            .drop_indicator_for_value(
                &payload,
                &destination,
                Modifiers::default(),
                gpui::point(px(1.0), px(1.0)),
            )
            .unwrap();
        assert_eq!(indicator.operation, FileOperationKind::Link);
        assert!(!view.can_trash_drop_value(&payload));
        let unsupported = gpui::ExternalPaths::from_uri_list("mailto:a@example.com").unwrap();
        assert!(!view.can_drop_value(&unsupported, &destination, Modifiers::default()));
    }

    #[test]
    fn external_paths_constructor_preserves_paths() {
        let paths = vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")];
        let external_paths = gpui::ExternalPaths::new(paths.clone());

        assert_eq!(external_paths.paths(), paths.as_slice());
    }

    #[test]
    fn file_row_drop_target_is_current_directory() {
        let entry = FileEntry::test("file.txt", false, Some(1), None);

        assert_eq!(
            row_drop_destination_for_entry(&entry),
            DropDestination::CurrentDirectory
        );
    }

    #[test]
    fn directory_row_drop_target_is_directory() {
        let entry = FileEntry::test("folder", true, None, None);

        assert_eq!(
            row_drop_destination_for_entry(&entry),
            DropDestination::Directory {
                item_path: PathBuf::from("folder"),
                target_path: PathBuf::from("folder"),
            }
        );
    }

    #[test]
    fn directory_link_row_drop_target_is_directory() {
        let target = PathBuf::from("target");
        let entry = FileEntry::test_directory_link(
            "shortcut",
            DirectoryLinkKind::ShellShortcut {
                target: target.clone(),
                target_kind: ShellShortcutTargetKind::Directory,
            },
        );

        assert_eq!(
            row_drop_destination_for_entry(&entry),
            DropDestination::Directory {
                item_path: PathBuf::from("shortcut"),
                target_path: target,
            }
        );
    }

    #[test]
    fn selected_row_drag_includes_current_selection() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);
        view.select_single_index(0);
        view.apply_click_selection(
            2,
            SelectionModifiers {
                toggle: true,
                extend: false,
            },
        );

        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        assert_eq!(
            dragged.paths,
            vec![PathBuf::from("a.txt"), PathBuf::from("c.txt")]
        );
        assert_eq!(dragged.source_dir, PathBuf::from("selection"));
        assert_eq!(dragged.display_name, "a.txt");
        assert_eq!(dragged.count, 2);
        assert_eq!(dragged.folder_count, 0);
        assert_eq!(dragged.file_count, 2);
        assert_eq!(drag_preview_label(&dragged), "2 files");
        assert_eq!(selected_names(&view), vec!["a.txt", "c.txt"]);
    }

    #[test]
    fn drag_payload_defers_filesystem_source_analysis() {
        let temp = TempDir::new();
        let selected = temp.path().join("selected");
        let destination = temp.path().join("destination");
        fs::create_dir(&selected).expect("create selected directory");
        fs::create_dir(&destination).expect("create destination directory");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&selected);
        let selected_index = view
            .entries
            .iter()
            .position(|entry| entry.path == selected)
            .expect("selected entry");
        let dragged = view
            .test_dragged_entries_for_index(selected_index)
            .expect("drag payload");

        assert!(!dragged.test_source_analysis_initialized());
        assert_eq!(dragged.test_volume_key_computations(), 0);

        let provisional = dragged.provisional_drop_resolution(
            &DropDestination::Directory {
                item_path: destination.clone(),
                target_path: destination,
            },
            temp.path(),
            Modifiers::default(),
        );
        assert_eq!(provisional.resolved, ResolvedDrop::Move);
        assert!(!dragged.test_source_analysis_initialized());
        assert_eq!(dragged.test_volume_key_computations(), 0);
    }

    #[test]
    fn source_volume_analysis_deduplicates_files_by_parent_directory() {
        let source_dir = PathBuf::from("remote");
        let paths = (0..512)
            .map(|ix| source_dir.join(format!("file-{ix:03}.txt")))
            .collect::<Vec<_>>();
        let dragged = DraggedEntries::test_from_parts(paths, source_dir, "file-000.txt", 0);

        assert_eq!(dragged.test_source_volume_probe_count(), 1);
    }

    #[test]
    fn source_volume_analysis_keeps_one_probe_per_distinct_parent() {
        let paths = vec![
            PathBuf::from("first/a.txt"),
            PathBuf::from("first/b.txt"),
            PathBuf::from("second/c.txt"),
        ];
        let dragged =
            DraggedEntries::test_from_parts(paths, PathBuf::from("search-root"), "a.txt", 0);

        assert_eq!(dragged.test_source_volume_probe_count(), 2);
    }

    #[gpui::test]
    fn internal_drop_feedback_resolves_source_analysis_in_background(
        cx: &mut gpui::TestAppContext,
    ) {
        let temp = TempDir::new();
        let source = temp.path().join("source.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"source").expect("create source file");
        fs::create_dir(&destination).expect("create destination directory");
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.run_until_parked();

        let dragged = cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.select_single_path(&source);
                let source_index = view
                    .entries
                    .iter()
                    .position(|entry| entry.path == source)
                    .expect("source entry");
                let dragged = view
                    .test_dragged_entries_for_index(source_index)
                    .expect("drag payload");
                let (cursor, indicator) = view.request_internal_drop_feedback(
                    &dragged,
                    &DropDestination::Directory {
                        item_path: destination.clone(),
                        target_path: destination.clone(),
                    },
                    Modifiers::default(),
                    gpui::point(px(10.0), px(10.0)),
                    cx,
                );
                assert_eq!(cursor, CursorStyle::Arrow);
                assert_eq!(indicator.unwrap().operation, FileOperationKind::Move);
                assert!(!dragged.test_source_analysis_initialized());
                dragged
            })
        });

        cx.run_until_parked();

        assert!(dragged.test_source_analysis_initialized());
        assert_eq!(dragged.test_volume_key_computations(), 1);
        assert_eq!(dragged.test_target_fact_computations(), 1);
        assert!(
            dragged
                .source_facts
                .cached_target_facts(
                    &DropDestination::Directory {
                        item_path: destination.clone(),
                        target_path: destination.clone(),
                    },
                    temp.path(),
                )
                .is_some()
        );

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let (cursor, indicator) = view.request_internal_drop_feedback(
                    &dragged,
                    &DropDestination::Directory {
                        item_path: destination.clone(),
                        target_path: destination.clone(),
                    },
                    Modifiers::secondary_key(),
                    gpui::point(px(10.0), px(10.0)),
                    cx,
                );
                assert_eq!(cursor, CursorStyle::DragCopy);
                assert_eq!(indicator.unwrap().operation, FileOperationKind::Copy);
            });
        });
        cx.run_until_parked();
        assert_eq!(dragged.test_target_fact_computations(), 1);
    }

    #[test]
    fn unselected_row_drag_has_no_dnd_payload() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);
        view.select_single_index(0);

        let dragged = view.test_dragged_entries_for_index(1);

        assert!(dragged.is_none());
        assert!(!view.can_start_item_drag_for_index(1));
        assert_eq!(selected_names(&view), vec!["a.txt"]);
    }

    #[test]
    fn unselected_individual_row_drag_payload_uses_only_that_row() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);
        view.select_single_index(0);

        let dragged = view
            .test_dragged_entry_for_index(1)
            .expect("individual dragged row");

        assert_eq!(dragged.paths, vec![PathBuf::from("b.txt")]);
        assert_eq!(dragged.source_dir, PathBuf::from("selection"));
        assert_eq!(dragged.display_name, "b.txt");
        assert_eq!(dragged.count, 1);
        assert_eq!(dragged.folder_count, 0);
        assert_eq!(dragged.file_count, 1);
        assert_eq!(selected_names(&view), vec!["a.txt"]);
    }

    #[test]
    fn unselected_individual_row_drag_can_start_without_mutating_selection() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);
        view.select_single_index(0);

        assert!(view.can_start_individual_item_drag_for_index(1));
        assert_eq!(selected_names(&view), vec!["a.txt"]);
    }

    #[test]
    fn individual_row_drag_replaces_existing_selection_with_dragged_row() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);
        view.select_single_index(0);
        let dragged = view
            .test_dragged_entry_for_index(1)
            .expect("individual dragged row");

        view.begin_individual_item_drag(&dragged);

        assert_eq!(selected_names(&view), vec!["b.txt"]);
    }

    #[test]
    fn selected_row_does_not_use_individual_drag_payload() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt"]);
        view.select_single_index(0);

        assert!(!view.can_start_individual_item_drag_for_index(0));
        assert!(view.can_start_item_drag_for_index(0));
    }

    #[test]
    fn selected_row_can_start_item_drag_without_rubber_band() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt"]);
        view.select_single_index(0);

        assert!(view.can_start_item_drag_for_index(0));
    }

    #[test]
    fn selected_row_cannot_start_item_drag_while_rubber_band_exists() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt"]);
        view.select_single_index(0);
        view.begin_mouse_selection_drag(
            gpui::MouseButton::Left,
            gpui::point(px(1.0), px(1.0)),
            SelectionModifiers::default(),
        );

        assert!(view.test_dragged_entries_for_index(0).is_some());
        assert!(!view.can_start_item_drag_for_index(0));
    }

    #[test]
    fn unselected_file_row_starts_rubber_band_instead_of_dnd_payload() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt"]);
        view.select_single_index(0);

        assert!(view.test_dragged_entries_for_index(1).is_none());
        assert!(!view.can_start_item_drag_for_index(1));

        assert!(view.begin_mouse_selection_drag_for_intent(
            gpui::MouseButton::Left,
            gpui::point(px(1.0), px(ROW_HEIGHT + 1.0)),
            gpui::size(px(800.0), px(100.0)),
            SelectionModifiers::default(),
        ));

        assert!(view.mouse_selection_drag.is_some());
        assert!(!view.can_start_item_drag_for_index(0));
        assert!(selected_names(&view).is_empty());
    }

    #[test]
    fn unselected_folder_row_starts_rubber_band_instead_of_dnd_payload() {
        let mut view = test_view_with_entries(&[]);
        view.entries = vec![
            FileEntry::test("folder", true, None, None),
            FileEntry::test("file.txt", false, Some(1), None),
        ];
        view.select_single_index(1);

        assert!(view.test_dragged_entries_for_index(0).is_none());
        assert!(!view.can_start_item_drag_for_index(0));

        assert!(view.begin_mouse_selection_drag_for_intent(
            gpui::MouseButton::Left,
            gpui::point(px(1.0), px(1.0)),
            gpui::size(px(800.0), px(100.0)),
            SelectionModifiers::default(),
        ));

        assert!(view.mouse_selection_drag.is_some());
        assert!(!view.can_start_item_drag_for_index(1));
        assert!(selected_names(&view).is_empty());
    }

    #[test]
    fn selected_single_row_drag_produces_payload() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt"]);
        view.select_single_index(1);

        let dragged = view.test_dragged_entries_for_index(1).expect("dragged row");

        assert_eq!(dragged.paths, vec![PathBuf::from("b.txt")]);
        assert_eq!(dragged.display_name, "b.txt");
        assert_eq!(dragged.count, 1);
        assert_eq!(dragged.folder_count, 0);
        assert_eq!(dragged.file_count, 1);
        assert_eq!(drag_preview_label(&dragged), "b.txt");
    }

    #[test]
    fn selected_single_folder_drag_preview_uses_folder_name() {
        let mut view = test_view_with_entries(&[]);
        view.entries = vec![
            FileEntry::test("folder", true, None, None),
            FileEntry::test("file.txt", false, Some(1), None),
        ];
        view.select_single_index(0);

        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        assert_eq!(dragged.paths, vec![PathBuf::from("folder")]);
        assert_eq!(dragged.display_name, "folder");
        assert_eq!(dragged.count, 1);
        assert_eq!(dragged.folder_count, 1);
        assert_eq!(dragged.file_count, 0);
        assert_eq!(drag_preview_label(&dragged), "folder");
    }

    #[test]
    fn multi_file_drag_preview_counts_files() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);
        view.select_all_entries();

        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        assert_eq!(
            dragged.paths,
            vec![
                PathBuf::from("a.txt"),
                PathBuf::from("b.txt"),
                PathBuf::from("c.txt")
            ]
        );
        assert_eq!(dragged.count, 3);
        assert_eq!(dragged.folder_count, 0);
        assert_eq!(dragged.file_count, 3);
        assert_eq!(drag_preview_label(&dragged), "3 files");
    }

    #[test]
    fn multi_folder_drag_preview_counts_folders() {
        let mut view = test_view_with_entries(&[]);
        view.entries = vec![
            FileEntry::test("folder-a", true, None, None),
            FileEntry::test("folder-b", true, None, None),
            FileEntry::test("folder-c", true, None, None),
            FileEntry::test("folder-d", true, None, None),
        ];
        view.select_all_entries();

        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        assert_eq!(dragged.count, 4);
        assert_eq!(dragged.folder_count, 4);
        assert_eq!(dragged.file_count, 0);
        assert_eq!(drag_preview_label(&dragged), "4 folders");
    }

    #[test]
    fn mixed_multi_selection_drag_preview_counts_folders_and_files() {
        let mut view = test_view_with_entries(&[]);
        view.entries = vec![
            FileEntry::test("folder", true, None, None),
            FileEntry::test("file.txt", false, Some(1), None),
        ];
        view.select_all_entries();

        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        assert_eq!(
            dragged.paths,
            vec![PathBuf::from("folder"), PathBuf::from("file.txt")]
        );
        assert_eq!(dragged.count, 2);
        assert_eq!(dragged.folder_count, 1);
        assert_eq!(dragged.file_count, 1);
        assert_eq!(drag_preview_label(&dragged), "1 folder, 1 file");
    }

    #[test]
    fn every_selected_row_drag_uses_same_multi_selection_payload() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);
        view.select_single_index(0);
        view.apply_click_selection(
            2,
            SelectionModifiers {
                toggle: true,
                extend: false,
            },
        );

        let first_drag = view.test_dragged_entries_for_index(0).expect("first row");
        let second_drag = view
            .test_dragged_entries_for_index(2)
            .expect("second selected row");

        assert_eq!(
            first_drag.paths,
            vec![PathBuf::from("a.txt"), PathBuf::from("c.txt")]
        );
        assert_eq!(second_drag.paths, first_drag.paths);
        assert_eq!(second_drag.source_dir, first_drag.source_dir);
        assert_eq!(second_drag.count, first_drag.count);
        assert_eq!(second_drag.folder_count, first_drag.folder_count);
        assert_eq!(second_drag.file_count, first_drag.file_count);
    }

    #[test]
    fn selected_row_drag_exports_all_selected_paths_for_native_drag() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);
        view.select_single_index(0);
        view.apply_click_selection(
            2,
            SelectionModifiers {
                toggle: true,
                extend: false,
            },
        );

        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");
        let external_paths = dragged.external_paths();

        assert_eq!(
            external_paths.paths(),
            &[PathBuf::from("a.txt"), PathBuf::from("c.txt")]
        );
        assert!(external_paths.operations().copy());
        assert!(external_paths.operations().move_());
        assert!(external_paths.operations().link());
    }

    #[test]
    fn portable_drag_keeps_internal_entries_without_exporting_native_paths() {
        let path = crate::explorer::portable_devices::virtual_root()
            .join("device-1")
            .join("storage-g1-1")
            .join("object-1-photo.jpg");
        let dragged = DraggedEntries::test_from_parts(
            vec![path.clone()],
            path.parent().unwrap().to_path_buf(),
            "photo.jpg",
            0,
        );

        assert_eq!(dragged.paths, vec![path]);
        assert!(dragged.external_paths().paths().is_empty());
    }

    #[test]
    fn unselected_row_drag_exports_only_that_item_for_native_drag() {
        let mut view = test_view_with_entries(&["a.txt", "b.txt", "c.txt"]);
        view.select_single_index(0);

        let dragged = view.test_dragged_entry_for_index(2).expect("dragged row");
        let external_paths = dragged.external_paths();

        assert_eq!(external_paths.paths(), &[PathBuf::from("c.txt")]);
        assert!(external_paths.operations().copy());
        assert!(external_paths.operations().move_());
        assert!(external_paths.operations().link());
    }

    #[test]
    fn large_icon_item_drag_exports_item_path_for_native_drag() {
        let view = test_view_with_entries(&["a.txt", "b.txt"]);

        let dragged = view.test_dragged_entry_for_index(1).expect("dragged item");
        let external_paths = dragged.external_paths();

        assert_eq!(external_paths.paths(), &[PathBuf::from("b.txt")]);
        assert!(external_paths.operations().copy());
        assert!(external_paths.operations().move_());
        assert!(external_paths.operations().link());
    }

    #[test]
    fn drag_preview_origin_centers_preview_on_cursor_offset() {
        let cursor_offset = gpui::point(px(120.0), px(32.0));

        let origin = drag_preview_origin(cursor_offset);

        assert_eq!(origin.0, 120.0 - (DRAG_PREVIEW_WIDTH / 2.0));
    }

    #[test]
    fn drag_preview_origin_overlaps_cursor_offset() {
        let cursor_offset = gpui::point(px(120.0), px(32.0));

        let origin = drag_preview_origin(cursor_offset);

        assert_eq!(
            origin.1,
            32.0 - DRAG_PREVIEW_HEIGHT + DRAG_PREVIEW_CURSOR_OVERLAP
        );
    }

    #[test]
    fn drag_preview_text_width_subtracts_horizontal_padding() {
        assert_eq!(
            drag_preview_text_width(),
            DRAG_PREVIEW_WIDTH - (DRAG_PREVIEW_HORIZONTAL_PADDING * 2.0)
        );
    }

    #[test]
    fn default_drop_indicator_uses_move_operation() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let target = temp.path().join("target");
        fs::write(&source, b"data").expect("create source");
        fs::create_dir(&target).expect("create target folder");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&source);
        let ix = view
            .entries
            .iter()
            .position(|entry| entry.path == source)
            .expect("source entry");
        let dragged = view
            .test_dragged_entries_for_index(ix)
            .expect("dragged row");

        let indicator = view
            .drop_indicator_for_value(
                &dragged,
                &DropDestination::Directory {
                    item_path: target.clone(),
                    target_path: target,
                },
                Modifiers::default(),
                gpui::point(px(32.0), px(48.0)),
            )
            .expect("drop indicator");

        assert_eq!(indicator.operation, FileOperationKind::Move);
        assert_eq!(indicator.target_label, "target");
    }

    #[test]
    fn secondary_modifier_drop_indicator_uses_copy_operation() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let target = temp.path().join("target");
        fs::write(&source, b"data").expect("create source");
        fs::create_dir(&target).expect("create target folder");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&source);
        let ix = view
            .entries
            .iter()
            .position(|entry| entry.path == source)
            .expect("source entry");
        let dragged = view
            .test_dragged_entries_for_index(ix)
            .expect("dragged row");

        let indicator = view
            .drop_indicator_for_value(
                &dragged,
                &DropDestination::Directory {
                    item_path: target.clone(),
                    target_path: target,
                },
                Modifiers::secondary_key(),
                gpui::point(px(32.0), px(48.0)),
            )
            .expect("drop indicator");

        assert_eq!(indicator.operation, FileOperationKind::Copy);
        assert_eq!(indicator.target_label, "target");
    }

    #[test]
    fn alt_modifier_drop_indicator_uses_link_operation() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let target = temp.path().join("target");
        fs::write(&source, b"data").expect("create source");
        fs::create_dir(&target).expect("create target folder");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&source);
        let ix = view
            .entries
            .iter()
            .position(|entry| entry.path == source)
            .expect("source entry");
        let dragged = view
            .test_dragged_entries_for_index(ix)
            .expect("dragged row");

        let indicator = view
            .drop_indicator_for_value(
                &dragged,
                &DropDestination::Directory {
                    item_path: target.clone(),
                    target_path: target,
                },
                Modifiers {
                    alt: true,
                    ..Modifiers::default()
                },
                gpui::point(px(32.0), px(48.0)),
            )
            .expect("drop indicator");

        assert_eq!(indicator.operation, FileOperationKind::Link);
        assert_eq!(indicator.target_label, "target");
    }

    #[test]
    fn repeated_many_item_feedback_reuses_source_and_modifier_independent_target_facts() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        let first_target = temp.path().join("first-target");
        let second_target = temp.path().join("second-target");
        let alternate_current_directory = temp.path().join("alternate-current-directory");
        fs::create_dir(&source_dir).expect("create source folder");
        fs::create_dir(&first_target).expect("create first target folder");
        fs::create_dir(&second_target).expect("create second target folder");
        fs::create_dir(&alternate_current_directory).expect("create alternate current directory");
        let paths = (0..256)
            .map(|ix| {
                let path = source_dir.join(format!("file-{ix:03}.txt"));
                fs::write(&path, b"data").expect("create source file");
                path
            })
            .collect::<Vec<_>>();
        let dragged = DraggedEntries::test_from_parts(paths, source_dir, "file-000.txt", 0);
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        let first_destination = DropDestination::Directory {
            item_path: first_target.clone(),
            target_path: first_target,
        };
        let second_destination = DropDestination::Directory {
            item_path: second_target.clone(),
            target_path: second_target,
        };
        let mouse_position = gpui::point(px(32.0), px(48.0));

        assert!(view.can_drop_value(&dragged, &first_destination, Modifiers::default(),));
        for _ in 0..8 {
            let (cursor, indicator) = view.drop_feedback_for_value(
                &dragged,
                &first_destination,
                Modifiers::default(),
                mouse_position,
            );
            assert_eq!(cursor, CursorStyle::Arrow);
            assert_eq!(indicator.unwrap().operation, FileOperationKind::Move);
        }
        assert_eq!(dragged.test_target_fact_computations(), 1);
        assert_eq!(dragged.test_volume_key_computations(), 1);

        let function_only = Modifiers {
            function: true,
            ..Modifiers::default()
        };
        assert!(view.can_drop_value(&dragged, &first_destination, function_only));
        assert_eq!(dragged.test_target_fact_computations(), 1);

        assert!(view.can_drop_value(&dragged, &first_destination, Modifiers::secondary_key(),));
        assert_eq!(dragged.test_target_fact_computations(), 1);
        assert_eq!(dragged.test_volume_key_computations(), 1);

        assert!(view.can_drop_value(&dragged, &second_destination, Modifiers::default(),));
        assert_eq!(dragged.test_target_fact_computations(), 2);
        assert_eq!(dragged.test_volume_key_computations(), 1);

        view.path = alternate_current_directory;
        assert!(view.can_drop_value(&dragged, &second_destination, Modifiers::default(),));
        assert_eq!(dragged.test_target_fact_computations(), 3);
        assert_eq!(dragged.test_volume_key_computations(), 1);
    }

    #[test]
    fn committed_internal_drop_revalidates_a_removed_target() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        let target = temp.path().join("target");
        fs::create_dir(&source_dir).expect("create source folder");
        fs::create_dir(&target).expect("create target folder");
        let source = source_dir.join("file.txt");
        fs::write(&source, b"data").expect("create source file");
        let dragged =
            DraggedEntries::test_from_parts(vec![source.clone()], source_dir, "file.txt", 0);
        let destination = DropDestination::Directory {
            item_path: target.clone(),
            target_path: target.clone(),
        };
        let mut view = ExplorerView::new(temp.path().to_path_buf());

        assert!(view.can_drop_value(&dragged, &destination, Modifiers::default()));
        assert_eq!(dragged.test_target_fact_computations(), 1);
        fs::remove_dir(&target).expect("remove cached target");

        view.drop_internal_entries(&dragged, destination, Modifiers::default());

        assert_eq!(fs::read(&source).unwrap(), b"data");
        assert!(!target.exists());
    }

    #[gpui::test]
    fn committed_internal_drop_prepares_without_blocking_the_caller(cx: &mut gpui::TestAppContext) {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        let target = temp.path().join("target");
        fs::create_dir(&source_dir).expect("create source folder");
        fs::create_dir(&target).expect("create target folder");
        let source = source_dir.join("file.txt");
        fs::write(&source, b"data").expect("create source file");
        let dragged =
            DraggedEntries::test_from_parts(vec![source.clone()], source_dir, "file.txt", 0);
        let (view, cx) = test_view_entity_at_path(cx, temp.path().to_path_buf());
        cx.run_until_parked();

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.drop_internal_entries_and_open_dialog(
                    &dragged,
                    DropDestination::Directory {
                        item_path: target.clone(),
                        target_path: target.clone(),
                    },
                    Modifiers::default(),
                    cx,
                );
                assert_eq!(view.transfer_count, 1);
                assert!(source.exists());
            });
        });

        cx.run_until_parked();

        assert!(!source.exists());
        assert_eq!(fs::read(target.join("file.txt")).unwrap(), b"data");
        cx.read_entity(&view, |view, _| {
            assert_eq!(view.transfer_count, 0);
        });
    }

    #[test]
    fn active_drop_indicator_updates_operation_when_modifiers_change() {
        let mut view = test_view_with_entries(&["file.txt"]);
        view.active_drop_indicator = Some(DropIndicator {
            operation: FileOperationKind::Move,
            target_label: "target".to_owned(),
            mouse_position: gpui::point(px(32.0), px(48.0)),
            explicit_operation_required: false,
        });

        assert!(view.update_drop_indicator_modifiers(Modifiers::secondary_key()));

        assert_eq!(
            view.active_drop_indicator.as_ref().unwrap().operation,
            FileOperationKind::Copy
        );
    }

    #[test]
    fn copy_required_drop_indicator_clears_when_copy_modifier_is_released() {
        let mut view = test_view_with_entries(&["file.txt"]);
        view.active_drop_indicator = Some(DropIndicator {
            operation: FileOperationKind::Copy,
            target_label: "target".to_owned(),
            mouse_position: gpui::point(px(32.0), px(48.0)),
            explicit_operation_required: true,
        });

        assert!(view.update_drop_indicator_modifiers(Modifiers::default()));

        assert_eq!(view.active_drop_indicator, None);
    }

    #[test]
    fn alt_modifier_updates_active_drop_indicator_to_link() {
        let mut view = test_view_with_entries(&["file.txt"]);
        view.active_drop_indicator = Some(DropIndicator {
            operation: FileOperationKind::Move,
            target_label: "target".to_owned(),
            mouse_position: gpui::point(px(32.0), px(48.0)),
            explicit_operation_required: false,
        });

        assert!(view.update_drop_indicator_modifiers(Modifiers {
            alt: true,
            ..Modifiers::default()
        }));

        assert_eq!(
            view.active_drop_indicator.as_ref().unwrap().operation,
            FileOperationKind::Link
        );
    }

    #[test]
    fn stale_drop_indicator_clears_when_drag_position_changes() {
        let mut view = test_view_with_entries(&["file.txt"]);
        view.active_drop_indicator = Some(DropIndicator {
            operation: FileOperationKind::Move,
            target_label: "target".to_owned(),
            mouse_position: gpui::point(px(32.0), px(48.0)),
            explicit_operation_required: false,
        });

        assert!(view.clear_stale_drop_indicator(gpui::point(px(33.0), px(48.0))));

        assert_eq!(view.active_drop_indicator, None);
    }

    #[test]
    fn current_position_drop_indicator_is_not_stale() {
        let mut view = test_view_with_entries(&["file.txt"]);
        let mouse_position = gpui::point(px(32.0), px(48.0));
        view.active_drop_indicator = Some(DropIndicator {
            operation: FileOperationKind::Move,
            target_label: "target".to_owned(),
            mouse_position,
            explicit_operation_required: false,
        });

        assert!(!view.clear_stale_drop_indicator(mouse_position));

        assert!(view.active_drop_indicator.is_some());
    }

    #[test]
    fn external_drag_exit_clears_active_drop_indicator() {
        let mut view = test_view_with_entries(&["file.txt"]);
        view.active_drop_indicator = Some(DropIndicator {
            operation: FileOperationKind::Copy,
            target_label: "target".to_owned(),
            mouse_position: gpui::point(px(32.0), px(48.0)),
            explicit_operation_required: false,
        });

        assert!(view.clear_drop_indicator());
        assert_eq!(view.active_drop_indicator, None);
        assert!(!view.clear_drop_indicator());
    }

    #[test]
    fn invalid_drop_has_no_drop_indicator() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        fs::create_dir(&folder).expect("create selected folder");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&folder);
        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        assert_eq!(
            view.drop_indicator_for_value(
                &dragged,
                &DropDestination::Directory {
                    item_path: folder.clone(),
                    target_path: folder,
                },
                Modifiers::default(),
                gpui::point(px(32.0), px(48.0)),
            ),
            None
        );
    }

    #[test]
    fn same_folder_current_directory_drop_has_no_indicator() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&source);
        let ix = view
            .entries
            .iter()
            .position(|entry| entry.path == source)
            .expect("source entry");
        let dragged = view
            .test_dragged_entries_for_index(ix)
            .expect("dragged row");

        assert_eq!(
            view.drop_indicator_for_value(
                &dragged,
                &DropDestination::CurrentDirectory,
                Modifiers::default(),
                gpui::point(px(32.0), px(48.0)),
            ),
            None
        );
    }

    #[test]
    fn secondary_modifier_same_folder_current_directory_drop_uses_copy_indicator() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&source);
        let ix = view
            .entries
            .iter()
            .position(|entry| entry.path == source)
            .expect("source entry");
        let dragged = view
            .test_dragged_entries_for_index(ix)
            .expect("dragged row");

        let indicator = view
            .drop_indicator_for_value(
                &dragged,
                &DropDestination::CurrentDirectory,
                Modifiers::secondary_key(),
                gpui::point(px(32.0), px(48.0)),
            )
            .expect("copy drop indicator");

        assert!(view.can_drop_value(
            &dragged,
            &DropDestination::CurrentDirectory,
            Modifiers::secondary_key(),
        ));
        assert_eq!(indicator.operation, FileOperationKind::Copy);
        assert!(indicator.explicit_operation_required);
    }

    #[test]
    fn secondary_modifier_same_folder_current_directory_drop_copies_file() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&source);
        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        view.drop_internal_entries(
            &dragged,
            DropDestination::CurrentDirectory,
            Modifiers::secondary_key(),
        );

        assert_eq!(fs::read(&source).unwrap(), b"data");
        assert_eq!(
            fs::read(temp.path().join("file - Copy.txt")).unwrap(),
            b"data"
        );
    }

    #[test]
    fn secondary_modifier_same_folder_current_directory_drop_copies_folder() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        fs::create_dir(&source).expect("create source folder");
        fs::write(source.join("nested.txt"), b"data").expect("create nested file");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&source);
        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        view.drop_internal_entries(
            &dragged,
            DropDestination::CurrentDirectory,
            Modifiers::secondary_key(),
        );

        let copied = temp.path().join("folder - Copy");
        assert!(source.is_dir());
        assert_eq!(fs::read(copied.join("nested.txt")).unwrap(), b"data");
    }

    #[test]
    fn alt_modifier_same_folder_current_directory_drop_creates_link() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&source);
        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        view.drop_internal_entries(
            &dragged,
            DropDestination::CurrentDirectory,
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
        );

        let shortcut = shortcut_path(temp.path(), "file.txt", 1);
        assert!(source.exists());
        assert!(shortcut_exists(&shortcut));
    }

    #[test]
    fn same_folder_internal_drop_cannot_target_resolved_directory() {
        let temp = TempDir::new();
        let target = temp.path().join("target");
        fs::create_dir(&target).expect("create target folder");
        let source = target.join("file.txt");
        fs::write(&source, b"data").expect("create source");

        let view = ExplorerView::new(temp.path().to_path_buf());
        let dragged = DraggedEntries::test_from_parts(vec![source], target.clone(), "file.txt", 0);
        let destination = DropDestination::Directory {
            item_path: target.clone(),
            target_path: target,
        };

        assert!(!view.can_drop_value(&dragged, &destination, Modifiers::default()));
        assert_eq!(
            view.drop_indicator_for_value(
                &dragged,
                &destination,
                Modifiers::default(),
                gpui::point(px(32.0), px(48.0)),
            ),
            None
        );
    }

    #[test]
    fn secondary_modifier_directory_drop_into_descendant_is_rejected() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let descendant = source.join("child");
        fs::create_dir_all(&descendant).expect("create descendant folder");

        let view = ExplorerView::new(temp.path().to_path_buf());
        let dragged =
            DraggedEntries::test_from_parts(vec![source], temp.path().to_path_buf(), "folder", 1);
        let destination = DropDestination::Directory {
            item_path: descendant.clone(),
            target_path: descendant,
        };

        assert!(!view.can_drop_value(&dragged, &destination, Modifiers::secondary_key(),));
        assert_eq!(
            view.drop_indicator_for_value(
                &dragged,
                &destination,
                Modifiers::secondary_key(),
                gpui::point(px(32.0), px(48.0)),
            ),
            None
        );
    }

    #[test]
    fn cross_folder_internal_drop_can_target_resolved_directory() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        let target = temp.path().join("target");
        fs::create_dir(&source_dir).expect("create source folder");
        fs::create_dir(&target).expect("create target folder");

        let view = ExplorerView::new(temp.path().to_path_buf());
        let dragged = DraggedEntries::test_from_parts(
            vec![source_dir.join("file.txt")],
            source_dir,
            "file.txt",
            0,
        );

        assert!(view.can_drop_value(
            &dragged,
            &DropDestination::Directory {
                item_path: target.clone(),
                target_path: target,
            },
            Modifiers::default(),
        ));
    }

    #[test]
    fn cross_folder_current_directory_drop_indicator_uses_current_folder_name() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        fs::create_dir(&source_dir).expect("create source folder");

        let view = ExplorerView::new(temp.path().to_path_buf());
        let dragged = DraggedEntries::test_from_parts(
            vec![source_dir.join("file.txt")],
            source_dir,
            "file.txt",
            0,
        );

        let indicator = view
            .drop_indicator_for_value(
                &dragged,
                &DropDestination::CurrentDirectory,
                Modifiers::default(),
                gpui::point(px(32.0), px(48.0)),
            )
            .expect("drop indicator");

        assert_eq!(indicator.operation, FileOperationKind::Move);
        assert_eq!(
            indicator.target_label,
            temp.path()
                .file_name()
                .unwrap()
                .to_string_lossy()
                .into_owned()
        );
    }

    #[test]
    fn drop_indicator_origin_uses_mouse_position() {
        let mouse_position = gpui::point(px(120.0), px(32.0));
        let indicator_origin = drop_indicator_origin(mouse_position);

        assert_eq!(indicator_origin.0, 120.0);
    }

    #[test]
    fn drop_indicator_origin_uses_root_space_mouse_position_without_view_offset() {
        let root_space_position = gpui::point(px(120.0), px(68.0));
        let indicator_origin = drop_indicator_origin(root_space_position);

        assert_eq!(indicator_origin.0, 120.0);
        assert_eq!(
            indicator_origin.1,
            drag_preview_origin(root_space_position).1 + DRAG_PREVIEW_HEIGHT - 1.0
        );
    }

    #[test]
    fn drop_indicator_top_overlaps_drag_preview_bottom_by_one_pixel() {
        let mouse_position = gpui::point(px(120.0), px(32.0));
        let drag_origin = drag_preview_origin(mouse_position);
        let indicator_origin = drop_indicator_origin(mouse_position);
        let drag_bottom = drag_origin.1 + DRAG_PREVIEW_HEIGHT;

        assert_eq!(indicator_origin.1, drag_bottom - 1.0);
    }

    #[test]
    fn selected_directory_cannot_be_internal_drop_target() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        fs::create_dir(&folder).expect("create selected folder");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&folder);
        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        assert!(!view.can_drop_value(
            &dragged,
            &DropDestination::Directory {
                item_path: folder.clone(),
                target_path: folder,
            },
            Modifiers::default(),
        ));
    }

    #[test]
    fn same_folder_internal_drop_cannot_target_current_directory() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&source);
        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        assert!(!view.can_drop_value(
            &dragged,
            &DropDestination::CurrentDirectory,
            Modifiers::default(),
        ));
    }

    #[test]
    fn cross_folder_internal_drop_can_target_current_directory() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        fs::create_dir(&source_dir).expect("create source folder");

        let view = ExplorerView::new(temp.path().to_path_buf());
        let dragged = DraggedEntries::test_from_parts(
            vec![source_dir.join("file.txt")],
            source_dir,
            "file.txt",
            0,
        );

        assert!(view.can_drop_value(
            &dragged,
            &DropDestination::CurrentDirectory,
            Modifiers::default(),
        ));
    }

    #[test]
    fn same_folder_external_paths_are_current_directory_sources() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");

        assert!(destination_contains_all_external_path_sources(
            &DropDestination::CurrentDirectory,
            temp.path(),
            temp.path(),
            &[source],
        ));
    }

    #[test]
    fn external_paths_from_other_folder_are_not_current_directory_sources() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        let source = source_dir.join("file.txt");

        assert!(!destination_contains_all_external_path_sources(
            &DropDestination::CurrentDirectory,
            temp.path(),
            temp.path(),
            &[source],
        ));
    }

    #[test]
    fn same_folder_external_paths_are_resolved_directory_sources() {
        let temp = TempDir::new();
        let target = temp.path().join("target");
        fs::create_dir(&target).expect("create target folder");
        let source = target.join("file.txt");

        assert!(destination_contains_all_external_path_sources(
            &DropDestination::Directory {
                item_path: target.clone(),
                target_path: target.clone(),
            },
            temp.path(),
            &target,
            &[source],
        ));
    }

    #[test]
    fn external_paths_from_other_folder_are_not_resolved_directory_sources() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        let target = temp.path().join("target");
        fs::create_dir(&target).expect("create target folder");
        let source = source_dir.join("file.txt");

        assert!(!destination_contains_all_external_path_sources(
            &DropDestination::Directory {
                item_path: target.clone(),
                target_path: target.clone(),
            },
            temp.path(),
            &target,
            &[source],
        ));
    }

    #[test]
    fn mixed_external_paths_do_not_make_resolved_directory_source_no_op() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        let target = temp.path().join("target");
        fs::create_dir(&target).expect("create target folder");
        let same_folder_source = target.join("same.txt");
        let other_folder_source = source_dir.join("other.txt");

        assert!(!destination_contains_all_external_path_sources(
            &DropDestination::Directory {
                item_path: target.clone(),
                target_path: target.clone(),
            },
            temp.path(),
            &target,
            &[same_folder_source, other_folder_source],
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn prepared_external_link_drop_handles_a_canonical_windows_source() {
        use crate::explorer::filesystem::{ConflictChoice, execute_file_operation};

        let temp = TempDir::new();
        let source = temp.path().join("source.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"data").unwrap();
        fs::create_dir(&destination).unwrap();
        let drop = prepare_external_drop(
            vec![source.clone()],
            DropDestination::CurrentDirectory,
            destination.clone(),
            Modifiers {
                alt: true,
                ..Modifiers::default()
            },
        )
        .unwrap();
        let ExternalDrop::Local(PreparedFileOperation::Ready(job)) = drop else {
            panic!("expected a link job");
        };
        execute_file_operation(job, ConflictChoice::Replace).unwrap();
        assert!(source.is_file());
        assert!(destination.join("source.txt - Shortcut.lnk").is_file());
    }

    #[test]
    fn current_directory_external_drop_from_same_folder_is_no_op() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.set_error_notice("stale error".to_owned());

        view.drop_external_paths(
            std::slice::from_ref(&source),
            DropDestination::CurrentDirectory,
            Modifiers::default(),
        );

        assert_eq!(fs::read(&source).unwrap(), b"data");
        assert_eq!(
            view.operation_notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("stale error")
        );
    }

    #[test]
    fn secondary_modifier_current_directory_external_drop_from_same_folder_copies_file() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");
        let mut view = ExplorerView::new(temp.path().to_path_buf());

        view.drop_external_paths(
            std::slice::from_ref(&source),
            DropDestination::CurrentDirectory,
            Modifiers::secondary_key(),
        );

        assert_eq!(fs::read(&source).unwrap(), b"data");
        assert_eq!(
            fs::read(temp.path().join("file - Copy.txt")).unwrap(),
            b"data"
        );
    }

    #[test]
    fn current_directory_external_drop_from_other_folder_moves_to_current_directory() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        fs::create_dir(&source_dir).expect("create source folder");
        let source = source_dir.join("file.txt");
        fs::write(&source, b"data").expect("create source");
        let mut view = ExplorerView::new(temp.path().to_path_buf());

        view.drop_external_paths(
            std::slice::from_ref(&source),
            DropDestination::CurrentDirectory,
            Modifiers::default(),
        );

        assert!(!source.exists());
        assert_eq!(fs::read(temp.path().join("file.txt")).unwrap(), b"data");
    }

    #[test]
    fn resolved_directory_external_drop_from_same_folder_is_no_op() {
        let temp = TempDir::new();
        let target = temp.path().join("target");
        fs::create_dir(&target).expect("create target folder");
        let source = target.join("file.txt");
        fs::write(&source, b"data").expect("create source");
        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.set_error_notice("stale error".to_owned());

        view.drop_external_paths(
            std::slice::from_ref(&source),
            DropDestination::Directory {
                item_path: target.clone(),
                target_path: target.clone(),
            },
            Modifiers::default(),
        );

        assert_eq!(fs::read(&source).unwrap(), b"data");
        assert_eq!(
            view.operation_notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("stale error")
        );
        assert!(target.join("file.txt").exists());
    }

    #[test]
    fn resolved_directory_drop_from_other_folder_preserves_conflict_dialog() {
        let temp = TempDir::new();
        let source_dir = temp.path().join("source");
        let target = temp.path().join("target");
        fs::create_dir(&source_dir).expect("create source folder");
        fs::create_dir(&target).expect("create target folder");
        let source = source_dir.join("file.txt");
        let existing = target.join("file.txt");
        fs::write(&source, b"source").expect("create source");
        fs::write(&existing, b"existing").expect("create existing");
        let mut view = ExplorerView::new(temp.path().to_path_buf());

        view.drop_external_paths(
            std::slice::from_ref(&source),
            DropDestination::Directory {
                item_path: target.clone(),
                target_path: target,
            },
            Modifiers::default(),
        );

        assert!(view.pending_file_conflict.is_some());
        assert_eq!(view.operation_notice, None);
        assert_eq!(fs::read(&source).unwrap(), b"source");
        assert_eq!(fs::read(&existing).unwrap(), b"existing");
    }

    #[test]
    fn all_selected_directories_are_rejected_as_internal_drop_targets() {
        let temp = TempDir::new();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        let target = temp.path().join("target");
        fs::create_dir(&first).expect("create first folder");
        fs::create_dir(&second).expect("create second folder");
        fs::create_dir(&target).expect("create target folder");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.restore_selection_from_paths(&[first.clone(), second.clone()]);
        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");

        assert!(!view.can_drop_value(
            &dragged,
            &DropDestination::Directory {
                item_path: first.clone(),
                target_path: first,
            },
            Modifiers::default(),
        ));
        assert!(!view.can_drop_value(
            &dragged,
            &DropDestination::Directory {
                item_path: second.clone(),
                target_path: second,
            },
            Modifiers::default(),
        ));
        assert!(view.can_drop_value(
            &dragged,
            &DropDestination::Directory {
                item_path: target.clone(),
                target_path: target,
            },
            Modifiers::default(),
        ));
    }

    #[test]
    fn selected_directory_drop_is_no_op() {
        let temp = TempDir::new();
        let folder = temp.path().join("folder");
        fs::create_dir(&folder).expect("create selected folder");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.select_single_path(&folder);
        let dragged = view.test_dragged_entries_for_index(0).expect("dragged row");
        view.set_error_notice("stale error".to_owned());

        view.drop_internal_entries(
            &dragged,
            DropDestination::Directory {
                item_path: folder.clone(),
                target_path: folder.clone(),
            },
            Modifiers::default(),
        );

        assert_eq!(
            view.operation_notice
                .as_ref()
                .map(|notice| notice.text.as_str()),
            Some("stale error")
        );
        assert!(folder.is_dir());
    }

    #[test]
    fn selected_directory_shortcut_cannot_be_its_own_drop_target() {
        let temp = TempDir::new();
        let shortcut = temp.path().join("target.lnk");
        let target = temp.path().join("target");
        fs::write(&shortcut, b"shortcut").expect("create shortcut placeholder");
        fs::create_dir(&target).expect("create target folder");

        let mut view = ExplorerView::new(temp.path().to_path_buf());
        view.restore_selection_from_paths(std::slice::from_ref(&shortcut));
        let ix = view
            .entries
            .iter()
            .position(|entry| entry.path == shortcut)
            .expect("shortcut entry");
        let dragged = view
            .test_dragged_entries_for_index(ix)
            .expect("dragged row");

        assert!(!view.can_drop_value(
            &dragged,
            &DropDestination::Directory {
                item_path: shortcut,
                target_path: target,
            },
            Modifiers::default(),
        ));
    }

    #[test]
    fn external_drop_on_directory_shortcut_uses_resolved_target() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let shortcut = temp.path().join("target.lnk");
        let target = temp.path().join("target");
        fs::write(&source, b"data").expect("create source");
        fs::write(&shortcut, b"shortcut").expect("create shortcut placeholder");
        fs::create_dir(&target).expect("create target folder");
        let mut view = ExplorerView::new(temp.path().to_path_buf());

        view.drop_external_paths(
            std::slice::from_ref(&source),
            DropDestination::Directory {
                item_path: shortcut.clone(),
                target_path: target.clone(),
            },
            Modifiers::default(),
        );

        assert!(!source.exists());
        assert_eq!(fs::read(target.join("file.txt")).unwrap(), b"data");
        assert!(shortcut.exists());
    }
}
