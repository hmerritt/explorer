use std::{
    cell::RefCell,
    collections::{HashMap, HashSet, VecDeque},
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use futures::{AsyncReadExt, FutureExt, StreamExt, channel::mpsc, stream::FuturesUnordered};
use gpui::{App, BorrowAppContext, Context, Global, RenderImage};
use serde::{Deserialize, Serialize};

use crate::{
    explorer::{entry::FileEntry, image_resize::resize_rgba, view::ExplorerView},
    settings::{ConfigPlatform, config_dir_for},
};

const DISK_READ_LIMIT: usize = 4;
const EXTRACT_LIMIT: usize = if cfg!(target_os = "windows") { 4 } else { 1 };
const WRITE_BATCH_LIMIT: usize = 64;
const URL_ICON_LOAD_INTERVAL: Duration = Duration::from_millis(16);
const URL_ICON_RETRY_INTERVAL: Duration = Duration::from_secs(30);
const NATIVE_ICON_CACHE_VERSION: &str = "native-icons-v1";
const URL_ICON_CACHE_VERSION: &str = "url-icons-v1";
const DISK_MANIFEST_FILE_NAME: &str = "mappings.json";
const DISK_ICON_DIR_NAME: &str = "icons";
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const NATIVE_ICON_UNDERSIZED_RATIO: f32 = 0.75;
const NATIVE_ICON_CENTER_TOLERANCE_RATIO: f32 = 0.08;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NativeIconSize {
    Details,
    LargeIcons,
}

impl NativeIconSize {
    fn source_pixels(self) -> u32 {
        match self {
            Self::Details => 32,
            Self::LargeIcons => 128,
        }
    }

    fn normalized_content_pixels(self) -> u32 {
        match self {
            Self::Details => 28,
            Self::LargeIcons => 112,
        }
    }

    fn cache_key_segment(self) -> &'static str {
        match self {
            Self::Details => "details-32",
            Self::LargeIcons => "large-128",
        }
    }
}

const NATIVE_ICON_SIZES: [NativeIconSize; 2] =
    [NativeIconSize::Details, NativeIconSize::LargeIcons];

pub(super) struct NativeIconCache {
    inner: RefCell<NativeIconCacheInner>,
}

impl Global for NativeIconCache {}

pub(super) struct UrlIconCache {
    inner: RefCell<UrlIconCacheInner>,
}

impl Global for UrlIconCache {}

impl NativeIconCache {
    fn new() -> Self {
        Self {
            inner: RefCell::new(NativeIconCacheInner::new(DiskIconStore::load(
                native_icon_cache_dir(),
            ))),
        }
    }
}

impl UrlIconCache {
    fn new() -> Self {
        Self {
            inner: RefCell::new(UrlIconCacheInner::new(url_icon_cache_dir())),
        }
    }
}

pub(crate) fn initialize(cx: &mut App) {
    super::image_memory::initialize(cx);
    let cache = NativeIconCache::new();
    cache.inner.borrow_mut().store.start_writer(cx);
    cx.set_global(cache);
    cx.set_global(UrlIconCache::new());
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct NativeIconRequest {
    key: String,
    size: NativeIconSize,
    source: PlatformIconRequest,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum PlatformIconRequest {
    #[cfg(any(target_os = "linux", test))]
    Linux(LinuxIconRequest),
    #[cfg(any(target_os = "windows", test))]
    Windows(WindowsIconRequest),
    #[cfg(any(target_os = "macos", test))]
    Mac(MacIconRequest),
    #[cfg(test)]
    Test,
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(test, allow(dead_code))]
#[derive(Clone, Debug, Eq, PartialEq)]
enum LinuxIconRequest {
    Path { path: PathBuf },
}

#[cfg(any(target_os = "macos", test))]
#[cfg_attr(test, allow(dead_code))]
#[derive(Clone, Debug, Eq, PartialEq)]
enum MacIconRequest {
    AppBundle { path: PathBuf },
    FileType { extension: String },
    Path { path: PathBuf },
}

#[cfg(any(target_os = "windows", test))]
#[derive(Clone, Debug, Eq, PartialEq)]
enum WindowsIconRequest {
    Extension { extension: String },
    Path { path: PathBuf },
}

struct NativeIconCacheInner {
    states: HashMap<String, NativeIconState>,
    pending: VecDeque<String>,
    disk_pending: VecDeque<String>,
    refresh: VecDeque<NativeIconLoadJob>,
    // Each view replaces its token at the beginning of its next render.
    demand: HashMap<String, Vec<std::rc::Weak<()>>>,
    wake: Option<mpsc::Sender<()>>,
    loader_running: bool,
    next_load_id: u64,
    store: DiskIconStore,
    retention: super::image_memory::ImageRetention,
    retired_images: Vec<Arc<RenderImage>>,
}

enum NativeIconState {
    Pending {
        request: NativeIconRequest,
        queued_at: Instant,
    },
    Loading {
        load_id: u64,
        icon: Option<Arc<RenderImage>>,
    },
    Ready(Arc<RenderImage>),
    Failed(Option<Arc<RenderImage>>),
}

struct NativeIconLoadJob {
    request: NativeIconRequest,
    load_id: u64,
    queued_at: Instant,
    cache_dir: Option<PathBuf>,
    stale_hash: Option<String>,
}

struct UrlIconCacheInner {
    cache_dir: Option<PathBuf>,
    states: HashMap<String, UrlIconState>,
    pending: VecDeque<String>,
    loader_running: bool,
    retention: super::image_memory::ImageRetention,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum UrlIconState {
    Pending,
    Ready(PathBuf),
    Failed { retry_after: Instant },
}

struct UrlIconLoadJob {
    url: String,
    path: PathBuf,
}

impl NativeIconCacheInner {
    fn clear_memory(&mut self) {
        // next_load_id remains monotonic so old completions cannot match new jobs.
        self.pending = VecDeque::new();
        self.disk_pending = VecDeque::new();
        self.refresh = VecDeque::new();
        self.demand = HashMap::new();
        self.wake = None;
        self.loader_running = false;
        self.retention.clear();
        for state in std::mem::take(&mut self.states).into_values() {
            if let Some(image) = state.icon() {
                self.retired_images.push(image);
            }
        }
    }

    fn new(store: DiskIconStore) -> Self {
        Self {
            states: HashMap::new(),
            pending: VecDeque::new(),
            disk_pending: VecDeque::new(),
            refresh: VecDeque::new(),
            demand: HashMap::new(),
            wake: None,
            loader_running: false,
            next_load_id: 0,
            store,
            retention: super::image_memory::ImageRetention::new(8 * 1024 * 1024, 512),
            retired_images: Vec::new(),
        }
    }

    #[cfg(test)]
    fn icon_for_request(&mut self, request: NativeIconRequest) -> (Option<Arc<RenderImage>>, bool) {
        self.request_icon(request, &Default::default())
    }

    fn request_icon(
        &mut self,
        request: NativeIconRequest,
        token: &std::rc::Rc<()>,
    ) -> (Option<Arc<RenderImage>>, bool) {
        let state = self.states.get(&request.key);
        self.retention.touch(&request.key);
        if matches!(
            state,
            Some(NativeIconState::Ready(_) | NativeIconState::Failed(_))
        ) {
            return (state.and_then(NativeIconState::icon), false);
        }
        let consumers = self.demand.entry(request.key.clone()).or_default();
        consumers.retain(|consumer| consumer.strong_count() > 0);
        let consumer = std::rc::Rc::downgrade(token);
        if !consumers.iter().any(|other| other.ptr_eq(&consumer)) {
            consumers.push(consumer);
        }
        if let Some(state) = state {
            return (state.icon(), false);
        }

        let queue = if self.store.icon_hash(&request.key).is_some() {
            &mut self.disk_pending
        } else {
            &mut self.pending
        };
        queue.push_back(request.key.clone());
        self.states.insert(
            request.key.clone(),
            NativeIconState::Pending {
                request,
                queued_at: Instant::now(),
            },
        );
        if let Some(wake) = &mut self.wake {
            // One outstanding signal is enough to refill both lanes.
            let _ = wake.try_send(());
        }
        let start = !self.loader_running;
        self.loader_running = true;
        (None, start)
    }

    fn visible(&self, key: &str) -> bool {
        self.demand
            .get(key)
            .is_some_and(|views| views.iter().any(|view| view.strong_count() > 0))
    }

    fn begin_job(&mut self, key: String) -> NativeIconLoadJob {
        let Some(NativeIconState::Pending { request, queued_at }) = self.states.remove(&key) else {
            unreachable!("queued icons must have a pending request");
        };
        let stale_hash = self.store.icon_hash(&key).map(ToOwned::to_owned);
        let cache_dir = self.store.cache_dir().map(Path::to_path_buf);
        let load_id = self.next_load_id;
        self.next_load_id = self.next_load_id.wrapping_add(1);
        self.states.insert(
            key,
            NativeIconState::Loading {
                load_id,
                icon: None,
            },
        );
        NativeIconLoadJob {
            request,
            load_id,
            queued_at,
            cache_dir,
            stale_hash,
        }
    }

    fn next_disk_jobs(&mut self) -> Option<Vec<NativeIconLoadJob>> {
        let index = self
            .disk_pending
            .iter()
            .position(|key| self.visible(key))
            .unwrap_or(0);
        let first = self.disk_pending.remove(index)?;
        let hash = self.store.icon_hash(&first);
        let mut keys = vec![first];
        // Read and decode a shared blob once. Bound even a very large group of
        // identical shortcuts so publishing it cannot monopolize the UI thread.
        self.disk_pending.retain(|key| {
            if keys.len() < WRITE_BATCH_LIMIT && self.store.icon_hash(key) == hash {
                keys.push(key.clone());
                false
            } else {
                true
            }
        });
        Some(keys.into_iter().map(|key| self.begin_job(key)).collect())
    }

    fn next_extraction(&mut self) -> Option<NativeIconLoadJob> {
        if let Some(index) = self.pending.iter().position(|key| self.visible(key)) {
            let key = self.pending.remove(index)?;
            return Some(self.begin_job(key));
        }
        if let Some(index) = self
            .refresh
            .iter()
            .position(|job| self.visible(&job.request.key))
        {
            return self.refresh.remove(index);
        }
        if let Some(key) = self.pending.pop_front() {
            return Some(self.begin_job(key));
        }
        self.refresh.pop_front()
    }

    #[cfg(test)]
    fn next_load_job(&mut self) -> Option<NativeIconLoadJob> {
        let key = self
            .pending
            .pop_front()
            .or_else(|| self.disk_pending.pop_front())?;
        Some(self.begin_job(key))
    }

    fn current(&self, job: &NativeIconLoadJob) -> bool {
        matches!(self.states.get(&job.request.key), Some(NativeIconState::Loading { load_id, .. }) if *load_id == job.load_id)
    }

    #[cfg(test)]
    fn publish_stale_icon(&mut self, key: &str, load_id: u64, bytes: Vec<u8>) -> bool {
        let Some(icon) = image_from_png_bytes(bytes) else {
            return false;
        };
        self.publish_prepared_stale_icon(key, load_id, icon)
    }

    fn publish_prepared_stale_icon(
        &mut self,
        key: &str,
        load_id: u64,
        icon: Arc<RenderImage>,
    ) -> bool {
        let Some(NativeIconState::Loading {
            load_id: current_load_id,
            icon: current_icon,
            ..
        }) = self.states.get_mut(key)
        else {
            return false;
        };

        if *current_load_id != load_id {
            return false;
        }

        if current_icon.is_some() {
            return false;
        }

        *current_icon = Some(icon);
        true
    }

    #[cfg(test)]
    fn finish_request(
        &mut self,
        request: NativeIconRequest,
        load_id: u64,
        bytes: Option<Vec<u8>>,
    ) -> bool {
        let prepared = bytes
            .and_then(|b| decode_png(&b))
            .and_then(|image| normalize_native_icon(request.size, image))
            .map(|pixels| PreparedIcon {
                image: render_icon(pixels.clone()),
                pixels: Some(pixels),
            });
        let accepted = self.finish_prepared_request(request, load_id, prepared);
        self.store.flush_for_test();
        accepted
    }

    fn finish_prepared_request(
        &mut self,
        request: NativeIconRequest,
        load_id: u64,
        prepared: Option<PreparedIcon>,
    ) -> bool {
        let stale_icon = match self.states.remove(&request.key) {
            Some(NativeIconState::Loading {
                load_id: current_load_id,
                icon,
            }) if current_load_id == load_id => icon,
            Some(state) => {
                self.states.insert(request.key, state);
                return false;
            }
            None => return false,
        };
        self.demand.remove(&request.key);
        let state = match prepared {
            Some(PreparedIcon { image, pixels }) => {
                if let Some(pixels) = pixels {
                    self.store.queue_write(request.key.clone(), Some(pixels));
                }
                if let Some(stale) = stale_icon
                    && !Arc::ptr_eq(&stale, &image)
                {
                    self.retired_images.push(stale);
                }
                NativeIconState::Ready(image)
            }
            None => NativeIconState::Failed(stale_icon),
        };
        let bytes = state
            .icon_ref()
            .map_or(0, |icon| super::image_memory::image_bytes(icon));
        let first_paint = state.icon();
        self.retention.insert(request.key.clone(), bytes);
        self.states.insert(request.key, state);
        self.trim();
        drop(first_paint);
        true
    }

    fn trim(&mut self) {
        let states = &self.states;
        let keys = self.retention.evict(|key| {
            states
                .get(key)
                .and_then(NativeIconState::icon_ref)
                .is_some_and(|icon| Arc::strong_count(icon) > 1)
        });
        for key in keys {
            self.demand.remove(&key);
            self.refresh.retain(|job| job.request.key != key);
            if let Some(state) = self.states.remove(&key) {
                if let Some(icon) = state.icon() {
                    self.retired_images.push(icon);
                }
            }
        }
    }

    fn invalidate_requests(&mut self, requests: &[NativeIconRequest]) -> bool {
        let keys = requests
            .iter()
            .map(|request| request.key.clone())
            .collect::<HashSet<_>>();
        if keys.is_empty() {
            return false;
        }

        let mut changed = false;
        let before_pending_len = self.pending.len();
        self.pending.retain(|key| !keys.contains(key));
        changed |= self.pending.len() != before_pending_len;

        self.disk_pending.retain(|key| !keys.contains(key));
        self.refresh.retain(|job| !keys.contains(&job.request.key));
        for key in &keys {
            self.demand.remove(key);
            self.retention.remove(key);
            if let Some(state) = self.states.remove(key) {
                if let Some(icon) = state.icon() {
                    self.retired_images.push(icon);
                }
                changed = true;
            }
        }
        for key in keys {
            changed |= self.store.icon_hash(&key).is_some();
            self.store.queue_write(key, None);
        }

        changed
    }
}

impl UrlIconCacheInner {
    fn clear_memory(&mut self) {
        self.states = HashMap::new();
        self.pending = VecDeque::new();
        self.loader_running = false;
        self.retention.clear();
    }

    fn new(cache_dir: Option<PathBuf>) -> Self {
        Self {
            cache_dir,
            states: HashMap::new(),
            pending: VecDeque::new(),
            loader_running: false,
            retention: super::image_memory::ImageRetention::new(0, 512),
        }
    }

    fn icon_path_for_url(&mut self, url: &str) -> (Option<PathBuf>, bool) {
        self.retention.touch(url);
        match self.states.get(url) {
            Some(UrlIconState::Ready(path)) if path.is_file() => {
                return (Some(path.clone()), false);
            }
            Some(UrlIconState::Pending) => return (None, false),
            Some(UrlIconState::Failed { retry_after }) if Instant::now() < *retry_after => {
                return (None, false);
            }
            Some(UrlIconState::Ready(_)) | None => {}
            Some(UrlIconState::Failed { .. }) => {}
        }

        if let Some(path) = existing_url_icon_file_path(self.cache_dir.as_deref(), url) {
            self.complete(url.to_owned(), UrlIconState::Ready(path.clone()));
            return (Some(path), false);
        }

        if preferred_url_icon_file_path(self.cache_dir.as_deref(), url).is_none() {
            return (None, false);
        }

        self.retention.remove(url);
        self.states.insert(url.to_owned(), UrlIconState::Pending);
        self.pending.push_back(url.to_owned());
        let should_start_loader = !self.loader_running;
        self.loader_running = true;
        (None, should_start_loader)
    }

    fn next_load_job(&mut self) -> Option<UrlIconLoadJob> {
        loop {
            let url = self.pending.pop_front()?;
            let Some(path) = preferred_url_icon_file_path(self.cache_dir.as_deref(), &url) else {
                self.complete(
                    url,
                    UrlIconState::Failed {
                        retry_after: Instant::now() + URL_ICON_RETRY_INTERVAL,
                    },
                );
                continue;
            };
            return Some(UrlIconLoadJob { url, path });
        }
    }

    fn finish_request(&mut self, url: String, path: Option<PathBuf>) {
        let state = path
            .map(UrlIconState::Ready)
            .unwrap_or_else(|| UrlIconState::Failed {
                retry_after: Instant::now() + URL_ICON_RETRY_INTERVAL,
            });
        self.complete(url, state);

        if self.pending.is_empty() {
            self.loader_running = false;
        }
    }

    fn complete(&mut self, url: String, state: UrlIconState) {
        self.retention.insert(url.clone(), 0);
        self.states.insert(url, state);
        for key in self.retention.evict(|_| false) {
            self.states.remove(&key);
        }
    }
}

#[cfg(feature = "benchmarks")]
pub(crate) fn native_icon_writes_pending(cx: &App) -> bool {
    let inner = cx.global::<NativeIconCache>().inner.borrow();
    inner.store.writing || !inner.store.writes.is_empty()
}

pub(super) fn trim_memory(cx: &mut App) {
    let images = cx
        .try_global::<NativeIconCache>()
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
        .try_global::<NativeIconCache>()
        .map(|cache| {
            let mut inner = cache.inner.borrow_mut();
            inner.clear_memory();
            std::mem::take(&mut inner.retired_images)
        })
        .unwrap_or_default();
    super::image_memory::retire(images, cx);
    if let Some(cache) = cx.try_global::<UrlIconCache>() {
        cache.inner.borrow_mut().clear_memory();
    }
}

impl NativeIconState {
    fn icon_ref(&self) -> Option<&Arc<RenderImage>> {
        match self {
            Self::Ready(icon)
            | Self::Loading {
                icon: Some(icon), ..
            }
            | Self::Failed(Some(icon)) => Some(icon),
            _ => None,
        }
    }

    fn icon(&self) -> Option<Arc<RenderImage>> {
        match self {
            Self::Ready(icon) => Some(icon.clone()),
            Self::Loading {
                icon: Some(icon), ..
            } => Some(icon.clone()),
            Self::Failed(Some(icon)) => Some(icon.clone()),
            Self::Pending { .. } | Self::Loading { icon: None, .. } | Self::Failed(None) => None,
        }
    }
}

pub(super) fn invalidate_native_file_type_icons_for_path(
    path: &Path,
    cx: &mut impl BorrowAppContext,
) {
    let requests = native_file_type_icon_requests_for_path(path);
    if requests.is_empty() {
        return;
    }

    cx.update_global::<NativeIconCache, _>(|cache, _| {
        cache.inner.borrow_mut().invalidate_requests(&requests);
    });
}

impl ExplorerView {
    pub(super) fn observe_icon_caches(&mut self, cx: &mut Context<Self>) {
        cx.observe_global::<NativeIconCache>(|_, cx| cx.notify())
            .detach();
        cx.observe_global::<UrlIconCache>(|_, cx| cx.notify())
            .detach();
    }

    pub(super) fn native_icon_for_entry(
        &mut self,
        entry: &FileEntry,
        size: NativeIconSize,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if !self.resolve_icons {
            return None;
        }
        self.native_icon_for_request(native_icon_request_for_entry(entry, size), cx)
            .map(|image| self.retain_rendered_image(image))
    }

    pub(super) fn native_icon_for_path(
        &mut self,
        path: &Path,
        size: NativeIconSize,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        self.native_icon_for_path_unleased(path, size, cx)
            .map(|image| self.retain_rendered_image(image))
    }

    pub(super) fn native_icon_for_path_unleased(
        &mut self,
        path: &Path,
        size: NativeIconSize,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if !self.resolve_icons {
            return None;
        }
        self.native_icon_for_request(native_icon_request_for_path(path, size), cx)
    }

    pub(super) fn retain_rendered_image(&self, image: Arc<RenderImage>) -> Arc<RenderImage> {
        self.rendered_image_leases
            .borrow_mut()
            .insert(image.id, image.clone());
        image
    }

    pub(super) fn cached_url_icon_path(
        &mut self,
        url: &str,
        cx: &mut Context<Self>,
    ) -> Option<PathBuf> {
        let (path, should_start_loader) = cx
            .try_global::<UrlIconCache>()
            .map(|cache| cache.inner.borrow_mut().icon_path_for_url(url))
            .unwrap_or((None, false));

        if should_start_loader {
            start_url_icon_loader(cx);
        }

        path
    }

    fn native_icon_for_request(
        &mut self,
        request: Option<NativeIconRequest>,
        cx: &mut Context<Self>,
    ) -> Option<Arc<RenderImage>> {
        if !self.resolve_icons {
            return None;
        }

        let Some(request) = request else {
            return None;
        };

        let (icon, should_start_loader) = cx
            .try_global::<NativeIconCache>()
            .map(|cache| {
                cache
                    .inner
                    .borrow_mut()
                    .request_icon(request, &self.icon_demand)
            })
            .unwrap_or((None, false));

        if should_start_loader {
            start_native_icon_loader(cx);
        }

        icon
    }
}

struct PreparedIcon {
    image: Arc<RenderImage>,
    // Only changed images need encoding. The writer owns these pixels.
    pixels: Option<image::RgbaImage>,
}

fn prepare_pixels(
    size: NativeIconSize,
    pixels: image::RgbaImage,
    stale: Option<Arc<RenderImage>>,
) -> Option<PreparedIcon> {
    let pixels = normalize_native_icon(size, pixels)?;
    if let Some(stale) = stale
        && stale.size(0).width.0 == pixels.width() as i32
        && stale.size(0).height.0 == pixels.height() as i32
        && stale.as_bytes(0).is_some_and(|bgra| {
            bgra.chunks_exact(4)
                .zip(pixels.pixels())
                .all(|(old, new)| old == [new[2], new[1], new[0], new[3]])
        })
    {
        return Some(PreparedIcon {
            image: stale,
            pixels: None,
        });
    }
    Some(PreparedIcon {
        image: render_icon(pixels.clone()),
        pixels: Some(pixels),
    })
}

enum IconCompletion {
    Disk {
        jobs: Vec<(NativeIconLoadJob, Option<Arc<RenderImage>>)>,
        read: Duration,
        decode: Duration,
    },
    Fresh {
        job: NativeIconLoadJob,
        prepared: Option<PreparedIcon>,
        extract: Duration,
        prepare: Duration,
    },
}

fn read_icon_group(jobs: Vec<NativeIconLoadJob>) -> IconCompletion {
    let started = Instant::now();
    let first = &jobs[0];
    let bytes = first.stale_hash.as_deref().and_then(|hash| {
        read_cached_icon_by_hash(first.cache_dir.as_deref(), hash)
            .filter(|bytes| icon_content_hash(bytes) == hash)
    });
    let read = started.elapsed();
    let started = Instant::now();
    let pixels = bytes.and_then(|bytes| decode_png(&bytes));
    // Per-key render handles keep the retention cache's strong-count lease
    // check independent of the number of shortcuts using this blob.
    let mut pixels = pixels;
    let last = jobs.len() - 1;
    let jobs = jobs
        .into_iter()
        .enumerate()
        .map(|(index, job)| {
            let icon = if index == last {
                pixels.take()
            } else {
                pixels.clone()
            };
            (job, icon.map(render_icon))
        })
        .collect();
    IconCompletion::Disk {
        jobs,
        read,
        decode: started.elapsed(),
    }
}

#[derive(Default)]
struct IconWorkers {
    disk: usize,
    fresh: usize,
}

impl IconWorkers {
    fn fill(
        &mut self,
        cache: &mut NativeIconCacheInner,
        executor: &gpui::BackgroundExecutor,
        tasks: &FuturesUnordered<gpui::Task<IconCompletion>>,
        timings: &mut IconTimingBatch,
    ) {
        while self.disk < DISK_READ_LIMIT {
            let Some(jobs) = cache.next_disk_jobs() else {
                break;
            };
            self.disk += 1;
            tasks.push(executor.spawn(async move { read_icon_group(jobs) }));
        }
        while self.fresh < EXTRACT_LIMIT {
            let Some(job) = cache.next_extraction() else {
                break;
            };
            let stale = cache
                .states
                .get(&job.request.key)
                .and_then(NativeIconState::icon);
            timings.record_request();
            timings.record_queue_wait(job.queued_at.elapsed());
            self.fresh += 1;
            tasks.push(executor.spawn(async move {
                let started = Instant::now();
                let pixels = load_platform_icon(&job.request);
                let extract = started.elapsed();
                let started = Instant::now();
                let prepared =
                    pixels.and_then(|pixels| prepare_pixels(job.request.size, pixels, stale));
                IconCompletion::Fresh {
                    job,
                    prepared,
                    extract,
                    prepare: started.elapsed(),
                }
            }));
        }
    }

    fn commit(
        &mut self,
        cache: &mut NativeIconCacheInner,
        result: IconCompletion,
        timings: &mut IconTimingBatch,
    ) -> bool {
        let mut changed = false;
        match result {
            IconCompletion::Disk { jobs, read, decode } => {
                self.disk -= 1;
                if timings.enabled {
                    timings.stale_disk_read.record(read);
                    timings.decode.record(decode);
                }
                for (job, icon) in jobs {
                    if !cache.current(&job) {
                        continue;
                    }
                    let key = &job.request.key;
                    timings.record_stale_disk_read(icon.is_some());
                    if let Some(icon) = icon {
                        let start = timings.now();
                        let bytes = super::image_memory::image_bytes(&icon);
                        let published = cache.publish_prepared_stale_icon(key, job.load_id, icon);
                        if published {
                            changed = true;
                            cache.retention.insert(key.clone(), bytes);
                            timings.record_available();
                        }
                        timings.record_stale_publish(start, published);
                    }
                    cache.refresh.push_back(job);
                }
                cache.trim();
            }
            IconCompletion::Fresh {
                job,
                prepared,
                extract,
                prepare,
            } => {
                self.fresh -= 1;
                if timings.enabled {
                    timings.platform_extract.record(extract);
                    timings.prepare.record(prepare);
                }
                timings.record_platform_extract(prepared.is_some());
                let started = timings.now();
                let first = prepared.is_some()
                    && cache
                        .states
                        .get(&job.request.key)
                        .and_then(NativeIconState::icon_ref)
                        .is_none();
                let replaced = prepared.as_ref().is_some_and(|icon| icon.pixels.is_some());
                if cache.finish_prepared_request(job.request, job.load_id, prepared) {
                    changed = replaced;
                    if first {
                        timings.record_available();
                    }
                }
                timings.record_fresh_commit(started);
                timings.record_request_total(Some(job.queued_at));
            }
        }
        changed
    }
}

fn start_native_icon_loader(cx: &mut Context<ExplorerView>) {
    let session = super::image_memory::session(cx);
    let (sender, mut wake) = mpsc::channel(1);
    cx.global::<NativeIconCache>().inner.borrow_mut().wake = Some(sender);
    cx.spawn(async move |_, cx| {
        let mut timings = IconTimingBatch::start();
        let mut workers = IconWorkers::default();
        let mut tasks = FuturesUnordered::new();
        loop {
            let running = cx
                .update(|cx| {
                    if super::image_memory::session(cx) != session {
                        return false;
                    }
                    let mut cache = cx.global::<NativeIconCache>().inner.borrow_mut();
                    workers.fill(&mut cache, cx.background_executor(), &tasks, &mut timings);
                    if tasks.is_empty() {
                        cache.loader_running = false;
                        cache.wake = None;
                        return false;
                    }
                    true
                })
                .unwrap_or(false);
            if !running {
                break;
            }

            // New cached rows must not wait for a busy Shell worker to finish.
            let first = futures::select_biased! {
                result = tasks.next().fuse() => result,
                signal = wake.next().fuse() => {
                    if signal.is_none() { break; }
                    continue;
                }
            };
            let Some(first) = first else { break };
            let mut results = vec![first];
            while let Some(Some(result)) = tasks.next().now_or_never() {
                results.push(result);
            }
            if cx
                .update(|cx| {
                    if super::image_memory::session(cx) != session {
                        return;
                    }
                    let mut inner = cx.global::<NativeIconCache>().inner.borrow_mut();
                    let mut changed = false;
                    for result in results {
                        changed |= workers.commit(&mut inner, result, &mut timings);
                    }
                    let images = std::mem::take(&mut inner.retired_images);
                    drop(inner);
                    super::image_memory::retire(images, cx);
                    if changed {
                        // Notify all views once for this group of completed images.
                        cx.update_global::<NativeIconCache, _>(|_, _| {});
                    }
                })
                .is_err()
            {
                break;
            }
        }
        timings.finish();
    })
    .detach();
}

fn start_url_icon_loader(cx: &mut Context<ExplorerView>) {
    let cache_session = super::image_memory::session(cx);
    let client = cx.http_client();
    cx.spawn(async move |view, cx| {
        loop {
            let job = cx
                .update(|cx| {
                    cx.try_global::<UrlIconCache>()
                        .filter(|_| super::image_memory::session(cx) == cache_session)
                        .and_then(|cache| cache.inner.borrow_mut().next_load_job())
                })
                .ok()
                .flatten();
            let Some(job) = job else {
                break;
            };

            let url = job.url.clone();
            let path = job.path.clone();
            let client = client.clone();
            let load_task = cx
                .background_executor()
                .spawn(async move { download_url_icon_to_path(client, &url, &path).await });
            let loaded_path = load_task.await;

            let _committed = cx.update_global::<UrlIconCache, _>(|cache, cx| {
                if super::image_memory::session(cx) != cache_session {
                    return;
                }
                cache
                    .inner
                    .borrow_mut()
                    .finish_request(job.url, loaded_path);
            });
            let _ = view.update(cx, |_, cx| cx.notify());

            cx.background_executor().timer(URL_ICON_LOAD_INTERVAL).await;
        }
    })
    .detach();
}

async fn download_url_icon_to_path(
    client: Arc<dyn gpui::http_client::HttpClient>,
    url: &str,
    path: &Path,
) -> Option<PathBuf> {
    let mut response = match client.get(url, ().into(), true).await {
        Ok(response) => response,
        Err(error) => {
            eprintln!("failed to download context menu URL icon {url}: {error}");
            return None;
        }
    };
    let content_type_extension = response
        .headers()
        .get(gpui::http_client::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(url_icon_extension_for_content_type);
    let mut body = Vec::new();
    if let Err(error) = response.body_mut().read_to_end(&mut body).await {
        eprintln!("failed to read context menu URL icon {url}: {error}");
        return None;
    }
    if !response.status().is_success() {
        eprintln!(
            "failed to download context menu URL icon {url}: HTTP {}",
            response.status()
        );
        return None;
    }
    if body.is_empty() {
        eprintln!("failed to download context menu URL icon {url}: empty response body");
        return None;
    }

    let path = if path.extension().and_then(OsStr::to_str) == Some("img") {
        content_type_extension
            .map(|extension| path.with_extension(extension))
            .unwrap_or_else(|| path.to_path_buf())
    } else {
        path.to_path_buf()
    };

    if let Err(error) = write_atomic(&path, &body) {
        eprintln!(
            "failed to cache context menu URL icon {url} at {}: {error}",
            path.display()
        );
        return None;
    }

    Some(path)
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct IconTimingBatch {
    enabled: bool,
    batch_started: Option<Instant>,
    requests: usize,
    stale_hits: usize,
    stale_misses: usize,
    stale_published: usize,
    fresh_ok: usize,
    failed: usize,
    queue_wait: IconStageTimingStats,
    stale_disk_read: IconStageTimingStats,
    stale_publish: IconStageTimingStats,
    decode: IconStageTimingStats,
    prepare: IconStageTimingStats,
    first_available: Option<Duration>,
    last_available: Option<Duration>,
    platform_extract: IconStageTimingStats,
    fresh_commit: IconStageTimingStats,
    request_total: IconStageTimingStats,
}

impl IconTimingBatch {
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

    fn now(&self) -> Option<Instant> {
        self.enabled.then(Instant::now)
    }

    fn record_available(&mut self) {
        if let Some(started) = self.batch_started {
            let elapsed = started.elapsed();
            self.first_available.get_or_insert(elapsed);
            self.last_available = Some(elapsed);
        }
    }

    fn record_request(&mut self) {
        if self.enabled {
            self.requests += 1;
        }
    }

    fn record_queue_wait(&mut self, elapsed: Duration) {
        if self.enabled {
            self.queue_wait.record(elapsed);
        }
    }

    fn record_stale_disk_read(&mut self, hit: bool) {
        if !self.enabled {
            return;
        }

        if hit {
            self.stale_hits += 1;
        } else {
            self.stale_misses += 1;
        }
    }

    fn record_stale_publish(&mut self, started: Option<Instant>, published: bool) {
        if !self.enabled {
            return;
        }

        if let Some(started) = started {
            self.stale_publish.record(started.elapsed());
        }
        if published {
            self.stale_published += 1;
        }
    }

    fn record_platform_extract(&mut self, ok: bool) {
        if !self.enabled {
            return;
        }

        if ok {
            self.fresh_ok += 1;
        } else {
            self.failed += 1;
        }
    }

    fn record_fresh_commit(&mut self, started: Option<Instant>) {
        if !self.enabled {
            return;
        }

        if let Some(started) = started {
            self.fresh_commit.record(started.elapsed());
        }
    }

    fn record_request_total(&mut self, started: Option<Instant>) {
        if !self.enabled {
            return;
        }

        if let Some(started) = started {
            self.request_total.record(started.elapsed());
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
            "total={} requests={} stale_hits={} stale_misses={} stale_published={} fresh_ok={} failed={}",
            format_icon_timing_duration(batch_total),
            self.requests,
            self.stale_hits,
            self.stale_misses,
            self.stale_published,
            self.fresh_ok,
            self.failed
        )];
        if let (Some(first), Some(last)) = (self.first_available, self.last_available) {
            lines.push(format!(
                "first_available={} last_available={}",
                format_icon_timing_duration(first),
                format_icon_timing_duration(last)
            ));
        }
        push_icon_stage_line(&mut lines, "decode", &self.decode, "");
        push_icon_stage_line(&mut lines, "prepare", &self.prepare, "");
        push_icon_stage_line(&mut lines, "queue_wait", &self.queue_wait, "");
        push_icon_stage_line(
            &mut lines,
            "stale_disk_read",
            &self.stale_disk_read,
            &format!("hits={} misses={}", self.stale_hits, self.stale_misses),
        );
        push_icon_stage_line(
            &mut lines,
            "stale_publish",
            &self.stale_publish,
            &format!("published={}", self.stale_published),
        );
        push_icon_stage_line(
            &mut lines,
            "platform_extract",
            &self.platform_extract,
            &format!("ok={} failed={}", self.fresh_ok, self.failed),
        );
        push_icon_stage_line(&mut lines, "fresh_commit", &self.fresh_commit, "");
        push_icon_stage_line(&mut lines, "request_total", &self.request_total, "");
        lines
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct IconStageTimingStats {
    count: usize,
    total: Duration,
    fastest: Option<Duration>,
    slowest: Option<Duration>,
}

impl IconStageTimingStats {
    fn record(&mut self, elapsed: Duration) {
        self.count += 1;
        self.total += elapsed;
        self.fastest = Some(self.fastest.map_or(elapsed, |fastest| fastest.min(elapsed)));
        self.slowest = Some(self.slowest.map_or(elapsed, |slowest| slowest.max(elapsed)));
    }

    fn format_line(&self, stage: &str, extra: &str) -> Option<String> {
        if self.count == 0 {
            return None;
        }

        let mut line = format!(
            "{stage} count={} total={} fastest={} slowest={}",
            self.count,
            format_icon_timing_duration(self.total),
            format_icon_timing_duration(self.fastest.unwrap_or_default()),
            format_icon_timing_duration(self.slowest.unwrap_or_default())
        );
        if !extra.is_empty() {
            line.push(' ');
            line.push_str(extra);
        }
        Some(line)
    }
}

fn push_icon_stage_line(
    lines: &mut Vec<String>,
    stage: &str,
    stats: &IconStageTimingStats,
    extra: &str,
) {
    if let Some(line) = stats.format_line(stage, extra) {
        lines.push(line);
    }
}

fn format_icon_timing_duration(elapsed: Duration) -> String {
    format!("{:.3}ms", elapsed.as_secs_f64() * 1000.0)
}

fn native_icon_request_for_entry(
    entry: &FileEntry,
    size: NativeIconSize,
) -> Option<NativeIconRequest> {
    if (super::media::is_media(&entry.path) || super::remote_fs::is_remote(&entry.path))
        || super::portable_devices::is_portable_path(&entry.path)
    {
        return remote_file_type_icon_request(entry, size);
    }
    #[cfg(target_os = "macos")]
    {
        return mac_icon_request_for_entry(entry, size);
    }

    #[cfg(target_os = "windows")]
    {
        return windows_icon_request_for_entry(entry, size);
    }

    #[allow(unreachable_code)]
    None
}

fn remote_file_type_icon_request(
    entry: &FileEntry,
    size: NativeIconSize,
) -> Option<NativeIconRequest> {
    if entry.is_directory_like() {
        return None;
    }

    let extension = lowercase_extension(Path::new(&entry.name)).unwrap_or_default();
    #[cfg(target_os = "macos")]
    {
        return Some(mac_native_icon_request(
            MacIconRequest::FileType { extension },
            size,
        ));
    }

    #[cfg(target_os = "windows")]
    {
        return Some(windows_native_icon_request(
            WindowsIconRequest::Extension { extension },
            size,
        ));
    }

    #[cfg(target_os = "linux")]
    {
        let _ = (extension, size);
        None
    }
}

fn native_icon_request_for_path(path: &Path, size: NativeIconSize) -> Option<NativeIconRequest> {
    if (super::media::is_media(path) || super::remote_fs::is_remote(path))
        || super::portable_devices::is_portable_path(path)
    {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        return Some(mac_native_icon_request(
            MacIconRequest::Path {
                path: path.to_path_buf(),
            },
            size,
        ));
    }

    #[cfg(target_os = "windows")]
    {
        return Some(windows_native_icon_request(
            WindowsIconRequest::Path {
                path: path.to_path_buf(),
            },
            size,
        ));
    }

    #[cfg(target_os = "linux")]
    {
        return Some(linux_native_icon_request(
            LinuxIconRequest::Path {
                path: path.to_path_buf(),
            },
            size,
        ));
    }

    #[allow(unreachable_code)]
    None
}

fn native_file_type_icon_requests_for_path(path: &Path) -> Vec<NativeIconRequest> {
    #[cfg(target_os = "macos")]
    {
        return mac_file_type_icon_requests_for_path(path);
    }

    #[cfg(target_os = "windows")]
    {
        return windows_file_type_icon_requests_for_path(path);
    }

    #[allow(unreachable_code)]
    Vec::new()
}

#[cfg(any(target_os = "linux", test))]
#[cfg_attr(test, allow(dead_code))]
fn linux_native_icon_request(request: LinuxIconRequest, size: NativeIconSize) -> NativeIconRequest {
    let key = match &request {
        LinuxIconRequest::Path { path } => {
            format!(
                "{NATIVE_ICON_CACHE_VERSION}:{}:linux:path:{}",
                size.cache_key_segment(),
                normalized_path_key(path)
            )
        }
    };

    NativeIconRequest {
        key,
        size,
        source: PlatformIconRequest::Linux(request),
    }
}

#[cfg(any(target_os = "macos", test))]
fn mac_file_type_icon_requests_for_path(path: &Path) -> Vec<NativeIconRequest> {
    let extension = lowercase_extension(path).unwrap_or_default();
    NATIVE_ICON_SIZES
        .into_iter()
        .map(|size| {
            mac_native_icon_request(
                MacIconRequest::FileType {
                    extension: extension.clone(),
                },
                size,
            )
        })
        .collect()
}

#[cfg(any(target_os = "macos", test))]
fn mac_icon_request_for_entry(
    entry: &FileEntry,
    size: NativeIconSize,
) -> Option<NativeIconRequest> {
    if entry.uses_app_bundle_icon() {
        return Some(mac_native_icon_request(
            MacIconRequest::AppBundle {
                path: entry.path.clone(),
            },
            size,
        ));
    }

    if entry.is_directory_like() {
        return None;
    }

    Some(mac_native_icon_request(
        MacIconRequest::FileType {
            extension: lowercase_extension(&entry.path).unwrap_or_default(),
        },
        size,
    ))
}

#[cfg(any(target_os = "macos", test))]
fn mac_native_icon_request(request: MacIconRequest, size: NativeIconSize) -> NativeIconRequest {
    let key = match &request {
        MacIconRequest::AppBundle { path } => {
            format!(
                "{NATIVE_ICON_CACHE_VERSION}:{}:macos:app:{}",
                size.cache_key_segment(),
                normalized_path_key(path)
            )
        }
        MacIconRequest::FileType { extension, .. } => {
            format!(
                "{NATIVE_ICON_CACHE_VERSION}:{}:macos:file-type:{extension}",
                size.cache_key_segment()
            )
        }
        MacIconRequest::Path { path } => {
            format!(
                "{NATIVE_ICON_CACHE_VERSION}:{}:macos:path:{}",
                size.cache_key_segment(),
                normalized_path_key(path)
            )
        }
    };

    NativeIconRequest {
        key,
        size,
        source: PlatformIconRequest::Mac(request),
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_icon_request_for_entry(
    entry: &FileEntry,
    size: NativeIconSize,
) -> Option<NativeIconRequest> {
    if entry.is_directory_like() {
        return None;
    }

    let request = if windows_entry_uses_path_icon(entry) {
        WindowsIconRequest::Path {
            path: entry.path.clone(),
        }
    } else {
        WindowsIconRequest::Extension {
            extension: lowercase_extension(&entry.path).unwrap_or_default(),
        }
    };

    Some(windows_native_icon_request(request, size))
}

#[cfg(any(target_os = "windows", test))]
fn windows_file_type_icon_requests_for_path(path: &Path) -> Vec<NativeIconRequest> {
    let extension = lowercase_extension(path).unwrap_or_default();
    if windows_extension_uses_path_icon(&extension) {
        return Vec::new();
    }

    NATIVE_ICON_SIZES
        .into_iter()
        .map(|size| {
            windows_native_icon_request(
                WindowsIconRequest::Extension {
                    extension: extension.clone(),
                },
                size,
            )
        })
        .collect()
}

#[cfg(any(target_os = "windows", test))]
fn windows_native_icon_request(
    request: WindowsIconRequest,
    size: NativeIconSize,
) -> NativeIconRequest {
    let key = match &request {
        WindowsIconRequest::Extension { extension } => {
            format!(
                "{NATIVE_ICON_CACHE_VERSION}:{}:windows:extension:{extension}",
                size.cache_key_segment()
            )
        }
        WindowsIconRequest::Path { path } => {
            format!(
                "{NATIVE_ICON_CACHE_VERSION}:{}:windows:path:{}",
                size.cache_key_segment(),
                normalized_path_key(path)
            )
        }
    };

    NativeIconRequest {
        key,
        size,
        source: PlatformIconRequest::Windows(request),
    }
}

#[cfg(any(target_os = "windows", test))]
fn windows_entry_uses_path_icon(entry: &FileEntry) -> bool {
    use crate::explorer::entry::{DirectoryLinkKind, EntryKind};

    if matches!(
        entry.kind,
        EntryKind::DirectoryLink(DirectoryLinkKind::FilesystemLink)
    ) {
        return true;
    }

    let Some(extension) = lowercase_extension(&entry.path) else {
        return false;
    };

    windows_extension_uses_path_icon(&extension)
}

#[cfg(any(target_os = "windows", test))]
fn windows_extension_uses_path_icon(extension: &str) -> bool {
    matches!(
        extension,
        "exe"
            | "com"
            | "scr"
            | "cpl"
            | "dll"
            | "ico"
            | "lnk"
            | "url"
            | "msi"
            | "msix"
            | "msixbundle"
            | "appx"
            | "appxbundle"
    )
}

fn lowercase_extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(OsStr::to_str)
        .map(str::trim)
        .filter(|extension| !extension.is_empty())
        .map(str::to_ascii_lowercase)
}

fn normalized_path_key(path: &Path) -> String {
    let key = path.to_string_lossy().replace('\\', "/");
    if cfg!(target_os = "windows") {
        key.to_ascii_lowercase()
    } else {
        key
    }
}

fn native_icon_cache_key_source_path(key: &str) -> Option<PathBuf> {
    let mut parts = key.splitn(5, ':');
    let version = parts.next()?;
    let _size = parts.next()?;
    let platform = parts.next()?;
    let source_kind = parts.next()?;
    let source_path = parts.next()?;
    if version != NATIVE_ICON_CACHE_VERSION || source_path.is_empty() {
        return None;
    }

    match (platform, source_kind) {
        ("linux", "path") | ("windows", "path") | ("macos", "app" | "path") => {
            Some(PathBuf::from(source_path))
        }
        _ => None,
    }
}

fn load_platform_icon(request: &NativeIconRequest) -> Option<image::RgbaImage> {
    match &request.source {
        #[cfg(target_os = "linux")]
        PlatformIconRequest::Linux(source) => {
            decode_png(&load_linux_icon_png_bytes(source, request.size)?)
        }
        #[cfg(target_os = "macos")]
        PlatformIconRequest::Mac(source) => {
            decode_png(&load_macos_icon_png_bytes(source, request.size)?)
        }
        #[cfg(target_os = "windows")]
        PlatformIconRequest::Windows(source) => load_windows_shell_icon(source, request.size),
        #[cfg(test)]
        _ => None,
    }
}

#[cfg(target_os = "linux")]
fn load_linux_icon_png_bytes(request: &LinuxIconRequest, size: NativeIconSize) -> Option<Vec<u8>> {
    use freedesktop_desktop_entry::IconSource;

    let LinuxIconRequest::Path { path } = request;
    let entries =
        std::panic::catch_unwind(|| freedesktop_desktop_entry::desktop_entries(&[])).ok()?;
    let icon = linux_icon_source_for_executable(path, &entries)?;
    let icon_path = match icon {
        IconSource::Path(path) => path,
        IconSource::Name(name) => {
            let theme = freedesktop_icons::default_theme_gtk();
            let lookup = freedesktop_icons::lookup(&name)
                .with_size(size.source_pixels() as u16)
                .with_cache();
            match theme {
                Some(theme) => lookup.with_theme(&theme).find(),
                None => lookup.find(),
            }?
        }
    };

    load_linux_icon_path_as_png(&icon_path, size)
}

#[cfg(target_os = "linux")]
fn linux_icon_source_for_executable(
    executable: &Path,
    entries: &[freedesktop_desktop_entry::DesktopEntry],
) -> Option<freedesktop_desktop_entry::IconSource> {
    use freedesktop_desktop_entry::IconSource;

    let executable_name = executable.file_name();
    let entry = entries
        .iter()
        .filter_map(|entry| {
            let command = entry
                .parse_exec()
                .ok()
                .and_then(|arguments| arguments.into_iter().next())
                .or_else(|| entry.try_exec().map(str::to_owned))?;
            Some((entry, PathBuf::from(command)))
        })
        .find(|(_, command)| command == executable)
        .or_else(|| {
            entries
                .iter()
                .filter_map(|entry| {
                    let command = entry
                        .parse_exec()
                        .ok()
                        .and_then(|arguments| arguments.into_iter().next())
                        .or_else(|| entry.try_exec().map(str::to_owned))?;
                    let command = PathBuf::from(command);
                    (command.file_name() == executable_name).then_some((entry, command))
                })
                .next()
        })
        .map(|(entry, _)| entry)?;

    Some(IconSource::from_unknown(entry.icon()?))
}

#[cfg(target_os = "linux")]
fn load_linux_icon_path_as_png(path: &Path, size: NativeIconSize) -> Option<Vec<u8>> {
    let bytes = fs::read(path).ok()?;
    if path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
    {
        return linux_svg_to_png(&bytes, size);
    }
    valid_png_bytes(bytes)
}

#[cfg(target_os = "linux")]
fn linux_svg_to_png(bytes: &[u8], size: NativeIconSize) -> Option<Vec<u8>> {
    use image::ImageEncoder;

    let tree = crate::image_viewer::parse_svg(bytes).ok()?;
    let svg_size = tree.size();
    let target_pixels = size.source_pixels();
    let target_size = target_pixels as f32;
    let scale = (target_size / svg_size.width()).min(target_size / svg_size.height());
    let mut pixmap = resvg::tiny_skia::Pixmap::new(target_pixels, target_pixels)?;
    let transform = resvg::tiny_skia::Transform::from_scale(scale, scale);
    resvg::render(&tree, transform, &mut pixmap.as_mut());

    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(
            pixmap.data(),
            pixmap.width(),
            pixmap.height(),
            image::ExtendedColorType::Rgba8,
        )
        .ok()?;
    valid_png_bytes(png)
}

#[cfg(target_os = "windows")]
fn load_windows_shell_icon(
    request: &WindowsIconRequest,
    size: NativeIconSize,
) -> Option<image::RgbaImage> {
    use windows::Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
    };
    // Shell calls and COM teardown must stay on the same worker thread.
    struct Apartment;
    impl Drop for Apartment {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    if hr.is_err() && hr != RPC_E_CHANGED_MODE {
        return None;
    }
    let _apartment = hr.is_ok().then(|| Apartment);
    load_windows_image_list_icon(request, size)
        .or_else(|| load_windows_file_info_icon(request, size))
}

#[cfg(target_os = "windows")]
fn load_windows_image_list_icon(
    request: &WindowsIconRequest,
    size: NativeIconSize,
) -> Option<image::RgbaImage> {
    use std::{mem, os::windows::ffi::OsStrExt};
    use windows::{
        Win32::{
            Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES},
            UI::{
                Controls::{IImageList, ILD_TRANSPARENT},
                Shell::{
                    SHFILEINFOW, SHGFI_ADDOVERLAYS, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES,
                    SHGetFileInfoW, SHGetImageList, SHIL_EXTRALARGE, SHIL_JUMBO, SHIL_LARGE,
                    SHIL_SMALL,
                },
                WindowsAndMessaging::DestroyIcon,
            },
        },
        core::PCWSTR,
    };

    let (path, use_file_attributes) = match request {
        WindowsIconRequest::Extension { extension } => {
            (PathBuf::from(windows_extension_probe_name(extension)), true)
        }
        WindowsIconRequest::Path { path } => (path.clone(), false),
    };
    let wide_path = if use_file_attributes {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    } else {
        crate::os_paths::native_path_wide(&path)
    };
    let attributes = if use_file_attributes {
        FILE_ATTRIBUTE_NORMAL
    } else {
        FILE_FLAGS_AND_ATTRIBUTES(0)
    };
    let mut flags = SHGFI_SYSICONINDEX | SHGFI_ADDOVERLAYS;
    if use_file_attributes {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }

    let mut info = SHFILEINFOW::default();
    let result = unsafe {
        SHGetFileInfoW(
            PCWSTR::from_raw(wide_path.as_ptr()),
            attributes,
            Some(&mut info),
            mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };

    if result == 0 {
        return None;
    }

    let image_list_sizes: &[u32] = match size {
        NativeIconSize::Details => &[SHIL_LARGE, SHIL_SMALL],
        NativeIconSize::LargeIcons => &[SHIL_JUMBO, SHIL_EXTRALARGE],
    };

    for &image_list_size in image_list_sizes {
        let Some(image_list) = unsafe { SHGetImageList::<IImageList>(image_list_size as i32) }.ok()
        else {
            continue;
        };
        let Some(icon) = unsafe { image_list.GetIcon(info.iIcon, ILD_TRANSPARENT.0) }.ok() else {
            continue;
        };
        if icon.is_invalid() {
            continue;
        }

        let bytes = unsafe { hicon_to_rgba(icon, size.source_pixels() as i32) };
        let _ = unsafe { DestroyIcon(icon) };
        if bytes.is_some() {
            return bytes;
        }
    }

    None
}

#[cfg(target_os = "windows")]
fn load_windows_file_info_icon(
    request: &WindowsIconRequest,
    size: NativeIconSize,
) -> Option<image::RgbaImage> {
    use std::{mem, os::windows::ffi::OsStrExt};
    use windows::{
        Win32::{
            Storage::FileSystem::{FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES},
            UI::{
                Shell::{
                    SHFILEINFOW, SHGFI_ADDOVERLAYS, SHGFI_ICON, SHGFI_LARGEICON,
                    SHGFI_USEFILEATTRIBUTES, SHGetFileInfoW,
                },
                WindowsAndMessaging::DestroyIcon,
            },
        },
        core::PCWSTR,
    };

    let (path, use_file_attributes) = match request {
        WindowsIconRequest::Extension { extension } => {
            (PathBuf::from(windows_extension_probe_name(extension)), true)
        }
        WindowsIconRequest::Path { path } => (path.clone(), false),
    };
    let wide_path = if use_file_attributes {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    } else {
        crate::os_paths::native_path_wide(&path)
    };
    let attributes = if use_file_attributes {
        FILE_ATTRIBUTE_NORMAL
    } else {
        FILE_FLAGS_AND_ATTRIBUTES(0)
    };
    let mut flags = SHGFI_ICON | SHGFI_LARGEICON | SHGFI_ADDOVERLAYS;
    if use_file_attributes {
        flags |= SHGFI_USEFILEATTRIBUTES;
    }

    let mut info = SHFILEINFOW::default();
    let result = unsafe {
        SHGetFileInfoW(
            PCWSTR::from_raw(wide_path.as_ptr()),
            attributes,
            Some(&mut info),
            mem::size_of::<SHFILEINFOW>() as u32,
            flags,
        )
    };

    if result == 0 || info.hIcon.is_invalid() {
        return None;
    }

    let bytes = unsafe { hicon_to_rgba(info.hIcon, size.source_pixels() as i32) };
    let _ = unsafe { DestroyIcon(info.hIcon) };
    bytes
}

#[cfg(target_os = "windows")]
fn windows_extension_probe_name(extension: &str) -> String {
    if extension.is_empty() {
        "file".to_owned()
    } else {
        format!("file.{extension}")
    }
}

#[cfg(target_os = "windows")]
unsafe fn hicon_to_rgba(
    hicon: windows::Win32::UI::WindowsAndMessaging::HICON,
    size: i32,
) -> Option<image::RgbaImage> {
    let transparent = unsafe { draw_hicon_to_bgra(hicon, size, [0, 0, 0, 0])? };

    if transparent.chunks_exact(4).any(|pixel| pixel[3] != 0) {
        return bgra_to_rgba(transparent, size as u32, size as u32);
    }

    let black = unsafe { draw_hicon_to_bgra(hicon, size, [0, 0, 0, 255])? };
    let white = unsafe { draw_hicon_to_bgra(hicon, size, [255, 255, 255, 255])? };
    inferred_alpha(&black, &white, size as u32, size as u32)
}

#[cfg(target_os = "windows")]
unsafe fn draw_hicon_to_bgra(
    hicon: windows::Win32::UI::WindowsAndMessaging::HICON,
    size: i32,
    background: [u8; 4],
) -> Option<Vec<u8>> {
    use std::{ffi::c_void, mem, ptr, slice};
    use windows::Win32::{
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection,
            DIB_RGB_COLORS, DeleteDC, DeleteObject, HGDIOBJ, SelectObject,
        },
        UI::WindowsAndMessaging::{DI_NORMAL, DrawIconEx},
    };

    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.is_invalid() {
        return None;
    }

    let mut bits = ptr::null_mut::<c_void>();
    let mut info = BITMAPINFO::default();
    info.bmiHeader.biSize = mem::size_of::<BITMAPINFOHEADER>() as u32;
    info.bmiHeader.biWidth = size;
    info.bmiHeader.biHeight = -size;
    info.bmiHeader.biPlanes = 1;
    info.bmiHeader.biBitCount = 32;
    info.bmiHeader.biCompression = BI_RGB.0;

    let bitmap =
        match unsafe { CreateDIBSection(Some(hdc), &info, DIB_RGB_COLORS, &mut bits, None, 0) } {
            Ok(bitmap) if !bits.is_null() => bitmap,
            _ => {
                let _ = unsafe { DeleteDC(hdc) };
                return None;
            }
        };

    let len = (size as usize) * (size as usize) * 4;
    let pixels = unsafe { slice::from_raw_parts_mut(bits.cast::<u8>(), len) };
    for pixel in pixels.chunks_exact_mut(4) {
        pixel.copy_from_slice(&background);
    }

    let old_object = unsafe { SelectObject(hdc, HGDIOBJ::from(bitmap)) };
    let draw_result = unsafe { DrawIconEx(hdc, 0, 0, hicon, size, size, 0, None, DI_NORMAL) };
    let bytes = pixels.to_vec();

    if !old_object.is_invalid() {
        let _ = unsafe { SelectObject(hdc, old_object) };
    }
    let _ = unsafe { DeleteObject(HGDIOBJ::from(bitmap)) };
    let _ = unsafe { DeleteDC(hdc) };

    draw_result.ok()?;
    Some(bytes)
}

#[cfg(target_os = "windows")]
fn inferred_alpha(black: &[u8], white: &[u8], width: u32, height: u32) -> Option<image::RgbaImage> {
    let mut rgba = Vec::with_capacity(black.len());

    for (black, white) in black.chunks_exact(4).zip(white.chunks_exact(4)) {
        let b_delta = white[0].saturating_sub(black[0]);
        let g_delta = white[1].saturating_sub(black[1]);
        let r_delta = white[2].saturating_sub(black[2]);
        let alpha = 255u8.saturating_sub(r_delta.max(g_delta).max(b_delta));

        if alpha == 0 {
            rgba.extend_from_slice(&[0, 0, 0, 0]);
        } else {
            rgba.push(((u16::from(black[2]) * 255) / u16::from(alpha)).min(255) as u8);
            rgba.push(((u16::from(black[1]) * 255) / u16::from(alpha)).min(255) as u8);
            rgba.push(((u16::from(black[0]) * 255) / u16::from(alpha)).min(255) as u8);
            rgba.push(alpha);
        }
    }

    image::RgbaImage::from_raw(width, height, rgba)
}

#[cfg(target_os = "windows")]
fn bgra_to_rgba(mut bgra: Vec<u8>, width: u32, height: u32) -> Option<image::RgbaImage> {
    for pixel in bgra.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    image::RgbaImage::from_raw(width, height, bgra)
}

#[cfg(target_os = "macos")]
fn load_macos_icon_png_bytes(request: &MacIconRequest, size: NativeIconSize) -> Option<Vec<u8>> {
    match request {
        MacIconRequest::AppBundle { path } => load_app_bundle_icon_png_bytes(path, size),
        MacIconRequest::FileType { extension } => load_file_type_icon_png_bytes(extension, size),
        MacIconRequest::Path { path } => load_icon_from_workspace(path, size),
    }
}

#[cfg(target_os = "macos")]
fn load_app_bundle_icon_png_bytes(path: &Path, size: NativeIconSize) -> Option<Vec<u8>> {
    load_icon_from_workspace(path, size).or_else(|| {
        resolve_bundle_icon_path(path)
            .as_deref()
            .and_then(|icon_path| load_icon_from_icns(icon_path, size))
    })
}

#[cfg(target_os = "macos")]
fn load_file_type_icon_png_bytes(extension: &str, size: NativeIconSize) -> Option<Vec<u8>> {
    load_icon_from_file_type(extension, size)
}

#[cfg(target_os = "macos")]
fn resolve_bundle_icon_path(app_path: &Path) -> Option<PathBuf> {
    let info_path = app_path.join("Contents").join("Info.plist");
    let icon_name = bundle_icon_name_from_plist(&info_path)?;
    bundle_icon_resource_path(app_path, &icon_name)
}

#[cfg(target_os = "macos")]
fn bundle_icon_name_from_plist(info_path: &Path) -> Option<String> {
    let plist = plist::Value::from_file(info_path).ok()?;
    plist
        .as_dictionary()?
        .get("CFBundleIconFile")?
        .as_string()
        .and_then(non_empty_icon_name)
}

#[cfg(any(target_os = "macos", test))]
fn non_empty_icon_name(value: &str) -> Option<String> {
    let value = value.trim();
    (!value.is_empty()).then(|| value.to_owned())
}

#[cfg(any(target_os = "macos", test))]
fn bundle_icon_resource_path(app_path: &Path, icon_name: &str) -> Option<PathBuf> {
    let icon_name = non_empty_icon_name(icon_name)?;
    let mut icon_path = PathBuf::from(icon_name);
    if icon_path.extension().is_none() {
        icon_path.set_extension("icns");
    }

    Some(app_path.join("Contents").join("Resources").join(icon_path))
}

#[cfg(target_os = "macos")]
fn load_icon_from_icns(icon_path: &Path, size: NativeIconSize) -> Option<Vec<u8>> {
    use icns::IconFamily;

    let icon_family = IconFamily::read(fs::File::open(icon_path).ok()?).ok()?;
    let icon_type = preferred_icon_type(&icon_family.available_icons(), size)?;
    let image = icon_family.get_icon_with_type(icon_type).ok()?;
    let mut bytes = Vec::new();
    image.write_png(&mut bytes).ok()?;
    valid_png_bytes(bytes)
}

#[cfg(target_os = "macos")]
fn preferred_icon_type(
    available_icons: &[icns::IconType],
    size: NativeIconSize,
) -> Option<icns::IconType> {
    let target_width = size.source_pixels() as i64;
    available_icons.iter().copied().min_by_key(|icon_type| {
        let width = icon_type.screen_width() as i64;
        ((width - target_width).abs(), width)
    })
}

#[cfg(target_os = "macos")]
fn load_icon_from_workspace(path: &Path, size: NativeIconSize) -> Option<Vec<u8>> {
    use cocoa::{
        appkit::NSImage,
        base::{id, nil},
        foundation::NSString,
    };
    use objc::{class, msg_send, sel, sel_impl};

    let path = path.to_str()?;

    unsafe {
        let pool: id = msg_send![class!(NSAutoreleasePool), new];
        let result = (|| {
            let ns_path = NSString::alloc(nil).init_str(path);
            let _: id = msg_send![ns_path, autorelease];

            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace == nil {
                return None;
            }

            let icon: id = msg_send![workspace, iconForFile: ns_path];
            if icon == nil {
                return None;
            }

            png_from_ns_image(icon, size)
        })();
        let _: () = msg_send![pool, drain];
        result
    }
}

#[cfg(target_os = "macos")]
fn load_icon_from_file_type(file_type: &str, size: NativeIconSize) -> Option<Vec<u8>> {
    use cocoa::{
        appkit::NSImage,
        base::{id, nil},
        foundation::NSString,
    };
    use objc::{class, msg_send, sel, sel_impl};

    unsafe {
        let pool: id = msg_send![class!(NSAutoreleasePool), new];
        let result = (|| {
            let ns_file_type = NSString::alloc(nil).init_str(file_type);
            let _: id = msg_send![ns_file_type, autorelease];

            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            if workspace == nil {
                return None;
            }

            let icon: id = msg_send![workspace, iconForFileType: ns_file_type];
            if icon == nil {
                return None;
            }

            png_from_ns_image(icon, size)
        })();
        let _: () = msg_send![pool, drain];
        result
    }
}

#[cfg(target_os = "macos")]
unsafe fn png_from_ns_image(icon: cocoa::base::id, size: NativeIconSize) -> Option<Vec<u8>> {
    use cocoa::{
        appkit::{NSCompositingOperation, NSImage},
        base::{NO, YES, id, nil},
        foundation::{NSData, NSPoint, NSRect, NSSize, NSString},
    };
    use objc::{class, msg_send, sel, sel_impl};

    let size_pixels = size.source_pixels();
    let size_isize = size_pixels as isize;
    let size_f64 = size_pixels as f64;
    let color_space = NSString::alloc(nil).init_str("NSDeviceRGBColorSpace");
    let _: id = msg_send![color_space, autorelease];

    let bitmap_rep: id = msg_send![class!(NSBitmapImageRep), alloc];
    let bitmap_rep: id = msg_send![
        bitmap_rep,
        initWithBitmapDataPlanes: nil
        pixelsWide: size_isize
        pixelsHigh: size_isize
        bitsPerSample: 8isize
        samplesPerPixel: 4isize
        hasAlpha: YES
        isPlanar: NO
        colorSpaceName: color_space
        bitmapFormat: 0usize
        bytesPerRow: 0isize
        bitsPerPixel: 0isize
    ];
    if bitmap_rep == nil {
        return None;
    }
    let _: id = msg_send![bitmap_rep, autorelease];

    let graphics_context: id =
        msg_send![class!(NSGraphicsContext), graphicsContextWithBitmapImageRep: bitmap_rep];
    if graphics_context == nil {
        return None;
    }

    let _: () = msg_send![class!(NSGraphicsContext), saveGraphicsState];
    let _: () = msg_send![class!(NSGraphicsContext), setCurrentContext: graphics_context];

    let destination = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(size_f64, size_f64));
    let source = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(0.0, 0.0));
    icon.drawInRect_fromRect_operation_fraction_(
        destination,
        source,
        NSCompositingOperation::NSCompositeSourceOver,
        1.0,
    );

    let _: () = msg_send![class!(NSGraphicsContext), restoreGraphicsState];

    let png_file_type = 4usize;
    let data: id = msg_send![
        bitmap_rep,
        representationUsingType: png_file_type
        properties: nil
    ];
    if data == nil {
        return None;
    }

    let length = data.length();
    if length == 0 {
        return None;
    }

    let bytes = data.bytes().cast::<u8>();
    let bytes = std::slice::from_raw_parts(bytes, length as usize).to_vec();
    valid_png_bytes(bytes)
}

fn decode_png(bytes: &[u8]) -> Option<image::RgbaImage> {
    Some(
        image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
            .ok()?
            .into_rgba8(),
    )
}

fn render_icon(mut image: image::RgbaImage) -> Arc<RenderImage> {
    for pixel in image.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }
    Arc::new(RenderImage::new(vec![image::Frame::new(image)]))
}

#[cfg(test)]
fn image_from_png_bytes(bytes: Vec<u8>) -> Option<Arc<RenderImage>> {
    Some(render_icon(decode_png(&bytes)?))
}

fn valid_png_bytes(bytes: Vec<u8>) -> Option<Vec<u8>> {
    bytes.starts_with(PNG_SIGNATURE).then_some(bytes)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct AlphaBounds {
    x: u32,
    y: u32,
    width: u32,
    height: u32,
}

impl AlphaBounds {
    fn right(self) -> u32 {
        self.x + self.width
    }

    fn bottom(self) -> u32 {
        self.y + self.height
    }
}

fn normalize_native_icon(
    size: NativeIconSize,
    image: image::RgbaImage,
) -> Option<image::RgbaImage> {
    let bounds = alpha_bounds(&image)?;
    let (width, height) = image.dimensions();
    if !native_icon_needs_normalization(size, width, height, bounds) {
        return Some(image);
    }
    normalized_rgba_icon(size, &image, bounds)
}

#[cfg(test)]
fn normalize_native_icon_png_bytes(size: NativeIconSize, bytes: Vec<u8>) -> Option<Vec<u8>> {
    let image = normalize_native_icon(size, decode_png(&bytes)?)?;
    encode_rgba_png_bytes(image.as_raw(), image.width(), image.height())
}

fn alpha_bounds(image: &image::RgbaImage) -> Option<AlphaBounds> {
    let (width, height) = image.dimensions();
    let mut min_x = width;
    let mut min_y = height;
    let mut max_x = 0;
    let mut max_y = 0;
    let mut found = false;

    for (x, y, pixel) in image.enumerate_pixels() {
        if pixel[3] == 0 {
            continue;
        }

        found = true;
        min_x = min_x.min(x);
        min_y = min_y.min(y);
        max_x = max_x.max(x);
        max_y = max_y.max(y);
    }

    if !found {
        return None;
    }

    Some(AlphaBounds {
        x: min_x,
        y: min_y,
        width: max_x - min_x + 1,
        height: max_y - min_y + 1,
    })
}

fn native_icon_needs_normalization(
    size: NativeIconSize,
    width: u32,
    height: u32,
    bounds: AlphaBounds,
) -> bool {
    let source_pixels = size.source_pixels();
    if width != source_pixels || height != source_pixels {
        return true;
    }

    let min_dimension = width.min(height) as f32;
    let content_ratio = bounds.width.max(bounds.height) as f32 / min_dimension;
    if content_ratio < NATIVE_ICON_UNDERSIZED_RATIO {
        return true;
    }

    let image_center_x = width as f32 / 2.0;
    let image_center_y = height as f32 / 2.0;
    let content_center_x = (bounds.x + bounds.right()) as f32 / 2.0;
    let content_center_y = (bounds.y + bounds.bottom()) as f32 / 2.0;
    let tolerance = min_dimension * NATIVE_ICON_CENTER_TOLERANCE_RATIO;

    (content_center_x - image_center_x).abs() > tolerance
        || (content_center_y - image_center_y).abs() > tolerance
}

fn normalized_rgba_icon(
    size: NativeIconSize,
    image: &image::RgbaImage,
    bounds: AlphaBounds,
) -> Option<image::RgbaImage> {
    let cropped = image::imageops::crop_imm(image, bounds.x, bounds.y, bounds.width, bounds.height)
        .to_image();
    let content_pixels = size.normalized_content_pixels();
    let scale = (content_pixels as f32 / bounds.width as f32)
        .min(content_pixels as f32 / bounds.height as f32);
    let resized_width = ((bounds.width as f32 * scale).round() as u32).max(1);
    let resized_height = ((bounds.height as f32 * scale).round() as u32).max(1);
    let resized = resize_rgba(cropped, resized_width, resized_height).ok()?;

    let source_pixels = size.source_pixels();
    let mut canvas =
        image::RgbaImage::from_pixel(source_pixels, source_pixels, image::Rgba([0, 0, 0, 0]));
    let x = ((source_pixels - resized_width) / 2) as i64;
    let y = ((source_pixels - resized_height) / 2) as i64;
    image::imageops::overlay(&mut canvas, &resized, x, y);
    Some(canvas)
}

fn encode_rgba_png_bytes(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    use image::ImageEncoder;

    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new(&mut bytes)
        .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
        .ok()?;
    valid_png_bytes(bytes)
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
struct DiskIconManifest {
    version: String,
    #[serde(default)]
    mappings: HashMap<String, String>,
}

impl Default for DiskIconManifest {
    fn default() -> Self {
        Self {
            version: NATIVE_ICON_CACHE_VERSION.to_owned(),
            mappings: HashMap::new(),
        }
    }
}

// Only background file operations take this lock. Reload under the lock so
// scheduled cleanup and batched updates never replace each other's manifest.
static DISK_UPDATE: std::sync::Mutex<()> = std::sync::Mutex::new(());
type IconWrites = HashMap<String, Option<image::RgbaImage>>;

struct DiskIconStore {
    writes: IconWrites,
    writer: Option<mpsc::Sender<()>>,
    writing: bool,
    cache_dir: Option<PathBuf>,
    manifest: DiskIconManifest,
}

impl DiskIconStore {
    fn load(cache_dir: Option<PathBuf>) -> Self {
        let manifest = load_disk_manifest(cache_dir.as_deref()).unwrap_or_default();
        Self {
            writes: HashMap::new(),
            writer: None,
            writing: false,
            cache_dir,
            manifest,
        }
    }

    fn cache_dir(&self) -> Option<&Path> {
        self.cache_dir.as_deref()
    }

    fn icon_hash(&self, key: &str) -> Option<&str> {
        self.manifest.mappings.get(key).map(String::as_str)
    }

    fn start_writer(&mut self, cx: &mut App) {
        let Some(dir) = self.cache_dir.clone() else {
            return;
        };
        let (sender, mut receiver) = mpsc::channel(1);
        self.writer = Some(sender);
        cx.spawn(async move |cx| {
            while receiver.next().await.is_some() {
                cx.background_executor()
                    .timer(Duration::from_millis(8))
                    .await;
                let Ok(writes) = cx.update(|cx| {
                    let mut inner = cx.global::<NativeIconCache>().inner.borrow_mut();
                    inner.store.writing = !inner.store.writes.is_empty();
                    std::mem::take(&mut inner.store.writes)
                }) else {
                    break;
                };
                if writes.is_empty() {
                    continue;
                }
                let dir = dir.clone();
                let written = cx
                    .background_executor()
                    .spawn(async move { persist_icons(&dir, writes) })
                    .await;
                if cx
                    .update(|cx| {
                        let mut inner = cx.global::<NativeIconCache>().inner.borrow_mut();
                        inner.store.apply_written(written);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    fn queue_write(&mut self, key: String, pixels: Option<image::RgbaImage>) {
        if self.cache_dir.is_none() {
            return;
        }
        // Under pressure skip optional new blobs, never invalidations.
        if pixels.is_some()
            && self.writes.len() >= WRITE_BATCH_LIMIT
            && !self.writes.contains_key(&key)
        {
            return;
        }
        self.manifest.mappings.remove(&key);
        self.writes.insert(key, pixels);
        if let Some(writer) = &mut self.writer {
            let _ = writer.try_send(());
        }
    }

    fn apply_written(&mut self, written: HashMap<String, String>) {
        self.writing = false;
        for (key, hash) in written {
            // An invalidation or newer image may have arrived during I/O.
            if !self.writes.contains_key(&key) {
                self.manifest.mappings.insert(key, hash);
            }
        }
    }

    #[cfg(test)]
    fn flush_for_test(&mut self) {
        if let Some(dir) = self.cache_dir.as_deref() {
            let written = persist_icons(dir, std::mem::take(&mut self.writes));
            self.apply_written(written);
        }
    }

    #[cfg(test)]
    fn write_mapping(&mut self, key: &str, bytes: &[u8]) {
        let dir = self.cache_dir.as_deref().unwrap();
        self.apply_written(write_icon_batch(
            dir,
            [(key.to_owned(), Some(bytes.to_vec()))],
        ));
    }

    fn cleanup_stale_path_mappings(&mut self) -> NativeIconCacheCleanupSummary {
        let Some(cache_dir) = self.cache_dir.as_deref() else {
            return NativeIconCacheCleanupSummary::default();
        };

        let mut removed = Vec::new();
        self.manifest.mappings.retain(|key, hash| {
            if let Some(source_path) = native_icon_cache_key_source_path(key)
                && matches!(source_path.try_exists(), Ok(false))
            {
                removed.push((key.clone(), hash.clone()));
                return false;
            }
            true
        });

        if removed.is_empty() {
            return NativeIconCacheCleanupSummary::default();
        }

        let remaining_hashes = self
            .manifest
            .mappings
            .values()
            .cloned()
            .collect::<HashSet<_>>();
        let mut summary = NativeIconCacheCleanupSummary {
            removed_mappings: removed.len(),
            removed_files: 0,
        };
        let mut removed_hashes = HashSet::new();
        for (_, hash) in removed {
            if removed_hashes.insert(hash.clone())
                && !remaining_hashes.contains(&hash)
                && let Some(path) = icon_file_path_from_dir(Some(cache_dir), &hash)
                && path.is_file()
                && fs::remove_file(path).is_ok()
            {
                summary.removed_files += 1;
            }
        }
        let _ = save_disk_manifest(cache_dir, &self.manifest);
        summary
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(super) struct NativeIconCacheCleanupSummary {
    removed_mappings: usize,
    removed_files: usize,
}

fn persist_icons(dir: &Path, writes: IconWrites) -> HashMap<String, String> {
    let started = Instant::now();
    let count = writes.len();
    let encoded = writes
        .into_iter()
        .filter_map(|(key, pixels)| {
            let bytes = match pixels {
                Some(pixels) => Some(encode_rgba_png_bytes(
                    pixels.as_raw(),
                    pixels.width(),
                    pixels.height(),
                )?),
                None => None,
            };
            Some((key, bytes))
        })
        .collect::<Vec<_>>();
    let result = write_icon_batch(dir, encoded);
    if crate::debug_options::icon_timings_enabled() {
        crate::debug_options::log_icon_timing(format_args!(
            "persist count={count} written={} elapsed={}",
            result.len(),
            format_icon_timing_duration(started.elapsed())
        ));
    }
    result
}

fn write_icon_batch(
    dir: &Path,
    batch: impl IntoIterator<Item = (String, Option<Vec<u8>>)>,
) -> HashMap<String, String> {
    let _guard = DISK_UPDATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut manifest = load_disk_manifest(Some(dir)).unwrap_or_default();
    let mut written = HashMap::new();
    let mut blobs = HashSet::new();
    let mut dirty = false;
    for (key, bytes) in batch {
        let Some(bytes) = bytes else {
            dirty |= manifest.mappings.remove(&key).is_some();
            continue;
        };
        let hash = icon_content_hash(&bytes);
        if !blobs.contains(&hash) {
            let Some(path) = icon_file_path_from_dir(Some(dir), &hash) else {
                continue;
            };
            // Repair corrupt blobs as well as missing ones.
            if fs::read(&path).ok().as_ref() != Some(&bytes) && write_atomic(&path, &bytes).is_err()
            {
                continue;
            }
            blobs.insert(hash.clone());
        }
        dirty |= manifest.mappings.get(&key) != Some(&hash);
        manifest.mappings.insert(key.clone(), hash.clone());
        written.insert(key, hash);
    }
    if dirty && save_disk_manifest(dir, &manifest).is_err() {
        written.clear();
    }
    written
}

pub(super) fn cleanup_stale_path_cache_entries() -> NativeIconCacheCleanupSummary {
    let _guard = DISK_UPDATE.lock().unwrap_or_else(|e| e.into_inner());
    let mut store = DiskIconStore::load(native_icon_cache_dir());
    store.cleanup_stale_path_mappings()
}

fn load_disk_manifest(cache_dir: Option<&Path>) -> Option<DiskIconManifest> {
    let path = cache_dir?.join(DISK_MANIFEST_FILE_NAME);
    let manifest =
        serde_json::from_str::<DiskIconManifest>(&fs::read_to_string(path).ok()?).ok()?;
    (manifest.version == NATIVE_ICON_CACHE_VERSION).then_some(manifest)
}

fn save_disk_manifest(cache_dir: &Path, manifest: &DiskIconManifest) -> io::Result<()> {
    let json = serde_json::to_vec_pretty(manifest).map_err(io::Error::other)?;
    write_atomic(&cache_dir.join(DISK_MANIFEST_FILE_NAME), &json)
}

fn read_cached_icon_by_hash(cache_dir: Option<&Path>, hash: &str) -> Option<Vec<u8>> {
    let path = icon_file_path_from_dir(cache_dir, hash)?;
    fs::read(path).ok().and_then(valid_png_bytes)
}

fn icon_file_path_from_dir(cache_dir: Option<&Path>, hash: &str) -> Option<PathBuf> {
    if hash.is_empty()
        || hash
            .chars()
            .any(|ch| !ch.is_ascii_hexdigit() || ch.is_ascii_uppercase())
    {
        return None;
    }

    Some(
        cache_dir?
            .join(DISK_ICON_DIR_NAME)
            .join(format!("{hash}.png")),
    )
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

fn native_icon_cache_dir() -> Option<PathBuf> {
    native_icon_cache_dir_for(current_config_platform(), env_path)
}

fn url_icon_cache_dir() -> Option<PathBuf> {
    platform_cache_dir(current_config_platform(), env_path)
        .map(|dir| dir.join(URL_ICON_CACHE_VERSION))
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

fn native_icon_cache_dir_for(
    platform: ConfigPlatform,
    env_path: impl FnMut(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    platform_cache_dir(platform, env_path).map(|dir| dir.join(NATIVE_ICON_CACHE_VERSION))
}

fn platform_cache_dir(
    platform: ConfigPlatform,
    env_path: impl FnMut(&str) -> Option<PathBuf>,
) -> Option<PathBuf> {
    config_dir_for(platform, env_path).map(|dir| dir.join("cache"))
}

fn existing_url_icon_file_path(cache_dir: Option<&Path>, url: &str) -> Option<PathBuf> {
    let cache_dir = cache_dir?;
    for extension in url_icon_file_extensions(url) {
        let path = url_icon_file_path_with_extension(Some(cache_dir), url, extension)?;
        if path.is_file() {
            return Some(path);
        }
    }
    None
}

fn preferred_url_icon_file_path(cache_dir: Option<&Path>, url: &str) -> Option<PathBuf> {
    url_icon_file_path_with_extension(cache_dir, url, preferred_url_icon_extension(url))
}

fn url_icon_file_path_with_extension(
    cache_dir: Option<&Path>,
    url: &str,
    extension: &str,
) -> Option<PathBuf> {
    let hash = url_icon_key_hash(url);
    Some(cache_dir?.join(format!("{hash}.{extension}")))
}

fn url_icon_file_extensions(url: &str) -> Vec<&'static str> {
    let preferred = preferred_url_icon_extension(url);
    let mut extensions = vec![preferred];
    for extension in ["png", "svg", "ico", "img"] {
        if extension != preferred {
            extensions.push(extension);
        }
    }
    extensions
}

fn preferred_url_icon_extension(url: &str) -> &'static str {
    url_icon_extension_for_path(url).unwrap_or("img")
}

fn url_icon_extension_for_path(url: &str) -> Option<&'static str> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let extension = file_name.rsplit_once('.')?.1;
    supported_url_icon_extension(extension)
}

fn url_icon_extension_for_content_type(content_type: &str) -> Option<&'static str> {
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or(content_type)
        .trim()
        .to_ascii_lowercase();
    match media_type.as_str() {
        "image/png" => Some("png"),
        "image/svg+xml" | "text/svg" => Some("svg"),
        "image/x-icon" | "image/vnd.microsoft.icon" | "image/ico" => Some("ico"),
        _ => None,
    }
}

fn supported_url_icon_extension(extension: &str) -> Option<&'static str> {
    match extension.to_ascii_lowercase().as_str() {
        "png" => Some("png"),
        "svg" => Some("svg"),
        "ico" => Some("ico"),
        _ => None,
    }
}

fn url_icon_key_hash(url: &str) -> String {
    let mut hash = StableHash::new();
    hash.write_str(URL_ICON_CACHE_VERSION);
    hash.write_u64(url.len() as u64);
    hash.write_str(url);
    format!("{:016x}", hash.finish())
}

fn icon_content_hash(bytes: &[u8]) -> String {
    let mut hash = StableHash::new();
    hash.write_str(NATIVE_ICON_CACHE_VERSION);
    hash.write_u64(bytes.len() as u64);
    hash.write_bytes(bytes);
    format!("{:016x}", hash.finish())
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

    #[test]
    fn current_rows_and_other_windows_precede_abandoned_work() {
        let mut cache = cache_with_dir(None);
        let old = std::rc::Rc::new(());
        let other = std::rc::Rc::new(());
        let current = std::rc::Rc::new(());
        for key in ["old", "shared"] {
            cache.request_icon(test_request(key), &old);
        }
        cache.request_icon(test_request("shared"), &other);
        drop(old);
        cache.request_icon(test_request("new"), &current);
        assert_eq!(cache.next_extraction().unwrap().request.key, "shared");
        assert_eq!(cache.next_extraction().unwrap().request.key, "new");
        assert_eq!(cache.next_extraction().unwrap().request.key, "old");
        assert!(cache.next_extraction().is_none());
    }

    #[gpui::test]
    fn full_extraction_lane_does_not_block_bounded_disk_reads(cx: &mut gpui::TestAppContext) {
        let mut cache = cache_with_dir(None);
        let tasks = FuturesUnordered::new();
        let mut workers = IconWorkers::default();
        let mut timings = IconTimingBatch::enabled_for_test();
        for i in 0..10 {
            cache.icon_for_request(test_request(&format!("cold{i}")));
        }
        cx.update(|cx| {
            workers.fill(&mut cache, cx.background_executor(), &tasks, &mut timings);
            assert_eq!(tasks.len(), EXTRACT_LIMIT);
            for i in 0..10 {
                let key = format!("warm{i}");
                cache
                    .store
                    .manifest
                    .mappings
                    .insert(key.clone(), i.to_string());
                cache.icon_for_request(test_request(&key));
            }
            workers.fill(&mut cache, cx.background_executor(), &tasks, &mut timings);
            assert_eq!(tasks.len(), EXTRACT_LIMIT + DISK_READ_LIMIT);
            assert_eq!(cache.pending.len(), 10 - EXTRACT_LIMIT);
            assert_eq!(cache.disk_pending.len(), 10 - DISK_READ_LIMIT);
        });
    }

    #[test]
    fn shared_disk_read_publishes_only_current_keys_and_reuses_identical_pixels() {
        let temp = tempfile::tempdir().unwrap();
        let mut cache = cache_with_dir(Some(temp.path().to_owned()));
        let pixels = image::RgbaImage::from_pixel(32, 32, image::Rgba([13, 74, 201, 128]));
        for key in ["a", "b", "c"] {
            cache
                .store
                .queue_write(key.to_owned(), Some(pixels.clone()));
        }
        cache.store.flush_for_test();
        for key in ["a", "b", "c"] {
            cache.icon_for_request(test_request(key));
        }
        let jobs = cache.next_disk_jobs().unwrap();
        assert_eq!(jobs.len(), 3);
        let result = read_icon_group(jobs);
        cache.invalidate_requests(&[test_request("b")]);
        let mut workers = IconWorkers { disk: 1, fresh: 0 };
        let mut timing = IconTimingBatch::enabled_for_test();
        assert!(workers.commit(&mut cache, result, &mut timing));
        assert_eq!(timing.stale_disk_read.count, 1);
        assert_eq!(timing.stale_published, 2);
        assert!(!cache.states.contains_key("b"));
        let mut jobs: Vec<_> = cache.refresh.drain(..).collect();
        assert_eq!(jobs.len(), 2);
        workers.fresh = jobs.len();
        while let Some(job) = jobs.pop() {
            let key = job.request.key.clone();
            let stale = cache.states[&key].icon().unwrap();
            let prepared =
                prepare_pixels(job.request.size, pixels.clone(), Some(stale.clone())).unwrap();
            assert!(prepared.pixels.is_none());
            assert!(!workers.commit(
                &mut cache,
                IconCompletion::Fresh {
                    job,
                    prepared: Some(prepared),
                    extract: Duration::ZERO,
                    prepare: Duration::ZERO,
                },
                &mut timing
            ));
            let ready = cache.states[&key].icon().unwrap();
            assert!(Arc::ptr_eq(&ready, &stale));
            assert_eq!(&ready.as_bytes(0).unwrap()[..4], &[201, 74, 13, 128]);
        }
        assert!(cache.retired_images.is_empty());
        assert_eq!(workers.fresh, 0);
    }

    #[test]
    fn failed_disk_reads_still_extract_and_repair_missing_and_corrupt_files() {
        let temp = tempfile::tempdir().unwrap();
        let mut cache = cache_with_dir(Some(temp.path().to_owned()));
        let mut workers = IconWorkers::default();
        let mut timing = IconTimingBatch::enabled_for_test();
        for (key, corrupt) in [("missing", false), ("corrupt", true)] {
            let image = image::RgbaImage::from_pixel(32, 32, image::Rgba([99, 32, 200, 255]));
            cache.store.queue_write(key.to_owned(), Some(image.clone()));
            cache.store.flush_for_test();
            let hash = cache.store.icon_hash(key).unwrap().to_owned();
            let path = icon_file_path_from_dir(Some(temp.path()), &hash).unwrap();
            if corrupt {
                fs::write(&path, PNG_SIGNATURE).unwrap();
            } else {
                fs::remove_file(&path).unwrap();
            }
            cache.icon_for_request(test_request(key));
            let result = read_icon_group(cache.next_disk_jobs().unwrap());
            workers.disk += 1;
            assert!(!workers.commit(&mut cache, result, &mut timing));
            let job = cache.next_extraction().unwrap();
            let prepared = prepare_pixels(job.request.size, image.clone(), None);
            assert!(cache.finish_prepared_request(job.request, job.load_id, prepared));
            cache.store.flush_for_test();
            assert_eq!(decode_png(&fs::read(path).unwrap()), Some(image));
        }
        assert_eq!(timing.stale_misses, 2);
    }

    #[test]
    fn cache_writer_coalesces_updates_and_orders_invalidations_across_batches() {
        let temp = tempfile::tempdir().unwrap();
        let mut store = DiskIconStore::load(Some(temp.path().to_owned()));
        let pixels = image::RgbaImage::new(32, 32);
        for i in 0..WRITE_BATCH_LIMIT + 3 {
            store.queue_write(i.to_string(), Some(pixels.clone()));
        }
        assert_eq!(store.writes.len(), WRITE_BATCH_LIMIT);
        let in_flight = std::mem::take(&mut store.writes);
        store.queue_write("1".into(), None);
        store.queue_write("2".into(), Some(pixels));
        store.queue_write("2".into(), None);
        let written = persist_icons(temp.path(), in_flight);
        store.apply_written(written);
        assert!(store.icon_hash("1").is_none());
        assert!(store.icon_hash("2").is_none());
        assert!(store.icon_hash("3").is_some());
        store.flush_for_test();
        let saved = load_disk_manifest(Some(temp.path())).unwrap();
        assert_eq!(saved, store.manifest);
        assert_eq!(saved.mappings.len(), WRITE_BATCH_LIMIT - 2);
        assert_eq!(fs::read_dir(temp.path().join("icons")).unwrap().count(), 1);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn shell_pixels_keep_color_alpha_and_transparent_edges() {
        let direct = bgra_to_rgba(vec![24, 55, 99, 191], 1, 1).unwrap();
        assert_eq!(direct.as_raw(), &[99, 55, 24, 191]);
        let recovered = inferred_alpha(
            &[0, 0, 0, 255, 0, 0, 128, 255],
            &[255, 255, 255, 255, 127, 127, 255, 255],
            2,
            1,
        )
        .unwrap();
        assert_eq!(recovered.as_raw(), &[0, 0, 0, 0, 255, 0, 0, 128]);
        let rendered = render_icon(recovered);
        assert_eq!(rendered.as_bytes(0).unwrap(), &[0, 0, 0, 0, 0, 0, 255, 128]);
    }

    #[test]
    fn clearing_native_icons_keeps_disk_mappings_and_rejects_old_load_ids() {
        let temp = tempfile::tempdir().unwrap();
        let mut cache = cache_with_dir(Some(temp.path().to_owned()));
        let ready = test_request("ready");
        let job = start_load_job(&mut cache, ready.clone());
        cache.finish_request(ready.clone(), job.load_id, Some(one_pixel_png_bytes()));
        let hash = cache.store.icon_hash(&ready.key).unwrap().to_owned();
        let old = start_load_job(&mut cache, test_request("loading"));
        cache.icon_for_request(test_request("pending"));
        cache.clear_memory();
        cache.retired_images.clear();
        assert_eq!(cache.states.capacity(), 0);
        assert_eq!(cache.pending.capacity(), 0);
        assert_eq!(cache.retention.retained_bytes(), 0);
        assert!(!cache.loader_running);
        assert!(read_cached_icon_by_hash(Some(temp.path()), &hash).is_some());
        let reload = start_load_job(&mut cache, ready);
        assert_eq!(reload.stale_hash.as_deref(), Some(hash.as_str()));
        let new = start_load_job(&mut cache, old.request.clone());
        assert_ne!(old.load_id, new.load_id);
        assert!(!cache.finish_request(old.request, old.load_id, Some(one_pixel_png_bytes())));
        assert!(cache.finish_request(new.request, new.load_id, Some(one_pixel_png_bytes())));
    }

    #[cfg(target_os = "windows")]
    #[gpui::test]
    fn two_windows_share_shell_images_across_view_changes(cx: &mut gpui::TestAppContext) {
        use crate::settings::{ExplorerSettings, FileViewMode, SettingsState};
        let dir = tempfile::tempdir().unwrap();
        for name in ["first.txt", "second.TXT", "third.csv"] {
            fs::write(dir.path().join(name), b"fixture").unwrap();
        }
        let mut settings = ExplorerSettings::default();
        settings.view.mode = FileViewMode::Details;
        cx.set_global(SettingsState::for_test(settings.clone()));
        cx.set_global(NativeIconCache {
            inner: RefCell::new(cache_with_dir(None)),
        });
        let make_view = |window: &mut gpui::Window, cx: &mut Context<ExplorerView>| {
            let focus = cx.focus_handle();
            focus.focus(window);
            let mut view = ExplorerView::new_with_settings_for_test(
                dir.path().to_owned(),
                Some(focus),
                &settings,
            );
            view.observe_icon_caches(cx);
            view
        };
        let first = cx.add_window(make_view);
        let second = cx.add_window(make_view);
        cx.run_until_parked();
        let leases = |window: gpui::WindowHandle<ExplorerView>, cx: &mut gpui::TestAppContext| {
            window
                .update(cx, |view, _, _| {
                    view.rendered_image_leases
                        .borrow()
                        .keys()
                        .copied()
                        .collect::<HashSet<_>>()
                })
                .unwrap()
        };
        let initial = leases(first, cx);
        assert_eq!(initial.len(), 2);
        assert_eq!(leases(second, cx), initial);
        for mode in [FileViewMode::LargeIcons, FileViewMode::Details] {
            first
                .update(cx, |view, _, cx| {
                    view.select_view_mode(mode, cx);
                    cx.notify();
                })
                .unwrap();
            cx.run_until_parked();
            assert_eq!(leases(second, cx), initial);
            let ids = leases(first, cx);
            assert_eq!(ids.len(), 2);
            assert_eq!(ids == initial, mode == FileViewMode::Details);
        }
        first
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
        cx.run_until_parked();
        assert_eq!(leases(second, cx), initial);
    }

    #[gpui::test]
    fn background_writer_publishes_only_after_persistence(cx: &mut gpui::TestAppContext) {
        let temp = tempfile::tempdir().unwrap();
        cx.update(|app| {
            let mut cache = cache_with_dir(Some(temp.path().to_owned()));
            cache.store.start_writer(app);
            cache
                .store
                .queue_write("key".into(), Some(image::RgbaImage::new(32, 32)));
            assert!(cache.store.icon_hash("key").is_none());
            app.set_global(NativeIconCache {
                inner: RefCell::new(cache),
            });
        });
        cx.run_until_parked();
        cx.background_executor
            .advance_clock(Duration::from_millis(20));
        cx.run_until_parked();
        cx.read(|app| {
            let inner = app.global::<NativeIconCache>().inner.borrow();
            let hash = inner.store.icon_hash("key").unwrap();
            assert!(read_cached_icon_by_hash(Some(temp.path()), hash).is_some());
            assert_eq!(
                inner.store.manifest,
                load_disk_manifest(Some(temp.path())).unwrap()
            );
        });
    }

    #[gpui::test]
    fn old_native_loader_cannot_take_requests_from_reopened_session(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext;
        cx.set_global(NativeIconCache {
            inner: RefCell::new(cache_with_dir(None)),
        });
        let view = cx.new(|_| ExplorerView::new("icons".into()));
        cx.update(|cx| {
            view.update(cx, |_, cx| start_native_icon_loader(cx));
            super::super::image_memory::clear_memory_caches(cx);
            cx.global::<NativeIconCache>()
                .inner
                .borrow_mut()
                .icon_for_request(test_request("new"));
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let cache = cx.global::<NativeIconCache>().inner.borrow();
            assert_eq!(cache.pending.len(), 1);
            assert!(matches!(
                cache.states.get("new"),
                Some(NativeIconState::Pending { .. })
            ));
        });
        cx.update(|cx| {
            view.update(cx, |_, cx| start_native_icon_loader(cx));
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let cache = cx.global::<NativeIconCache>().inner.borrow();
            assert!(cache.pending.is_empty());
            assert!(!matches!(
                cache.states.get("new"),
                Some(NativeIconState::Pending { .. } | NativeIconState::Loading { .. })
            ));
        });
    }

    struct GatedHttpClient(
        std::sync::Mutex<
            Option<
                futures::channel::oneshot::Receiver<
                    gpui::http_client::Response<gpui::http_client::AsyncBody>,
                >,
            >,
        >,
    );

    impl gpui::http_client::HttpClient for GatedHttpClient {
        fn send(
            &self,
            _: gpui::http_client::Request<gpui::http_client::AsyncBody>,
        ) -> futures::future::BoxFuture<
            'static,
            gpui::http_client::Result<gpui::http_client::Response<gpui::http_client::AsyncBody>>,
        > {
            use futures::FutureExt;
            let response = self
                .0
                .lock()
                .unwrap()
                .take()
                .expect("one download per loader");
            async move { Ok(response.await?) }.boxed()
        }
        fn user_agent(&self) -> Option<&gpui::http_client::http::HeaderValue> {
            None
        }
        fn proxy(&self) -> Option<&gpui::http_client::Url> {
            None
        }
        fn type_name(&self) -> &'static str {
            "GatedHttpClient"
        }
    }

    #[gpui::test]
    fn url_download_finishing_after_clear_cannot_repopulate_or_dequeue_new_requests(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext;
        let temp = TempDir::new();
        let url = "https://example.com/icon.png";
        cx.set_global(UrlIconCache {
            inner: RefCell::new(UrlIconCacheInner::new(Some(temp.path().to_path_buf()))),
        });
        let (old_tx, old_rx) = futures::channel::oneshot::channel();
        cx.update(|cx| {
            cx.set_http_client(Arc::new(GatedHttpClient(std::sync::Mutex::new(Some(
                old_rx,
            )))))
        });
        let view = cx.new(|_| ExplorerView::new("icons".into()));
        cx.update(|cx| {
            view.update(cx, |view, cx| {
                view.cached_url_icon_path(url, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            super::super::image_memory::clear_memory_caches(cx);
            let mut cache = cx.global::<UrlIconCache>().inner.borrow_mut();
            assert_eq!(cache.states.capacity(), 0);
            assert_eq!(cache.pending.capacity(), 0);
            assert_eq!(cache.icon_path_for_url(url), (None, true));
        });
        let response = || {
            gpui::http_client::Response::builder()
                .status(200)
                .body(gpui::http_client::AsyncBody::from(one_pixel_png_bytes()))
                .unwrap()
        };
        old_tx.send(response()).ok().unwrap();
        cx.run_until_parked();
        cx.read(|cx| {
            let cache = cx.global::<UrlIconCache>().inner.borrow();
            assert_eq!(cache.pending.len(), 1);
            assert_eq!(cache.states.get(url), Some(&UrlIconState::Pending));
            assert_eq!(cache.retention.retained_bytes(), 0);
        });
        let (new_tx, new_rx) = futures::channel::oneshot::channel();
        cx.update(|cx| {
            cx.set_http_client(Arc::new(GatedHttpClient(std::sync::Mutex::new(Some(
                new_rx,
            )))));
            view.update(cx, |_, cx| start_url_icon_loader(cx));
        });
        new_tx.send(response()).ok().unwrap();
        cx.run_until_parked();
        cx.read(|cx| {
            let cache = cx.global::<UrlIconCache>().inner.borrow();
            assert!(cache.pending.is_empty());
            assert!(
                matches!(cache.states.get(url), Some(UrlIconState::Ready(path)) if path.is_file())
            );
        });
    }

    #[test]
    fn browsing_thousands_of_native_icons_bounds_pixels_and_failed_states() {
        let mut cache = cache_with_dir(None);
        for i in 0..3000 {
            let request = sized_test_request(&format!("icon-{i}"), NativeIconSize::LargeIcons);
            let job = start_load_job(&mut cache, request.clone());
            let image = Arc::new(RenderImage::new(vec![image::Frame::new(
                image::RgbaImage::new(128, 128),
            )]));
            assert!(cache.finish_prepared_request(
                request,
                job.load_id,
                Some(PreparedIcon {
                    pixels: None,
                    image
                })
            ));
            cache.retired_images.clear();
            assert!(cache.retention.retained_bytes() <= 8 * 1024 * 1024);
            assert!(cache.states.len() <= 512);
        }
        for i in 0..3000 {
            let request = test_request(&format!("failed-{i}"));
            let job = start_load_job(&mut cache, request.clone());
            assert!(cache.finish_prepared_request(request, job.load_id, None));
            cache.retired_images.clear();
            assert!(cache.states.len() <= 512);
        }
    }

    #[test]
    fn icon_eviction_preserves_disk_mapping_and_reloads_stale_icon() {
        let temp = tempfile::tempdir().unwrap();
        let mut cache = cache_with_dir(Some(temp.path().to_owned()));
        let request = test_request("disk-icon");
        let job = start_load_job(&mut cache, request.clone());
        assert!(cache.finish_request(request.clone(), job.load_id, Some(one_pixel_png_bytes())));
        cache.retention = super::super::image_memory::ImageRetention::new(0, 0);
        cache.retention.insert(request.key.clone(), 4096);
        cache.trim();
        cache.retired_images.clear();
        assert!(!cache.states.contains_key(&request.key));
        let job = start_load_job(&mut cache, request);
        let hash = job.stale_hash.unwrap();
        let bytes = read_cached_icon_by_hash(job.cache_dir.as_deref(), &hash).unwrap();
        assert!(cache.publish_stale_icon(&job.request.key, job.load_id, bytes));
    }

    #[test]
    fn invalidating_shared_icon_defers_releasing_its_last_consumer() {
        let mut cache = cache_with_dir(None);
        let request = test_request("shared");
        let job = start_load_job(&mut cache, request.clone());
        cache.finish_request(request.clone(), job.load_id, Some(one_pixel_png_bytes()));
        let window = cache.icon_for_request(request.clone()).0.unwrap();
        let dialog = window.clone();
        let weak = Arc::downgrade(&window);
        cache.invalidate_requests(&[request]);
        assert!(cache.states.is_empty());
        drop(window);
        assert!(weak.upgrade().is_some());
        drop(dialog);
        cache.retired_images.clear();
        assert!(weak.upgrade().is_none());
    }
    #[test]
    fn remote_files_share_local_file_type_icon_requests() {
        for size in [NativeIconSize::Details, NativeIconSize::LargeIcons] {
            for name in [
                "notes.txt",
                "track.mp3",
                "report.docx",
                "item.unknown-extension",
                "PHOTO.JPEG",
                "README",
            ] {
                let location = super::super::remote_fs::RemoteLocation::parse("sftp://host/folder")
                    .unwrap()
                    .child(name)
                    .unwrap();
                let remote = FileEntry::from_provider(
                    location.provider_path(),
                    name.into(),
                    false,
                    Some(12),
                    None,
                );
                let local = FileEntry::test(name, false, Some(12), None);
                assert_eq!(
                    native_icon_request_for_entry(&remote, size),
                    native_icon_request_for_entry(&local, size),
                    "file-type request for {name} at {size:?}"
                );
            }
        }
    }

    #[test]
    fn remote_directories_skip_native_icons_and_remote_paths_stay_non_native() {
        let location =
            super::super::remote_fs::RemoteLocation::parse("sftp://host/folder").unwrap();
        let path = location.provider_path();
        let directory = FileEntry::from_provider(path.clone(), "folder".into(), true, None, None);
        let directory_link = FileEntry {
            regular_file: false,
            path: path.clone(),
            name: "folder".into(),
            kind: crate::explorer::entry::EntryKind::DirectoryLink(
                crate::explorer::entry::DirectoryLinkKind::FilesystemLink,
            ),
            modified: None,
            size: None,
        };
        for size in [NativeIconSize::Details, NativeIconSize::LargeIcons] {
            assert!(native_icon_request_for_entry(&directory, size).is_none());
            assert!(native_icon_request_for_entry(&directory_link, size).is_none());
            assert!(native_icon_request_for_path(&path, size).is_none());
        }
    }
    use crate::explorer::{
        entry::{DirectoryLinkKind, ShellShortcutTargetKind},
        test_support::TempDir,
    };

    fn one_pixel_png_bytes() -> Vec<u8> {
        encode_rgba_png_bytes(&[0, 0, 0, 255], 1, 1).expect("encode test png")
    }

    fn test_png_with_rect(width: u32, height: u32, rect: Option<AlphaBounds>) -> Vec<u8> {
        let mut image = image::RgbaImage::from_pixel(width, height, image::Rgba([0, 0, 0, 0]));
        if let Some(rect) = rect {
            for y in rect.y..rect.bottom() {
                for x in rect.x..rect.right() {
                    image.put_pixel(x, y, image::Rgba([200, 40, 10, 255]));
                }
            }
        }

        encode_rgba_png_bytes(image.as_raw(), width, height).expect("encode test png")
    }

    fn decoded_alpha_bounds(bytes: Vec<u8>) -> AlphaBounds {
        let image = image::load_from_memory(&bytes)
            .expect("decode png")
            .to_rgba8();
        alpha_bounds(&image).expect("alpha bounds")
    }

    fn test_request(key: &str) -> NativeIconRequest {
        NativeIconRequest {
            key: key.to_owned(),
            size: NativeIconSize::Details,
            source: PlatformIconRequest::Test,
        }
    }

    fn sized_test_request(key: &str, size: NativeIconSize) -> NativeIconRequest {
        NativeIconRequest {
            key: format!("{key}:{}", size.cache_key_segment()),
            size,
            source: PlatformIconRequest::Test,
        }
    }

    fn cache_with_dir(cache_dir: Option<PathBuf>) -> NativeIconCacheInner {
        NativeIconCacheInner::new(DiskIconStore::load(cache_dir))
    }

    fn start_load_job(
        cache: &mut NativeIconCacheInner,
        request: NativeIconRequest,
    ) -> NativeIconLoadJob {
        cache.icon_for_request(request);
        cache.next_load_job().expect("load job")
    }

    #[test]
    fn native_icon_cache_version_invalidates_old_low_resolution_icons() {
        assert_eq!(NATIVE_ICON_CACHE_VERSION, "native-icons-v1");
    }

    #[test]
    fn large_native_icon_normalization_centers_and_scales_small_top_left_content() {
        let bytes = test_png_with_rect(
            128,
            128,
            Some(AlphaBounds {
                x: 0,
                y: 0,
                width: 36,
                height: 36,
            }),
        );

        let normalized = normalize_native_icon_png_bytes(NativeIconSize::LargeIcons, bytes)
            .expect("normalized png");
        let bounds = decoded_alpha_bounds(normalized);

        assert_eq!(
            bounds,
            AlphaBounds {
                x: 8,
                y: 8,
                width: 112,
                height: 112
            }
        );
    }

    #[test]
    fn details_native_icon_normalization_centers_and_scales_small_top_left_content() {
        let bytes = test_png_with_rect(
            32,
            32,
            Some(AlphaBounds {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }),
        );

        let normalized = normalize_native_icon_png_bytes(NativeIconSize::Details, bytes)
            .expect("normalized png");
        let bounds = decoded_alpha_bounds(normalized);

        assert_eq!(
            bounds,
            AlphaBounds {
                x: 2,
                y: 2,
                width: 28,
                height: 28
            }
        );
    }

    #[test]
    fn native_icon_normalization_preserves_non_square_aspect_ratio() {
        let bytes = test_png_with_rect(
            128,
            128,
            Some(AlphaBounds {
                x: 0,
                y: 0,
                width: 32,
                height: 64,
            }),
        );

        let normalized = normalize_native_icon_png_bytes(NativeIconSize::LargeIcons, bytes)
            .expect("normalized png");
        let bounds = decoded_alpha_bounds(normalized);

        assert_eq!(
            bounds,
            AlphaBounds {
                x: 36,
                y: 8,
                width: 56,
                height: 112
            }
        );
    }

    #[test]
    fn native_icon_normalization_leaves_centered_full_size_content_unchanged() {
        let bytes = test_png_with_rect(
            128,
            128,
            Some(AlphaBounds {
                x: 8,
                y: 8,
                width: 112,
                height: 112,
            }),
        );

        assert_eq!(
            normalize_native_icon_png_bytes(NativeIconSize::LargeIcons, bytes.clone()),
            Some(bytes)
        );

        let bytes = test_png_with_rect(
            32,
            32,
            Some(AlphaBounds {
                x: 2,
                y: 2,
                width: 28,
                height: 28,
            }),
        );

        assert_eq!(
            normalize_native_icon_png_bytes(NativeIconSize::Details, bytes.clone()),
            Some(bytes)
        );
    }

    #[test]
    fn native_icon_normalization_rejects_transparent_and_invalid_pngs() {
        let transparent = test_png_with_rect(32, 32, None);

        assert!(normalize_native_icon_png_bytes(NativeIconSize::Details, transparent).is_none());
        assert!(
            normalize_native_icon_png_bytes(NativeIconSize::Details, b"not png".to_vec()).is_none()
        );
        assert!(
            normalize_native_icon_png_bytes(NativeIconSize::Details, PNG_SIGNATURE.to_vec())
                .is_none()
        );
    }

    #[test]
    fn url_icon_cache_schedules_missing_urls_once() {
        let temp = TempDir::new();
        let mut cache = UrlIconCacheInner::new(Some(temp.path().join("url-icons")));
        let url = "https://example.com/icon.svg";

        assert_eq!(cache.icon_path_for_url(url), (None, true));
        assert_eq!(cache.pending.len(), 1);
        assert_eq!(cache.icon_path_for_url(url), (None, false));
        assert_eq!(cache.pending.len(), 1);

        let job = cache.next_load_job().expect("url icon job");
        assert_eq!(job.url, url);
        assert_eq!(
            job.path,
            preferred_url_icon_file_path(Some(&temp.path().join("url-icons")), url).unwrap()
        );
        assert_eq!(job.path.extension().and_then(OsStr::to_str), Some("svg"));
    }

    #[test]
    fn url_icon_cache_reuses_existing_disk_file() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("url-icons");
        let url = "https://example.com/icon.ico";
        let path = preferred_url_icon_file_path(Some(&cache_dir), url).unwrap();
        write_atomic(&path, b"icon-bytes").expect("write cached url icon");
        let mut cache = UrlIconCacheInner::new(Some(cache_dir));

        assert_eq!(cache.icon_path_for_url(url), (Some(path), false));
        assert!(cache.pending.is_empty());
    }

    #[test]
    fn url_icon_cache_paths_preserve_supported_url_extensions() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("url-icons");

        for (url, extension) in [
            ("https://example.com/icon.png", "png"),
            ("https://example.com/icon.svg?raw=1", "svg"),
            ("https://example.com/icon.ico#icon", "ico"),
            ("https://example.com/icon", "img"),
        ] {
            let path = preferred_url_icon_file_path(Some(&cache_dir), url).unwrap();
            assert_eq!(path.extension().and_then(OsStr::to_str), Some(extension));
        }
    }

    #[test]
    fn url_icon_content_type_fallback_selects_supported_extensions() {
        assert_eq!(
            url_icon_extension_for_content_type("image/png; charset=utf-8"),
            Some("png")
        );
        assert_eq!(
            url_icon_extension_for_content_type("image/svg+xml"),
            Some("svg")
        );
        assert_eq!(
            url_icon_extension_for_content_type("image/vnd.microsoft.icon"),
            Some("ico")
        );
        assert_eq!(url_icon_extension_for_content_type("text/plain"), None);
    }

    #[test]
    fn url_icon_cache_retries_failed_urls_after_cooldown() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("url-icons");
        let url = "https://example.com/icon.png";
        let mut cache = UrlIconCacheInner::new(Some(cache_dir));

        cache.finish_request(url.to_owned(), None);
        assert_eq!(cache.icon_path_for_url(url), (None, false));

        cache.states.insert(
            url.to_owned(),
            UrlIconState::Failed {
                retry_after: Instant::now() - Duration::from_secs(1),
            },
        );
        assert_eq!(cache.icon_path_for_url(url), (None, true));
        assert_eq!(cache.pending.len(), 1);
    }

    #[gpui::test]
    fn disabled_resolve_icons_skips_native_icon_cache(cx: &mut gpui::TestAppContext) {
        cx.set_global(NativeIconCache::new());
        let (view, cx) = cx.add_window_view(|window, cx| {
            let focus_handle = cx.focus_handle();
            focus_handle.focus(window);
            ExplorerView::new_with_focus_handle_for_test(PathBuf::from("icons"), focus_handle)
        });

        cx.update(|_, app| {
            view.update(app, |view, cx| {
                view.apply_settings(
                    &crate::settings::ExplorerSettings {
                        view: crate::settings::ViewSettings {
                            native_icons: false,
                            ..crate::settings::ViewSettings::default()
                        },
                        ..crate::settings::ExplorerSettings::default()
                    },
                    cx,
                );

                assert!(
                    view.native_icon_for_request(Some(test_request("key")), cx)
                        .is_none()
                );
            });

            let cache = app.global::<NativeIconCache>();
            let inner = cache.inner.borrow();
            assert!(inner.pending.is_empty());
            assert!(inner.states.is_empty());
        });
    }

    #[test]
    fn availability_times_share_a_single_batch_clock() {
        let mut batch = IconTimingBatch::enabled_for_test();
        batch.record_available();
        let first = batch.first_available.unwrap();
        batch.record_available();
        assert_eq!(batch.first_available, Some(first));
        assert!(batch.last_available.unwrap() >= first);
        assert!(batch.last_available.unwrap() <= batch.batch_started.unwrap().elapsed());
    }

    #[test]
    fn icon_timing_batch_omits_empty_batches() {
        let batch = IconTimingBatch::enabled_for_test();

        assert!(batch.format_lines(Duration::from_millis(1)).is_empty());
    }

    #[test]
    fn icon_timing_batch_formats_stage_totals_fastest_and_slowest() {
        let mut batch = IconTimingBatch::enabled_for_test();
        batch.requests = 2;
        batch.queue_wait.record(Duration::from_millis(2));
        batch.queue_wait.record(Duration::from_micros(500));

        let lines = batch.format_lines(Duration::from_millis(3));
        let queue_wait = lines
            .iter()
            .find(|line| line.starts_with("queue_wait "))
            .expect("queue_wait timing line");

        assert!(queue_wait.contains("count=2"));
        assert!(queue_wait.contains("total=2.500ms"));
        assert!(queue_wait.contains("fastest=0.500ms"));
        assert!(queue_wait.contains("slowest=2.000ms"));
    }

    #[test]
    fn icon_timing_batch_formats_hit_and_success_counters() {
        let mut batch = IconTimingBatch::enabled_for_test();
        batch.requests = 2;
        batch.stale_hits = 1;
        batch.stale_misses = 1;
        batch.stale_published = 1;
        batch.fresh_ok = 1;
        batch.failed = 1;
        batch.stale_disk_read.record(Duration::from_millis(1));
        batch.stale_disk_read.record(Duration::from_millis(3));
        batch.stale_publish.record(Duration::from_millis(1));
        batch.platform_extract.record(Duration::from_millis(4));
        batch.platform_extract.record(Duration::from_millis(6));

        let lines = batch.format_lines(Duration::from_millis(15));
        let summary = lines.first().expect("summary line");
        let stale_read = lines
            .iter()
            .find(|line| line.starts_with("stale_disk_read "))
            .expect("stale read timing line");
        let platform_extract = lines
            .iter()
            .find(|line| line.starts_with("platform_extract "))
            .expect("platform extract timing line");

        assert!(summary.contains("total=15.000ms"));
        assert!(summary.contains("requests=2"));
        assert!(summary.contains("stale_hits=1"));
        assert!(summary.contains("stale_misses=1"));
        assert!(summary.contains("stale_published=1"));
        assert!(summary.contains("fresh_ok=1"));
        assert!(summary.contains("failed=1"));
        assert!(stale_read.contains("hits=1 misses=1"));
        assert!(platform_extract.contains("ok=1 failed=1"));
    }

    #[test]
    fn cache_schedules_request_once() {
        let mut cache = cache_with_dir(None);
        let request = test_request("key");

        assert_eq!(cache.icon_for_request(request.clone()).0.is_some(), false);
        assert_eq!(cache.pending.len(), 1);

        assert_eq!(cache.icon_for_request(request.clone()).0.is_some(), false);
        assert_eq!(cache.pending.len(), 1);

        let job = cache.next_load_job().expect("load job");
        assert_eq!(job.request, request);
        assert!(cache.pending.is_empty());
        assert!(cache.icon_for_request(test_request("key")).0.is_none());
    }

    #[test]
    fn failed_refresh_retains_stale_icon_without_rescheduling() {
        let mut cache = cache_with_dir(None);
        let request = test_request("key");

        let job = start_load_job(&mut cache, request.clone());
        assert!(cache.publish_stale_icon("key", job.load_id, one_pixel_png_bytes()));
        assert!(cache.finish_request(request, job.load_id, None));

        assert!(cache.icon_for_request(test_request("key")).0.is_some());
        assert!(cache.pending.is_empty());
    }

    #[test]
    fn ready_icon_loads_are_reused() {
        let mut cache = cache_with_dir(None);
        let request = test_request("key");

        let job = start_load_job(&mut cache, request.clone());
        assert!(cache.finish_request(request, job.load_id, Some(one_pixel_png_bytes())));

        assert!(cache.icon_for_request(test_request("key")).0.is_some());
        assert!(cache.pending.is_empty());
    }

    #[test]
    fn invalidating_file_type_icons_removes_ready_states_and_disk_mappings() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        let mut cache = cache_with_dir(Some(cache_dir));
        let requests = windows_file_type_icon_requests_for_path(Path::new("Report.TXT"));

        assert_eq!(requests.len(), NATIVE_ICON_SIZES.len());
        for request in &requests {
            let job = start_load_job(&mut cache, request.clone());
            assert!(cache.finish_request(
                request.clone(),
                job.load_id,
                Some(one_pixel_png_bytes())
            ));
            assert!(matches!(
                cache.states.get(&request.key),
                Some(NativeIconState::Ready(_))
            ));
            assert!(cache.store.icon_hash(&request.key).is_some());
        }

        assert!(
            cache.invalidate_requests(&windows_file_type_icon_requests_for_path(Path::new(
                "notes.txt"
            )))
        );

        for request in &requests {
            assert!(!cache.states.contains_key(&request.key));
            assert_eq!(cache.store.icon_hash(&request.key), None);
        }
    }

    #[test]
    fn invalidated_disk_mapping_is_not_republished_as_stale_icon() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        let mut cache = cache_with_dir(Some(cache_dir));
        let request = windows_file_type_icon_requests_for_path(Path::new("notes.txt"))
            .into_iter()
            .find(|request| request.size == NativeIconSize::Details)
            .expect("details file type request");

        cache
            .store
            .write_mapping(&request.key, &one_pixel_png_bytes());
        assert!(cache.store.icon_hash(&request.key).is_some());

        assert!(cache.invalidate_requests(std::slice::from_ref(&request)));
        cache.icon_for_request(request.clone());
        let job = cache.next_load_job().expect("load job");

        assert_eq!(job.stale_hash, None);
    }

    #[test]
    fn invalidating_loading_file_type_icon_prevents_old_job_from_overwriting_new_request() {
        let mut cache = cache_with_dir(None);
        let request = windows_file_type_icon_requests_for_path(Path::new("notes.txt"))
            .into_iter()
            .find(|request| request.size == NativeIconSize::Details)
            .expect("details file type request");
        let requests = windows_file_type_icon_requests_for_path(Path::new("other.txt"));

        let old_job = start_load_job(&mut cache, request.clone());
        assert!(cache.invalidate_requests(&requests));
        let new_job = start_load_job(&mut cache, request.clone());

        assert_ne!(old_job.load_id, new_job.load_id);
        assert!(!cache.publish_stale_icon(&request.key, old_job.load_id, one_pixel_png_bytes()));
        assert!(!cache.finish_request(
            request.clone(),
            old_job.load_id,
            Some(one_pixel_png_bytes())
        ));
        assert!(matches!(
            cache.states.get(&request.key),
            Some(NativeIconState::Loading { load_id, .. }) if *load_id == new_job.load_id
        ));

        assert!(cache.finish_request(
            request.clone(),
            new_job.load_id,
            Some(one_pixel_png_bytes())
        ));
        assert!(matches!(
            cache.states.get(&request.key),
            Some(NativeIconState::Ready(_))
        ));
    }

    #[test]
    fn windows_path_icon_extensions_do_not_create_file_type_invalidation_requests() {
        assert!(windows_file_type_icon_requests_for_path(Path::new("app.exe")).is_empty());
        assert!(windows_file_type_icon_requests_for_path(Path::new("shortcut.lnk")).is_empty());
    }

    #[test]
    fn mac_file_type_invalidation_requests_include_both_native_icon_sizes() {
        let requests = mac_file_type_icon_requests_for_path(Path::new("Report.TXT"));

        assert_eq!(requests.len(), NATIVE_ICON_SIZES.len());
        assert!(requests.iter().any(|request| {
            request.size == NativeIconSize::Details
                && matches!(
                    request.source,
                    PlatformIconRequest::Mac(MacIconRequest::FileType { ref extension })
                        if extension == "txt"
                )
        }));
        assert!(requests.iter().any(|request| {
            request.size == NativeIconSize::LargeIcons
                && matches!(
                    request.source,
                    PlatformIconRequest::Mac(MacIconRequest::FileType { ref extension })
                        if extension == "txt"
                )
        }));
    }

    #[test]
    fn cache_keeps_details_and_large_native_icons_separate() {
        let mut cache = cache_with_dir(None);
        let details = sized_test_request("shared", NativeIconSize::Details);
        let large = sized_test_request("shared", NativeIconSize::LargeIcons);

        let large_job = start_load_job(&mut cache, large.clone());
        assert!(cache.finish_request(
            large.clone(),
            large_job.load_id,
            Some(one_pixel_png_bytes())
        ));

        assert!(cache.icon_for_request(large).0.is_some());
        let (details_icon, _) = cache.icon_for_request(details.clone());
        assert!(details_icon.is_none());

        let job = cache.next_load_job().expect("details load job");
        assert_eq!(job.request, details);
    }

    #[test]
    fn cache_keeps_large_native_icons_separate_from_ready_details_icons() {
        let mut cache = cache_with_dir(None);
        let details = sized_test_request("shared", NativeIconSize::Details);
        let large = sized_test_request("shared", NativeIconSize::LargeIcons);

        let details_job = start_load_job(&mut cache, details.clone());
        assert!(cache.finish_request(
            details.clone(),
            details_job.load_id,
            Some(one_pixel_png_bytes())
        ));

        assert!(cache.icon_for_request(details).0.is_some());
        let (large_icon, _) = cache.icon_for_request(large.clone());
        assert!(large_icon.is_none());

        let job = cache.next_load_job().expect("large load job");
        assert_eq!(job.request, large);
    }

    #[test]
    fn stale_icon_is_loaded_from_manifest_hash() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        let bytes = one_pixel_png_bytes();
        let hash = icon_content_hash(&bytes);
        write_atomic(
            &cache_dir
                .join(DISK_ICON_DIR_NAME)
                .join(format!("{hash}.png")),
            &bytes,
        )
        .expect("write icon");
        let manifest = DiskIconManifest {
            version: NATIVE_ICON_CACHE_VERSION.to_owned(),
            mappings: HashMap::from([("key".to_owned(), hash.clone())]),
        };
        save_disk_manifest(&cache_dir, &manifest).expect("write manifest");

        let mut cache = cache_with_dir(Some(cache_dir));
        cache.icon_for_request(test_request("key"));
        let job = cache.next_load_job().expect("load job");

        assert_eq!(job.stale_hash, Some(hash));
        assert!(
            read_cached_icon_by_hash(job.cache_dir.as_deref(), job.stale_hash.as_ref().unwrap())
                .is_some()
        );
    }

    #[test]
    fn corrupt_manifest_is_ignored() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        fs::create_dir_all(&cache_dir).expect("create cache");
        fs::write(cache_dir.join(DISK_MANIFEST_FILE_NAME), "{").expect("write corrupt manifest");

        let cache = DiskIconStore::load(Some(cache_dir));

        assert!(cache.manifest.mappings.is_empty());
    }

    #[test]
    fn manifest_rejects_wrong_version() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        let manifest = DiskIconManifest {
            version: "old".to_owned(),
            mappings: HashMap::from([("key".to_owned(), "abc".to_owned())]),
        };
        save_disk_manifest(&cache_dir, &manifest).expect("write manifest");

        let cache = DiskIconStore::load(Some(cache_dir));

        assert!(cache.manifest.mappings.is_empty());
    }

    #[test]
    fn disk_mapping_round_trips_pretty_manifest_and_deduped_icon() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        let mut store = DiskIconStore::load(Some(cache_dir.clone()));
        let bytes = one_pixel_png_bytes();
        let hash = icon_content_hash(&bytes);

        store.write_mapping("first", &bytes);
        store.write_mapping("second", &bytes);

        assert_eq!(store.icon_hash("first"), Some(hash.as_str()));
        assert_eq!(store.icon_hash("second"), Some(hash.as_str()));
        assert_eq!(
            fs::read(
                cache_dir
                    .join(DISK_ICON_DIR_NAME)
                    .join(format!("{hash}.png"))
            )
            .ok(),
            Some(bytes)
        );
        assert!(
            fs::read_to_string(cache_dir.join(DISK_MANIFEST_FILE_NAME))
                .expect("manifest")
                .contains("\n  \"mappings\"")
        );
    }

    #[test]
    fn native_icon_cleanup_removes_missing_path_backed_mappings_and_orphaned_icons() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        let existing_source = temp.path().join("existing.exe");
        let missing_source = temp.path().join("missing.exe");
        fs::write(&existing_source, b"exe").unwrap();
        let existing_key = linux_native_icon_request(
            LinuxIconRequest::Path {
                path: existing_source.clone(),
            },
            NativeIconSize::Details,
        )
        .key;
        let missing_key = linux_native_icon_request(
            LinuxIconRequest::Path {
                path: missing_source,
            },
            NativeIconSize::Details,
        )
        .key;
        let existing_hash = "abc123";
        let missing_hash = "def456";
        write_atomic(
            &cache_dir
                .join(DISK_ICON_DIR_NAME)
                .join(format!("{existing_hash}.png")),
            b"existing",
        )
        .unwrap();
        write_atomic(
            &cache_dir
                .join(DISK_ICON_DIR_NAME)
                .join(format!("{missing_hash}.png")),
            b"missing",
        )
        .unwrap();
        save_disk_manifest(
            &cache_dir,
            &DiskIconManifest {
                version: NATIVE_ICON_CACHE_VERSION.to_owned(),
                mappings: HashMap::from([
                    (existing_key.clone(), existing_hash.to_owned()),
                    (missing_key.clone(), missing_hash.to_owned()),
                ]),
            },
        )
        .unwrap();
        let mut store = DiskIconStore::load(Some(cache_dir.clone()));

        let summary = store.cleanup_stale_path_mappings();

        assert_eq!(
            summary,
            NativeIconCacheCleanupSummary {
                removed_mappings: 1,
                removed_files: 1,
            }
        );
        assert_eq!(store.icon_hash(&existing_key), Some(existing_hash));
        assert_eq!(store.icon_hash(&missing_key), None);
        assert!(
            icon_file_path_from_dir(Some(&cache_dir), existing_hash)
                .unwrap()
                .exists()
        );
        assert!(
            !icon_file_path_from_dir(Some(&cache_dir), missing_hash)
                .unwrap()
                .exists()
        );
    }

    #[test]
    fn native_icon_cleanup_keeps_file_type_mappings_and_shared_icon_blobs() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        let missing_source = temp.path().join("missing.exe");
        let missing_key = linux_native_icon_request(
            LinuxIconRequest::Path {
                path: missing_source,
            },
            NativeIconSize::Details,
        )
        .key;
        let file_type_key = mac_native_icon_request(
            MacIconRequest::FileType {
                extension: "txt".to_owned(),
            },
            NativeIconSize::Details,
        )
        .key;
        let shared_hash = "abc123";
        write_atomic(
            &cache_dir
                .join(DISK_ICON_DIR_NAME)
                .join(format!("{shared_hash}.png")),
            b"shared",
        )
        .unwrap();
        save_disk_manifest(
            &cache_dir,
            &DiskIconManifest {
                version: NATIVE_ICON_CACHE_VERSION.to_owned(),
                mappings: HashMap::from([
                    (missing_key.clone(), shared_hash.to_owned()),
                    (file_type_key.clone(), shared_hash.to_owned()),
                ]),
            },
        )
        .unwrap();
        let mut store = DiskIconStore::load(Some(cache_dir.clone()));

        let summary = store.cleanup_stale_path_mappings();

        assert_eq!(
            summary,
            NativeIconCacheCleanupSummary {
                removed_mappings: 1,
                removed_files: 0,
            }
        );
        assert_eq!(store.icon_hash(&missing_key), None);
        assert_eq!(store.icon_hash(&file_type_key), Some(shared_hash));
        assert!(
            icon_file_path_from_dir(Some(&cache_dir), shared_hash)
                .unwrap()
                .exists()
        );
    }

    #[test]
    fn cached_icon_reader_rejects_invalid_hashes_and_pngs() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        let hash = "abc123";
        write_atomic(
            &cache_dir
                .join(DISK_ICON_DIR_NAME)
                .join(format!("{hash}.png")),
            b"not png",
        )
        .expect("write invalid png");

        assert!(read_cached_icon_by_hash(Some(&cache_dir), hash).is_none());
        assert!(read_cached_icon_by_hash(Some(&cache_dir), "../escape").is_none());
        assert!(read_cached_icon_by_hash(Some(&cache_dir), "ABC").is_none());
    }

    #[test]
    fn fresh_refresh_updates_existing_disk_mapping() {
        let temp = TempDir::new();
        let cache_dir = temp.path().join("cache");
        let first_bytes = one_pixel_png_bytes();
        let mut second_bytes = one_pixel_png_bytes();
        second_bytes.extend_from_slice(b"changed");
        let mut store = DiskIconStore::load(Some(cache_dir));

        store.write_mapping("key", &first_bytes);
        let first_hash = store.icon_hash("key").map(ToOwned::to_owned);

        store.write_mapping("key", &second_bytes);
        let second_hash = store.icon_hash("key").map(ToOwned::to_owned);

        assert_ne!(first_hash, second_hash);
        assert_eq!(
            second_hash.as_deref(),
            Some(icon_content_hash(&second_bytes).as_str())
        );
    }

    #[test]
    fn icon_cache_dirs_follow_platform_conventions() {
        assert_eq!(
            native_icon_cache_dir_for(ConfigPlatform::MacOS, |name| {
                (name == "HOME").then(|| PathBuf::from("home"))
            }),
            Some(
                PathBuf::from("home")
                    .join(".config")
                    .join("explorer")
                    .join("cache")
                    .join(NATIVE_ICON_CACHE_VERSION)
            )
        );
        assert_eq!(
            native_icon_cache_dir_for(ConfigPlatform::Windows, |name| {
                (name == "USERPROFILE").then(|| PathBuf::from("profile"))
            }),
            Some(
                PathBuf::from("profile")
                    .join(".config")
                    .join("explorer")
                    .join("cache")
                    .join(NATIVE_ICON_CACHE_VERSION)
            )
        );
        assert_eq!(
            native_icon_cache_dir_for(ConfigPlatform::Windows, |name| {
                (name == "LOCALAPPDATA").then(|| PathBuf::from("local"))
            }),
            None
        );
        assert_eq!(
            native_icon_cache_dir_for(ConfigPlatform::Linux, |name| {
                (name == "XDG_CONFIG_HOME").then(|| PathBuf::from("xdg"))
            }),
            Some(
                PathBuf::from("xdg")
                    .join("explorer")
                    .join("cache")
                    .join(NATIVE_ICON_CACHE_VERSION)
            )
        );
        assert_eq!(
            native_icon_cache_dir_for(ConfigPlatform::Linux, |name| {
                (name == "XDG_CACHE_HOME").then(|| PathBuf::from("xdg-cache"))
            }),
            None
        );
    }

    #[test]
    fn icon_resource_path_adds_icns_extension_when_missing() {
        assert_eq!(
            bundle_icon_resource_path(Path::new("/Applications/Preview.app"), "Preview"),
            Some(PathBuf::from(
                "/Applications/Preview.app/Contents/Resources/Preview.icns"
            ))
        );
    }

    #[test]
    fn icon_resource_path_keeps_existing_icns_extension() {
        assert_eq!(
            bundle_icon_resource_path(Path::new("/Applications/Preview.app"), "Preview.icns"),
            Some(PathBuf::from(
                "/Applications/Preview.app/Contents/Resources/Preview.icns"
            ))
        );
    }

    #[test]
    fn icon_resource_path_ignores_empty_icon_names() {
        assert_eq!(
            bundle_icon_resource_path(Path::new("Preview.app"), ""),
            None
        );
        assert_eq!(
            bundle_icon_resource_path(Path::new("Preview.app"), "  "),
            None
        );
    }

    #[test]
    fn valid_png_bytes_rejects_non_png_data() {
        assert!(valid_png_bytes(b"not png".to_vec()).is_none());
        assert!(valid_png_bytes(PNG_SIGNATURE.to_vec()).is_some());
    }

    #[test]
    fn linux_path_request_keys_include_native_icon_size() {
        let path = PathBuf::from("/usr/bin/app");

        let details = linux_native_icon_request(
            LinuxIconRequest::Path { path: path.clone() },
            NativeIconSize::Details,
        );
        let large =
            linux_native_icon_request(LinuxIconRequest::Path { path }, NativeIconSize::LargeIcons);

        assert_ne!(details.key, large.key);
        assert!(details.key.contains(":details-32:linux:path:"));
        assert!(large.key.contains(":large-128:linux:path:"));
        assert_eq!(details.source, large.source);
    }

    #[test]
    fn windows_extension_requests_are_shared_and_case_insensitive() {
        let first = FileEntry::test("Report.TXT", false, Some(1), None);
        let second = FileEntry::test("notes.txt", false, Some(1), None);

        let first = windows_icon_request_for_entry(&first, NativeIconSize::Details)
            .expect("first icon request");
        let second = windows_icon_request_for_entry(&second, NativeIconSize::Details)
            .expect("second icon request");

        assert_eq!(first.key, second.key);
        assert!(first.key.contains(":details-32:windows:extension:txt"));
        assert!(matches!(
            first.source,
            PlatformIconRequest::Windows(WindowsIconRequest::Extension { ref extension })
                if extension == "txt"
        ));
    }

    #[test]
    fn windows_extension_request_keys_include_native_icon_size() {
        let entry = FileEntry::test("Report.TXT", false, Some(1), None);

        let details = windows_icon_request_for_entry(&entry, NativeIconSize::Details)
            .expect("details icon request");
        let large = windows_icon_request_for_entry(&entry, NativeIconSize::LargeIcons)
            .expect("large icon request");

        assert_ne!(details.key, large.key);
        assert!(details.key.contains(":details-32:windows:extension:txt"));
        assert!(large.key.contains(":large-128:windows:extension:txt"));
        assert_eq!(details.source, large.source);
    }

    #[test]
    fn windows_path_request_keys_include_native_icon_size() {
        let path = PathBuf::from("app.exe");

        let details = windows_native_icon_request(
            WindowsIconRequest::Path { path: path.clone() },
            NativeIconSize::Details,
        );
        let large = windows_native_icon_request(
            WindowsIconRequest::Path { path },
            NativeIconSize::LargeIcons,
        );

        assert_ne!(details.key, large.key);
        assert!(details.key.contains(":details-32:windows:path:"));
        assert!(large.key.contains(":large-128:windows:path:"));
        assert_eq!(details.source, large.source);
    }

    #[test]
    fn windows_path_icons_are_used_for_executables_and_file_shortcuts() {
        let exe = FileEntry::test("app.exe", false, Some(1), None);
        let shortcut = FileEntry::test("target.lnk", false, Some(1), None);

        for entry in [exe, shortcut] {
            let request = windows_icon_request_for_entry(&entry, NativeIconSize::Details)
                .expect("icon request");
            assert!(matches!(
                request.source,
                PlatformIconRequest::Windows(WindowsIconRequest::Path { .. })
            ));
        }
    }

    #[test]
    fn windows_plain_directories_do_not_request_native_icons() {
        let folder = FileEntry::test("folder", true, None, None);

        assert!(windows_icon_request_for_entry(&folder, NativeIconSize::Details).is_none());
    }

    #[test]
    fn windows_directory_shortcuts_use_bundled_icons() {
        let entry = FileEntry::test_directory_link(
            "target.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("target"),
                target_kind: ShellShortcutTargetKind::Directory,
            },
        );

        assert!(windows_icon_request_for_entry(&entry, NativeIconSize::Details).is_none());
    }

    #[test]
    fn windows_directory_links_use_bundled_icons() {
        let entry = FileEntry::test_directory_link("linked", DirectoryLinkKind::FilesystemLink);

        assert!(windows_icon_request_for_entry(&entry, NativeIconSize::Details).is_none());
    }

    #[test]
    fn mac_file_type_requests_are_shared_case_insensitively() {
        let first = FileEntry::test("Report.TXT", false, Some(1), None);
        let second = FileEntry::test("notes.txt", false, Some(1), None);

        let first = mac_icon_request_for_entry(&first, NativeIconSize::Details)
            .expect("first icon request");
        let second = mac_icon_request_for_entry(&second, NativeIconSize::Details)
            .expect("second icon request");

        assert_eq!(first.key, second.key);
        assert!(first.key.contains(":details-32:macos:file-type:txt"));
        assert!(matches!(
            first.source,
            PlatformIconRequest::Mac(MacIconRequest::FileType { ref extension })
                if extension == "txt"
        ));
    }

    #[test]
    fn mac_file_type_request_keys_include_native_icon_size() {
        let entry = FileEntry::test("Report.TXT", false, Some(1), None);

        let details = mac_icon_request_for_entry(&entry, NativeIconSize::Details)
            .expect("details icon request");
        let large = mac_icon_request_for_entry(&entry, NativeIconSize::LargeIcons)
            .expect("large icon request");

        assert_ne!(details.key, large.key);
        assert!(details.key.contains(":details-32:macos:file-type:txt"));
        assert!(large.key.contains(":large-128:macos:file-type:txt"));
        assert_eq!(details.source, large.source);
    }

    #[test]
    fn mac_unknown_file_type_requests_use_extension_key() {
        let entry = FileEntry::test("document.custom", false, Some(1), None);
        let request =
            mac_icon_request_for_entry(&entry, NativeIconSize::Details).expect("icon request");

        assert!(matches!(
            request.source,
            PlatformIconRequest::Mac(MacIconRequest::FileType { ref extension })
                if extension == "custom"
        ));
    }

    #[test]
    fn mac_plain_directories_do_not_request_native_icons() {
        let folder = FileEntry::test("folder", true, None, None);

        assert!(mac_icon_request_for_entry(&folder, NativeIconSize::Details).is_none());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_app_bundle_requests_use_path_specific_cache_key() {
        let entry = FileEntry::test("Preview.app", true, None, None);
        let request =
            mac_icon_request_for_entry(&entry, NativeIconSize::Details).expect("icon request");

        assert!(request.key.starts_with(&format!(
            "{NATIVE_ICON_CACHE_VERSION}:details-32:macos:app:"
        )));
        assert!(matches!(
            request.source,
            PlatformIconRequest::Mac(MacIconRequest::AppBundle { .. })
        ));
    }

    #[cfg(target_os = "windows")]
    fn assert_windows_shell_icon_request_extracts_valid_png(
        request: WindowsIconRequest,
        size: NativeIconSize,
    ) {
        static SHELL_ICON_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SHELL_ICON_TEST_LOCK.lock().expect("shell icon test lock");
        let image = load_windows_shell_icon(&request, size).expect("icon pixels");
        assert_eq!(
            image.dimensions(),
            (size.source_pixels(), size.source_pixels())
        );
        let bytes = encode_rgba_png_bytes(image.as_raw(), image.width(), image.height()).unwrap();
        assert_eq!(decode_png(&bytes).as_ref(), Some(&image));

        assert!(valid_png_bytes(bytes).is_some());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_shell_icon_loader_extracts_valid_png_for_current_exe() {
        let request = WindowsIconRequest::Path {
            path: std::env::current_exe().expect("current exe"),
        };
        for size in [NativeIconSize::Details, NativeIconSize::LargeIcons] {
            assert_windows_shell_icon_request_extracts_valid_png(request.clone(), size);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_shell_icon_loader_accepts_forward_slash_paths() {
        let current_exe = std::env::current_exe().expect("current exe");
        let forward_slash_path = PathBuf::from(current_exe.to_string_lossy().replace('\\', "/"));
        assert!(forward_slash_path.to_string_lossy().contains('/'));
        let request = WindowsIconRequest::Path {
            path: forward_slash_path,
        };
        assert_windows_shell_icon_request_extracts_valid_png(request, NativeIconSize::Details);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_file_type_icon_loader_extracts_valid_png_for_text_files() {
        let details =
            load_file_type_icon_png_bytes("txt", NativeIconSize::Details).expect("details png");
        let large =
            load_file_type_icon_png_bytes("txt", NativeIconSize::LargeIcons).expect("large png");

        assert!(valid_png_bytes(details).is_some());
        assert!(valid_png_bytes(large).is_some());
    }
}
