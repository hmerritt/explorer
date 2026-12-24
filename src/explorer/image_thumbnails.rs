use std::{
    cell::RefCell,
    collections::{HashMap, VecDeque},
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use futures::{
    StreamExt,
    channel::mpsc::{self, Sender},
};
use gpui::{App, BackgroundExecutor, Context, Global, RenderImage};
use serde::{Deserialize, Serialize};

use crate::{
    explorer::{
        entry::FileEntry,
        epub_hover_preview::{load_epub_cover_rgba, path_may_have_epub_preview},
        filesystem::path_is_remote_drive,
        image_preview::{
            AnimatedImageSource, ImageThumbnailExtractionTimings, ThumbnailSpec, ThumbnailStage,
            animated_gif_source_for_path, load_thumbnail_rgba_with_cancel_timed,
            path_may_have_image_preview,
        },
        image_resize::dimensions_for_longest_side,
        pdf_hover_preview::{load_pdf_first_page_rgba, path_may_have_pdf_preview},
        video::path_may_have_video_metadata,
        video_thumbnails::{VideoThumbnailBudget, load_video_thumbnail_rgba},
        view::ExplorerView,
    },
    settings::{ConfigPlatform, config_dir_for},
};

#[cfg(test)]
use crate::explorer::image_preview::{
    hover_image_preview_dimensions, load_image_thumbnail_png_with_cancel_timed,
};

const IMAGE_THUMBNAIL_CACHE_VERSION: &str = "image-thumbnails-v2";
const LEGACY_IMAGE_THUMBNAIL_CACHE_VERSIONS: &[&str] = &["image-thumbnails-v1"];
const DISK_MANIFEST_FILE_NAME: &str = "manifest.json";
const IMAGE_THUMBNAIL_SIZE: u32 = 128;
#[cfg(test)]
// Keep fixture dimensions stable when the user-facing default changes.
const HOVER_IMAGE_PREVIEW_SIZE: u32 = 400;
const IMAGE_THUMBNAIL_CACHE_WRITER_CAPACITY: usize = 64;
const IMAGE_THUMBNAIL_CACHE_BATCH_DELAY: Duration = Duration::from_millis(8);
const QOI_SIGNATURE: &[u8] = b"qoif";

pub(super) struct ImageThumbnailCache {
    inner: RefCell<ImageThumbnailCacheInner>,
}

impl Global for ImageThumbnailCache {}

impl ImageThumbnailCache {
    fn new(
        cache_dir: Option<PathBuf>,
        cache_writer: Option<Sender<ImageThumbnailCacheWriteJob>>,
    ) -> Self {
        Self {
            inner: RefCell::new(ImageThumbnailCacheInner::with_writer(
                cache_dir,
                cache_writer,
            )),
        }
    }
}

pub(crate) fn initialize(cx: &mut App) {
    super::image_memory::initialize(cx);
    let cache_dir = image_thumbnail_cache_dir();
    let cache_writer = start_image_thumbnail_cache_writer(cache_dir.clone(), cx);
    cx.set_global(ImageThumbnailCache::new(cache_dir, cache_writer));
}

#[cfg(test)]
pub(super) fn initialize_for_test(cx: &mut App) {
    cx.set_global(ImageThumbnailCache {
        inner: RefCell::new(ImageThumbnailCacheInner::new(None)),
    });
}

#[cfg(test)]
pub(super) fn set_memory_limits_for_test(cx: &mut App, bytes: usize, entries: usize) {
    cx.global::<ImageThumbnailCache>()
        .inner
        .borrow_mut()
        .retention
        .set_limits(bytes, entries);
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ImageThumbnailRequest {
    kind: ImageThumbnailKind,
    usage: ImageThumbnailUsage,
    size: u32,
    source_policy: ThumbnailSourcePolicy,
    key: String,
    path: PathBuf,
    directory: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ThumbnailSourcePolicy {
    ReadSource,
    CacheOnly,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImageThumbnailKind {
    Image,
    Pdf,
    Epub,
    Video,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImageThumbnailUsage {
    Standard,
    HoverPreview,
}

impl ImageThumbnailUsage {
    fn cache_namespace(self, kind: ImageThumbnailKind) -> &'static str {
        match (self, kind) {
            (Self::Standard, ImageThumbnailKind::Image) => "image-v3",
            (Self::Standard, ImageThumbnailKind::Pdf) => "pdf",
            (Self::Standard, ImageThumbnailKind::Epub) => "epub",
            (Self::Standard, ImageThumbnailKind::Video) => "video-v2",
            (Self::HoverPreview, ImageThumbnailKind::Image) => "image-v3",
            (Self::HoverPreview, ImageThumbnailKind::Pdf) => "pdf-hover-preview-v1",
            (Self::HoverPreview, ImageThumbnailKind::Epub) => "epub-hover-preview-v1",
            (Self::HoverPreview, ImageThumbnailKind::Video) => "video-hover-preview",
        }
    }
}

struct ImageThumbnailCacheInner {
    cache_dir: Option<PathBuf>,
    cache_writer: Option<Sender<ImageThumbnailCacheWriteJob>>,
    states: HashMap<String, ImageThumbnailState>,
    pending: VecDeque<String>,
    // Jobs from another pane or an earlier loader can still be running.
    active: HashMap<String, ThumbnailSlot>,
    budget: VideoThumbnailBudget,
    loader_running: bool,
    loader_generation: u64,
    retention: super::image_memory::ImageRetention,
    retired_images: Vec<Arc<RenderImage>>,
}

#[derive(Debug, PartialEq, Eq)]
enum ThumbnailSlot {
    Shared,
    Remote(PathBuf),
    LocalVideo,
    LocalImage,
}

impl ImageThumbnailRequest {
    fn slot(&self, remote: Option<bool>) -> ThumbnailSlot {
        if self.source_policy == ThumbnailSourcePolicy::CacheOnly {
            ThumbnailSlot::Shared
        } else if remote.unwrap_or_else(|| path_is_remote_drive(&self.directory)) {
            ThumbnailSlot::Remote(self.directory.clone())
        } else if self.usage == ImageThumbnailUsage::Standard
            && !super::portable_devices::is_portable_path(&self.path)
        {
            match self.kind {
                ImageThumbnailKind::Video => ThumbnailSlot::LocalVideo,
                ImageThumbnailKind::Image => ThumbnailSlot::LocalImage,
                _ => ThumbnailSlot::Shared,
            }
        } else {
            ThumbnailSlot::Shared
        }
    }
}

enum ImageThumbnailState {
    Pending {
        remote: Option<bool>,
        request: ImageThumbnailRequest,
        queued_at: Instant,
        preview_dimensions: Option<(u32, u32)>,
        loading_thumbnail: Option<CachedThumbnailImage>,
    },
    Loading {
        request: ImageThumbnailRequest,
        generation: u64,
        cancel: Arc<AtomicBool>,
        preview_dimensions: Option<(u32, u32)>,
        loading_thumbnail: Option<CachedThumbnailImage>,
    },
    Ready(CachedThumbnailImage),
    Failed {
        request: ImageThumbnailRequest,
    },
}

#[derive(Clone, Debug)]
pub(super) struct CachedThumbnailImage {
    pub(super) image: Arc<RenderImage>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) animated_source: Option<AnimatedImageSource>,
}

#[derive(Clone, Debug)]
pub(super) enum HoverImagePreviewLookup {
    Loading {
        width: u32,
        height: u32,
        thumbnail: Option<CachedThumbnailImage>,
    },
    Ready(CachedThumbnailImage),
    Failed,
}

struct ImageThumbnailLoadJob {
    request: ImageThumbnailRequest,
    queued_at: Instant,
    cache_dir: Option<PathBuf>,
    generation: u64,
    cancel: Arc<AtomicBool>,
}

struct ImageThumbnailCacheWriteJob {
    cache_dir: PathBuf,
    key: String,
    source_path: PathBuf,
    image: image::RgbaImage,
    queued_at: Instant,
}

impl ImageThumbnailCacheInner {
    fn clear_memory(&mut self) {
        self.loader_generation = self.loader_generation.wrapping_add(1);
        self.loader_running = false;
        self.pending = VecDeque::new();
        self.active.clear();
        self.retention.clear();
        for state in std::mem::take(&mut self.states).into_values() {
            if let ImageThumbnailState::Loading { cancel, .. } = &state {
                cancel.store(true, Ordering::Relaxed);
            }
            self.retire_state(state);
        }
    }

    #[cfg(test)]
    fn new(cache_dir: Option<PathBuf>) -> Self {
        Self::with_writer(cache_dir, None)
    }

    fn with_writer(
        cache_dir: Option<PathBuf>,
        cache_writer: Option<Sender<ImageThumbnailCacheWriteJob>>,
    ) -> Self {
        Self {
            cache_dir,
            cache_writer,
            states: HashMap::new(),
            pending: VecDeque::new(),
            active: HashMap::new(),
            budget: {
                let budget = VideoThumbnailBudget::current();
                #[cfg(feature = "benchmarks")]
                let budget = if let Some(workers) = super::thumbnail_io::benchmark_workers() {
                    let mut adjusted = budget;
                    adjusted.shared = budget.shared.min(workers);
                    adjusted.total = workers;
                    adjusted
                } else {
                    budget
                };
                budget
            },
            loader_running: false,
            loader_generation: 0,
            retention: super::image_memory::ImageRetention::new(32 * 1024 * 1024, 2048),
            retired_images: Vec::new(),
        }
    }

    fn queue_cache_write(&mut self, job: ImageThumbnailCacheWriteJob) -> bool {
        self.cache_writer
            .as_mut()
            .is_some_and(|writer| writer.try_send(job).is_ok())
    }

    fn queue_grid_images(&mut self, entries: &[FileEntry], directory: &Path) -> Option<u64> {
        let mut generation = None;
        for entry in entries {
            if let Some(request) = image_thumbnail_request_for_entry(
                entry,
                directory,
                ThumbnailSourcePolicy::ReadSource,
            ) && request.kind == ImageThumbnailKind::Image
            {
                let (_, start) = self.thumbnail_for_directory(request, Some(false));
                generation = generation.or(start);
            }
        }
        generation
    }

    #[cfg(any(test, feature = "benchmarks"))]
    fn thumbnail_for_request(
        &mut self,
        request: ImageThumbnailRequest,
    ) -> (Option<CachedThumbnailImage>, Option<u64>) {
        self.thumbnail_for_directory(request, None)
    }

    fn thumbnail_for_directory(
        &mut self,
        request: ImageThumbnailRequest,
        remote: Option<bool>,
    ) -> (Option<CachedThumbnailImage>, Option<u64>) {
        self.retention.touch(&request.key);
        if let Some(state) = self.states.get(&request.key) {
            if state.should_retry_for_request(&request) {
                self.states.remove(&request.key);
                self.retention.remove(&request.key);
            } else {
                return (state.thumbnail(), None);
            }
        }

        self.pending.push_back(request.key.clone());
        self.states.insert(
            request.key.clone(),
            ImageThumbnailState::Pending {
                remote,
                request,
                queued_at: Instant::now(),
                preview_dimensions: None,
                loading_thumbnail: None,
            },
        );

        (None, self.start_loader())
    }

    fn hover_preview_for_request(
        &mut self,
        request: ImageThumbnailRequest,
        standard_request: impl Into<Option<ImageThumbnailRequest>>,
    ) -> (HoverImagePreviewLookup, Option<u64>) {
        let standard_request = standard_request.into();
        let preview_size = request.size;
        self.retention.touch(&request.key);
        if let Some(state) = self.states.get(&request.key) {
            if state.should_retry_for_request(&request) {
                self.states.remove(&request.key);
                self.retention.remove(&request.key);
            } else {
                return (state.hover_preview(), None);
            }
        }

        let loading_thumbnail = standard_request.as_ref().and_then(|request| {
            self.retention.touch(&request.key);
            self.states
                .get(&request.key)
                .and_then(ImageThumbnailState::thumbnail)
        });
        let (width, height) = loading_thumbnail
            .as_ref()
            .and_then(|thumbnail| {
                dimensions_for_preview(thumbnail.width, thumbnail.height, preview_size)
            })
            .unwrap_or((preview_size, preview_size));
        self.pending.push_front(request.key.clone());
        self.states.insert(
            request.key.clone(),
            ImageThumbnailState::Pending {
                remote: None,
                request,
                queued_at: Instant::now(),
                preview_dimensions: Some((width, height)),
                loading_thumbnail: loading_thumbnail.clone(),
            },
        );

        (
            HoverImagePreviewLookup::Loading {
                width,
                height,
                thumbnail: loading_thumbnail,
            },
            self.start_loader(),
        )
    }

    fn start_loader(&mut self) -> Option<u64> {
        if self.loader_running || self.pending.is_empty() {
            return None;
        }

        self.loader_generation = self.loader_generation.wrapping_add(1);
        self.loader_running = true;
        Some(self.loader_generation)
    }

    fn next_load_job(&mut self, generation: u64) -> Option<ImageThumbnailLoadJob> {
        if !self.loader_running || self.loader_generation != generation {
            return None;
        }

        let shared_full = self
            .active
            .values()
            .filter(|slot| matches!(slot, ThumbnailSlot::Shared | ThumbnailSlot::Remote(_)))
            .count()
            >= self.budget.shared;
        // Leave blocked requests in place, especially hover requests at the front.
        let next = if self.active.len() < self.budget.total {
            self.pending.iter().enumerate().find_map(|(index, key)| {
                let ImageThumbnailState::Pending {
                    request, remote, ..
                } = self.states.get(key)?
                else {
                    return None;
                };
                if shared_full && request.usage != ImageThumbnailUsage::Standard {
                    return None;
                }
                let slot = request.slot(*remote);
                if shared_full && matches!(slot, ThumbnailSlot::Shared | ThumbnailSlot::Remote(_))
                    || matches!(slot, ThumbnailSlot::Remote(_))
                        && self.active.values().any(|existing| existing == &slot)
                {
                    return None;
                }
                Some((index, slot))
            })
        } else {
            None
        };
        let Some((index, slot)) = next else {
            // A completion from any generation can resume dispatch.
            self.loader_running = false;
            return None;
        };
        let key = self.pending.remove(index)?;
        let Some(ImageThumbnailState::Pending {
            request,
            queued_at,
            preview_dimensions,
            loading_thumbnail,
            ..
        }) = self.states.remove(&key)
        else {
            unreachable!("selected a pending request")
        };
        self.active.insert(key.clone(), slot);
        let cancel = Arc::new(AtomicBool::new(false));
        self.states.insert(
            key,
            ImageThumbnailState::Loading {
                request: request.clone(),
                generation,
                cancel: cancel.clone(),
                preview_dimensions,
                loading_thumbnail,
            },
        );

        Some(ImageThumbnailLoadJob {
            request,
            queued_at,
            cache_dir: self.cache_dir.clone(),
            generation,
            cancel,
        })
    }

    fn finish_prepared_request(
        &mut self,
        request: ImageThumbnailRequest,
        generation: u64,
        image: Option<CachedThumbnailImage>,
    ) -> bool {
        let should_finish = self.states.get(&request.key).is_some_and(|state| {
            matches!(
                state,
                ImageThumbnailState::Loading {
                    request: loading_request,
                    generation: loading_generation,
                    ..
                } if loading_request == &request && *loading_generation == generation
            )
        });

        if !should_finish {
            return false;
        }
        self.active.remove(&request.key);

        let state = match image {
            Some(image) => ImageThumbnailState::Ready(image),
            None => ImageThumbnailState::Failed {
                request: request.clone(),
            },
        };

        let bytes = match &state {
            ImageThumbnailState::Ready(image) => super::image_memory::image_bytes(&image.image),
            _ => 0,
        };
        // Allow the requesting view to receive a freshly loaded image before
        // trimming it, even when all older entries are still visible.
        let first_paint = state.thumbnail();
        self.retention.insert(request.key.clone(), bytes);
        if let Some(previous) = self.states.insert(request.key, state) {
            self.retire_state(previous);
        }
        self.trim();
        drop(first_paint);
        true
    }

    #[cfg(test)]
    fn finish_request(
        &mut self,
        request: ImageThumbnailRequest,
        generation: u64,
        bytes: Option<Vec<u8>>,
    ) -> bool {
        self.finish_prepared_request(
            request,
            generation,
            bytes.and_then(cached_thumbnail_image_from_png_bytes),
        )
    }

    fn retire_state(&mut self, state: ImageThumbnailState) {
        match state {
            ImageThumbnailState::Ready(image) => self.retired_images.push(image.image),
            ImageThumbnailState::Pending {
                loading_thumbnail: Some(image),
                ..
            }
            | ImageThumbnailState::Loading {
                loading_thumbnail: Some(image),
                ..
            } => {
                // The standard cache entry owns cleanup of this placeholder.
                // Queueing another strong reference would pin it indefinitely.
                if !self.states.values().any(|state| {
                    matches!(state, ImageThumbnailState::Ready(ready)
                        if Arc::ptr_eq(&ready.image, &image.image))
                }) {
                    self.retired_images.push(image.image);
                }
            }
            _ => {}
        }
    }

    fn ready_thumbnail(&mut self, key: &str) -> Option<CachedThumbnailImage> {
        self.retention.touch(key);
        self.states
            .get(key)
            .and_then(ImageThumbnailState::thumbnail)
    }

    fn trim(&mut self) {
        let states = &self.states;
        let keys = self.retention.evict(|key| {
            matches!(states.get(key), Some(ImageThumbnailState::Ready(image))
                if Arc::strong_count(&image.image) > 1)
        });
        for key in keys {
            if let Some(state) = self.states.remove(&key) {
                self.retire_state(state);
            }
        }
    }

    fn cancel_directory(&mut self, directory: &Path) -> Option<u64> {
        self.cancel_directory_matching(directory, |_| true)
    }

    fn cancel_standard_thumbnail_requests(&mut self, directory: &Path) -> Option<u64> {
        self.cancel_directory_matching(directory, |request| {
            request.usage == ImageThumbnailUsage::Standard
        })
    }

    fn cancel_directory_matching(
        &mut self,
        directory: &Path,
        mut should_cancel: impl FnMut(&ImageThumbnailRequest) -> bool,
    ) -> Option<u64> {
        self.pending.retain(|key| {
            !matches!(
                self.states.get(key),
                Some(ImageThumbnailState::Pending { request, .. })
                    if request.directory == directory && should_cancel(request)
            )
        });

        let mut cancelled_loading = false;
        let keys = self
            .states
            .iter()
            .filter_map(|(key, state)| match state {
                ImageThumbnailState::Pending { request, .. }
                    if request.directory == directory && should_cancel(request) =>
                {
                    Some(key.clone())
                }
                ImageThumbnailState::Loading {
                    request, cancel, ..
                } if request.directory == directory && should_cancel(request) => {
                    cancel.store(true, Ordering::Relaxed);
                    cancelled_loading = true;
                    Some(key.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        for key in keys {
            self.active.remove(&key);
            if let Some(state) = self.states.remove(&key) {
                self.retire_state(state);
            }
        }

        if cancelled_loading {
            self.loader_running = false;
            self.loader_generation = self.loader_generation.wrapping_add(1);
        }

        self.start_loader()
    }
}

pub(super) fn trim_memory(cx: &mut App) {
    let images = cx
        .try_global::<ImageThumbnailCache>()
        .map(|cache| {
            let mut inner = cache.inner.borrow_mut();
            inner.trim();
            std::mem::take(&mut inner.retired_images)
        })
        .unwrap_or_default();
    super::image_memory::retire(images, cx);
}

pub(super) fn clear_memory(cx: &mut App) {
    let images = cx
        .try_global::<ImageThumbnailCache>()
        .map(|cache| {
            let mut inner = cache.inner.borrow_mut();
            inner.clear_memory();
            std::mem::take(&mut inner.retired_images)
        })
        .unwrap_or_default();
    super::image_memory::retire(images, cx);
}

impl ImageThumbnailState {
    fn should_retry_for_request(&self, request: &ImageThumbnailRequest) -> bool {
        matches!(
            self,
            Self::Failed {
                request: failed_request
            } if failed_request.source_policy == ThumbnailSourcePolicy::CacheOnly
                && request.source_policy == ThumbnailSourcePolicy::ReadSource
        )
    }

    fn thumbnail(&self) -> Option<CachedThumbnailImage> {
        match self {
            Self::Ready(image) => Some(image.clone()),
            Self::Pending { .. } | Self::Loading { .. } | Self::Failed { .. } => None,
        }
    }

    fn hover_preview(&self) -> HoverImagePreviewLookup {
        match self {
            Self::Pending {
                preview_dimensions: Some((width, height)),
                loading_thumbnail,
                ..
            }
            | Self::Loading {
                preview_dimensions: Some((width, height)),
                loading_thumbnail,
                ..
            } => HoverImagePreviewLookup::Loading {
                width: *width,
                height: *height,
                thumbnail: loading_thumbnail.clone(),
            },
            Self::Ready(image) => HoverImagePreviewLookup::Ready(image.clone()),
            Self::Pending { .. } | Self::Loading { .. } | Self::Failed { .. } => {
                HoverImagePreviewLookup::Failed
            }
        }
    }
}

impl ExplorerView {
    #[cfg(feature = "benchmarks")]
    pub(super) fn benchmark_cached_thumbnail(
        &self,
        entry: &FileEntry,
        hover: bool,
        cx: &App,
    ) -> Result<bool, String> {
        let key = if hover {
            hover_image_preview_key(entry, self.media_preview_size)
        } else if let Some(kind) = image_thumbnail_kind_for_path(&entry.path) {
            image_thumbnail_key(entry, kind)
        } else {
            return Err("entry does not support thumbnails".into());
        };
        let cache = cx.global::<ImageThumbnailCache>().inner.borrow();
        match cache.states.get(&key) {
            Some(ImageThumbnailState::Ready(_)) => Ok(true),
            Some(ImageThumbnailState::Failed { .. }) => {
                Err(format!("thumbnail extraction failed for {}", entry.name))
            }
            _ => Ok(false),
        }
    }
    pub(super) fn observe_image_thumbnail_cache(&mut self, cx: &mut Context<Self>) {
        cx.observe_global::<ImageThumbnailCache>(|_, cx| cx.notify())
            .detach();
    }

    /// The last measured grid bounds survive navigation. Using the tallest
    /// possible rows keeps this prefix inside the viewport even for long names.
    pub(super) fn queue_first_image_thumbnails(&self, cx: &mut Context<Self>) {
        use super::{
            constants::LARGE_ICON_ROW_GAP, large_icons::large_icon_max_tile_height,
            mouse_selection::large_icon_grid_columns,
        };
        if self.view_mode != crate::settings::FileViewMode::LargeIcons
            || !self.pane_active
            || self.directory_is_remote
            || self.is_sidebar_group_view()
            || self.is_trash_view()
            || super::portable_devices::is_portable_path(&self.path)
            || self.thumbnail_source_policy != ThumbnailSourcePolicy::ReadSource
        {
            return;
        }
        let bounds = self.large_icon_list_state.viewport_bounds().size;
        let width = f32::from(bounds.width);
        let height = f32::from(bounds.height);
        let offset = self.large_icon_list_state.logical_scroll_top();
        if width <= 0.
            || height <= 0.
            || offset.item_ix != 0
            || f32::from(offset.offset_in_item) != 0.
        {
            return;
        }
        let columns = large_icon_grid_columns(width);
        let rows = (height / (large_icon_max_tile_height() + LARGE_ICON_ROW_GAP)).ceil() as usize;
        let Some(cache) = cx.try_global::<ImageThumbnailCache>() else {
            return;
        };
        let mut inner = cache.inner.borrow_mut();
        let generation = inner.queue_grid_images(
            &self.entries[..self.entries.len().min(rows.saturating_mul(columns))],
            &self.path,
        );
        drop(inner);
        if let Some(generation) = generation {
            spawn_thumbnail_loader(cx, generation, true);
        }
    }

    pub(super) fn image_thumbnail_for_entry(
        &mut self,
        entry: &FileEntry,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        let request =
            image_thumbnail_request_for_entry(entry, &self.path, self.thumbnail_source_policy)?;
        let (thumbnail, loader_generation) = cx
            .try_global::<ImageThumbnailCache>()
            .map(|cache| {
                cache
                    .inner
                    .borrow_mut()
                    .thumbnail_for_directory(request, Some(self.directory_is_remote))
            })
            .unwrap_or((None, None));

        if let Some(generation) = loader_generation {
            start_image_thumbnail_loader(cx, generation);
        }

        thumbnail.map(|thumbnail| self.retain_rendered_image(thumbnail.image))
    }

    pub(super) fn hover_image_preview_for_entry(
        &mut self,
        entry: &FileEntry,
        cx: &mut Context<Self>,
    ) -> Option<HoverImagePreviewLookup> {
        let request = hover_image_preview_request_for_entry(
            entry,
            &self.path,
            self.thumbnail_source_policy,
            self.media_preview_size,
        )?;
        let standard_request =
            image_thumbnail_request_for_entry(entry, &self.path, self.thumbnail_source_policy);
        let (preview, loader_generation) = cx
            .try_global::<ImageThumbnailCache>()
            .map(|cache| {
                cache
                    .inner
                    .borrow_mut()
                    .hover_preview_for_request(request, standard_request)
            })
            .unwrap_or((HoverImagePreviewLookup::Failed, None));

        if let Some(generation) = loader_generation {
            start_image_thumbnail_loader(cx, generation);
        }

        match &preview {
            HoverImagePreviewLookup::Ready(image) => {
                self.retain_rendered_image(image.image.clone());
            }
            HoverImagePreviewLookup::Loading {
                thumbnail: Some(image),
                ..
            } => {
                self.retain_rendered_image(image.image.clone());
            }
            _ => {}
        }
        Some(preview)
    }

    pub(super) fn ready_standard_video_thumbnail_for_entry(
        &self,
        entry: &FileEntry,
        cx: &mut Context<Self>,
    ) -> Option<CachedThumbnailImage> {
        let request =
            image_thumbnail_request_for_entry(entry, &self.path, self.thumbnail_source_policy)?;
        if request.kind != ImageThumbnailKind::Video
            || request.usage != ImageThumbnailUsage::Standard
        {
            return None;
        }

        cx.try_global::<ImageThumbnailCache>()
            .and_then(|cache| cache.inner.borrow_mut().ready_thumbnail(&request.key))
    }

    pub(super) fn cancel_image_thumbnail_extraction(&mut self, cx: &mut Context<Self>) {
        self.rendered_image_leases.borrow_mut().clear();
        self.resource_image_leases.borrow_mut().clear();
        self.animated_hover_image_cache = None;
        let directory = self.path.clone();
        let loader_generation = cx
            .try_global::<ImageThumbnailCache>()
            .and_then(|cache| cache.inner.borrow_mut().cancel_directory(&directory));

        if let Some(generation) = loader_generation {
            start_image_thumbnail_loader(cx, generation);
        }
    }

    pub(super) fn cancel_standard_image_thumbnail_extraction(&mut self, cx: &mut Context<Self>) {
        let directory = self.path.clone();
        let loader_generation = cx.try_global::<ImageThumbnailCache>().and_then(|cache| {
            cache
                .inner
                .borrow_mut()
                .cancel_standard_thumbnail_requests(&directory)
        });

        if let Some(generation) = loader_generation {
            start_image_thumbnail_loader(cx, generation);
        }
    }

    pub(super) fn cancel_hover_image_preview_extraction(&mut self, cx: &mut Context<Self>) {
        let directory = self.path.clone();
        let loader_generation = cx.try_global::<ImageThumbnailCache>().and_then(|cache| {
            cache
                .inner
                .borrow_mut()
                .cancel_directory_matching(&directory, |request| {
                    request.usage == ImageThumbnailUsage::HoverPreview
                })
        });

        if let Some(generation) = loader_generation {
            start_image_thumbnail_loader(cx, generation);
        }
    }

    #[cfg(test)]
    pub(super) fn hold_hover_image_preview_loading_for_test(
        &mut self,
        entry: &FileEntry,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = hover_image_preview_request_for_entry(
            entry,
            &self.path,
            ThumbnailSourcePolicy::ReadSource,
            self.media_preview_size,
        ) else {
            return;
        };
        let (width, height) = if request.kind == ImageThumbnailKind::Epub {
            (self.media_preview_size, self.media_preview_size)
        } else {
            let Ok(dimensions) =
                hover_image_preview_dimensions(&request.path, self.media_preview_size)
            else {
                return;
            };
            dimensions
        };
        if let Some(cache) = cx.try_global::<ImageThumbnailCache>() {
            cache.inner.borrow_mut().states.insert(
                request.key.clone(),
                ImageThumbnailState::Pending {
                    remote: None,
                    request,
                    queued_at: Instant::now(),
                    preview_dimensions: Some((width, height)),
                    loading_thumbnail: None,
                },
            );
        }
    }

    #[cfg(test)]
    pub(super) fn hold_hover_image_preview_loading_with_thumbnail_for_test(
        &mut self,
        entry: &FileEntry,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = hover_image_preview_request_for_entry(
            entry,
            &self.path,
            ThumbnailSourcePolicy::ReadSource,
            self.media_preview_size,
        ) else {
            return;
        };
        let Some(standard_request) =
            image_thumbnail_request_for_entry(entry, &self.path, self.thumbnail_source_policy)
        else {
            return;
        };
        let Ok((width, height)) =
            hover_image_preview_dimensions(&request.path, self.media_preview_size)
        else {
            return;
        };
        let thumbnail = load_image_thumbnail_png_with_cancel_timed(
            &standard_request.path,
            IMAGE_THUMBNAIL_SIZE,
            &AtomicBool::new(false),
            false,
        )
        .result
        .ok()
        .and_then(cached_thumbnail_image_from_png_bytes);
        if let (Some(cache), Some(thumbnail)) = (cx.try_global::<ImageThumbnailCache>(), thumbnail)
        {
            let mut cache = cache.inner.borrow_mut();
            cache.states.insert(
                standard_request.key,
                ImageThumbnailState::Ready(thumbnail.clone()),
            );
            cache.states.insert(
                request.key.clone(),
                ImageThumbnailState::Pending {
                    remote: None,
                    request,
                    queued_at: Instant::now(),
                    preview_dimensions: Some((width, height)),
                    loading_thumbnail: Some(thumbnail),
                },
            );
        }
    }
}

type ThumbnailCompletion = (
    ImageThumbnailLoadJob,
    Option<Instant>,
    ImageThumbnailLoadResult,
);

/// Only admitted jobs can send a result. Their slots remain occupied until
/// the UI commits the result, so the completion queue cannot grow unbounded.
fn dispatch_thumbnail_jobs(
    cache: &mut ImageThumbnailCacheInner,
    generation: u64,
    executor: &BackgroundExecutor,
    sender: &mpsc::UnboundedSender<ThumbnailCompletion>,
    timings: &mut ImageThumbnailTimingBatch,
) -> usize {
    let mut dispatched = 0;
    while let Some(job) = cache.next_load_job(generation) {
        let request_started = timings.now();
        timings.record_request();
        timings.record_queue_wait(job.queued_at.elapsed());
        let enabled = timings.enabled();
        let sender = sender.clone();
        let grid_image = matches!(
            cache.active.get(&job.request.key),
            Some(ThumbnailSlot::LocalImage)
        );
        let portable = super::portable_devices::is_portable_path(&job.request.path)
            .then(|| job.request.path.clone());
        let run = move || {
            let thumbnail = std::panic::catch_unwind(|| {
                load_or_create_thumbnail_with_timings(
                    &job.request,
                    job.cache_dir.as_deref(),
                    &job.cancel,
                    enabled,
                )
            })
            .unwrap_or_else(|_| ImageThumbnailLoadResult::empty(ImageThumbnailLoadOutcome::Failed));
            let _ = sender.unbounded_send((job, request_started, thumbnail));
        };
        if let Some(path) = portable {
            executor
                .spawn(async move { super::portable_devices::dispatch_thumbnail(&path, run) })
                .detach();
        } else if grid_image {
            // install() inside the decoder runs inline on this same pool.
            super::thumbnail_io::pool().spawn_fifo(run);
        } else {
            executor.spawn(async move { run() }).detach();
        }
        dispatched += 1;
    }
    dispatched
}

fn start_image_thumbnail_loader(cx: &mut Context<ExplorerView>, generation: u64) {
    spawn_thumbnail_loader(cx, generation, false);
}

fn spawn_thumbnail_loader(cx: &mut Context<ExplorerView>, generation: u64, grid_queued: bool) {
    let mut timings = ImageThumbnailTimingBatch::start();
    let executor = cx.background_executor().clone();
    let (sender, mut receiver) = mpsc::unbounded();
    let dispatch = move |cx: &App,
                         timings: &mut ImageThumbnailTimingBatch,
                         sender: &mpsc::UnboundedSender<ThumbnailCompletion>,
                         executor: &BackgroundExecutor| {
        cx.try_global::<ImageThumbnailCache>().map_or(0, |cache| {
            dispatch_thumbnail_jobs(
                &mut cache.inner.borrow_mut(),
                generation,
                executor,
                sender,
                timings,
            )
        })
    };
    // A complete viewport can start while the UI sets up watchers and layout.
    // Tile-by-tile requests wait until the render pass has collected the batch.
    let initial = grid_queued.then(|| dispatch(cx, &mut timings, &sender, &executor));
    cx.spawn(async move |_, cx| {
        let mut active = initial.unwrap_or_else(|| {
            cx.update(|cx| dispatch(cx, &mut timings, &sender, &executor))
                .unwrap_or(0)
        });
        while active > 0 {
            let Some(first) = receiver.next().await else {
                break;
            };
            let result = cx.update_global::<ImageThumbnailCache, _>(|cache, cx| {
                let mut inner = cache.inner.borrow_mut();
                let mut finished_any = false;
                let mut next = Some(first);
                while let Some((job, request_started, mut thumbnail)) = next {
                    active -= 1;
                    timings.record_load_result(&thumbnail);
                    let started = timings.now();
                    let write = thumbnail.cache_write_job(&job);
                    if inner.finish_prepared_request(job.request, job.generation, thumbnail.image) {
                        finished_any = true;
                        if let Some(write) = write
                            && inner.queue_cache_write(write)
                        {
                            timings.record_cache_write_scheduled();
                        }
                    } else {
                        timings.record_discarded();
                    }
                    timings.record_commit(started);
                    timings.record_request_total(request_started);
                    next = receiver.try_recv().ok();
                }
                if finished_any && let Some(generation) = inner.start_loader() {
                    active += dispatch_thumbnail_jobs(
                        &mut inner,
                        generation,
                        &executor,
                        &sender,
                        &mut timings,
                    );
                }
                let images = std::mem::take(&mut inner.retired_images);
                drop(inner);
                super::image_memory::retire(images, cx);
            });
            if result.is_err() {
                break;
            }
        }
        timings.finish();
    })
    .detach();
}

fn start_image_thumbnail_cache_writer(
    cache_dir: Option<PathBuf>,
    cx: &App,
) -> Option<Sender<ImageThumbnailCacheWriteJob>> {
    let cache_dir = cache_dir?;
    let (sender, receiver) = mpsc::channel(IMAGE_THUMBNAIL_CACHE_WRITER_CAPACITY);
    let executor = cx.background_executor().clone();
    let writer_executor = executor.clone();
    executor
        .spawn(async move {
            run_image_thumbnail_cache_writer(cache_dir, receiver, writer_executor).await;
        })
        .detach();
    Some(sender)
}

async fn run_image_thumbnail_cache_writer(
    cache_dir: PathBuf,
    mut receiver: mpsc::Receiver<ImageThumbnailCacheWriteJob>,
    executor: BackgroundExecutor,
) {
    let mut manifest = load_disk_manifest(Some(&cache_dir)).unwrap_or_default();
    while let Some(first) = receiver.next().await {
        executor.timer(IMAGE_THUMBNAIL_CACHE_BATCH_DELAY).await;
        let mut batch = Vec::with_capacity(IMAGE_THUMBNAIL_CACHE_WRITER_CAPACITY);
        batch.push(first);
        while batch.len() < IMAGE_THUMBNAIL_CACHE_WRITER_CAPACITY {
            match receiver.try_recv() {
                Ok(job) => batch.push(job),
                Err(_) => break,
            }
        }
        let metrics = write_image_thumbnail_cache_batch(&cache_dir, &mut manifest, batch);
        if crate::debug_options::icon_timings_enabled() {
            crate::debug_options::log_icon_timing(format_args!(
                "image_thumbnails cache_writer count={} writer_queue={} cache_encode={} cache_write={} manifest_flush={}",
                metrics.written,
                format_image_thumbnail_timing_duration(metrics.queue_wait),
                format_image_thumbnail_timing_duration(metrics.encode),
                format_image_thumbnail_timing_duration(metrics.write),
                format_image_thumbnail_timing_duration(metrics.manifest_flush),
            ));
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
struct ImageThumbnailCacheWriteMetrics {
    written: usize,
    queue_wait: Duration,
    encode: Duration,
    write: Duration,
    manifest_flush: Duration,
}

fn write_image_thumbnail_cache_batch(
    cache_dir: &Path,
    manifest: &mut DiskThumbnailManifest,
    batch: Vec<ImageThumbnailCacheWriteJob>,
) -> ImageThumbnailCacheWriteMetrics {
    let mut metrics = ImageThumbnailCacheWriteMetrics::default();
    for job in batch {
        metrics.queue_wait += job.queued_at.elapsed();
        let encode_started = Instant::now();
        let encoded =
            encode_rgba_qoi_bytes(job.image.as_raw(), job.image.width(), job.image.height());
        metrics.encode += encode_started.elapsed();
        let Some(bytes) = encoded else {
            continue;
        };

        let write_started = Instant::now();
        let did_write = write_cached_thumbnail(Some(&job.cache_dir), &job.key, &bytes);
        metrics.write += write_started.elapsed();
        if did_write {
            manifest.mappings.insert(job.key, job.source_path);
            metrics.written += 1;
        }
    }

    let manifest_started = Instant::now();
    if metrics.written > 0 {
        let _ = save_disk_manifest(cache_dir, manifest);
    }
    metrics.manifest_flush = manifest_started.elapsed();
    metrics
}

#[cfg(any(test, feature = "benchmarks"))]
pub(super) fn image_thumbnail_loader_concurrency() -> usize {
    super::thumbnail_io::grid_concurrency()
}

#[cfg(test)]
fn load_or_create_thumbnail_cache_bytes(
    request: &ImageThumbnailRequest,
    cache_dir: Option<&Path>,
    cancel: &AtomicBool,
) -> Option<Vec<u8>> {
    let loaded = load_or_create_thumbnail_with_timings(request, cache_dir, cancel, false);
    let image = loaded.image?;
    let mut rgba = image.image.as_bytes(0)?.to_vec();
    for pixel in rgba.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    encode_rgba_qoi_bytes(&rgba, image.width, image.height)
}

fn load_or_create_thumbnail_with_timings(
    request: &ImageThumbnailRequest,
    cache_dir: Option<&Path>,
    cancel: &AtomicBool,
    enabled: bool,
) -> ImageThumbnailLoadResult {
    let mut loaded = ImageThumbnailLoadResult::empty(ImageThumbnailLoadOutcome::Failed);
    let image = (|| {
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        let started = enabled.then(Instant::now);
        let cached = read_cached_thumbnail(cache_dir, &request.key);
        loaded
            .timings
            .set(ThumbnailStage::CacheRead, started.map(|s| s.elapsed()));
        loaded.cache_hit = Some(cached.is_some());
        if cancel.load(Ordering::Relaxed) {
            return None;
        }
        if let Some(bytes) = cached {
            let started = enabled.then(Instant::now);
            let image = decode_cached_thumbnail_rgba(&bytes);
            loaded
                .timings
                .set(ThumbnailStage::CacheDecode, started.map(|s| s.elapsed()));
            if image.is_some() {
                loaded.outcome = ImageThumbnailLoadOutcome::CacheHit;
                return image;
            }
            if let Some(path) = thumbnail_file_path(cache_dir, &request.key) {
                let _ = fs::remove_file(path);
            }
        }
        loaded.cache_hit = Some(false);
        if request.source_policy == ThumbnailSourcePolicy::CacheOnly
            || cancel.load(Ordering::Relaxed)
        {
            return None;
        }
        let started = enabled.then(Instant::now);
        let result = if super::portable_devices::is_portable_path(&request.path) {
            load_portable_thumbnail_rgba(&request.path, request.size, cancel)
        } else {
            match request.kind {
                ImageThumbnailKind::Image => {
                    let thumbnail = load_thumbnail_rgba_with_cancel_timed(
                        &request.path,
                        match request.usage {
                            ImageThumbnailUsage::Standard => ThumbnailSpec::standard(request.size),
                            ImageThumbnailUsage::HoverPreview => ThumbnailSpec::hover(request.size),
                        },
                        cancel,
                        enabled,
                    );
                    let cache_read = loaded.timings.get(ThumbnailStage::CacheRead);
                    let cache_decode = loaded.timings.get(ThumbnailStage::CacheDecode);
                    loaded.timings = thumbnail.timings;
                    loaded.timings.set(ThumbnailStage::CacheRead, cache_read);
                    loaded
                        .timings
                        .set(ThumbnailStage::CacheDecode, cache_decode);
                    thumbnail.result
                }
                ImageThumbnailKind::Pdf => {
                    load_pdf_first_page_rgba(&request.path, request.size, cancel)
                }
                ImageThumbnailKind::Epub => {
                    load_epub_cover_rgba(&request.path, request.size, cancel)
                }
                ImageThumbnailKind::Video => {
                    load_video_thumbnail_rgba(&request.path, IMAGE_THUMBNAIL_SIZE, cancel)
                        .map(|extraction| extraction.value)
                        .map_err(|e| e.to_string())
                }
            }
        };
        loaded
            .timings
            .set(ThumbnailStage::Extract, started.map(|s| s.elapsed()));
        if result.is_ok() {
            loaded.outcome = ImageThumbnailLoadOutcome::Generated;
        }
        result.ok()
    })();
    if cancel.load(Ordering::Relaxed) {
        loaded.outcome = ImageThumbnailLoadOutcome::Cancelled;
    } else if let Some(image) = image {
        if loaded.outcome == ImageThumbnailLoadOutcome::Generated && cache_dir.is_some() {
            loaded.cache_image = Some(image.clone());
        }
        let started = enabled.then(Instant::now);
        loaded.image = Some(cached_thumbnail_image_from_rgba_with_animated_source(
            image,
            animated_source_for_request(request),
        ));
        loaded
            .timings
            .set(ThumbnailStage::RenderPrepare, started.map(|s| s.elapsed()));
    }
    loaded
}

/// Properties uses the same source policy, cache identity and decoder as hover.
/// Called on a background executor; a miss never delays the full-size viewer.
pub(crate) fn load_properties_thumbnail(
    path: &Path,
    size: u32,
    cancel: &AtomicBool,
) -> Option<Arc<RenderImage>> {
    // Avoid introducing new reads of remote/portable sources just for a placeholder.
    if path_is_remote_drive(path) || super::portable_devices::is_portable_path(path) {
        return None;
    }
    let entry = FileEntry::from_path(path.to_owned())?;
    let request = ImageThumbnailRequest {
        kind: ImageThumbnailKind::Image,
        usage: ImageThumbnailUsage::HoverPreview,
        size,
        source_policy: ThumbnailSourcePolicy::ReadSource,
        key: hover_image_preview_key(&entry, size),
        path: path.to_owned(),
        directory: path.parent()?.to_owned(),
    };
    load_or_create_thumbnail_with_timings(
        &request,
        image_thumbnail_cache_dir().as_deref(),
        cancel,
        false,
    )
    .image
    .map(|image| image.image)
}

fn load_portable_thumbnail_rgba(
    path: &Path,
    size: u32,
    cancel: &AtomicBool,
) -> Result<image::RgbaImage, String> {
    let bytes = crate::explorer::portable_devices::thumbnail(path, cancel)?;
    let image = image::load_from_memory(&bytes)
        .map_err(|error| format!("Could not decode the device thumbnail: {error}"))?;
    Ok(image.thumbnail(size, size).to_rgba8())
}

fn animated_source_for_request(request: &ImageThumbnailRequest) -> Option<AnimatedImageSource> {
    if super::portable_devices::is_portable_path(&request.path)
        || request.kind != ImageThumbnailKind::Image
        || request.usage != ImageThumbnailUsage::HoverPreview
    {
        return None;
    }

    animated_gif_source_for_path(&request.path, request.key.clone())
}

struct ImageThumbnailLoadResult {
    image: Option<CachedThumbnailImage>,
    cache_image: Option<image::RgbaImage>,
    cache_hit: Option<bool>,
    timings: ImageThumbnailExtractionTimings,
    outcome: ImageThumbnailLoadOutcome,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImageThumbnailLoadOutcome {
    CacheHit,
    Generated,
    Failed,
    Cancelled,
}

impl ImageThumbnailLoadResult {
    fn empty(outcome: ImageThumbnailLoadOutcome) -> Self {
        Self {
            image: None,
            cache_image: None,
            cache_hit: None,
            timings: ImageThumbnailExtractionTimings::default(),
            outcome,
        }
    }

    fn cache_write_job(
        &mut self,
        job: &ImageThumbnailLoadJob,
    ) -> Option<ImageThumbnailCacheWriteJob> {
        if self.outcome != ImageThumbnailLoadOutcome::Generated {
            return None;
        }

        Some(ImageThumbnailCacheWriteJob {
            cache_dir: job.cache_dir.clone()?,
            key: job.request.key.clone(),
            source_path: job.request.path.clone(),
            image: self.cache_image.take()?,
            queued_at: Instant::now(),
        })
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ImageThumbnailTimingBatch {
    enabled: bool,
    batch_started: Option<Instant>,
    requests: usize,
    cache_hits: usize,
    cache_misses: usize,
    generated: usize,
    failed: usize,
    cancelled: usize,
    discarded: usize,
    cache_writes_scheduled: usize,
    stages: [ImageThumbnailStageTimingStats; ThumbnailStage::COUNT],
}

impl Default for ImageThumbnailTimingBatch {
    fn default() -> Self {
        Self {
            enabled: false,
            batch_started: None,
            requests: 0,
            cache_hits: 0,
            cache_misses: 0,
            generated: 0,
            failed: 0,
            cancelled: 0,
            discarded: 0,
            cache_writes_scheduled: 0,
            stages: std::array::from_fn(|_| ImageThumbnailStageTimingStats::default()),
        }
    }
}

impl ImageThumbnailTimingBatch {
    fn start() -> Self {
        let enabled = crate::debug_options::icon_timings_enabled();
        Self {
            enabled,
            batch_started: enabled.then(Instant::now),
            ..Self::default()
        }
    }

    #[cfg(test)]
    fn enabled_for_test() -> Self {
        Self {
            enabled: true,
            batch_started: Some(Instant::now()),
            ..Self::default()
        }
    }

    fn enabled(&self) -> bool {
        self.enabled
    }

    fn now(&self) -> Option<Instant> {
        self.enabled.then(Instant::now)
    }

    fn record_request(&mut self) {
        if self.enabled {
            self.requests += 1;
        }
    }

    fn record_queue_wait(&mut self, elapsed: Duration) {
        if self.enabled {
            self.record_stage(ThumbnailStage::QueueWait, elapsed);
        }
    }

    fn record_load_result(&mut self, result: &ImageThumbnailLoadResult) {
        if !self.enabled {
            return;
        }

        if let Some(cache_hit) = result.cache_hit {
            if cache_hit {
                self.cache_hits += 1;
            } else {
                self.cache_misses += 1;
            }
        }
        let t = &result.timings;
        if t.reads.calls > 0 {
            crate::debug_options::log_icon_timing(format_args!(
                "image_thumbnails strategy={} bytes={} reads={} ranges={:?} chunks={}",
                t.strategy, t.reads.bytes, t.reads.calls, t.reads.ranges, t.chunks_decoded
            ));
        }
        self.record_timings(t);

        match result.outcome {
            ImageThumbnailLoadOutcome::CacheHit => {}
            ImageThumbnailLoadOutcome::Generated => self.generated += 1,
            ImageThumbnailLoadOutcome::Failed => self.failed += 1,
            ImageThumbnailLoadOutcome::Cancelled => self.cancelled += 1,
        }
    }

    fn record_commit(&mut self, started: Option<Instant>) {
        if !self.enabled {
            return;
        }

        if let Some(started) = started {
            self.record_stage(ThumbnailStage::Commit, started.elapsed());
        }
    }

    fn record_timings(&mut self, timings: &ImageThumbnailExtractionTimings) {
        for (stage, elapsed) in timings.stages() {
            if let Some(elapsed) = elapsed {
                self.record_stage(stage, elapsed);
            }
        }
    }

    fn record_discarded(&mut self) {
        if self.enabled {
            self.discarded += 1;
        }
    }

    fn record_cache_write_scheduled(&mut self) {
        if self.enabled {
            self.cache_writes_scheduled += 1;
        }
    }

    fn record_request_total(&mut self, started: Option<Instant>) {
        if !self.enabled {
            return;
        }

        if let Some(started) = started {
            self.record_stage(ThumbnailStage::RequestTotal, started.elapsed());
        }
    }

    fn finish(self) {
        if !self.enabled {
            return;
        }

        let batch_total = self
            .batch_started
            .map(|started| started.elapsed())
            .unwrap_or_default();
        for line in self.format_lines(batch_total) {
            crate::debug_options::log_icon_timing(format_args!("{line}"));
        }
    }

    fn format_lines(&self, batch_total: Duration) -> Vec<String> {
        if self.requests == 0 {
            return Vec::new();
        }

        let mut lines = vec![format!(
            "image_thumbnails total={} requests={} cache_hits={} cache_misses={} generated={} failed={} cancelled={} discarded={} cache_writes_scheduled={}",
            format_image_thumbnail_timing_duration(batch_total),
            self.requests,
            self.cache_hits,
            self.cache_misses,
            self.generated,
            self.failed,
            self.cancelled,
            self.discarded,
            self.cache_writes_scheduled
        )];
        for stage in ThumbnailStage::ALL {
            push_image_thumbnail_stage_line(&mut lines, stage.name(), self.stage(stage));
        }
        lines
    }

    fn record_stage(&mut self, stage: ThumbnailStage, elapsed: Duration) {
        self.stages[stage as usize].record(elapsed);
    }

    fn stage(&self, stage: ThumbnailStage) -> &ImageThumbnailStageTimingStats {
        &self.stages[stage as usize]
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct ImageThumbnailStageTimingStats {
    count: usize,
    total: Duration,
    fastest: Option<Duration>,
    slowest: Option<Duration>,
}

impl ImageThumbnailStageTimingStats {
    fn record(&mut self, elapsed: Duration) {
        self.count += 1;
        self.total += elapsed;
        self.fastest = Some(self.fastest.map_or(elapsed, |fastest| fastest.min(elapsed)));
        self.slowest = Some(self.slowest.map_or(elapsed, |slowest| slowest.max(elapsed)));
    }

    fn format_line(&self, stage: &str) -> Option<String> {
        if self.count == 0 {
            return None;
        }

        Some(format!(
            "image_thumbnails {stage} count={} total={} fastest={} slowest={}",
            self.count,
            format_image_thumbnail_timing_duration(self.total),
            format_image_thumbnail_timing_duration(self.fastest.unwrap_or_default()),
            format_image_thumbnail_timing_duration(self.slowest.unwrap_or_default())
        ))
    }
}

fn push_image_thumbnail_stage_line(
    lines: &mut Vec<String>,
    stage: &str,
    stats: &ImageThumbnailStageTimingStats,
) {
    if let Some(line) = stats.format_line(stage) {
        lines.push(line);
    }
}

fn format_image_thumbnail_timing_duration(elapsed: Duration) -> String {
    format!("{:.3}ms", elapsed.as_secs_f64() * 1000.0)
}

fn image_thumbnail_request_for_entry(
    entry: &FileEntry,
    directory: &Path,
    source_policy: ThumbnailSourcePolicy,
) -> Option<ImageThumbnailRequest> {
    if entry.is_directory_like() {
        return None;
    }

    let kind = image_thumbnail_kind_for_path(&entry.path)?;

    Some(ImageThumbnailRequest {
        kind,
        usage: ImageThumbnailUsage::Standard,
        size: IMAGE_THUMBNAIL_SIZE,
        source_policy,
        key: image_thumbnail_key(entry, kind),
        path: entry.path.clone(),
        directory: directory.to_path_buf(),
    })
}

pub(super) fn entry_may_have_hover_image_preview(entry: &FileEntry) -> bool {
    !entry.is_directory_like() && path_may_have_image_preview(&entry.path)
}

pub(super) fn entry_may_have_hover_pdf_preview(entry: &FileEntry) -> bool {
    !entry.is_directory_like() && path_may_have_pdf_preview(&entry.path)
}

pub(super) fn entry_may_have_hover_epub_preview(entry: &FileEntry) -> bool {
    !entry.is_directory_like() && path_may_have_epub_preview(&entry.path)
}

pub(super) fn entry_may_have_hover_video_preview(entry: &FileEntry) -> bool {
    !entry.is_directory_like() && path_may_have_video_metadata(&entry.path)
}

fn hover_image_preview_request_for_entry(
    entry: &FileEntry,
    directory: &Path,
    source_policy: ThumbnailSourcePolicy,
    size: u32,
) -> Option<ImageThumbnailRequest> {
    let kind = if super::portable_devices::is_portable_path(&entry.path)
        && entry_may_have_hover_video_preview(entry)
    {
        ImageThumbnailKind::Video
    } else if entry_may_have_hover_image_preview(entry) {
        ImageThumbnailKind::Image
    } else if entry_may_have_hover_pdf_preview(entry) {
        ImageThumbnailKind::Pdf
    } else if entry_may_have_hover_epub_preview(entry) {
        ImageThumbnailKind::Epub
    } else {
        return None;
    };

    Some(ImageThumbnailRequest {
        kind,
        usage: ImageThumbnailUsage::HoverPreview,
        size,
        source_policy,
        key: hover_image_preview_key(entry, size),
        path: entry.path.clone(),
        directory: directory.to_path_buf(),
    })
}

fn image_thumbnail_kind_for_path(path: &Path) -> Option<ImageThumbnailKind> {
    if path_may_have_image_preview(path) {
        Some(ImageThumbnailKind::Image)
    } else if path_may_have_epub_preview(path) {
        Some(ImageThumbnailKind::Epub)
    } else if path_may_have_video_metadata(path) {
        Some(ImageThumbnailKind::Video)
    } else {
        None
    }
}

fn image_thumbnail_key(entry: &FileEntry, kind: ImageThumbnailKind) -> String {
    image_thumbnail_key_for_usage(
        entry,
        kind,
        ImageThumbnailUsage::Standard,
        IMAGE_THUMBNAIL_SIZE,
    )
}

fn hover_image_preview_key(entry: &FileEntry, size: u32) -> String {
    let kind = if entry_may_have_hover_pdf_preview(entry) {
        ImageThumbnailKind::Pdf
    } else if entry_may_have_hover_epub_preview(entry) {
        ImageThumbnailKind::Epub
    } else {
        ImageThumbnailKind::Image
    };
    image_thumbnail_key_for_usage(entry, kind, ImageThumbnailUsage::HoverPreview, size)
}

fn image_thumbnail_key_for_usage(
    entry: &FileEntry,
    kind: ImageThumbnailKind,
    usage: ImageThumbnailUsage,
    size: u32,
) -> String {
    let mut hash = StableHash::new();
    hash.write_str(IMAGE_THUMBNAIL_CACHE_VERSION);
    hash.write_str(usage.cache_namespace(kind));
    hash.write_str(&normalized_path_key(&entry.path));
    hash.write_u64(entry.size.unwrap_or(0));
    hash.write_u64(system_time_key(entry.modified));
    if kind == ImageThumbnailKind::Image || usage == ImageThumbnailUsage::HoverPreview {
        hash.write_u64(u64::from(size));
    }
    format!("{:016x}", hash.finish())
}

fn system_time_key(time: Option<SystemTime>) -> u64 {
    time.and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| {
            duration
                .as_secs()
                .saturating_mul(1_000_000_000)
                .saturating_add(u64::from(duration.subsec_nanos()))
        })
        .unwrap_or(0)
}

fn read_cached_thumbnail(cache_dir: Option<&Path>, key: &str) -> Option<Vec<u8>> {
    fs::read(thumbnail_file_path(cache_dir, key)?)
        .ok()
        .and_then(valid_qoi_bytes)
}

fn write_cached_thumbnail(cache_dir: Option<&Path>, key: &str, bytes: &[u8]) -> bool {
    let Some(path) = thumbnail_file_path(cache_dir, key) else {
        return false;
    };
    write_atomic(&path, bytes).is_ok()
}

#[cfg(test)]
fn write_cached_thumbnail_with_source(
    cache_dir: Option<&Path>,
    key: &str,
    source_path: &Path,
    bytes: &[u8],
) -> bool {
    if !write_cached_thumbnail(cache_dir, key, bytes) {
        return false;
    }
    if let Some(cache_dir) = cache_dir {
        let mut manifest = load_disk_manifest(Some(cache_dir)).unwrap_or_default();
        manifest
            .mappings
            .insert(key.to_owned(), source_path.to_path_buf());
        let _ = save_disk_manifest(cache_dir, &manifest);
    }
    true
}

fn thumbnail_file_path(cache_dir: Option<&Path>, key: &str) -> Option<PathBuf> {
    if key.is_empty()
        || key
            .chars()
            .any(|ch| !ch.is_ascii_hexdigit() || ch.is_ascii_uppercase())
    {
        return None;
    }

    Some(cache_dir?.join(format!("{key}.qoi")))
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct DiskThumbnailManifest {
    version: String,
    #[serde(default)]
    mappings: HashMap<String, PathBuf>,
}

impl Default for DiskThumbnailManifest {
    fn default() -> Self {
        Self {
            version: IMAGE_THUMBNAIL_CACHE_VERSION.to_owned(),
            mappings: HashMap::new(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct ImageThumbnailCacheCleanupSummary {
    removed_mappings: usize,
    removed_files: usize,
}

pub(super) fn cleanup_stale_path_cache_entries() -> ImageThumbnailCacheCleanupSummary {
    let Some(cache_dir) = image_thumbnail_cache_dir() else {
        return ImageThumbnailCacheCleanupSummary::default();
    };
    cleanup_legacy_image_thumbnail_cache_dirs(&cache_dir);
    cleanup_stale_path_cache_entries_in_dir(&cache_dir)
}

fn cleanup_legacy_image_thumbnail_cache_dirs(current_cache_dir: &Path) {
    let Some(parent) = current_cache_dir.parent() else {
        return;
    };
    for version in LEGACY_IMAGE_THUMBNAIL_CACHE_VERSIONS {
        let legacy = parent.join(version);
        if legacy != current_cache_dir {
            let _ = fs::remove_dir_all(legacy);
        }
    }
}

fn cleanup_stale_path_cache_entries_in_dir(cache_dir: &Path) -> ImageThumbnailCacheCleanupSummary {
    let Some(mut manifest) = load_disk_manifest(Some(cache_dir)) else {
        return ImageThumbnailCacheCleanupSummary::default();
    };

    let mut removed_keys = Vec::new();
    manifest.mappings.retain(|key, source_path| {
        if matches!(source_path.try_exists(), Ok(false)) {
            removed_keys.push(key.clone());
            false
        } else {
            true
        }
    });

    if removed_keys.is_empty() {
        return ImageThumbnailCacheCleanupSummary::default();
    }

    let mut summary = ImageThumbnailCacheCleanupSummary {
        removed_mappings: removed_keys.len(),
        removed_files: 0,
    };
    for key in &removed_keys {
        if let Some(path) = thumbnail_file_path(Some(cache_dir), key)
            && path.is_file()
            && fs::remove_file(path).is_ok()
        {
            summary.removed_files += 1;
        }
    }
    let _ = save_disk_manifest(cache_dir, &manifest);
    summary
}

fn load_disk_manifest(cache_dir: Option<&Path>) -> Option<DiskThumbnailManifest> {
    let path = cache_dir?.join(DISK_MANIFEST_FILE_NAME);
    let manifest =
        serde_json::from_str::<DiskThumbnailManifest>(&fs::read_to_string(path).ok()?).ok()?;
    (manifest.version == IMAGE_THUMBNAIL_CACHE_VERSION).then_some(manifest)
}

fn save_disk_manifest(cache_dir: &Path, manifest: &DiskThumbnailManifest) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(manifest).map_err(io::Error::other)?;
    write_atomic(&cache_dir.join(DISK_MANIFEST_FILE_NAME), &json)
}

pub(super) fn dimensions_for_preview(width: u32, height: u32, size: u32) -> Option<(u32, u32)> {
    dimensions_for_longest_side(width, height, size)
}

#[cfg(test)]
fn cached_thumbnail_image_from_png_bytes(bytes: Vec<u8>) -> Option<CachedThumbnailImage> {
    cached_thumbnail_image_from_rgba(decode_png_rgba(&bytes)?).into()
}

fn encode_rgba_qoi_bytes(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    qoi::encode_to_vec(rgba, width, height).ok()
}

fn decode_cached_thumbnail_rgba(bytes: &[u8]) -> Option<image::RgbaImage> {
    let (header, pixels) = qoi::decode_to_vec(bytes).ok()?;
    header
        .channels
        .is_rgba()
        .then(|| image::RgbaImage::from_raw(header.width, header.height, pixels))?
}

#[cfg(test)]
fn decode_png_rgba(bytes: &[u8]) -> Option<image::RgbaImage> {
    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
        .ok()
        .map(image::DynamicImage::into_rgba8)
}

#[cfg(any(test, feature = "benchmarks"))]
fn cached_thumbnail_image_from_rgba(image: image::RgbaImage) -> CachedThumbnailImage {
    cached_thumbnail_image_from_rgba_with_animated_source(image, None)
}

fn cached_thumbnail_image_from_rgba_with_animated_source(
    mut image: image::RgbaImage,
    animated_source: Option<AnimatedImageSource>,
) -> CachedThumbnailImage {
    let width = image.width();
    let height = image.height();
    for pixel in image.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    CachedThumbnailImage {
        image: Arc::new(RenderImage::new(vec![image::Frame::new(image)])),
        width,
        height,
        animated_source,
    }
}

fn valid_qoi_bytes(bytes: Vec<u8>) -> Option<Vec<u8>> {
    bytes.starts_with(QOI_SIGNATURE).then_some(bytes)
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let tmp_path = path.with_extension("tmp");
    fs::write(&tmp_path, bytes)?;
    match fs::rename(&tmp_path, path) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = fs::remove_file(path);
            fs::rename(&tmp_path, path).map_err(|_| error)
        }
    }
}

fn image_thumbnail_cache_dir() -> Option<PathBuf> {
    image_thumbnail_cache_dir_for(current_config_platform(), env_path)
}

fn image_thumbnail_cache_dir_for(
    platform: ConfigPlatform,
    env_path: impl FnMut(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    platform_cache_dir(platform, env_path).map(|dir| dir.join(IMAGE_THUMBNAIL_CACHE_VERSION))
}

fn current_config_platform() -> ConfigPlatform {
    if cfg!(target_os = "macos") {
        ConfigPlatform::MacOS
    } else if cfg!(target_os = "windows") {
        ConfigPlatform::Windows
    } else {
        ConfigPlatform::Linux
    }
}

fn env_path(name: &str) -> Option<PathBuf> {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn platform_cache_dir(
    platform: ConfigPlatform,
    env_path: impl FnMut(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    config_dir_for(platform, env_path).map(|dir| dir.join("cache"))
}

fn normalized_path_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

#[cfg(feature = "benchmarks")]
pub mod benchmark_support {
    use std::{
        path::{Path, PathBuf},
        time::Instant,
    };

    pub fn prepare_rgba_thumbnail_for_benchmark(image: image::RgbaImage) -> (u32, u32) {
        let image = super::cached_thumbnail_image_from_rgba(image);
        (image.width, image.height)
    }

    /// Uses production request deduplication, queue selection, bounded workers,
    /// cache load and render preparation, and state commit. GPU presentation is
    /// intentionally excluded and must be measured in the running UI.
    pub fn queued_thumbnail_batch_for_benchmark(
        paths: &[PathBuf],
        size: u32,
        cache_dir: Option<&Path>,
        memory_hits: bool,
    ) -> serde_json::Value {
        use super::*;
        let mut cache = ImageThumbnailCacheInner::with_writer(cache_dir.map(Path::to_owned), None);
        let requests: Vec<_> = paths
            .iter()
            .map(|path| {
                let entry = FileEntry::from_path(path.clone()).expect("benchmark input metadata");
                let mut request = image_thumbnail_request_for_entry(
                    &entry,
                    path.parent().unwrap(),
                    ThumbnailSourcePolicy::ReadSource,
                )
                .unwrap();
                request.size = size;
                request.key =
                    image_thumbnail_key_for_usage(&entry, request.kind, request.usage, size);
                request
            })
            .collect();
        if memory_hits {
            for request in &requests {
                let loaded = load_or_create_thumbnail_with_timings(
                    request,
                    cache_dir,
                    &AtomicBool::new(false),
                    false,
                );
                cache.states.insert(
                    request.key.clone(),
                    ImageThumbnailState::Ready(loaded.image.expect("populate memory cache")),
                );
            }
        }
        let started = Instant::now();
        for request in requests {
            cache.thumbnail_for_request(request);
        }
        let mut generation = cache.loader_generation;
        let (send, receive) = std::sync::mpsc::channel();
        let mut active = 0;
        let mut first = None;
        let mut completed = 0;
        loop {
            while active < image_thumbnail_loader_concurrency() {
                let Some(job) = cache.next_load_job(generation) else {
                    break;
                };
                active += 1;
                let send = send.clone();
                super::super::thumbnail_io::pool().spawn(move || {
                    let loaded = load_or_create_thumbnail_with_timings(
                        &job.request,
                        job.cache_dir.as_deref(),
                        &job.cancel,
                        true,
                    );
                    send.send((job, loaded)).expect("benchmark receiver");
                });
            }
            if active == 0 {
                break;
            }
            let (job, loaded) = receive.recv().expect("benchmark worker");
            assert!(
                loaded.image.is_some(),
                "benchmark source failed: {}",
                job.request.path.display()
            );
            assert!(cache.finish_prepared_request(job.request, job.generation, loaded.image));
            if let Some(next) = cache.start_loader() {
                generation = next;
            }
            first.get_or_insert(started.elapsed());
            completed += 1;
            active -= 1;
        }
        serde_json::json!({"first_ready_ms": first.unwrap_or_else(|| started.elapsed()).as_secs_f64()*1000.0,
            "all_ready_ms": started.elapsed().as_secs_f64()*1000.0, "generated_jobs": completed,
            "cache_mode": if memory_hits { "memory" } else if cache_dir.is_some() { "disk" } else { "source" },
            "presentation": "render prepared and cache state committed; GPU frame excluded"})
    }

    pub fn encode_cached_thumbnail_for_benchmark(image: image::RgbaImage) -> Option<Vec<u8>> {
        super::encode_rgba_qoi_bytes(image.as_raw(), image.width(), image.height())
    }

    pub fn prepare_cached_thumbnail_for_benchmark(bytes: Vec<u8>) -> Option<(u32, u32)> {
        let image =
            super::cached_thumbnail_image_from_rgba(super::decode_cached_thumbnail_rgba(&bytes)?);
        Some((image.width, image.height))
    }

    pub fn write_cached_thumbnail_batch_for_benchmark(
        cache_dir: &Path,
        images: &[image::RgbaImage],
    ) -> usize {
        let jobs = images
            .iter()
            .enumerate()
            .map(|(index, image)| super::ImageThumbnailCacheWriteJob {
                cache_dir: cache_dir.to_path_buf(),
                key: format!("{index:016x}"),
                source_path: cache_dir.join(format!("source-{index}.png")),
                image: image.clone(),
                queued_at: Instant::now(),
            })
            .collect();
        let mut manifest = super::load_disk_manifest(Some(cache_dir)).unwrap_or_default();
        super::write_image_thumbnail_cache_batch(cache_dir, &mut manifest, jobs).written
    }

    pub fn queue_and_cancel_thumbnails_for_benchmark(count: usize) -> usize {
        let directory = PathBuf::from("benchmark-folder");
        let mut cache = super::ImageThumbnailCacheInner::with_writer(None, None);
        for index in 0..count {
            let request = super::ImageThumbnailRequest {
                kind: super::ImageThumbnailKind::Image,
                usage: super::ImageThumbnailUsage::Standard,
                size: super::IMAGE_THUMBNAIL_SIZE,
                source_policy: super::ThumbnailSourcePolicy::ReadSource,
                key: format!("benchmark-{index}"),
                path: directory.join(format!("image-{index}.png")),
                directory: directory.clone(),
            };
            let _ = cache.thumbnail_for_request(request);
        }
        let queued = cache.pending.len();
        let _ = cache.cancel_directory(&directory);
        queued + cache.pending.len()
    }
}

struct StableHash(u64);

impl StableHash {
    fn new() -> Self {
        Self(0xcbf2_9ce4_8422_2325)
    }

    fn finish(self) -> u64 {
        self.0
    }

    fn write_u8(&mut self, value: u8) {
        self.write_bytes(&[value]);
    }

    fn write_u64(&mut self, value: u64) {
        self.write_bytes(&value.to_le_bytes());
    }

    fn write_str(&mut self, value: &str) {
        self.write_bytes(value.as_bytes());
        self.write_u8(0xff);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 ^= u64::from(*byte);
            self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Headless GPUI window lifecycle workload for Windows process-memory sampling.
    #[gpui::test]
    #[ignore = "manual windowless process-memory comparison"]
    fn windowless_cache_memory_soak(cx: &mut gpui::TestAppContext) {
        struct CacheWindow;
        impl gpui::Render for CacheWindow {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut Context<Self>,
            ) -> impl gpui::IntoElement {
                gpui::div()
            }
        }
        cx.update(|cx| {
            initialize_for_test(cx);
            super::super::image_memory::initialize_window_cleanup(cx);
        });
        std::thread::sleep(Duration::from_secs(1));
        for cycle in 0..6 {
            let window = cx.add_window(|_, _| CacheWindow);
            let mut last_image = None;
            cx.update(|cx| {
                let mut cache = cx.global::<ImageThumbnailCache>().inner.borrow_mut();
                for item in 0..512 {
                    let request = request(&format!("cycle-{cycle}-{item}"), "folder");
                    let (_, generation) = cache.thumbnail_for_request(request.clone());
                    let generation = generation.unwrap();
                    cache.next_load_job(generation).unwrap();
                    let image = cached_thumbnail_image_from_rgba(image::RgbaImage::from_pixel(
                        128,
                        128,
                        image::Rgba([32, 64, 128, 255]),
                    ));
                    last_image = Some(Arc::downgrade(&image.image));
                    cache.finish_prepared_request(request, generation, Some(image));
                    cache.next_load_job(generation);
                }
                assert_eq!(cache.retention.retained_bytes(), 32 * 1024 * 1024);
                println!(
                    "cycle={} phase=browse entries={} decoded_mib=32.00",
                    cycle + 1,
                    cache.states.len()
                );
            });
            std::thread::sleep(Duration::from_millis(700));
            window
                .update(cx, |_, window, _| window.remove_window())
                .unwrap();
            cx.update(|cx| {
                let cache = cx.global::<ImageThumbnailCache>().inner.borrow();
                assert_eq!(cache.states.capacity(), 0);
                assert_eq!(cache.retention.retained_bytes(), 0);
                println!(
                    "cycle={} phase=closed entries=0 decoded_mib=0.00",
                    cycle + 1
                );
            });
            assert!(last_image.unwrap().upgrade().is_none());
            std::thread::sleep(Duration::from_millis(700));
        }
    }

    #[test]
    fn clearing_cache_cancels_loads_releases_capacity_and_preserves_disk_and_budgets() {
        let temp = TempDir::new();
        let mut cache = ImageThumbnailCacheInner::new(Some(temp.path().to_path_buf()));
        let ready = request("ready", "folder");
        let (_, generation) = cache.thumbnail_for_request(ready.clone());
        let generation = generation.unwrap();
        cache.next_load_job(generation).unwrap();
        cache.finish_request(ready.clone(), generation, Some(one_pixel_png_bytes()));
        let held = cache.thumbnail_for_request(ready).0.unwrap();
        let weak = Arc::downgrade(&held.image);
        let loading = request("loading", "folder");
        cache.thumbnail_for_request(loading.clone());
        let old_job = cache.next_load_job(generation).unwrap();
        cache.thumbnail_for_request(request("pending", "folder"));
        cache.clear_memory();
        assert!(old_job.cancel.load(Ordering::Relaxed));
        assert_eq!(cache.states.capacity(), 0);
        assert_eq!(cache.pending.capacity(), 0);
        assert_eq!(cache.retention.retained_bytes(), 0);
        assert!(!cache.loader_running);
        assert_eq!(cache.cache_dir.as_deref(), Some(temp.path()));
        assert!(!cache.finish_request(loading.clone(), generation, Some(one_pixel_png_bytes())));
        let (_, new_generation) = cache.thumbnail_for_request(loading.clone());
        let new_generation = new_generation.unwrap();
        assert_ne!(new_generation, generation);
        assert!(cache.next_load_job(generation).is_none());
        cache.next_load_job(new_generation).unwrap();
        assert!(!cache.finish_request(loading.clone(), generation, Some(one_pixel_png_bytes())));
        assert!(cache.finish_request(loading, new_generation, Some(one_pixel_png_bytes())));
        cache.retired_images.clear();
        assert!(weak.upgrade().is_some());
        drop(held);
        assert!(weak.upgrade().is_none());
    }

    /// Run in separate processes with and without EXPLORER_MEMORY_SOAK_BASELINE
    /// to compare Windows private bytes / working set for the original retain-all
    /// policy and the bounded cache. This profiles cache ownership, not the UI.
    #[test]
    #[ignore = "manual process-memory comparison"]
    fn thumbnail_cache_memory_soak() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        if std::env::var_os("EXPLORER_MEMORY_SOAK_BASELINE").is_some() {
            cache.retention =
                super::super::image_memory::ImageRetention::new(usize::MAX, usize::MAX);
        }
        std::thread::sleep(Duration::from_secs(1));
        for batch in 0..6 {
            for item in 0..1000 {
                let request = request(&format!("image-{batch}-{item}"), &format!("folder-{batch}"));
                let (_, generation) = cache.thumbnail_for_request(request.clone());
                let generation = generation.unwrap();
                cache.next_load_job(generation).unwrap();
                let image = cached_thumbnail_image_from_rgba(image::RgbaImage::from_pixel(
                    128,
                    128,
                    image::Rgba([32, 64, 128, 255]),
                ));
                assert!(cache.finish_prepared_request(request, generation, Some(image)));
                cache.next_load_job(generation);
                cache.retired_images.clear();
            }
            println!(
                "batch={} entries={} decoded_mib={:.2}",
                batch + 1,
                cache.states.len(),
                cache.retention.retained_bytes() as f64 / (1024.0 * 1024.0)
            );
            std::thread::sleep(Duration::from_millis(400));
        }
        std::thread::sleep(Duration::from_secs(1));
    }

    #[test]
    fn browsing_thousands_of_thumbnails_bounds_decoded_memory_and_failures() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        for i in 0..5000 {
            let request = request(&format!("image-{i}"), &format!("folder-{i}"));
            let (_, generation) = cache.thumbnail_for_request(request.clone());
            let generation = generation.unwrap();
            cache.next_load_job(generation).unwrap();
            let image = cached_thumbnail_image_from_rgba(image::RgbaImage::new(128, 128));
            assert!(cache.finish_prepared_request(request, generation, Some(image)));
            cache.next_load_job(generation);
            cache.retired_images.clear();
            assert!(cache.retention.retained_bytes() <= 32 * 1024 * 1024);
            assert!(cache.states.len() <= 2048);
        }
        assert!(!cache.states.contains_key("image-0"));
        for i in 0..5000 {
            let request = request(&format!("failed-{i}"), "missing");
            let (_, generation) = cache.thumbnail_for_request(request.clone());
            let generation = generation.unwrap();
            cache.next_load_job(generation).unwrap();
            assert!(cache.finish_prepared_request(request, generation, None));
            cache.next_load_job(generation);
            cache.retired_images.clear();
            assert!(cache.states.len() <= 2048);
        }
    }

    #[test]
    fn evicted_thumbnail_reloads_from_disk_without_reading_its_source() {
        let temp = TempDir::new();
        let mut cache = ImageThumbnailCacheInner::new(Some(temp.path().to_path_buf()));
        let request = ImageThumbnailRequest {
            source_policy: ThumbnailSourcePolicy::CacheOnly,
            path: temp.path().join("unavailable-source.png"),
            ..request("0123456789abcdef", "remote-folder")
        };
        assert!(write_cached_thumbnail(
            Some(temp.path()),
            &request.key,
            &encode_rgba_qoi_bytes(image::RgbaImage::new(4, 2).as_raw(), 4, 2).unwrap()
        ));
        cache.retention.set_limits(0, 0);
        for _ in 0..2 {
            let (_, generation) = cache.thumbnail_for_request(request.clone());
            let generation = generation.unwrap();
            let job = cache.next_load_job(generation).unwrap();
            let loaded = load_or_create_thumbnail_with_timings(
                &job.request,
                job.cache_dir.as_deref(),
                &job.cancel,
                false,
            );
            assert_eq!(loaded.outcome, ImageThumbnailLoadOutcome::CacheHit);
            assert!(cache.finish_prepared_request(request.clone(), generation, loaded.image));
            cache.next_load_job(generation);
            cache.trim();
            cache.retired_images.clear();
            assert!(!cache.states.contains_key(&request.key));
            assert!(
                thumbnail_file_path(Some(temp.path()), &request.key)
                    .unwrap()
                    .is_file()
            );
        }
    }

    #[test]
    fn thumbnail_shared_by_panes_is_kept_until_last_consumer_releases_it() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let request = request("shared", "folder");
        let (_, generation) = cache.thumbnail_for_request(request.clone());
        let generation = generation.unwrap();
        cache.next_load_job(generation).unwrap();
        cache.finish_request(request.clone(), generation, Some(one_pixel_png_bytes()));
        let first_pane = cache.thumbnail_for_request(request.clone()).0.unwrap();
        let second_pane = first_pane.clone();
        let dialog = first_pane.clone();
        let weak = Arc::downgrade(&first_pane.image);
        cache.retention = super::super::image_memory::ImageRetention::new(0, 0);
        cache.retention.insert(request.key.clone(), 4);
        cache.trim();
        assert!(cache.states.contains_key(&request.key));
        drop(first_pane);
        drop(second_pane);
        cache.trim();
        assert!(cache.states.contains_key(&request.key));
        drop(dialog);
        cache.trim();
        assert!(!cache.states.contains_key(&request.key));
        cache.retired_images.clear();
        assert!(weak.upgrade().is_none());
    }

    #[test]
    fn finishing_hover_placeholder_does_not_permanently_pin_standard_thumbnail() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let standard = request("standard", "folder");
        let (_, generation) = cache.thumbnail_for_request(standard.clone());
        let generation = generation.unwrap();
        cache.next_load_job(generation).unwrap();
        cache.finish_request(standard.clone(), generation, Some(one_pixel_png_bytes()));
        cache.next_load_job(generation);
        let hover = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::HoverPreview,
            key: "hover".into(),
            ..standard.clone()
        };
        let (_, generation) = cache.hover_preview_for_request(hover.clone(), standard.clone());
        let generation = generation.unwrap();
        cache.next_load_job(generation).unwrap();
        cache.finish_request(hover, generation, Some(one_pixel_png_bytes()));
        assert!(cache.retired_images.is_empty());
        let image = cache
            .states
            .get(&standard.key)
            .unwrap()
            .thumbnail()
            .unwrap();
        assert_eq!(Arc::strong_count(&image.image), 2);
    }
    use crate::explorer::{entry::FileEntry, test_support::TempDir};
    use std::io::Cursor;

    #[test]
    fn thumbnail_cache_version_invalidates_prepared_render_images() {
        assert_eq!(IMAGE_THUMBNAIL_CACHE_VERSION, "image-thumbnails-v2");
    }

    #[test]
    fn thumbnail_cache_dirs_follow_platform_conventions() {
        assert_eq!(
            image_thumbnail_cache_dir_for(ConfigPlatform::MacOS, |name| {
                (name == "HOME").then(|| PathBuf::from("home"))
            }),
            Some(
                PathBuf::from("home")
                    .join(".config")
                    .join("explorer")
                    .join("cache")
                    .join(IMAGE_THUMBNAIL_CACHE_VERSION)
            )
        );
        assert_eq!(
            image_thumbnail_cache_dir_for(ConfigPlatform::Windows, |name| {
                (name == "USERPROFILE").then(|| PathBuf::from("profile"))
            }),
            Some(
                PathBuf::from("profile")
                    .join(".config")
                    .join("explorer")
                    .join("cache")
                    .join(IMAGE_THUMBNAIL_CACHE_VERSION)
            )
        );
        assert_eq!(
            image_thumbnail_cache_dir_for(ConfigPlatform::Windows, |name| {
                (name == "LOCALAPPDATA").then(|| PathBuf::from("local"))
            }),
            None
        );
        assert_eq!(
            image_thumbnail_cache_dir_for(ConfigPlatform::Linux, |name| {
                (name == "XDG_CONFIG_HOME").then(|| PathBuf::from("xdg"))
            }),
            Some(
                PathBuf::from("xdg")
                    .join("explorer")
                    .join("cache")
                    .join(IMAGE_THUMBNAIL_CACHE_VERSION)
            )
        );
        assert_eq!(
            image_thumbnail_cache_dir_for(ConfigPlatform::Linux, |name| {
                (name == "XDG_CACHE_HOME").then(|| PathBuf::from("xdg-cache"))
            }),
            None
        );
    }

    #[test]
    fn thumbnail_requests_include_supported_image_extensions() {
        for name in ["image.png", "photo.jpg", "poster.webp", "vector.svg"] {
            let entry = FileEntry::test(name, false, Some(1), Some(UNIX_EPOCH));
            let request = image_thumbnail_request_for_entry(
                &entry,
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
            )
            .unwrap_or_else(|| panic!("expected request for {name}"));
            assert_eq!(request.kind, ImageThumbnailKind::Image);
            assert_eq!(request.usage, ImageThumbnailUsage::Standard);
        }
    }

    #[test]
    fn thumbnail_requests_include_supported_video_extensions() {
        for name in ["movie.mp4", "clip.mkv", "camera.mov"] {
            let entry = FileEntry::test(name, false, Some(1), Some(UNIX_EPOCH));
            let request = image_thumbnail_request_for_entry(
                &entry,
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
            )
            .unwrap_or_else(|| panic!("expected request for {name}"));
            assert_eq!(request.kind, ImageThumbnailKind::Video);
            assert_eq!(request.usage, ImageThumbnailUsage::Standard);
        }
    }

    #[test]
    fn thumbnail_requests_skip_directories_and_non_images() {
        assert!(
            image_thumbnail_request_for_entry(
                &FileEntry::test("folder", true, None, Some(UNIX_EPOCH)),
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
            )
            .is_none()
        );
        assert!(
            image_thumbnail_request_for_entry(
                &FileEntry::test("notes.txt", false, Some(1), Some(UNIX_EPOCH)),
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
            )
            .is_none()
        );
    }

    #[test]
    fn thumbnail_key_changes_when_file_metadata_changes() {
        let first = FileEntry::test("image.png", false, Some(1), Some(UNIX_EPOCH));
        let second = FileEntry::test(
            "image.png",
            false,
            Some(2),
            Some(UNIX_EPOCH + Duration::from_secs(1)),
        );

        assert_ne!(
            image_thumbnail_key(&first, ImageThumbnailKind::Image),
            image_thumbnail_key(&second, ImageThumbnailKind::Image)
        );
    }

    #[test]
    fn standard_image_thumbnail_key_uses_current_cache_namespace() {
        let entry = FileEntry::test("image.png", false, Some(1), Some(UNIX_EPOCH));

        assert_eq!(
            image_thumbnail_key(&entry, ImageThumbnailKind::Image),
            "88f096310d0fc838"
        );
    }

    #[test]
    fn thumbnail_keys_are_namespaced_by_media_kind() {
        let entry = FileEntry::test("clip.mp4", false, Some(1), Some(UNIX_EPOCH));

        assert_ne!(
            image_thumbnail_key(&entry, ImageThumbnailKind::Image),
            image_thumbnail_key(&entry, ImageThumbnailKind::Video)
        );
    }

    #[test]
    fn standard_video_thumbnail_cache_namespace_is_versioned_independently() {
        assert_eq!(
            ImageThumbnailUsage::Standard.cache_namespace(ImageThumbnailKind::Image),
            "image-v3"
        );
        assert_eq!(
            ImageThumbnailUsage::Standard.cache_namespace(ImageThumbnailKind::Pdf),
            "pdf"
        );
        assert_eq!(
            ImageThumbnailUsage::Standard.cache_namespace(ImageThumbnailKind::Video),
            "video-v2"
        );
        assert_eq!(
            ImageThumbnailUsage::HoverPreview.cache_namespace(ImageThumbnailKind::Video),
            "video-hover-preview"
        );
    }

    #[test]
    fn hover_preview_key_is_distinct_from_standard_image_thumbnail_key() {
        let entry = FileEntry::test("image.png", false, Some(1), Some(UNIX_EPOCH));
        let preview = hover_image_preview_request_for_entry(
            &entry,
            Path::new("folder"),
            ThumbnailSourcePolicy::ReadSource,
            HOVER_IMAGE_PREVIEW_SIZE,
        )
        .expect("expected hover preview request");

        assert_eq!(preview.kind, ImageThumbnailKind::Image);
        assert_eq!(preview.usage, ImageThumbnailUsage::HoverPreview);
        assert_eq!(preview.usage.cache_namespace(preview.kind), "image-v3");
        assert_eq!(
            preview.key,
            hover_image_preview_key(&entry, HOVER_IMAGE_PREVIEW_SIZE)
        );
        assert_ne!(
            preview.key,
            image_thumbnail_key(&entry, ImageThumbnailKind::Image)
        );
        assert_ne!(
            preview.key,
            hover_image_preview_key(&entry, HOVER_IMAGE_PREVIEW_SIZE + 1)
        );
    }

    #[test]
    fn hover_preview_requests_include_images_pdfs_and_epubs_only() {
        assert!(
            hover_image_preview_request_for_entry(
                &FileEntry::test("folder", true, None, Some(UNIX_EPOCH)),
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
                HOVER_IMAGE_PREVIEW_SIZE,
            )
            .is_none()
        );
        assert!(
            hover_image_preview_request_for_entry(
                &FileEntry::test("notes.txt", false, Some(1), Some(UNIX_EPOCH)),
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
                HOVER_IMAGE_PREVIEW_SIZE,
            )
            .is_none()
        );
        assert!(
            hover_image_preview_request_for_entry(
                &FileEntry::test("clip.mp4", false, Some(1), Some(UNIX_EPOCH)),
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
                HOVER_IMAGE_PREVIEW_SIZE,
            )
            .is_none()
        );
        assert!(
            hover_image_preview_request_for_entry(
                &FileEntry::test("image.png", false, Some(1), Some(UNIX_EPOCH)),
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
                HOVER_IMAGE_PREVIEW_SIZE,
            )
            .is_some()
        );
        let pdf = hover_image_preview_request_for_entry(
            &FileEntry::test("document.PDF", false, Some(1), Some(UNIX_EPOCH)),
            Path::new("folder"),
            ThumbnailSourcePolicy::ReadSource,
            HOVER_IMAGE_PREVIEW_SIZE,
        )
        .expect("expected PDF hover preview request");
        assert_eq!(pdf.kind, ImageThumbnailKind::Pdf);
        assert_eq!(pdf.usage, ImageThumbnailUsage::HoverPreview);
        assert_eq!(pdf.usage.cache_namespace(pdf.kind), "pdf-hover-preview-v1");
        assert!(
            image_thumbnail_request_for_entry(
                &FileEntry::test("document.pdf", false, Some(1), Some(UNIX_EPOCH)),
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
            )
            .is_none(),
            "PDFs should not receive standard file-list thumbnails"
        );
    }

    #[test]
    fn pdf_hover_preview_key_changes_with_metadata_and_requested_size() {
        let first = FileEntry::test("document.pdf", false, Some(1), Some(UNIX_EPOCH));
        let changed = FileEntry::test(
            "document.pdf",
            false,
            Some(2),
            Some(UNIX_EPOCH + Duration::from_secs(1)),
        );

        assert_ne!(
            hover_image_preview_key(&first, HOVER_IMAGE_PREVIEW_SIZE),
            hover_image_preview_key(&changed, HOVER_IMAGE_PREVIEW_SIZE)
        );
        assert_ne!(
            hover_image_preview_key(&first, HOVER_IMAGE_PREVIEW_SIZE),
            hover_image_preview_key(&first, HOVER_IMAGE_PREVIEW_SIZE + 1)
        );
    }

    #[test]
    fn epub_requests_include_icon_thumbnails_and_exclude_directories() {
        let entry = FileEntry::test("book.EPUB", false, Some(1), Some(UNIX_EPOCH));
        let request = hover_image_preview_request_for_entry(
            &entry,
            Path::new("folder"),
            ThumbnailSourcePolicy::ReadSource,
            240,
        )
        .unwrap();
        assert_eq!(request.kind, ImageThumbnailKind::Epub);
        assert_eq!(request.usage, ImageThumbnailUsage::HoverPreview);
        assert_eq!(request.size, 240);
        assert_eq!(
            request.usage.cache_namespace(request.kind),
            "epub-hover-preview-v1"
        );
        assert!(
            image_thumbnail_request_for_entry(
                &entry,
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
            )
            .is_some_and(|request| request.kind == ImageThumbnailKind::Epub
                && request.usage == ImageThumbnailUsage::Standard)
        );
        let directory = FileEntry::test("folder.epub", true, None, None);
        assert!(!entry_may_have_hover_epub_preview(&directory));
        assert!(
            hover_image_preview_request_for_entry(
                &directory,
                Path::new("folder"),
                ThumbnailSourcePolicy::ReadSource,
                240,
            )
            .is_none()
        );
    }

    #[test]
    fn epub_preview_cache_identity_includes_kind_path_metadata_and_size() {
        let entry = FileEntry::test("book.epub", false, Some(1), Some(UNIX_EPOCH));
        let key = hover_image_preview_key(&entry, 400);
        for changed in [
            FileEntry::test("other.epub", false, Some(1), Some(UNIX_EPOCH)),
            FileEntry::test("book.epub", false, Some(2), Some(UNIX_EPOCH)),
            FileEntry::test(
                "book.epub",
                false,
                Some(1),
                Some(UNIX_EPOCH + Duration::from_secs(1)),
            ),
        ] {
            assert_ne!(key, hover_image_preview_key(&changed, 400));
        }
        assert_ne!(key, hover_image_preview_key(&entry, 240));
        assert_ne!(
            key,
            image_thumbnail_key_for_usage(
                &entry,
                ImageThumbnailKind::Image,
                ImageThumbnailUsage::HoverPreview,
                400,
            )
        );
    }

    #[test]
    fn epub_cover_round_trips_through_disk_cache_without_reading_source() {
        use crate::explorer::epub_hover_preview::test_support::{raster_cover, write_epub};
        let temp = TempDir::new();
        let path = temp.path().join("book.epub");
        let bytes = raster_cover(4, 8, image::ImageFormat::Png);
        write_epub(
            &path,
            "3.0",
            Some(("cover.png", "image/png")),
            Some(("cover.png", &bytes)),
        );
        let entry = FileEntry::from_path(path.clone()).unwrap();
        let request = hover_image_preview_request_for_entry(
            &entry,
            temp.path(),
            ThumbnailSourcePolicy::ReadSource,
            240,
        )
        .unwrap();
        let cancel = AtomicBool::new(false);
        let generated =
            load_or_create_thumbnail_cache_bytes(&request, Some(temp.path()), &cancel).unwrap();
        assert_eq!(
            decode_cached_thumbnail_rgba(&generated)
                .unwrap()
                .dimensions(),
            (120, 240)
        );
        assert!(write_cached_thumbnail(
            Some(temp.path()),
            &request.key,
            &generated
        ));
        fs::remove_file(path).unwrap();
        let cache_only = ImageThumbnailRequest {
            source_policy: ThumbnailSourcePolicy::CacheOnly,
            ..request
        };
        let cached =
            load_or_create_thumbnail_with_timings(&cache_only, Some(temp.path()), &cancel, true);
        assert_eq!(cached.outcome, ImageThumbnailLoadOutcome::CacheHit);
        let preview = cached.image.unwrap();
        assert_eq!((preview.width, preview.height), (120, 240));
        assert!(preview.animated_source.is_none());
        assert!(cached.timings.get(ThumbnailStage::Extract).is_none());
    }

    #[test]
    fn failed_epub_hover_preview_does_not_reschedule_the_same_request() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let entry = FileEntry::test("missing.epub", false, Some(1), Some(UNIX_EPOCH));
        let request = hover_image_preview_request_for_entry(
            &entry,
            Path::new("folder"),
            ThumbnailSourcePolicy::ReadSource,
            400,
        )
        .unwrap();
        let (_, generation) = cache.hover_preview_for_request(request.clone(), None);
        let generation = generation.unwrap();
        let job = cache.next_load_job(generation).unwrap();
        assert!(cache.finish_request(job.request, generation, None));
        let (preview, restart) = cache.hover_preview_for_request(request, None);
        assert!(matches!(preview, HoverImagePreviewLookup::Failed));
        assert!(restart.is_none());
        assert!(cache.pending.is_empty());
    }

    #[test]
    fn early_grid_requests_skip_unrelated_tiles_and_deduplicate_render_requests() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let directory = Path::new("photos");
        let entries = [
            FileEntry::test("folder.tif", true, None, None),
            FileEntry::test("clip.mp4", false, Some(32), None),
            FileEntry::test("notes.yml", false, Some(32), None),
            FileEntry::test("first.tif", false, Some(32), None),
            FileEntry::test("second.png", false, Some(32), None),
        ];
        let generation = cache.queue_grid_images(&entries[..4], directory).unwrap();
        assert_eq!(cache.pending.len(), 1);
        assert!(cache.queue_grid_images(&entries[..4], directory).is_none());
        let image = image_thumbnail_request_for_entry(
            &entries[3],
            directory,
            ThumbnailSourcePolicy::ReadSource,
        )
        .unwrap();
        assert!(
            cache
                .thumbnail_for_directory(image.clone(), Some(false))
                .1
                .is_none()
        );
        let job = cache.next_load_job(generation).unwrap();
        assert_eq!(job.request, image);
        assert!(cache.next_load_job(generation).is_none());
        assert!(cache.queue_grid_images(&entries[..4], directory).is_none());
        cache.cancel_directory(directory);
        assert!(job.cancel.load(Ordering::Relaxed));
        let next = cache.queue_grid_images(&entries, directory).unwrap();
        assert_ne!(next, generation);
        assert_eq!(cache.next_load_job(next).unwrap().request, image);
        assert!(!cache.finish_request(job.request, generation, None));
        assert_eq!(
            cache.next_load_job(next).unwrap().request.path,
            entries[4].path
        );
    }

    #[test]
    fn classified_remote_image_requests_keep_one_slot_per_directory() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let (_, generation) = cache.thumbnail_for_directory(request("first", "photos"), Some(true));
        cache.thumbnail_for_directory(request("second", "photos"), Some(true));
        cache.thumbnail_for_directory(request("third", "other"), Some(false));
        let generation = generation.unwrap();
        assert_eq!(
            cache.next_load_job(generation).unwrap().request.key,
            "first"
        );
        assert_eq!(
            cache.next_load_job(generation).unwrap().request.key,
            "third"
        );
        assert!(cache.next_load_job(generation).is_none());
    }

    #[test]
    fn cache_schedules_request_once() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let request = request("key", "folder");

        assert!(cache.thumbnail_for_request(request.clone()).0.is_none());
        assert_eq!(cache.pending.len(), 1);
        assert!(cache.thumbnail_for_request(request).0.is_none());
        assert_eq!(cache.pending.len(), 1);
    }

    #[test]
    fn image_thumbnail_timing_batch_omits_empty_batches() {
        let batch = ImageThumbnailTimingBatch::enabled_for_test();

        assert!(batch.format_lines(Duration::from_millis(1)).is_empty());
    }

    #[test]
    fn image_thumbnail_timing_batch_formats_stage_totals_fastest_and_slowest() {
        let mut batch = ImageThumbnailTimingBatch::enabled_for_test();
        batch.requests = 2;
        batch.record_stage(ThumbnailStage::QueueWait, Duration::from_millis(2));
        batch.record_stage(ThumbnailStage::QueueWait, Duration::from_micros(500));

        let lines = batch.format_lines(Duration::from_millis(3));
        let queue_wait = lines
            .iter()
            .find(|line| line.starts_with("image_thumbnails queue_wait "))
            .expect("queue_wait timing line");

        assert!(queue_wait.contains("count=2"));
        assert!(queue_wait.contains("total=2.500ms"));
        assert!(queue_wait.contains("fastest=0.500ms"));
        assert!(queue_wait.contains("slowest=2.000ms"));
    }

    #[test]
    fn image_thumbnail_timing_batch_formats_outcome_counters() {
        let mut batch = ImageThumbnailTimingBatch::enabled_for_test();
        batch.requests = 4;
        batch.cache_hits = 1;
        batch.cache_misses = 3;
        batch.generated = 2;
        batch.failed = 1;
        batch.cancelled = 1;
        batch.discarded = 1;
        batch.cache_writes_scheduled = 2;

        let lines = batch.format_lines(Duration::from_millis(15));
        let summary = lines.first().expect("summary line");

        assert!(summary.starts_with("image_thumbnails total=15.000ms"));
        assert!(summary.contains("requests=4"));
        assert!(summary.contains("cache_hits=1"));
        assert!(summary.contains("cache_misses=3"));
        assert!(summary.contains("generated=2"));
        assert!(summary.contains("failed=1"));
        assert!(summary.contains("cancelled=1"));
        assert!(summary.contains("discarded=1"));
        assert!(summary.contains("cache_writes_scheduled=2"));
    }

    #[test]
    fn image_thumbnail_timing_batch_formats_extraction_stage_lines() {
        let mut batch = ImageThumbnailTimingBatch::enabled_for_test();
        batch.requests = 1;
        let mut extraction_timings = ImageThumbnailExtractionTimings::default();
        for (stage, millis) in [
            (ThumbnailStage::SourceRead, 1),
            (ThumbnailStage::FormatDetect, 2),
            (ThumbnailStage::RasterDecode, 3),
            (ThumbnailStage::RgbaConvert, 4),
            (ThumbnailStage::SvgParse, 5),
            (ThumbnailStage::SvgRender, 6),
            (ThumbnailStage::SvgUnpremultiply, 7),
            (ThumbnailStage::ResizeCanvas, 8),
            (ThumbnailStage::PngEncode, 9),
            (ThumbnailStage::EmbeddedThumbnailScan, 11),
            (ThumbnailStage::EmbeddedThumbnailDecode, 12),
            (ThumbnailStage::TiffIfdScan, 13),
            (ThumbnailStage::TiffRawSample, 14),
            (ThumbnailStage::TiffChunkDecode, 15),
            (ThumbnailStage::TiffChunkSample, 16),
        ] {
            extraction_timings.record(stage, Duration::from_millis(millis));
        }
        extraction_timings.record(ThumbnailStage::Extract, Duration::from_millis(10));
        let result = ImageThumbnailLoadResult {
            timings: extraction_timings,
            ..ImageThumbnailLoadResult::empty(ImageThumbnailLoadOutcome::Generated)
        };

        batch.record_load_result(&result);
        let lines = batch.format_lines(Duration::from_millis(20));

        for stage in [
            "extract",
            "embedded_thumbnail_scan",
            "embedded_thumbnail_decode",
            "source_read",
            "format_detect",
            "raster_decode",
            "rgba_convert",
            "tiff_ifd_scan",
            "tiff_raw_sample",
            "tiff_chunk_decode",
            "tiff_chunk_sample",
            "svg_parse",
            "svg_render",
            "svg_unpremultiply",
            "resize_canvas",
            "png_encode",
        ] {
            assert!(
                lines
                    .iter()
                    .any(|line| line.starts_with(&format!("image_thumbnails {stage} "))),
                "missing timing line for {stage}"
            );
        }
    }

    #[test]
    fn cache_write_transfers_pixels_only_once_and_does_not_copy_without_a_cache() {
        let temp = TempDir::new();
        let path = temp.path().join("image.png");
        image::RgbaImage::from_pixel(2, 2, image::Rgba([1, 2, 3, 255]))
            .save(&path)
            .unwrap();
        let entry = FileEntry::from_path(path).unwrap();
        let request = image_thumbnail_request_for_entry(
            &entry,
            temp.path(),
            ThumbnailSourcePolicy::ReadSource,
        )
        .unwrap();
        let job = ImageThumbnailLoadJob {
            request,
            generation: 1,
            cache_dir: Some(temp.path().join("cache")),
            cancel: Arc::new(AtomicBool::new(false)),
            queued_at: Instant::now(),
        };
        let mut generated = load_or_create_thumbnail_with_timings(
            &job.request,
            job.cache_dir.as_deref(),
            &job.cancel,
            true,
        );
        assert_eq!(generated.outcome, ImageThumbnailLoadOutcome::Generated);
        let pixel_pointer = generated.cache_image.as_ref().unwrap().as_ptr();
        let write = generated.cache_write_job(&job).unwrap();
        assert_eq!(write.image.as_ptr(), pixel_pointer);
        assert_eq!(&write.image.as_raw()[..4], &[1, 2, 3, 255]);
        assert!(generated.cache_write_job(&job).is_none());
        let uncached =
            load_or_create_thumbnail_with_timings(&job.request, None, &job.cancel, false);
        assert!(uncached.image.is_some());
        assert!(uncached.cache_image.is_none());
        job.cancel.store(true, Ordering::Relaxed);
        let cancelled = load_or_create_thumbnail_with_timings(
            &job.request,
            job.cache_dir.as_deref(),
            &job.cancel,
            true,
        );
        assert_eq!(cancelled.outcome, ImageThumbnailLoadOutcome::Cancelled);
        assert!(cancelled.image.is_none());
    }

    #[test]
    fn thumbnail_timing_batch_records_optional_events_when_enabled() {
        let disabled = ImageThumbnailTimingBatch::start();
        assert_eq!(disabled.now().is_some(), disabled.enabled());

        let mut batch = ImageThumbnailTimingBatch::enabled_for_test();
        assert!(batch.enabled());
        let started = batch.now();

        batch.record_request();
        batch.record_queue_wait(Duration::from_millis(2));
        batch.record_commit(started);
        batch.record_discarded();
        batch.record_cache_write_scheduled();
        batch.record_request_total(batch.now());

        assert_eq!(batch.requests, 1);
        assert_eq!(batch.stage(ThumbnailStage::QueueWait).count, 1);
        assert_eq!(batch.discarded, 1);
        assert_eq!(batch.cache_writes_scheduled, 1);
        assert!(batch.stage(ThumbnailStage::RequestTotal).count <= 1);

        batch.finish();
    }

    #[test]
    fn cached_thumbnail_round_trips_from_disk() {
        let temp = TempDir::new();
        let source = temp.path().join("image.png");
        fs::write(&source, png_bytes(4, 2)).unwrap();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source,
            directory: temp.path().to_path_buf(),
        };
        let cancel = AtomicBool::new(false);

        let generated =
            load_or_create_thumbnail_cache_bytes(&request, Some(temp.path()), &cancel).unwrap();
        assert_eq!(
            decode_cached_thumbnail_rgba(&generated).map(|image| image.dimensions()),
            Some((128, 64))
        );
        assert!(write_cached_thumbnail(
            Some(temp.path()),
            &request.key,
            &generated
        ));
        let cached =
            load_or_create_thumbnail_cache_bytes(&request, Some(temp.path()), &cancel).unwrap();

        assert_eq!(generated, cached);
        assert!(
            thumbnail_file_path(Some(temp.path()), &request.key)
                .unwrap()
                .is_file()
        );
    }

    #[test]
    fn corrupt_qoi_cache_entry_is_removed_and_regenerated() {
        let temp = TempDir::new();
        let source = temp.path().join("image.png");
        fs::write(&source, png_bytes(4, 2)).unwrap();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source,
            directory: temp.path().to_path_buf(),
        };
        let cache_path = thumbnail_file_path(Some(temp.path()), &request.key).unwrap();
        fs::write(&cache_path, b"qoif-corrupt").unwrap();

        let result = load_or_create_thumbnail_with_timings(
            &request,
            Some(temp.path()),
            &AtomicBool::new(false),
            true,
        );

        assert_eq!(result.outcome, ImageThumbnailLoadOutcome::Generated);
        assert_eq!(
            result.image.map(|image| (image.width, image.height)),
            Some((128, 64))
        );
        assert!(!cache_path.exists());
    }

    #[test]
    fn cache_writer_batches_qoi_files_and_one_manifest() {
        let temp = TempDir::new();
        let mut manifest = DiskThumbnailManifest::default();
        let jobs = (0..3)
            .map(|index| ImageThumbnailCacheWriteJob {
                cache_dir: temp.path().to_path_buf(),
                key: format!("{index:016x}"),
                source_path: temp.path().join(format!("source-{index}.png")),
                image: image::RgbaImage::from_pixel(4, 2, image::Rgba([index as u8, 40, 80, 255])),
                queued_at: Instant::now(),
            })
            .collect();

        let metrics = write_image_thumbnail_cache_batch(temp.path(), &mut manifest, jobs);

        assert_eq!(metrics.written, 3);
        assert_eq!(manifest.mappings.len(), 3);
        assert_eq!(load_disk_manifest(Some(temp.path())), Some(manifest));
        for index in 0..3 {
            let bytes = read_cached_thumbnail(Some(temp.path()), &format!("{index:016x}"))
                .expect("cached QOI");
            let image = decode_cached_thumbnail_rgba(&bytes).expect("decode cached QOI");
            assert_eq!(image.dimensions(), (4, 2));
            assert_eq!(
                image.get_pixel(0, 0),
                &image::Rgba([index as u8, 40, 80, 255])
            );
        }
    }

    #[test]
    fn saturated_cache_writer_drops_work_without_blocking() {
        let temp = TempDir::new();
        let (sender, _receiver) = mpsc::channel(1);
        let mut cache =
            ImageThumbnailCacheInner::with_writer(Some(temp.path().to_path_buf()), Some(sender));
        let job = |key: &str| ImageThumbnailCacheWriteJob {
            cache_dir: temp.path().to_path_buf(),
            key: key.to_owned(),
            source_path: temp.path().join("source.png"),
            image: image::RgbaImage::new(1, 1),
            queued_at: Instant::now(),
        };

        assert!(cache.queue_cache_write(job("0000000000000001")));
        assert!(cache.queue_cache_write(job("0000000000000002")));
        assert!(!cache.queue_cache_write(job("0000000000000003")));
    }

    #[test]
    fn cache_only_thumbnail_returns_cached_qoi() {
        let temp = TempDir::new();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::CacheOnly,
            key: "0123456789abcdef".to_owned(),
            path: temp.path().join("missing.png"),
            directory: temp.path().to_path_buf(),
        };
        write_cached_thumbnail(Some(temp.path()), &request.key, &qoi_bytes(4, 2));

        let result = load_or_create_thumbnail_with_timings(
            &request,
            Some(temp.path()),
            &AtomicBool::new(false),
            true,
        );

        assert_eq!(result.outcome, ImageThumbnailLoadOutcome::CacheHit);
        assert_eq!(
            result
                .image
                .as_ref()
                .map(|image| (image.width, image.height)),
            Some((4, 2))
        );
        assert!(result.timings.get(ThumbnailStage::Extract).is_none());
    }

    #[test]
    fn cache_only_thumbnail_miss_does_not_read_image_source() {
        let temp = TempDir::new();
        let source = temp.path().join("image.png");
        fs::write(&source, png_bytes(4, 2)).unwrap();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::CacheOnly,
            key: "0123456789abcdef".to_owned(),
            path: source,
            directory: temp.path().to_path_buf(),
        };

        let result = load_or_create_thumbnail_with_timings(
            &request,
            Some(temp.path()),
            &AtomicBool::new(false),
            true,
        );

        assert_eq!(result.outcome, ImageThumbnailLoadOutcome::Failed);
        assert!(result.image.is_none());
        assert!(result.timings.get(ThumbnailStage::Extract).is_none());
        assert_eq!(
            load_or_create_thumbnail_cache_bytes(
                &request,
                Some(temp.path()),
                &AtomicBool::new(false)
            ),
            None
        );
    }

    #[test]
    fn cache_only_video_thumbnail_miss_does_not_start_probe_or_ffmpeg() {
        let temp = TempDir::new();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Video,
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::CacheOnly,
            key: "0123456789abcdef".to_owned(),
            path: temp.path().join("movie.mp4"),
            directory: temp.path().to_path_buf(),
        };

        let result = load_or_create_thumbnail_with_timings(
            &request,
            Some(temp.path()),
            &AtomicBool::new(false),
            true,
        );

        assert_eq!(result.outcome, ImageThumbnailLoadOutcome::Failed);
        assert!(result.image.is_none());
        assert!(result.timings.get(ThumbnailStage::Extract).is_none());
    }

    #[test]
    fn cache_only_pdf_hover_miss_does_not_open_or_render_source() {
        let temp = TempDir::new();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Pdf,
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::CacheOnly,
            key: "0123456789abcdef".to_owned(),
            path: temp.path().join("missing.pdf"),
            directory: temp.path().to_path_buf(),
        };

        let result = load_or_create_thumbnail_with_timings(
            &request,
            Some(temp.path()),
            &AtomicBool::new(false),
            true,
        );

        assert_eq!(result.outcome, ImageThumbnailLoadOutcome::Failed);
        assert!(result.image.is_none());
        assert!(result.timings.get(ThumbnailStage::Extract).is_none());
    }

    #[test]
    fn cache_only_epub_hover_miss_does_not_open_source() {
        let temp = TempDir::new();
        let entry = FileEntry::test("missing.epub", false, Some(1), Some(UNIX_EPOCH));
        let request = hover_image_preview_request_for_entry(
            &entry,
            temp.path(),
            ThumbnailSourcePolicy::CacheOnly,
            400,
        )
        .unwrap();
        let result = load_or_create_thumbnail_with_timings(
            &request,
            Some(temp.path()),
            &AtomicBool::new(false),
            true,
        );
        assert_eq!(result.outcome, ImageThumbnailLoadOutcome::Failed);
        assert!(result.image.is_none());
        assert!(result.timings.get(ThumbnailStage::Extract).is_none());
    }

    #[test]
    fn cache_only_failed_thumbnail_can_retry_as_read_source() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let cache_only = ImageThumbnailRequest {
            source_policy: ThumbnailSourcePolicy::CacheOnly,
            ..request("shared", "folder")
        };
        let read_source = ImageThumbnailRequest {
            source_policy: ThumbnailSourcePolicy::ReadSource,
            ..cache_only.clone()
        };
        let (_, cache_only_generation) = cache.thumbnail_for_request(cache_only.clone());
        let cache_only_generation = cache_only_generation.expect("cache-only generation");
        let _job = cache
            .next_load_job(cache_only_generation)
            .expect("cache-only job");
        assert!(cache.finish_request(cache_only, cache_only_generation, None));
        assert!(cache.next_load_job(cache_only_generation).is_none());

        let (_, read_source_generation) = cache.thumbnail_for_request(read_source.clone());

        assert!(read_source_generation.is_some());
        assert!(matches!(
            cache.states.get(&read_source.key),
            Some(ImageThumbnailState::Pending { request, .. })
                if request.source_policy == ThumbnailSourcePolicy::ReadSource
        ));
    }

    #[test]
    fn cache_only_failed_hover_preview_can_retry_as_read_source() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let cache_only = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::CacheOnly,
            ..request("hover", "folder")
        };
        let read_source = ImageThumbnailRequest {
            source_policy: ThumbnailSourcePolicy::ReadSource,
            ..cache_only.clone()
        };
        let standard_request = ImageThumbnailRequest {
            key: "standard".to_owned(),
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            ..cache_only.clone()
        };
        let (_, cache_only_generation) =
            cache.hover_preview_for_request(cache_only.clone(), standard_request.clone());
        let cache_only_generation = cache_only_generation.expect("cache-only generation");
        let _job = cache
            .next_load_job(cache_only_generation)
            .expect("cache-only hover job");
        assert!(cache.finish_request(cache_only, cache_only_generation, None));
        assert!(cache.next_load_job(cache_only_generation).is_none());

        let (_, read_source_generation) =
            cache.hover_preview_for_request(read_source.clone(), standard_request);

        assert!(read_source_generation.is_some());
        assert!(matches!(
            cache.states.get(&read_source.key),
            Some(ImageThumbnailState::Pending { request, .. })
                if request.source_policy == ThumbnailSourcePolicy::ReadSource
                    && request.usage == ImageThumbnailUsage::HoverPreview
        ));
    }

    #[test]
    fn hover_preview_thumbnail_preserves_aspect_ratio() {
        let temp = TempDir::new();
        let source = temp.path().join("image.png");
        fs::write(&source, png_bytes(8, 4)).unwrap();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source,
            directory: temp.path().to_path_buf(),
        };
        let cancel = AtomicBool::new(false);

        let generated =
            load_or_create_thumbnail_cache_bytes(&request, Some(temp.path()), &cancel).unwrap();
        let image =
            cached_thumbnail_image_from_rgba(decode_cached_thumbnail_rgba(&generated).unwrap());

        assert_eq!((image.width, image.height), (400, 200));
    }

    #[test]
    fn hover_preview_lookup_uses_placeholder_dimensions_without_file_io() {
        let temp = TempDir::new();
        let source = temp.path().join("image.png");
        fs::write(&source, png_bytes(8, 4)).unwrap();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source,
            directory: temp.path().to_path_buf(),
        };
        let mut cache = ImageThumbnailCacheInner::new(None);

        let standard_request = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            key: "fedcba9876543210".to_owned(),
            ..request.clone()
        };
        let (lookup, generation) =
            cache.hover_preview_for_request(request.clone(), standard_request.clone());

        assert!(generation.is_some());
        assert!(matches!(
            lookup,
            HoverImagePreviewLookup::Loading {
                width: 400,
                height: 400,
                thumbnail: None
            }
        ));
        assert!(matches!(
            cache.hover_preview_for_request(request, standard_request).0,
            HoverImagePreviewLookup::Loading {
                width: 400,
                height: 400,
                thumbnail: None
            }
        ));
    }

    #[gpui::test]
    fn hover_image_preview_request_uses_cache_only_when_standard_policy_is_cache_only(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|app| initialize_for_test(app));
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            let settings = crate::settings::ExplorerSettings {
                view: crate::settings::ViewSettings {
                    media_preview_size: 720,
                    ..crate::settings::ViewSettings::default()
                },
                ..crate::settings::ExplorerSettings::default()
            };
            let mut view = ExplorerView::new_unloaded_with_settings_for_test(
                PathBuf::from("remote"),
                Some(focus_handle),
                &settings,
            );
            view.thumbnail_source_policy = ThumbnailSourcePolicy::CacheOnly;
            view
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                let entry = FileEntry::test("image.png", false, Some(1), Some(UNIX_EPOCH));

                assert!(matches!(
                    view.hover_image_preview_for_entry(&entry, cx),
                    Some(HoverImagePreviewLookup::Loading {
                        width: 720,
                        height: 720,
                        thumbnail: None,
                    })
                ));

                let hover_key = hover_image_preview_key(&entry, 720);
                let standard_key = image_thumbnail_key(&entry, ImageThumbnailKind::Image);
                let cache = cx.global::<ImageThumbnailCache>();
                let cache = cache.inner.borrow();
                assert!(matches!(
                    cache.states.get(&hover_key),
                    Some(ImageThumbnailState::Pending { request, .. })
                        if request.source_policy == ThumbnailSourcePolicy::CacheOnly
                            && request.usage == ImageThumbnailUsage::HoverPreview
                ));
                assert!(!cache.states.contains_key(&standard_key));
            });
        });
    }

    #[test]
    fn hover_preview_reuses_ready_standard_thumbnail_without_loading_it() {
        let temp = TempDir::new();
        let source = temp.path().join("image.png");
        fs::write(&source, png_bytes(8, 4)).unwrap();
        let hover_request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source.clone(),
            directory: temp.path().to_path_buf(),
        };
        let standard_request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "fedcba9876543210".to_owned(),
            path: source,
            directory: temp.path().to_path_buf(),
        };
        let thumbnail =
            cached_thumbnail_image_from_png_bytes(png_bytes(128, 128)).expect("thumbnail");
        let mut cache = ImageThumbnailCacheInner::new(None);
        cache.states.insert(
            standard_request.key.clone(),
            ImageThumbnailState::Ready(thumbnail),
        );

        let (lookup, generation) =
            cache.hover_preview_for_request(hover_request, standard_request.clone());

        assert!(generation.is_some());
        assert!(matches!(
            lookup,
            HoverImagePreviewLookup::Loading {
                width: 400,
                height: 400,
                thumbnail: Some(CachedThumbnailImage {
                    width: 128,
                    height: 128,
                    ..
                })
            }
        ));
        assert_eq!(cache.pending.len(), 1);
        assert!(matches!(
            cache.states.get(&standard_request.key),
            Some(ImageThumbnailState::Ready(_))
        ));
    }

    #[test]
    fn hover_preview_replaces_loading_thumbnail_with_ready_preview() {
        let temp = TempDir::new();
        let source = temp.path().join("image.png");
        fs::write(&source, png_bytes(8, 4)).unwrap();
        let hover_request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source.clone(),
            directory: temp.path().to_path_buf(),
        };
        let standard_request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "fedcba9876543210".to_owned(),
            path: source,
            directory: temp.path().to_path_buf(),
        };
        let thumbnail =
            cached_thumbnail_image_from_png_bytes(png_bytes(128, 128)).expect("thumbnail");
        let mut cache = ImageThumbnailCacheInner::new(None);
        cache.states.insert(
            standard_request.key.clone(),
            ImageThumbnailState::Ready(thumbnail),
        );
        let (_, generation) =
            cache.hover_preview_for_request(hover_request.clone(), standard_request.clone());
        let generation = generation.expect("loader generation");
        let _job = cache.next_load_job(generation).expect("hover preview job");

        assert!(cache.finish_request(hover_request.clone(), generation, Some(png_bytes(400, 200))));

        assert!(matches!(
            cache
                .hover_preview_for_request(hover_request, standard_request)
                .0,
            HoverImagePreviewLookup::Ready(CachedThumbnailImage {
                width: 400,
                height: 200,
                ..
            })
        ));
    }

    #[test]
    fn generated_gif_hover_preview_keeps_animated_source_path() {
        let temp = TempDir::new();
        let source = temp.path().join("loop.gif");
        fs::write(&source, animated_gif_bytes(8, 4)).unwrap();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source.clone(),
            directory: temp.path().to_path_buf(),
        };
        let cancel = AtomicBool::new(false);

        let result = load_or_create_thumbnail_with_timings(&request, None, &cancel, false);

        let image = result.image.expect("generated hover preview");
        assert_eq!(image.width, 400);
        assert_eq!(image.height, 200);
        assert_eq!(
            image.animated_source.as_ref().map(|source| &source.path),
            Some(&source)
        );
        assert_eq!(
            image
                .animated_source
                .as_ref()
                .map(|source| source.cache_key.as_str()),
            Some(request.key.as_str())
        );
    }

    #[test]
    fn cached_gif_hover_preview_keeps_animated_source_path() {
        let temp = TempDir::new();
        let source = temp.path().join("loop.gif");
        fs::write(&source, animated_gif_bytes(8, 4)).unwrap();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source.clone(),
            directory: temp.path().to_path_buf(),
        };
        assert!(write_cached_thumbnail(
            Some(temp.path()),
            &request.key,
            &qoi_bytes(400, 200),
        ));
        let cancel = AtomicBool::new(false);

        let result =
            load_or_create_thumbnail_with_timings(&request, Some(temp.path()), &cancel, false);

        let image = result.image.expect("cached hover preview");
        assert_eq!(
            image.animated_source.as_ref().map(|source| &source.path),
            Some(&source)
        );
    }

    #[test]
    fn hover_preview_does_not_read_standard_thumbnail_disk_cache_on_render_path() {
        let temp = TempDir::new();
        let source = temp.path().join("image.png");
        fs::write(&source, png_bytes(8, 4)).unwrap();
        let hover_request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source.clone(),
            directory: temp.path().to_path_buf(),
        };
        let standard_request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "fedcba9876543210".to_owned(),
            path: source,
            directory: temp.path().to_path_buf(),
        };
        assert!(write_cached_thumbnail(
            Some(temp.path()),
            &standard_request.key,
            &qoi_bytes(128, 128)
        ));
        let mut cache = ImageThumbnailCacheInner::new(Some(temp.path().to_path_buf()));

        let (lookup, generation) =
            cache.hover_preview_for_request(hover_request, standard_request.clone());

        assert!(generation.is_some());
        assert!(matches!(
            lookup,
            HoverImagePreviewLookup::Loading {
                thumbnail: None,
                ..
            }
        ));
        assert_eq!(cache.pending.len(), 1);
        assert!(!cache.states.contains_key(&standard_request.key));
    }

    #[test]
    fn hover_preview_does_not_queue_missing_or_invalid_standard_thumbnail() {
        for invalid_cache in [false, true] {
            let temp = TempDir::new();
            let source = temp.path().join("image.png");
            fs::write(&source, png_bytes(8, 4)).unwrap();
            let hover_request = ImageThumbnailRequest {
                kind: ImageThumbnailKind::Image,
                usage: ImageThumbnailUsage::HoverPreview,
                size: HOVER_IMAGE_PREVIEW_SIZE,
                source_policy: ThumbnailSourcePolicy::ReadSource,
                key: "0123456789abcdef".to_owned(),
                path: source.clone(),
                directory: temp.path().to_path_buf(),
            };
            let standard_request = ImageThumbnailRequest {
                kind: ImageThumbnailKind::Image,
                usage: ImageThumbnailUsage::Standard,
                size: IMAGE_THUMBNAIL_SIZE,
                source_policy: ThumbnailSourcePolicy::ReadSource,
                key: "fedcba9876543210".to_owned(),
                path: source,
                directory: temp.path().to_path_buf(),
            };
            if invalid_cache {
                fs::write(
                    thumbnail_file_path(Some(temp.path()), &standard_request.key).unwrap(),
                    b"not qoi",
                )
                .unwrap();
            }
            let mut cache = ImageThumbnailCacheInner::new(Some(temp.path().to_path_buf()));

            let (lookup, generation) =
                cache.hover_preview_for_request(hover_request, standard_request.clone());

            assert!(generation.is_some());
            assert!(matches!(
                lookup,
                HoverImagePreviewLookup::Loading {
                    thumbnail: None,
                    ..
                }
            ));
            assert_eq!(cache.pending.len(), 1);
            assert!(!cache.states.contains_key(&standard_request.key));
        }
    }

    #[test]
    fn hover_preview_invalid_image_is_failed_by_background_loader() {
        let temp = TempDir::new();
        let source = temp.path().join("broken.png");
        fs::write(&source, b"not an image").unwrap();
        let request = ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "0123456789abcdef".to_owned(),
            path: source,
            directory: temp.path().to_path_buf(),
        };
        let mut cache = ImageThumbnailCacheInner::new(None);

        let standard_request = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            key: "fedcba9876543210".to_owned(),
            ..request.clone()
        };
        let (lookup, generation) = cache.hover_preview_for_request(request, standard_request);

        assert!(matches!(
            lookup,
            HoverImagePreviewLookup::Loading {
                width: 400,
                height: 400,
                thumbnail: None
            }
        ));
        assert!(generation.is_some());
        assert_eq!(cache.pending.len(), 1);
    }

    #[test]
    fn finish_request_stores_ready_thumbnail_dimensions() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let request = request("preview", "folder");
        push_pending(&mut cache, request.clone());
        let generation = cache.start_loader().unwrap();
        let _job = cache.next_load_job(generation).unwrap();

        assert!(cache.finish_request(request.clone(), generation, Some(png_bytes(400, 200))));
        let thumbnail = cache.thumbnail_for_request(request).0.unwrap();

        assert_eq!((thumbnail.width, thumbnail.height), (400, 200));
    }

    #[test]
    fn thumbnail_file_path_rejects_invalid_keys() {
        let dir = Path::new("cache");

        assert!(thumbnail_file_path(Some(dir), "../escape").is_none());
        assert!(thumbnail_file_path(Some(dir), "ABC").is_none());
        assert!(thumbnail_file_path(Some(dir), "").is_none());
        assert!(thumbnail_file_path(Some(dir), "0123456789abcdef").is_some());
    }

    #[test]
    fn thumbnail_cleanup_deletes_manifest_entries_for_missing_sources() {
        let temp = TempDir::new();
        let source = temp.path().join("missing.png");
        let key = "0123456789abcdef";
        assert!(write_cached_thumbnail_with_source(
            Some(temp.path()),
            key,
            &source,
            &qoi_bytes(4, 2),
        ));

        let summary = cleanup_stale_path_cache_entries_in_dir(temp.path());

        assert_eq!(
            summary,
            ImageThumbnailCacheCleanupSummary {
                removed_mappings: 1,
                removed_files: 1,
            }
        );
        assert!(thumbnail_file_path(Some(temp.path()), key).is_some_and(|path| !path.exists()));
        assert!(
            load_disk_manifest(Some(temp.path()))
                .unwrap()
                .mappings
                .is_empty()
        );
    }

    #[test]
    fn thumbnail_cleanup_keeps_manifest_entries_for_existing_sources() {
        let temp = TempDir::new();
        let source = temp.path().join("image.png");
        fs::write(&source, png_bytes(4, 2)).unwrap();
        let key = "0123456789abcdef";
        assert!(write_cached_thumbnail_with_source(
            Some(temp.path()),
            key,
            &source,
            &png_bytes(4, 2),
        ));

        let summary = cleanup_stale_path_cache_entries_in_dir(temp.path());

        assert_eq!(summary, ImageThumbnailCacheCleanupSummary::default());
        assert!(thumbnail_file_path(Some(temp.path()), key).is_some_and(|path| path.exists()));
        assert_eq!(
            load_disk_manifest(Some(temp.path()))
                .unwrap()
                .mappings
                .get(key),
            Some(&source)
        );
    }

    #[test]
    fn thumbnail_cleanup_leaves_unmapped_historical_files() {
        let temp = TempDir::new();
        let key = "0123456789abcdef";
        assert!(write_cached_thumbnail(
            Some(temp.path()),
            key,
            &qoi_bytes(4, 2),
        ));

        let summary = cleanup_stale_path_cache_entries_in_dir(temp.path());

        assert_eq!(summary, ImageThumbnailCacheCleanupSummary::default());
        assert!(thumbnail_file_path(Some(temp.path()), key).is_some_and(|path| path.exists()));
    }

    #[test]
    fn scheduled_cleanup_removes_legacy_thumbnail_cache_versions() {
        let temp = TempDir::new();
        let current = temp.path().join(IMAGE_THUMBNAIL_CACHE_VERSION);
        let legacy = temp.path().join("image-thumbnails-v1");
        fs::create_dir_all(&current).unwrap();
        fs::create_dir_all(&legacy).unwrap();
        fs::write(legacy.join("old.png"), b"old cache").unwrap();

        cleanup_legacy_image_thumbnail_cache_dirs(&current);

        assert!(current.is_dir());
        assert!(!legacy.exists());
    }

    #[test]
    fn cache_can_start_multiple_loading_jobs_for_generation() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let first = request("first", "folder");
        let second = request("second", "folder");
        push_pending(&mut cache, first.clone());
        push_pending(&mut cache, second.clone());
        let generation = cache.start_loader().unwrap();

        let first_job = cache.next_load_job(generation).unwrap();
        let second_job = cache.next_load_job(generation).unwrap();

        assert_eq!(first_job.request, first);
        assert_eq!(second_job.request, second);
        assert!(matches!(
            cache.states.get(&first_job.request.key),
            Some(ImageThumbnailState::Loading { .. })
        ));
        assert!(matches!(
            cache.states.get(&second_job.request.key),
            Some(ImageThumbnailState::Loading { .. })
        ));
    }

    #[test]
    fn hover_preview_is_dequeued_before_older_standard_thumbnails() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let first = request("first", "folder");
        let second = request("second", "folder");
        push_pending(&mut cache, first);
        push_pending(&mut cache, second);

        let hover = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "hover".to_owned(),
            ..request("hover-source", "folder")
        };
        let standard = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: "hover-standard".to_owned(),
            ..hover.clone()
        };
        let (_, generation) = cache.hover_preview_for_request(hover.clone(), standard);
        let generation = generation.expect("loader generation");

        assert_eq!(
            cache.next_load_job(generation).unwrap().request.key,
            hover.key
        );
    }

    #[test]
    fn local_grid_images_use_available_slots_and_allow_hover_to_run_next() {
        assert!((2..=8).contains(&image_thumbnail_loader_concurrency()));
        let mut cache = ImageThumbnailCacheInner::new(None);
        cache.budget = VideoThumbnailBudget::for_cpus(32);
        for i in 0..9 {
            push_pending(&mut cache, request(&format!("image-{i}"), "folder"));
        }
        let generation = cache.start_loader().unwrap();
        let jobs: Vec<_> = (0..8)
            .map(|_| cache.next_load_job(generation).unwrap())
            .collect();
        assert!(cache.next_load_job(generation).is_none());
        let hover = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::HoverPreview,
            ..request("hover", "folder")
        };
        let (_, next) = cache.hover_preview_for_request(hover.clone(), None);
        assert!(cache.finish_request(jobs[0].request.clone(), generation, None));
        assert_eq!(cache.next_load_job(next.unwrap()).unwrap().request, hover);
    }

    fn video_request(key: &str, directory: &str) -> ImageThumbnailRequest {
        ImageThumbnailRequest {
            kind: ImageThumbnailKind::Video,
            path: PathBuf::from(directory).join(format!("{key}.mp4")),
            ..request(key, directory)
        }
    }

    #[test]
    fn extra_slots_exclude_cache_only_and_portable_requests_and_keep_hover_priority() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        cache.budget = VideoThumbnailBudget::for_cpus(32);
        for i in 0..5 {
            let mut cached = request(&format!("image-{i}"), "folder");
            cached.source_policy = ThumbnailSourcePolicy::CacheOnly;
            push_pending(&mut cache, cached);
        }
        let generation = cache.start_loader().unwrap();
        let jobs = (0..4)
            .map(|_| cache.next_load_job(generation).unwrap())
            .collect::<Vec<_>>();
        let hover = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::HoverPreview,
            ..request("hover", "folder")
        };
        cache.hover_preview_for_request(hover.clone(), None);
        let mut cache_only = video_request("cached", "folder");
        cache_only.source_policy = ThumbnailSourcePolicy::CacheOnly;
        push_pending(&mut cache, cache_only);
        let mut portable = video_request("portable", "folder");
        portable.path = super::super::portable_devices::virtual_root().join("clip.mp4");
        push_pending(&mut cache, portable);
        for i in 0..5 {
            let video = video_request(&format!("video-{i}"), "folder");
            cache.thumbnail_for_request(video.clone());
            cache.thumbnail_for_request(video);
        }
        for i in 0..4 {
            assert_eq!(
                cache.next_load_job(generation).unwrap().request.key,
                format!("video-{i}")
            );
        }
        assert!(cache.next_load_job(generation).is_none());
        assert_eq!(cache.active.len(), 8);
        assert_eq!(cache.pending.len(), 5);
        assert!(cache.finish_request(jobs[0].request.clone(), generation, None));
        let next = cache.start_loader().unwrap();
        assert_eq!(cache.next_load_job(next).unwrap().request, hover);
    }

    #[test]
    fn video_capacity_survives_loader_changes_and_stale_completions() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        cache.budget = VideoThumbnailBudget::for_cpus(32);
        for i in 0..8 {
            push_pending(
                &mut cache,
                video_request(&format!("clip-{i}"), if i == 0 { "old" } else { "other" }),
            );
        }
        let generation = cache.start_loader().unwrap();
        let jobs = (0..8)
            .map(|_| cache.next_load_job(generation).unwrap())
            .collect::<Vec<_>>();
        push_pending(&mut cache, video_request("next", "new"));
        let new_generation = cache.cancel_directory(Path::new("old")).unwrap();
        assert!(jobs[0].cancel.load(Ordering::Relaxed));
        assert!(!jobs[1].cancel.load(Ordering::Relaxed));
        cache.thumbnail_for_request(jobs[0].request.clone());
        assert_eq!(
            cache.next_load_job(new_generation).unwrap().request.key,
            "next"
        );
        assert!(cache.next_load_job(new_generation).is_none());
        assert!(cache.finish_request(jobs[1].request.clone(), generation, None));
        let resumed = cache.start_loader().unwrap();
        assert_eq!(
            cache.next_load_job(resumed).unwrap().request,
            jobs[0].request
        );
        assert!(!cache.finish_request(jobs[0].request.clone(), generation, None));
        assert_eq!(cache.active.len(), 8);
        cache.clear_memory();
        assert!(cache.active.is_empty());
    }

    #[test]
    fn remote_videos_remain_serialized_per_directory_across_loaders() {
        let folder = TempDir::new();
        let _remote = super::super::test_support::RemoteDriveForTest::new(folder.path());
        let path = folder.path().to_str().unwrap();
        let mut cache = ImageThumbnailCacheInner::new(None);
        cache.budget = VideoThumbnailBudget::for_cpus(32);
        push_pending(&mut cache, video_request("one", path));
        push_pending(&mut cache, video_request("two", path));
        let generation = cache.start_loader().unwrap();
        let first = cache.next_load_job(generation).unwrap();
        assert!(cache.next_load_job(generation).is_none());
        let (_, next) = cache.thumbnail_for_request(video_request("local", "folder"));
        let next = next.unwrap();
        assert_eq!(cache.next_load_job(next).unwrap().request.key, "local");
        assert!(cache.next_load_job(next).is_none());
        assert!(cache.finish_request(first.request, generation, None));
        let resumed = cache.start_loader().unwrap();
        assert_eq!(cache.next_load_job(resumed).unwrap().request.key, "two");
    }

    #[test]
    fn cancel_directory_removes_pending_requests_and_preserves_completed_states() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let old_one = request("old-one", "old");
        let old_two = request("old-two", "old");
        let current = request("current", "current");
        push_pending(&mut cache, old_one.clone());
        push_pending(&mut cache, current.clone());
        push_pending(&mut cache, old_two.clone());
        cache.states.insert(
            "ready".to_owned(),
            ImageThumbnailState::Ready(
                cached_thumbnail_image_from_png_bytes(one_pixel_png_bytes()).unwrap(),
            ),
        );

        let generation = cache.cancel_directory(Path::new("old"));

        assert!(generation.is_some());
        assert_eq!(cache.pending.iter().collect::<Vec<_>>(), vec![&current.key]);
        assert!(!cache.states.contains_key(&old_one.key));
        assert!(!cache.states.contains_key(&old_two.key));
        assert!(matches!(
            cache.states.get(&current.key),
            Some(ImageThumbnailState::Pending { .. })
        ));
        assert!(matches!(
            cache.states.get("ready"),
            Some(ImageThumbnailState::Ready(_))
        ));
    }

    #[test]
    fn cancel_standard_thumbnail_requests_preserves_hover_preview_requests() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let standard = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            ..request("standard", "old")
        };
        let hover = ImageThumbnailRequest {
            usage: ImageThumbnailUsage::HoverPreview,
            size: HOVER_IMAGE_PREVIEW_SIZE,
            ..request("hover", "old")
        };
        push_pending(&mut cache, standard.clone());
        push_pending(&mut cache, hover.clone());

        let generation = cache.cancel_standard_thumbnail_requests(Path::new("old"));

        assert!(generation.is_some());
        assert_eq!(cache.pending.iter().collect::<Vec<_>>(), vec![&hover.key]);
        assert!(!cache.states.contains_key(&standard.key));
        assert!(matches!(
            cache.states.get(&hover.key),
            Some(ImageThumbnailState::Pending { request, .. })
                if request.usage == ImageThumbnailUsage::HoverPreview
        ));
    }

    #[test]
    fn cancel_directory_signals_loading_request_and_starts_next_generation() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let old = request("old", "old");
        let current = request("current", "current");
        push_pending(&mut cache, old.clone());
        push_pending(&mut cache, current.clone());
        let generation = cache.start_loader().unwrap();
        let job = cache.next_load_job(generation).unwrap();

        let next_generation = cache.cancel_directory(Path::new("old")).unwrap();

        assert!(job.cancel.load(Ordering::Relaxed));
        assert_ne!(next_generation, generation);
        assert!(!cache.states.contains_key(&old.key));
        let next_job = cache.next_load_job(next_generation).unwrap();
        assert_eq!(next_job.request, current);
    }

    #[test]
    fn cancel_directory_signals_multiple_loading_requests() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let old_one = request("old-one", "old");
        let old_two = request("old-two", "old");
        let current = request("current", "current");
        push_pending(&mut cache, old_one.clone());
        push_pending(&mut cache, old_two.clone());
        push_pending(&mut cache, current.clone());
        let generation = cache.start_loader().unwrap();
        let first_job = cache.next_load_job(generation).unwrap();
        let second_job = cache.next_load_job(generation).unwrap();

        let next_generation = cache.cancel_directory(Path::new("old")).unwrap();

        assert!(first_job.cancel.load(Ordering::Relaxed));
        assert!(second_job.cancel.load(Ordering::Relaxed));
        assert_ne!(next_generation, generation);
        assert!(!cache.states.contains_key(&old_one.key));
        assert!(!cache.states.contains_key(&old_two.key));
        let next_job = cache.next_load_job(next_generation).unwrap();
        assert_eq!(next_job.request, current);
    }

    #[test]
    fn stale_completion_after_cancellation_does_not_overwrite_new_request() {
        let mut cache = ImageThumbnailCacheInner::new(None);
        let old = request("shared", "old");
        let current = request("shared", "current");
        push_pending(&mut cache, old.clone());
        let old_generation = cache.start_loader().unwrap();
        let _old_job = cache.next_load_job(old_generation).unwrap();

        assert!(cache.cancel_directory(Path::new("old")).is_none());
        let (_, new_generation) = cache.thumbnail_for_request(current.clone());
        let new_generation = new_generation.unwrap();

        assert!(!cache.finish_request(old, old_generation, Some(one_pixel_png_bytes())));
        assert!(matches!(
            cache.states.get(&current.key),
            Some(ImageThumbnailState::Pending { request, .. }) if request == &current
        ));

        let new_job = cache.next_load_job(new_generation).unwrap();
        assert_eq!(new_job.request, current.clone());
        assert!(cache.finish_request(current.clone(), new_generation, Some(one_pixel_png_bytes())));
        assert!(matches!(
            cache.states.get(&current.key),
            Some(ImageThumbnailState::Ready(_))
        ));
    }

    fn request(key: &str, directory: &str) -> ImageThumbnailRequest {
        ImageThumbnailRequest {
            kind: ImageThumbnailKind::Image,
            usage: ImageThumbnailUsage::Standard,
            size: IMAGE_THUMBNAIL_SIZE,
            source_policy: ThumbnailSourcePolicy::ReadSource,
            key: key.to_owned(),
            path: PathBuf::from(directory).join(format!("{key}.png")),
            directory: PathBuf::from(directory),
        }
    }

    fn push_pending(cache: &mut ImageThumbnailCacheInner, request: ImageThumbnailRequest) {
        cache.pending.push_back(request.key.clone());
        cache.states.insert(
            request.key.clone(),
            ImageThumbnailState::Pending {
                remote: None,
                request,
                queued_at: Instant::now(),
                preview_dimensions: None,
                loading_thumbnail: None,
            },
        );
    }

    fn one_pixel_png_bytes() -> Vec<u8> {
        png_bytes(1, 1)
    }

    fn png_bytes(width: u32, height: u32) -> Vec<u8> {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(width, height));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        bytes
    }

    fn qoi_bytes(width: u32, height: u32) -> Vec<u8> {
        let image = image::RgbaImage::new(width, height);
        encode_rgba_qoi_bytes(image.as_raw(), width, height).unwrap()
    }

    fn animated_gif_bytes(width: u32, height: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let mut encoder = image::codecs::gif::GifEncoder::new(&mut bytes);
            encoder
                .set_repeat(image::codecs::gif::Repeat::Infinite)
                .unwrap();
            for rgba in [[220, 40, 80, 255], [40, 140, 220, 255]] {
                encoder
                    .encode_frame(image::Frame::from_parts(
                        image::RgbaImage::from_pixel(width, height, image::Rgba(rgba)),
                        0,
                        0,
                        image::Delay::from_numer_denom_ms(80, 1),
                    ))
                    .unwrap();
            }
        }
        bytes
    }
}
