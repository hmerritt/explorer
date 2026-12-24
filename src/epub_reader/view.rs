mod navigation;
mod selection;
use selection::{hit_point, link_at, word_selection};
mod images;
pub(crate) use images::raster_reader;
use images::{decode_image, decode_sized, image_dimensions};
#[cfg(not(test))]
mod bridge;
mod details;
mod flow;
mod panels;
mod reading;
mod tools;
use super::search::SearchOptions;
use super::state::{Annotation, ReadingMode};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};
use tools::{Panel, Tool};

use gpui::{
    AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, DispatchPhase, Entity,
    FocusHandle, Focusable, Hsla, KeyDownEvent, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, Pixels, Point, ScrollHandle, ScrollWheelEvent, Task, TitlebarOptions, Window,
    WindowBounds, WindowDecorations, WindowOptions, canvas, div, fill, point, prelude::*, px, rgb,
    size,
};

use crate::{
    loaders::{LinearProgressStyle, linear_indeterminate},
    settings::{APP_ID, config_dir},
    window_chrome::{
        MAC_TRAFFIC_LIGHT_PADDING, TITLEBAR_HEIGHT, WindowDragState, render_platform_window_frame,
        render_titlebar_drag_overlay, render_titlebar_drag_region, render_window_controls,
    },
    window_state::{WindowStateOptions, load_window_state_from_path},
};

#[cfg(not(test))]
use crate::window_state::{StoredWindowState, save_window_state_to_path};

use super::{
    EpubActivate, EpubBack, EpubBeginning, EpubBookmark, EpubContents, EpubCopy, EpubDismiss,
    EpubEnd, EpubFind, EpubFocusNext, EpubFocusPrevious, EpubFullscreen, EpubNext, EpubPrevious,
    EpubSettings,
    book::{Block, Book, Chapter, ContentPoint, ImageSource},
    input::{InputEvent, ReaderInput},
    pagination::{
        ImageAsset, ImageSlot, Page, PageGeometry, PageItem, WheelPager,
        layout_page_with_preferences, normalize_point, selected_text,
    },
    search::{BookIndex, SearchMatch},
    state::{self, Bookmark, Fingerprint, Location, Preferences},
    theme::ReaderPalette,
};

const WINDOW_STATE_OPTIONS: WindowStateOptions = WindowStateOptions {
    min_width: 360.0,
    min_height: 240.0,
    include_fullscreen: true,
};
const PAGE_CACHE_SIZE: usize = 8;
const PANEL_INSET: f32 = 12.0;
const PANEL_WIDTH: f32 = 320.0;
const LOADING_DELAY: Duration = Duration::from_millis(200);

pub(crate) fn open_epub_window(path: PathBuf, cx: &mut App) -> Result<(), String> {
    let needs_store = state::needs_load(cx);
    cx.spawn(async move |cx| {
        let (path, source_path, state, store) = cx
            .background_executor()
            .spawn(async move {
                let source = normalized_source_path(&path);
                let state = config_dir().and_then(|dir| {
                    load_window_state_from_path(
                        &dir.join("epub-window-state.json"),
                        WINDOW_STATE_OPTIONS,
                    )
                });
                (path, source, state, needs_store.then(state::load_store))
            })
            .await;
        let _ = cx.update(|cx| {
            if let Some(store) = store {
                state::install_store(cx, store);
            }
            if let Err(error) = open_resolved_book(path, source_path, state, cx) {
                eprintln!("{error}");
            }
        });
    })
    .detach();
    Ok(())
}

fn open_resolved_book(
    path: PathBuf,
    source_path: PathBuf,
    state: Option<crate::window_state::StoredWindowState>,
    cx: &mut App,
) -> Result<(), String> {
    for handle in cx.windows() {
        let Some(handle) = handle.downcast::<Reader>() else {
            continue;
        };
        let matches = handle
            .read(cx)
            .is_ok_and(|reader| reader.source_path == source_path);
        if matches
            && handle
                .update(cx, |_, window, _| window.activate_window())
                .is_ok()
        {
            cx.activate(true);
            return Ok(());
        }
    }
    let displays = cx
        .displays()
        .iter()
        .map(|display| display.bounds())
        .collect::<Vec<_>>();
    let bounds = state
        .and_then(|state| state.to_window_bounds(&displays, WINDOW_STATE_OPTIONS))
        .unwrap_or_else(|| {
            WindowBounds::Windowed(Bounds::centered(None, size(px(1024.0), px(820.0)), cx))
        });
    let title = format!(
        "{} — Explorer",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    let handle = cx
        .open_window(
            WindowOptions {
                show: cfg!(test) || cfg!(target_os = "linux"),
                window_bounds: Some(bounds),
                window_min_size: Some(size(px(360.0), px(240.0))),
                titlebar: Some(TitlebarOptions {
                    title: Some(title.clone().into()),
                    appears_transparent: true,
                    traffic_light_position: cfg!(target_os = "macos")
                        .then_some(point(px(12.0), px(11.0))),
                    ..Default::default()
                }),
                window_decorations: Some(if cfg!(target_os = "linux") {
                    WindowDecorations::Client
                } else {
                    WindowDecorations::Server
                }),
                app_id: Some(APP_ID.to_owned()),
                focus: true,
                ..Default::default()
            },
            move |window, cx| {
                cx.new(|cx| Reader::new_resolved(path, source_path, title, window, cx))
            },
        )
        .map_err(|error| format!("Could not open EPUB reader window: {error}"))?;
    handle
        .update(cx, |_, window, _| window.activate_window())
        .map_err(|e| e.to_string())?;
    cx.activate(true);
    Ok(())
}

fn normalized_source_path(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    // Resolve existing paths before removing `..`, which may follow a symlink.
    if let Ok(canonical) = std::fs::canonicalize(&absolute) {
        return canonical;
    }
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if normalized.file_name().is_some() => {
                normalized.pop();
            }
            Component::ParentDir if normalized.has_root() => {}
            _ => normalized.push(component.as_os_str()),
        }
    }
    normalized
}

#[derive(Clone, Copy, Debug)]
enum PageRequest {
    Index(isize),
    FromEnd(usize),
    Anchor(ContentPoint),
}

struct ChapterLayout {
    geometry: PageGeometry,
    preferences: Preferences,
    starts: Vec<ContentPoint>,
    complete: bool,
    persisted: bool,
    pages: VecDeque<(usize, Page)>,
}

impl ChapterLayout {
    fn new(geometry: PageGeometry, preferences: Preferences) -> Self {
        Self {
            geometry,
            preferences,
            starts: vec![ContentPoint::default()],
            complete: false,
            persisted: false,
            pages: VecDeque::new(),
        }
    }
    fn cache(&mut self, index: usize, page: Page) {
        self.pages.retain(|(cached, _)| *cached != index);
        self.pages.push_back((index, page));
        while self.pages.len() > PAGE_CACHE_SIZE {
            self.pages.pop_front();
        }
    }
}

struct Reader {
    #[cfg(not(test))]
    bridge: Option<bridge::Bridge>,
    focus_handle: FocusHandle,
    title: String,
    source_path: PathBuf,
    should_move_window: bool,
    book: Option<Arc<Book>>,
    fingerprint: Option<Fingerprint>,
    resume_location: Option<Location>,
    key: String,
    href: String,
    chapters: HashMap<String, Arc<Chapter>>,
    empty_sections: HashSet<String>,
    layouts: HashMap<String, ChapterLayout>,
    images: HashMap<String, HashMap<usize, ImageSlot>>,
    current_page: Option<Page>,
    page_index: usize,
    request: Option<PageRequest>,
    anchor: ContentPoint,
    fragment: Option<String>,
    preferences: Preferences,
    font_family: String,
    publisher_font: Option<String>,
    font_loading: bool,
    error: Option<String>,
    active: Panel,
    editor: Entity<ReaderInput>,
    draft: Option<Annotation>,
    editing: Option<usize>,
    message: Option<String>,
    forward: Vec<Location>,
    search_options: SearchOptions,
    total_matches: usize,
    match_cursor: Option<usize>,
    pending_match: Option<usize>,
    search_scroll: gpui::UniformListScrollHandle,
    toc_scroll: gpui::UniformListScrollHandle,
    fonts: Vec<String>,
    last_read: Instant,
    active_page_words: u64,
    last_check: Instant,
    changed_file: bool,
    zoom: f32,
    pan: Point<Pixels>,
    dragging_image: Option<Point<Pixels>>,
    fullscreen_timer: Option<Task<()>>,
    cursor_idle: bool,
    drag_edge: Option<(isize, Point<Pixels>)>,
    drag_task: Option<Task<()>>,
    toolbar_height: f32,
    scrub: Option<u8>,
    flow: flow::Flow,
    scroll_y: f32,
    scrolled: bool,
    info_cover: Option<ImageAsset>,
    cover_task: Option<Task<()>>,
    spread: bool,
    contents_cursor: usize,
    contents_scroll: ScrollHandle,
    input: Entity<ReaderInput>,
    bookmark_input: Entity<ReaderInput>,
    search_results: Vec<SearchMatch>,
    search_busy: bool,
    search_highlight: Option<SearchMatch>,
    search_return: Option<Location>,
    index: Option<Arc<BookIndex>>,
    index_task: Option<Task<()>>,
    search_task: Option<Task<()>>,
    search_cancel: Arc<AtomicBool>,
    note: Option<(String, String)>,
    note_task: Option<Task<()>>,
    note_cancel: Arc<AtomicBool>,
    enlarged_image: Option<ImageAsset>,
    copy_menu: Option<Point<Pixels>>,
    fullscreen: bool,
    controls_revealed: bool,
    panel_trigger_bounds: Vec<Bounds<Pixels>>,
    history: Vec<Location>,
    selection: Option<selection::Selection>,
    selecting: bool,
    mouse_down: Option<Point<Pixels>>,
    wheel: WheelPager,
    load_cancel: Arc<AtomicBool>,
    chapter_cancel: Arc<AtomicBool>,
    loading_delay_task: Option<Task<()>>,
    loading_visible: bool,
    loading_generation: u64,
    refresh_pending: bool,
    load_task: Option<Task<()>>,
    chapter_task: Option<Task<()>>,
    prefetch_task: Option<Task<()>>,
    image_task: Option<Task<()>>,
}

impl Focusable for Reader {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl WindowDragState for Reader {
    fn set_window_drag_pending(&mut self, pending: bool) {
        self.should_move_window = pending;
    }
    fn take_window_drag_pending(&mut self) -> bool {
        std::mem::take(&mut self.should_move_window)
    }
}

impl Reader {
    #[cfg(test)]
    fn new(path: PathBuf, title: String, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let source = normalized_source_path(&path);
        Self::new_resolved(path, source, title, window, cx)
    }

    fn new_resolved(
        path: PathBuf,
        source_path: PathBuf,
        title: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus_handle = cx.focus_handle();
        focus_handle.focus(window);
        let names = cx.text_system().all_font_names();
        let preferences = state::preferences(cx);
        let families: &[&str] = if preferences.sans {
            &[
                "Segoe UI",
                "Helvetica",
                "Noto Sans",
                "DejaVu Sans",
                "Liberation Sans",
            ]
        } else {
            &[
                "Georgia",
                "Noto Serif",
                "DejaVu Serif",
                "Liberation Serif",
                "Times New Roman",
            ]
        };
        let font_family = families
            .iter()
            .find(|family| names.iter().any(|name| name == *family))
            .map(|family| (*family).to_owned())
            .unwrap_or_else(|| window.text_style().font_family.to_string());
        let mut reader = Self {
            #[cfg(not(test))]
            bridge: bridge::Bridge::new(window, cx),
            focus_handle,
            title,
            source_path,
            should_move_window: false,
            book: None,
            fingerprint: None,
            resume_location: None,
            key: String::new(),
            href: String::new(),
            chapters: HashMap::new(),
            empty_sections: HashSet::new(),
            layouts: HashMap::new(),
            images: HashMap::new(),
            current_page: None,
            page_index: 0,
            request: None,
            anchor: ContentPoint::default(),
            fragment: None,
            preferences,
            font_family,
            publisher_font: None,
            font_loading: false,
            error: None,
            active: Panel::None,
            editor: cx.new(|cx| ReaderInput::new("Enter a value", cx)),
            draft: None,
            editing: None,
            message: None,
            forward: vec![],
            search_options: SearchOptions::default(),
            total_matches: 0,
            match_cursor: None,
            pending_match: None,
            search_scroll: gpui::UniformListScrollHandle::new(),
            toc_scroll: gpui::UniformListScrollHandle::new(),
            fonts: names.into_iter().map(|n| n.to_string()).collect(),
            last_read: Instant::now(),
            active_page_words: 0,
            last_check: Instant::now(),
            changed_file: false,
            zoom: 1.,
            pan: Point::default(),
            dragging_image: None,
            fullscreen_timer: None,
            cursor_idle: false,
            drag_edge: None,
            drag_task: None,
            toolbar_height: 0.,
            scrub: None,
            flow: flow::Flow::default(),
            scroll_y: 0.,
            scrolled: false,
            info_cover: None,
            cover_task: None,
            spread: false,
            contents_cursor: 0,
            contents_scroll: ScrollHandle::new(),
            input: cx.new(|cx| ReaderInput::new("Search this book", cx)),
            bookmark_input: cx.new(|cx| ReaderInput::new("Bookmark name", cx)),
            search_results: Vec::new(),
            search_busy: false,
            search_highlight: None,
            search_return: None,
            index: None,
            index_task: None,
            search_task: None,
            search_cancel: Arc::new(AtomicBool::new(false)),
            note: None,
            note_task: None,
            note_cancel: Arc::new(AtomicBool::new(false)),
            enlarged_image: None,
            copy_menu: None,
            fullscreen: window.is_fullscreen(),
            controls_revealed: false,
            panel_trigger_bounds: Vec::new(),
            history: Vec::new(),
            selection: None,
            selecting: false,
            mouse_down: None,
            wheel: WheelPager::default(),
            load_cancel: Arc::new(AtomicBool::new(false)),
            chapter_cancel: Arc::new(AtomicBool::new(false)),
            loading_delay_task: None,
            loading_visible: false,
            loading_generation: 0,
            refresh_pending: false,
            load_task: None,
            chapter_task: None,
            prefetch_task: None,
            image_task: None,
        };
        cx.on_release(|reader, _| {
            reader.load_cancel.store(true, Ordering::Relaxed);
            reader.chapter_cancel.store(true, Ordering::Relaxed);
            reader.search_cancel.store(true, Ordering::Relaxed);
            reader.note_cancel.store(true, Ordering::Relaxed);
        })
        .detach();
        cx.observe_window_activation(window, |r, window, _| {
            if !window.is_window_active() {
                r.active_page_words = 0;
            }
        })
        .detach();
        reader.fonts.sort();
        reader.fonts.dedup();
        reader.resolve_preferences(window, cx);
        cx.observe_window_appearance(window, |reader, window, cx| {
            if reader.preferences.follow_system {
                reader.resolve_preferences(window, cx);
                reader.repaint(cx);
            }
        })
        .detach();
        cx.subscribe_in(
            &reader.editor,
            window,
            |reader, _, event, window, cx| match event {
                InputEvent::Submit => reader.submit_tool(window, cx),
                InputEvent::Dismiss => reader.dismiss(window, cx),
                InputEvent::Changed => {
                    reader.message = None;
                    cx.notify();
                }
            },
        )
        .detach();
        cx.subscribe_in(
            &reader.input,
            window,
            |reader, _, event: &InputEvent, window, cx| match event {
                InputEvent::Changed => {
                    reader.search_options.offset = 0;
                    reader.match_cursor = None;
                    reader.search(cx);
                }
                InputEvent::Submit => {
                    if !reader.search_results.is_empty() {
                        reader.step_match(false, window, cx);
                    }
                }
                InputEvent::Dismiss => reader.dismiss(window, cx),
            },
        )
        .detach();
        cx.subscribe_in(
            &reader.bookmark_input,
            window,
            |reader, _, event: &InputEvent, window, cx| match event {
                InputEvent::Submit => reader.save_bookmark(window, cx),
                InputEvent::Dismiss => reader.dismiss(window, cx),
                _ => {
                    cx.notify();
                }
            },
        )
        .detach();
        #[cfg(not(test))]
        cx.observe_window_bounds(window, |reader, window, cx| {
            if reader.fullscreen != window.is_fullscreen() {
                reader.fullscreen = window.is_fullscreen();
                cx.notify();
            }
            if let (Some(path), Some(state)) = (
                config_dir().map(|dir| dir.join("epub-window-state.json")),
                StoredWindowState::from_window_bounds(window.window_bounds(), WINDOW_STATE_OPTIONS),
            ) {
                drop(crate::persistence::save(
                    path,
                    "Unable to save reader window state",
                    move |path| save_window_state_to_path(path, &state),
                    cx,
                ));
            }
        })
        .detach();
        let cancel = reader.load_cancel.clone();
        reader.load_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    let fingerprint = Fingerprint::for_path(&path)
                        .map_err(|e| format!("Could not read book: {e}"))?;
                    let legacy = state::book_key(&path);
                    let (key, book) = rayon::join(
                        || state::content_key(&path, &cancel),
                        || Book::open(&path, &cancel),
                    );
                    let book = book?;
                    let key = key?;
                    if Fingerprint::for_path(&path).ok().as_ref() != Some(&fingerprint) {
                        return Err("Book changed while opening. Reopen the file.".into());
                    }
                    Ok::<_, String>((Arc::new(book), key, legacy, fingerprint))
                })
                .await;
            let _ = this.update_in(cx, |reader, window, cx| {
                reader.load_task = None;
                match result {
                    Ok((book, key, legacy, fingerprint)) => {
                        state::migrate(cx, &key, &legacy, &fingerprint);
                        let saved = state::resume(cx, &key, &fingerprint);
                        let location = saved
                            .filter(|location| book.readable_location(&location.href))
                            .unwrap_or_else(|| Location {
                                href: book.sections[0].href.clone(),
                                point: ContentPoint::default(),
                                ..Location::default()
                            });
                        reader.title = format!("{} — Explorer", book.title);
                        window.set_window_title(&reader.title);
                        reader.book = Some(book);
                        reader.key = key;
                        if let Some(pref) = state::data(cx, &reader.key).and_then(|d| d.preferences)
                        {
                            reader.preferences = pref.validated();
                            reader.resolve_preferences(window, cx);
                        }
                        reader.fingerprint = Some(fingerprint);
                        reader.load_publisher_font(cx);
                        state::update_data(cx, &reader.key, |d| {
                            d.last_opened = chrono::Utc::now().timestamp()
                        });

                        let href = reader
                            .book
                            .as_ref()
                            .unwrap()
                            .reading_href(&location.href)
                            .to_owned();
                        reader.resume_location = Some(location.clone());
                        reader.open_section(href, PageRequest::Anchor(location.point), None, cx);
                        reader.build_index(cx);
                    }
                    Err(error) => reader.error = Some(error),
                }
                reader.sync_loading_feedback(cx);
                cx.notify();
            });
        }));
        reader.sync_loading_feedback(cx);
        reader
    }

    fn page_pending(&self) -> bool {
        self.error.is_none()
            && (self.load_task.is_some() || self.chapter_task.is_some() || self.request.is_some())
    }

    fn sync_loading_feedback(&mut self, cx: &mut Context<Self>) {
        if !self.page_pending() {
            if self.loading_delay_task.is_some() || self.loading_visible {
                self.loading_generation = self.loading_generation.wrapping_add(1);
                self.loading_delay_task = None;
                self.loading_visible = false;
            }
        } else if self.loading_delay_task.is_none() {
            self.loading_generation = self.loading_generation.wrapping_add(1);
            let generation = self.loading_generation;
            self.loading_delay_task = Some(cx.spawn(async move |this, cx| {
                cx.background_executor().timer(LOADING_DELAY).await;
                let _ = this.update(cx, |reader, cx| {
                    if reader.loading_generation != generation {
                        return;
                    }
                    if reader.page_pending() {
                        reader.loading_visible = true;
                        cx.notify();
                    } else {
                        reader.sync_loading_feedback(cx);
                    }
                });
            }));
        }
    }

    fn refresh_after_frame(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.refresh_pending {
            return;
        }
        self.refresh_pending = true;
        // Pagination changes state during canvas prepaint. GPUI deliberately
        // ignores redraw invalidation in that phase, so notify after drawing.
        cx.defer_in(window, |reader, _, cx| {
            reader.refresh_pending = false;
            cx.notify();
        });
    }

    fn color(&self) -> Hsla {
        self.palette().text
    }

    fn palette(&self) -> ReaderPalette {
        ReaderPalette::new(self.preferences.light)
    }
    fn link_color(&self) -> Hsla {
        rgb(if self.preferences.light {
            0x0759b5
        } else {
            0x8ebaff
        })
        .into()
    }

    fn clear_selection(&mut self) {
        self.selection = None;
        self.drag_edge = None;
        self.drag_task = None;
        self.selecting = false;
        self.mouse_down = None;
    }

    fn open_section(
        &mut self,
        href: String,
        request: PageRequest,
        fragment: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.chapter_cancel.store(true, Ordering::Relaxed);
        self.chapter_cancel = Arc::new(AtomicBool::new(false));
        self.chapter_task = None;
        self.prefetch_task = None;
        self.image_task = None;
        self.scroll_y = 0.;
        self.flow = flow::Flow::default();
        self.scrolled = false;
        self.href = href.clone();
        self.request = Some(request);
        self.anchor = match request {
            PageRequest::Anchor(point) => point,
            _ => ContentPoint::default(),
        };
        self.page_index = 0;
        self.current_page = None;
        self.error = None;
        self.fragment = fragment;
        if !self.selecting {
            self.clear_selection();
        }
        self.sync_loading_feedback(cx);
        if self.empty_sections.contains(&href)
            && self.book.as_ref().is_some_and(|book| book.is_cover(&href))
        {
            self.chapters
                .insert(href.clone(), Arc::new(Chapter::default()));
        }
        if self.chapters.contains_key(&href) {
            self.prefetch(cx);
            cx.notify();
            return;
        }
        let Some(book) = self.book.clone() else {
            return;
        };
        let cancel = self.chapter_cancel.clone();
        let expected_href = href.clone();
        self.chapter_task = Some(cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { book.shared_chapter(&href, &cancel) })
                .await;
            let _ = this.update(cx, |reader, cx| {
                if reader.href != expected_href {
                    return;
                }
                reader.chapter_task = None;
                match result {
                    Ok(chapter) => {
                        if chapter.blocks.is_empty() {
                            reader.empty_sections.insert(reader.href.clone());
                        }
                        reader.chapters.insert(reader.href.clone(), chapter);
                        reader.prefetch(cx);
                    }
                    Err(error) => reader.error = Some(error),
                }
                reader.sync_loading_feedback(cx);
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn neighbors(&self) -> Vec<String> {
        let mut neighbors = vec![self.href.clone()];
        for forward in [false, true] {
            if let Some(href) = self.adjacent_href(&self.href, forward) {
                neighbors.push(href);
            }
        }
        neighbors
    }

    fn prefetch(&mut self, cx: &mut Context<Self>) {
        let keep = self.neighbors();
        self.chapters.retain(|href, _| keep.contains(href));
        self.layouts.retain(|href, _| keep.contains(href));
        self.images.retain(|href, _| keep.contains(href));
        let missing = keep
            .into_iter()
            .filter(|href| !self.chapters.contains_key(href))
            .collect::<Vec<_>>();
        let Some(book) = self.book.clone() else {
            return;
        };
        if missing.is_empty() {
            return;
        }
        let cancel = self.chapter_cancel.clone();
        self.prefetch_task = Some(cx.spawn(async move |this, cx| {
            let chapters = cx
                .background_executor()
                .spawn(async move {
                    missing
                        .into_iter()
                        .filter_map(|href| {
                            book.shared_chapter(&href, &cancel)
                                .ok()
                                .map(|chapter| (href, chapter))
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |reader, cx| {
                for (href, chapter) in chapters {
                    if reader.neighbors().contains(&href) {
                        if chapter.blocks.is_empty() {
                            reader.empty_sections.insert(href.clone());
                        }
                        reader.chapters.insert(href, chapter);
                    }
                }
                reader.prefetch_task = None;
                cx.notify();
            });
        }));
    }

    fn load_images(&mut self, pending: &[usize], measure: bool, cx: &mut Context<Self>) {
        self.load_section_images(self.href.clone(), pending, measure, cx);
    }

    fn load_section_images(
        &mut self,
        href: String,
        pending: &[usize],
        measure: bool,
        cx: &mut Context<Self>,
    ) {
        if self.image_task.is_some() || pending.is_empty() {
            return;
        }
        let Some(chapter) = self.chapters.get(&href) else {
            return;
        };
        let Some(book) = self.book.clone() else {
            return;
        };
        // Share the 64 MiB pixel budget between simultaneous visible requests,
        // including fixed-layout collages and two-page spreads.
        let edge = ((4096.0 / (pending.len() as f32).sqrt()) as u32).clamp(64, 2048);
        let sources = pending
            .iter()
            .filter_map(|index| match chapter.blocks.get(*index) {
                Some(Block::Image { source, .. }) => Some((*index, source.clone())),
                _ => None,
            })
            .collect::<Vec<_>>();
        let cancel = self.chapter_cancel.clone();
        self.image_task = Some(cx.spawn(async move |this, cx| {
            let images = cx
                .background_executor()
                .spawn(async move {
                    sources
                        .into_iter()
                        .map(|(index, source)| {
                            let slot = if measure {
                                image_dimensions(&book, &source, &cancel)
                                    .map(|(width, height)| ImageSlot {
                                        width,
                                        height,
                                        asset: None,
                                        failed: false,
                                    })
                                    .unwrap_or_else(|_| ImageSlot::from_result(None))
                            } else {
                                let decoded = if edge == 2048 {
                                    decode_image(&book, &source, &cancel)
                                } else {
                                    decode_sized(&book, &source, &cancel, edge)
                                };
                                ImageSlot::from_result(decoded.ok())
                            };
                            (index, slot)
                        })
                        .collect::<Vec<_>>()
                })
                .await;
            let _ = this.update(cx, |reader, cx| {
                reader.image_task = None;
                if !reader.chapters.contains_key(&href) {
                    cx.notify();
                    return;
                }
                let cache = reader.images.entry(href.clone()).or_default();
                let mut changed = None;
                for (index, slot) in images {
                    if cache.get(&index).is_none_or(|previous| {
                        previous.width != slot.width || previous.height != slot.height
                    }) {
                        changed = Some(changed.map_or(index, |v: usize| v.min(index)));
                    }
                    cache.insert(index, slot);
                }
                // A broken cover must never leave a reader stuck on a failed
                // image. Treat it like an empty section so paging skips it.
                let failed_cover = reader.chapters.get(&href).is_some_and(|chapter| {
                    chapter.is_cover
                        && !chapter.blocks.is_empty()
                        && chapter.blocks.iter().enumerate().all(|(index, block)| {
                            matches!(block, Block::Image { .. })
                                && cache.get(&index).is_some_and(|slot| slot.failed)
                        })
                });
                if failed_cover {
                    reader.empty_sections.insert(href.clone());
                    reader
                        .chapters
                        .insert(href.clone(), Arc::new(Chapter::default()));
                    reader.layouts.remove(&href);
                    if reader.href == href {
                        reader.current_page = None;
                        reader.request = Some(PageRequest::Index(0));
                    }
                    cx.notify();
                    return;
                }
                // Keep the content position while replacing image placeholders
                // with their measured aspect ratios.
                if let Some(layout) = reader.layouts.get_mut(&href) {
                    if let Some(block) = changed {
                        // The preceding page may now have room for this image.
                        let from = layout
                            .starts
                            .partition_point(|p| p.block < block)
                            .saturating_sub(1);
                        layout.starts.truncate(from + 1);
                        layout.pages.retain(|(index, _)| *index < from);
                        layout.complete = false;
                        layout.persisted = false;
                        if href == reader.href
                            && reader.page_index >= from
                            && reader.request.is_none()
                        {
                            reader.request = Some(PageRequest::Anchor(reader.anchor));
                        }
                    } else {
                        layout.pages.retain(|(_, p)| {
                            !p.pending_images.iter().any(|i| {
                                cache.get(i).is_some_and(|s| s.asset.is_some() || s.failed)
                            })
                        });
                    }
                }
                reader.trim_images();
                cx.notify();
            });
        }));
    }

    fn remember(&self, cx: &mut Context<Self>) {
        if let Some(fingerprint) = &self.fingerprint {
            state::remember(cx, self.key.clone(), fingerprint.clone(), self.location());
        }
    }

    fn location(&self) -> Location {
        Location::at(
            self.href.clone(),
            self.anchor,
            self.chapters.get(&self.href).map(Arc::as_ref),
        )
    }

    fn build_index(&mut self, cx: &mut Context<Self>) {
        let Some(book) = self.book.clone() else {
            return;
        };
        let cancel = self.load_cancel.clone();
        self.index_task = Some(cx.spawn(async move |this, cx| {
            let index = cx
                .background_executor()
                .spawn(async move { BookIndex::build(&book, &cancel) })
                .await;
            let _ = this.update(cx, |reader, cx| {
                reader.index_task = None;
                if let Ok(index) = index {
                    reader.index = Some(Arc::new(index));
                    if reader.current_page.is_some() {
                        reader.reading_event(cx);
                    }
                }
                if !reader.input.read(cx).text.content.trim().is_empty() {
                    // Replace current-section preview results even when the
                    // reader has already followed a match and closed Find.
                    reader.search_options.offset = 0;
                    reader.search(cx);
                }
                cx.notify();
            });
        }));
    }

    fn search(&mut self, cx: &mut Context<Self>) {
        self.pending_match = None;
        self.search_cancel.store(true, Ordering::Relaxed);
        self.search_cancel = Arc::new(AtomicBool::new(false));
        self.search_task = None;
        self.search_results.clear();
        let query = self.input.read(cx).text.content.clone();
        self.search_busy = !query.trim().is_empty();
        let index = self.index.clone();
        let preview = self.chapters.get(&self.href).cloned();
        let title = self.heading();
        let href = self.href.clone();
        let opts = self.search_options;
        self.total_matches = 0;
        if index.is_none() && preview.is_none() {
            cx.notify();
            return;
        }
        if query.trim().is_empty() {
            self.search_busy = false;
            cx.notify();
            return;
        }
        let cancel = self.search_cancel.clone();
        let worker_cancel = cancel.clone();
        self.search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(120))
                .await;
            let results = cx
                .background_executor()
                .spawn(async move {
                    let index = index.unwrap_or_else(|| {
                        Arc::new(BookIndex::preview(href, title, &preview.unwrap()))
                    });
                    index.find(&query, opts, &worker_cancel)
                })
                .await;
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            let _ = this.update(cx, |reader, cx| {
                if let Ok((results, total)) = results {
                    reader.total_matches = total;
                    if reader.match_cursor.is_some() {
                        reader.match_cursor =
                            reader.search_highlight.as_ref().and_then(|current| {
                                results.iter().position(|hit| {
                                    hit.href == current.href && hit.start == current.start
                                })
                            });
                    }
                    reader.search_scroll.scroll_to_item(
                        reader.match_cursor.unwrap_or(0),
                        gpui::ScrollStrategy::Center,
                    );
                    reader.search_results = results;
                    reader.search_busy = false;
                    reader.search_task = None;
                    if let Some(i) = reader.pending_match.take()
                        && let Some(hit) = reader.search_results.get(i).cloned()
                    {
                        reader.select_hit(i, hit, cx);
                    }
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }

    fn open_search_result(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(result) = self.search_results.get(index).cloned() else {
            return;
        };
        self.select_hit(index, result, cx);
        self.focus_handle.focus(window);
    }
    fn select_hit(&mut self, index: usize, result: SearchMatch, cx: &mut Context<Self>) {
        if self.search_return.is_none() {
            self.search_return = Some(self.location());
            self.record_jump();
        }
        self.match_cursor = Some(index);
        self.search_highlight = Some(result.clone());
        if self.active == Panel::Search {
            self.active = Panel::None;
        }
        self.open_section(result.href, PageRequest::Anchor(result.start), None, cx);
    }

    fn current_toc(&self) -> Option<usize> {
        self.book
            .as_ref()?
            .toc
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, item)| {
                let target = item.target.as_deref()?;
                let (href, fragment) = target
                    .split_once('#')
                    .map_or((target, None), |(href, fragment)| (href, Some(fragment)));
                if self.book.as_ref()?.reading_href(href) != self.href {
                    return None;
                }
                let applies = fragment.is_none_or(|fragment| {
                    let fragment =
                        percent_encoding::percent_decode_str(fragment).decode_utf8_lossy();
                    self.chapters
                        .get(&self.href)
                        .and_then(|chapter| chapter.anchors.get(fragment.as_ref()))
                        .is_some_and(|point| *point <= self.anchor)
                });
                applies.then_some(index)
            })
    }

    fn heading(&self) -> String {
        self.current_toc()
            .and_then(|index| self.book.as_ref().and_then(|book| book.toc.get(index)))
            .map(|item| item.title.clone())
            .or_else(|| {
                self.book
                    .as_ref()
                    .and_then(|book| {
                        book.sections
                            .iter()
                            .find(|section| section.href == self.href)
                    })
                    .map(|section| section.title.clone())
            })
            .unwrap_or_else(|| "Supplement".into())
    }

    fn clear_previews(&mut self) {
        self.note_cancel.store(true, Ordering::Relaxed);
        self.note_task = None;
        self.note = None;
        self.enlarged_image = None;
        self.copy_menu = None;
    }

    fn toggle_contents(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_previews();
        self.active = if self.active == Panel::Contents {
            Panel::None
        } else {
            Panel::Contents
        };
        if self.active == Panel::Contents {
            self.contents_cursor = self.current_toc().unwrap_or(0);
            self.scroll_to_contents_cursor(cx);
        }
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn toggle_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_previews();
        if self.active == Panel::Search {
            self.active = Panel::None;
            self.focus_handle.focus(window);
        } else {
            self.active = Panel::Search;
            self.input.update(cx, |input, cx| {
                input.light = self.preferences.light;
                input.text.select_all();
                cx.notify();
            });
            self.input.read(cx).focus_handle(cx).focus(window);
            if self.search_results.is_empty() || self.index_task.is_some() {
                self.search(cx);
            } else {
                self.search_scroll
                    .scroll_to_item(self.match_cursor.unwrap_or(0), gpui::ScrollStrategy::Center);
            }
        }
        cx.notify();
    }

    fn open_bookmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active == Panel::Bookmark {
            self.active = Panel::None;
            self.focus_handle.focus(window);
            cx.notify();
            return;
        }
        if self.current_page.is_none() {
            return;
        }
        self.remember(cx);
        self.clear_previews();
        self.active = Panel::Bookmark;
        let name = self.heading();
        self.bookmark_input.update(cx, |input, cx| {
            input.light = self.preferences.light;
            input.text = crate::explorer::text_input::EditableTextState::new(name);
            cx.notify();
        });
        self.bookmark_input.read(cx).focus_handle(cx).focus(window);
        cx.notify();
    }

    fn save_bookmark(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.bookmark_input.read(cx).text.content.trim().to_owned();
        if name.is_empty() {
            return;
        }
        let location = self.location();
        let mut bookmarks = state::bookmarks(cx, &self.key);
        bookmarks.retain(|bookmark| {
            bookmark.location.href != location.href || bookmark.location.point != location.point
        });
        bookmarks.push(Bookmark { name, location });
        state::set_bookmarks(cx, &self.key, bookmarks);
        if self.active == Panel::Bookmark {
            self.active = Panel::None;
        }
        self.focus_handle.focus(window);
        cx.notify();
    }

    fn dismiss(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_match = None;
        let had_overlay = self.active != Panel::None
            || self.note.is_some()
            || self.enlarged_image.is_some()
            || self.copy_menu.is_some()
            || self.selection.is_some();
        if self.active == Panel::Search && self.search_highlight.is_none() {
            self.end_search();
        }
        self.active = Panel::None;
        self.message = None;
        self.scrub = None;
        self.note = None;
        self.enlarged_image = None;
        self.copy_menu = None;
        self.note_cancel.store(true, Ordering::Relaxed);
        self.note_task = None;
        self.clear_selection();
        self.focus_handle.focus(window);
        cx.notify();
        if !had_overlay && self.fullscreen {
            self.control(Control::Fullscreen, window, cx);
        }
    }

    fn apply_preferences(&mut self, cx: &mut Context<Self>) {
        self.resolve_family();
        self.save_preferences(cx);
        self.request = Some(PageRequest::Anchor(self.anchor));
        self.sync_loading_feedback(cx);
        self.clear_selection();
        cx.notify();
    }

    fn contents_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        if self.active != Panel::Contents {
            return;
        }
        let count = self.book.as_ref().map_or(0, |book| book.toc.len());
        if count == 0 {
            return;
        }
        match event.keystroke.key.as_str() {
            "up" => self.contents_cursor = self.contents_cursor.saturating_sub(1),
            "down" => self.contents_cursor = (self.contents_cursor + 1).min(count - 1),
            "enter" => {
                if let Some(target) = self
                    .book
                    .as_ref()
                    .and_then(|book| book.toc.get(self.contents_cursor))
                    .and_then(|item| item.target.clone())
                {
                    self.follow_link(target, cx);
                }
                self.focus_handle.focus(window);
            }
            _ => return,
        }
        self.scroll_to_contents_cursor(cx);
        cx.stop_propagation();
        cx.notify();
    }

    fn scroll_to_contents_cursor(&self, cx: &App) {
        if self.book.as_ref().is_some_and(|b| b.toc.len() > 128) {
            self.toc_scroll
                .scroll_to_item(self.contents_cursor, gpui::ScrollStrategy::Center);
            return;
        }
        let bookmarks = state::bookmarks(cx, &self.key);
        let preceding_rows = if bookmarks.is_empty() {
            0
        } else {
            bookmarks.len() + 2
        };
        self.contents_scroll
            .scroll_to_item(preceding_rows + self.contents_cursor);
    }

    fn is_panel_trigger(&self, event: &MouseDownEvent) -> bool {
        self.panel_trigger_bounds
            .iter()
            .any(|bounds| bounds.contains(&event.position))
    }

    fn control(&mut self, action: Control, window: &mut Window, cx: &mut Context<Self>) {
        match action {
            Control::Tool(tool) => self.tool(tool, window, cx),
            Control::Previous => self.turn(-1, cx),
            Control::Next => self.turn(1, cx),
            Control::Chapters => self.toggle_contents(window, cx),
            Control::Smaller => self.change_font(-2, cx),
            Control::Larger => self.change_font(2, cx),
            Control::Theme => self.toggle_theme(cx),
            Control::Back => {
                if self.history.is_empty() {
                    self.adjacent_section(false, PageRequest::FromEnd(0), cx);
                } else {
                    self.back(cx);
                }
            }
            Control::Retry => {
                self.chapters.remove(&self.href);
                self.layouts.remove(&self.href);
                self.open_section(
                    self.href.clone(),
                    PageRequest::Anchor(self.anchor),
                    self.fragment.clone(),
                    cx,
                );
            }
            Control::Skip => {
                self.adjacent_section(true, PageRequest::Index(0), cx);
            }
            Control::Settings => {
                self.clear_previews();
                self.active = if self.active == Panel::Settings {
                    Panel::None
                } else {
                    Panel::Settings
                };
                self.focus_handle.focus(window);
                cx.notify();
            }
            Control::Find => self.toggle_search(window, cx),
            Control::Bookmark => self.open_bookmark(window, cx),
            Control::SaveBookmark => self.save_bookmark(window, cx),
            Control::Return => {
                if let Some(location) = self.search_return.take() {
                    self.resume_location = Some(location.clone());
                    if self.active == Panel::Search {
                        self.active = Panel::None;
                    }
                    self.end_search();
                    if self.history.last() == Some(&location) {
                        self.history.pop();
                    }
                    self.forward.push(self.location());
                    self.match_cursor = None;
                    self.open_section(location.href, PageRequest::Anchor(location.point), None, cx);
                    self.focus_handle.focus(window);
                }
            }
            Control::Fullscreen => {
                window.toggle_fullscreen();
                self.fullscreen = !self.fullscreen;
                self.fullscreen_timer = None;
                self.cursor_idle = false;
                self.controls_revealed = false;
                cx.notify();
            }
            Control::Dismiss => self.dismiss(window, cx),
            Control::Copy => {
                self.use_selection(None, window, cx);
                self.copy_menu = None;
                cx.notify();
            }
            Control::Sans => {
                self.preferences.font_id = None;
                self.preferences.sans = !self.preferences.sans;
                self.apply_preferences(cx);
            }
            Control::Spacing(change) => {
                self.preferences.line_spacing =
                    (self.preferences.line_spacing as i16 + change).clamp(12, 22) as u8;
                self.apply_preferences(cx);
            }
            Control::Width(change) => {
                self.preferences.reading_width =
                    (self.preferences.reading_width as i16 + change).clamp(400, 1000) as u16;
                self.apply_preferences(cx);
            }
            Control::Alignment => {
                self.preferences.justify = !self.preferences.justify;
                self.apply_preferences(cx);
            }
            Control::Publisher => {
                self.preferences.publisher_styles = !self.preferences.publisher_styles;
                self.apply_preferences(cx);
            }
        }
    }

    fn prepare_page(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Page> {
        let before = (
            self.page_label(),
            self.current_page.is_some(),
            self.page_pending(),
            self.loading_visible,
        );
        let page = self.prepare_page_inner(bounds, window, cx);
        #[cfg(not(test))]
        if let Some(mut bridge) = self.bridge.take() {
            bridge.update(self, page.as_ref(), bounds, window);
            self.bridge = Some(bridge);
        }
        self.sync_loading_feedback(cx);
        let after = (
            self.page_label(),
            self.current_page.is_some(),
            self.page_pending(),
            self.loading_visible,
        );
        if before != after {
            self.refresh_after_frame(window, cx);
        }
        page
    }

    fn prepare_page_inner(
        &mut self,
        bounds: Bounds<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Page> {
        let chapter = self.chapters.get(&self.href)?.clone();
        if self.error.is_some() {
            return None;
        }
        if chapter.blocks.is_empty() && self.request.is_some() {
            let backwards = matches!(self.request, Some(PageRequest::FromEnd(_)))
                || matches!(self.request, Some(PageRequest::Index(index)) if index < 0);
            let request = match self.request.unwrap() {
                PageRequest::Index(index) if index < 0 => {
                    PageRequest::FromEnd((-index - 1) as usize)
                }
                PageRequest::Anchor(_) => PageRequest::Index(0),
                request => request,
            };
            if self.adjacent_section(!backwards, request, cx) {
                window.request_animation_frame();
                return None;
            }
            // Empty sections at either edge have no page. Return to the
            // nearest readable section instead of displaying a blank edge page.
            if self.adjacent_section(
                backwards,
                if backwards {
                    PageRequest::Index(0)
                } else {
                    PageRequest::FromEnd(0)
                },
                cx,
            ) {
                window.request_animation_frame();
                return None;
            }
        }
        let (geometry, spread) = self.geometry(bounds);
        self.spread = spread.is_some();
        if self.layouts.get(&self.href).is_none_or(|layout| {
            layout.geometry != geometry
                || layout.preferences.layout_key() != self.preferences.layout_key()
        }) {
            let layout = self.restore_layout(geometry, &chapter, cx);
            self.layouts.insert(self.href.clone(), layout);
            self.scroll_y = 0.;
            if self.request.is_none() {
                self.request = Some(PageRequest::Anchor(self.anchor));
            }
        }
        if let Some(location) = self.resume_location.take() {
            if self
                .book
                .as_ref()
                .is_some_and(|book| book.reading_href(&location.href) == self.href)
            {
                self.request = Some(PageRequest::Anchor(location.recover(&chapter)));
            }
        }
        if let Some(fragment) = self.fragment.take() {
            let fragment = percent_encoding::percent_decode_str(&fragment).decode_utf8_lossy();
            if let Some(point) = chapter.anchors.get(fragment.as_ref()) {
                self.request = Some(PageRequest::Anchor(*point));
            }
        }
        let request = self
            .request
            .unwrap_or(PageRequest::Index(self.page_index as isize));
        if let PageRequest::Index(index) = request {
            if index < 0 {
                if self.adjacent_section(false, PageRequest::FromEnd((-index - 1) as usize), cx) {
                    window.request_animation_frame();
                    return None;
                }
                self.request = Some(PageRequest::Index(0));
                cx.notify();
                return self.current_page.clone();
            }
        }
        let started = Instant::now();
        let color = self.color();
        let link_color = self.link_color();
        let images = self.images.entry(self.href.clone()).or_default();
        let layout = self.layouts.get_mut(&self.href).unwrap();
        let mut found = None;
        loop {
            let wanted = match request {
                PageRequest::Index(index) if (index as usize) < layout.starts.len() => {
                    Some(index as usize)
                }
                PageRequest::FromEnd(distance) if layout.complete => {
                    Some(layout.starts.len().saturating_sub(distance + 1))
                }
                PageRequest::Anchor(point) => {
                    let point = normalize_point(&chapter, point);
                    let index = layout
                        .starts
                        .partition_point(|start| *start <= point)
                        .saturating_sub(1);
                    (index + 1 < layout.starts.len() || layout.complete).then_some(index)
                }
                _ => None,
            };
            let index = wanted.unwrap_or_else(|| layout.starts.len() - 1);
            let page =
                if let Some((_, page)) = layout.pages.iter().find(|(cached, _)| *cached == index) {
                    page.clone()
                } else {
                    match layout_page_with_preferences(
                        &chapter,
                        layout.starts[index],
                        geometry,
                        &self.font_family,
                        self.preferences.font_size as f32,
                        color,
                        link_color,
                        images,
                        &self.preferences,
                        window,
                    ) {
                        Ok(page) => {
                            if layout.persisted
                                && layout
                                    .starts
                                    .get(index + 1)
                                    .is_some_and(|next| *next != page.end)
                            {
                                // A platform font can change without its family name changing.
                                layout.starts.truncate(index + 1);
                                layout.complete = false;
                                layout.persisted = false;
                                layout.pages.clear();
                            }
                            layout.cache(index, page.clone());
                            page
                        }
                        Err(error) => {
                            self.error = Some(error);
                            cx.notify();
                            return None;
                        }
                    }
                };
            if index == layout.starts.len() - 1 && !layout.complete {
                if page.end.block >= chapter.blocks.len() {
                    layout.complete = true;
                } else {
                    layout.starts.push(page.end);
                }
            }
            let contains_anchor = matches!(request, PageRequest::Anchor(point) if normalize_point(&chapter, point) < page.end || layout.complete);
            if let PageRequest::FromEnd(distance) = request {
                if layout.complete
                    && distance < layout.starts.len()
                    && index != layout.starts.len() - distance - 1
                {
                    continue;
                }
            }
            if wanted.is_some() || contains_anchor || layout.complete {
                found = Some((index, page));
                break;
            }
            if started.elapsed().as_millis() >= 4 {
                window.request_animation_frame();
                cx.notify();
                break;
            }
        }
        let complete = layout.complete;
        let count = layout.starts.len();
        if complete {
            match request {
                PageRequest::Index(index) if index as usize >= count => {
                    if self.adjacent_section(true, PageRequest::Index(index - count as isize), cx) {
                        window.request_animation_frame();
                        return None;
                    }
                }
                PageRequest::FromEnd(distance) if distance >= count => {
                    if self.adjacent_section(false, PageRequest::FromEnd(distance - count), cx) {
                        window.request_animation_frame();
                        return None;
                    }
                }
                _ => {}
            }
        }
        if let Some((index, page)) = found {
            let mut changed = self
                .current_page
                .as_ref()
                .is_none_or(|current| current.start != page.start)
                || self.request.is_some();
            self.page_index = index;
            if let PageRequest::Anchor(point) = request {
                self.anchor = normalize_point(&chapter, point);
                if self.preferences.mode == ReadingMode::Continuous {
                    self.scroll_y = reading::scroll_offset(&page, self.anchor);
                }
            } else if self.request.is_some() || self.current_page.is_none() {
                self.anchor = page.start;
            }
            self.request = None;
            let page = if self.preferences.mode == ReadingMode::Continuous {
                let before = (self.href.clone(), self.page_index, self.flow.at_end);
                let visible = self.continuous_page(page, geometry, window, cx)?;
                changed |= self.flow.at_end != before.2;
                if self.href != before.0 || self.page_index != before.1 {
                    if self.scrolled
                        && (self.page_index > before.1 && self.href == before.0
                            || self.adjacent_href(&before.0, true).as_deref() == Some(&self.href))
                    {
                        self.record_reading_speed(cx);
                    }
                    changed = true;
                    self.anchor = visible.start;
                }
                visible
            } else {
                self.flow = flow::Flow::default();
                self.compose(page, &chapter, spread, window, cx)
            };
            let chapter = self.chapters[&self.href].clone();
            if self.scrolled
                && self.preferences.mode == ReadingMode::Continuous
                && !matches!(request, PageRequest::Anchor(_))
                && let Some(top) = reading::first_visible(&page, geometry.margin_y)
                && top != self.anchor
            {
                self.anchor = top;
                if !changed {
                    self.reading_event(cx);
                    cx.notify();
                }
            }
            self.scrolled &= self.flow.waiting;
            self.current_page = Some(page.clone());
            if let Some((_, pos)) = self.drag_edge {
                self.update_focus(pos);
            }
            if changed {
                self.reading_event(cx);
                self.last_read = Instant::now();
                self.active_page_words = selected_text(&chapter, page.start, page.end)
                    .split_whitespace()
                    .count() as u64;
                cx.notify();
            }
            self.load_images(&page.pending_images, false, cx);
            if self.image_task.is_none()
                && let Some(segment) = self
                    .flow
                    .after
                    .iter_mut()
                    .find(|s| !s.page.pending_images.is_empty())
            {
                let href = segment.href.clone();
                let pending = std::mem::take(&mut segment.page.pending_images);
                self.load_section_images(href, &pending, false, cx);
            }
            self.trim_images();
            if started.elapsed() < Duration::from_millis(4) {
                self.warm_pages(&chapter, started, window, cx);
            } else if self.layouts.get(&self.href).is_some_and(|l| !l.complete) {
                self.refresh_after_frame(window, cx);
            }
            self.save_layout(&chapter, cx);
            Some(page)
        } else {
            None
        }
    }

    fn warm_pages(
        &mut self,
        chapter: &Chapter,
        started: Instant,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let color = self.color();
        let link_color = self.link_color();
        let Some(layout) = self.layouts.get_mut(&self.href) else {
            return;
        };
        let Some(images) = self.images.get(&self.href) else {
            return;
        };
        let was_complete = layout.complete;
        let mut pending_images = Vec::new();
        // Warm the next reading page first, then advance the chapter's page
        // boundaries without retaining every shaped page. Text shaping uses
        // Window, so this work yields between frames on the UI thread.
        let next = self.page_index + 1;
        let mut warm_next =
            next < layout.starts.len() && !layout.pages.iter().any(|(cached, _)| *cached == next);
        while warm_next || !layout.complete {
            let index = if warm_next {
                next
            } else {
                layout.starts.len() - 1
            };
            warm_next = false;
            let page = match layout_page_with_preferences(
                chapter,
                layout.starts[index],
                layout.geometry,
                &self.font_family,
                self.preferences.font_size as f32,
                color,
                link_color,
                images,
                &self.preferences,
                window,
            ) {
                Ok(page) => page,
                Err(error) => {
                    self.error = Some(error);
                    cx.notify();
                    return;
                }
            };
            pending_images.extend(
                page.pending_images
                    .iter()
                    .copied()
                    .filter(|index| !images.contains_key(index)),
            );
            if !pending_images.is_empty() {
                // Image dimensions can change page breaks. Resolve these before
                // publishing boundaries for the remainder of the chapter.
                break;
            }
            if index == layout.starts.len() - 1 && !layout.complete {
                if page.end.block >= chapter.blocks.len() {
                    layout.complete = true;
                } else {
                    layout.starts.push(page.end);
                }
            }
            if index == next {
                layout.cache(index, page);
            }
            if started.elapsed().as_millis() >= 4 {
                break;
            }
        }
        let complete = layout.complete;
        if complete != was_complete || (!complete && pending_images.is_empty()) {
            self.refresh_after_frame(window, cx);
        }
        self.load_images(&pending_images, true, cx);
    }

    fn trim_images(&mut self) {
        const MAX_DECODED_BYTES: usize = 64 * 1024 * 1024;
        let protected = self
            .current_page
            .as_ref()
            .map(|page| {
                page.items
                    .iter()
                    .filter_map(|item| match item {
                        PageItem::Image { block, .. } => Some(*block),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let mut bytes = self
            .images
            .values()
            .flat_map(|images| images.values())
            .filter_map(|slot| slot.asset.as_ref())
            .map(|asset| asset.image.as_bytes(0).map_or(0, |bytes| bytes.len()))
            .sum::<usize>();
        if bytes <= MAX_DECODED_BYTES {
            return;
        }
        let mut candidates = Vec::new();
        for (href, images) in &self.images {
            for (block, slot) in images {
                if slot.asset.is_some()
                    && (href != &self.href || !protected.contains(block))
                    && !self.flow.after.iter().any(|s| {
                        &s.href == href
                            && s.page
                                .items
                                .iter()
                                .any(|item| matches!(item,PageItem::Image{block:b,..} if b==block))
                    })
                {
                    candidates.push((href.clone(), *block));
                }
            }
        }
        candidates
            .sort_by_key(|(href, block)| (href != &self.href, block.abs_diff(self.anchor.block)));
        for (href, block) in candidates.into_iter().rev() {
            if bytes <= MAX_DECODED_BYTES {
                break;
            }
            if let Some(asset) = self
                .images
                .get_mut(&href)
                .and_then(|images| images.get_mut(&block))
                .and_then(|slot| slot.asset.take())
            {
                bytes =
                    bytes.saturating_sub(asset.image.as_bytes(0).map_or(0, |bytes| bytes.len()));
                if let Some(layout) = self.layouts.get_mut(&href) {
                    layout.pages.clear();
                }
            }
        }
    }

    fn change_font(&mut self, steps: i16, cx: &mut Context<Self>) {
        self.preferences.font_size =
            (self.preferences.font_size as i16 + steps).clamp(12, 36) as u8;
        self.resolve_family();
        self.save_preferences(cx);
        self.request = Some(PageRequest::Anchor(self.anchor));
        self.sync_loading_feedback(cx);
        self.clear_selection();
        cx.notify();
    }

    fn toggle_theme(&mut self, cx: &mut Context<Self>) {
        self.preferences.sepia = false;
        self.preferences.follow_system = false;
        self.preferences.light = !self.preferences.light;
        self.save_preferences(cx);
        for layout in self.layouts.values_mut() {
            layout.pages.clear();
        }
        cx.notify();
    }

    fn render_titlebar(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let decorations = window.window_decorations();
        div()
            .id("epub-titlebar")
            .flex()
            .items_center()
            .relative()
            .h(px(TITLEBAR_HEIGHT))
            .w_full()
            .flex_shrink_0()
            .overflow_hidden()
            .bg(rgb(0xe8e8e8))
            .when(
                cfg!(target_os = "macos") && !window.is_fullscreen(),
                |this| {
                    this.child(
                        div()
                            .h_full()
                            .w(px(MAC_TRAFFIC_LIGHT_PADDING))
                            .flex_none()
                            .occlude(),
                    )
                },
            )
            .child(
                div()
                    .relative()
                    .h_full()
                    .max_w(px(620.0))
                    .min_w(px(0.0))
                    .flex()
                    .items_center()
                    .px(px(12.0))
                    .overflow_hidden()
                    .text_size(px(12.0))
                    .text_color(rgb(0x1f1f1f))
                    .child(self.title.clone())
                    .child(render_titlebar_drag_overlay(
                        "epub-title-drag",
                        decorations,
                        cx,
                    )),
            )
            .child(render_titlebar_drag_region(
                "epub-titlebar-drag",
                decorations,
                cx,
            ))
            .children(render_window_controls(window))
            .into_any_element()
    }

    fn render_surface(&self, cx: &mut Context<Self>) -> AnyElement {
        let entity = cx.entity();
        let paint_entity = entity.clone();
        canvas(
            move |bounds, window, cx| {
                entity.update(cx, |reader, cx| reader.prepare_page(bounds, window, cx))
            },
            move |bounds, page, window, cx| {
                let (geometry, _) = paint_entity.read(cx).geometry(bounds);
                let origin = bounds.origin + point(px(geometry.margin_x), px(geometry.margin_y));

                let light = paint_entity.read(cx).preferences.light;
                if let Some(page) = &page {
                    window.paint_layer(bounds, |window| {
                        paint_entity.update(cx, |reader, cx| {
                            for (href, page) in reader.surfaces(page) {
                                let marks = reader.marks(href, cx);
                                let composite = page
                                    .scene
                                    .as_ref()
                                    .and_then(|s| Some((s, s.image.as_ref()?)));
                                for item in &page.items {
                                    if composite.is_some() && !matches!(item, PageItem::Text { .. })
                                    {
                                        continue;
                                    }
                                    match item {
                                        PageItem::Rule {
                                            ink,
                                            math,
                                            plane,
                                            x,
                                            y,
                                            width,
                                            height,
                                        } => {
                                            let pos = origin + point(px(*x), px(*y));
                                            let ink = if *math {
                                                ink.unwrap_or_else(|| reader.color())
                                            } else {
                                                rgb(if light { 0xaaaaaa } else { 0x666666 }).into()
                                            };
                                            if let Some(plane) = plane {
                                                plane.paint_rect(
                                                    pos,
                                                    px(0.),
                                                    px(*width),
                                                    *height,
                                                    ink,
                                                    window,
                                                );
                                            } else {
                                                window.paint_quad(fill(
                                                    Bounds::new(pos, size(px(*width), px(*height))),
                                                    ink,
                                                ));
                                            }
                                        }
                                        PageItem::Text {
                                            block,
                                            range,
                                            line,
                                            radical,
                                            math_image,
                                            x,
                                            y,
                                            height,
                                        } => {
                                            let position = origin + point(px(*x), px(*y));
                                            let transform =
                                                page.transforms.get(&(*block, range.start));
                                            for &(a, b, color) in &marks {
                                                let (a, b) = (a.min(b), a.max(b));
                                                if *block >= a.block && *block <= b.block {
                                                    let start = if *block == a.block {
                                                        a.offset.max(range.start)
                                                    } else {
                                                        range.start
                                                    };
                                                    let end = if *block == b.block {
                                                        b.offset.min(range.end)
                                                    } else {
                                                        range.end
                                                    };
                                                    if start < end {
                                                        let left =
                                                            line.x_for_index(start - range.start);
                                                        let right =
                                                            line.x_for_index(end - range.start);
                                                        if let Some(t) = transform {
                                                            t.plane.paint_rect(
                                                                position,
                                                                left,
                                                                right,
                                                                *height,
                                                                rgb(color).into(),
                                                                window,
                                                            );
                                                            continue;
                                                        }
                                                        window.paint_quad(fill(
                                                            Bounds::new(
                                                                position
                                                                    + point(
                                                                        left.min(right),
                                                                        px(0.0),
                                                                    ),
                                                                size(
                                                                    (right.max(left)
                                                                        - left.min(right))
                                                                    .max(px(1.0)),
                                                                    px(*height),
                                                                ),
                                                            ),
                                                            rgb(color),
                                                        ));
                                                    }
                                                }
                                            }
                                            if composite.is_some() {
                                                continue;
                                            }
                                            if let Some(image) = transform
                                                .and_then(|t| t.image.as_ref())
                                                .or(math_image.as_ref())
                                            {
                                                let (x, y, w, h) = page.item_bounds(item);
                                                let _ = window.paint_image(
                                                    Bounds::new(
                                                        origin + point(px(x), px(y)),
                                                        size(px(w), px(h)),
                                                    ),
                                                    Default::default(),
                                                    image.clone(),
                                                    0,
                                                    false,
                                                );
                                            } else if let Some(stroke) = radical {
                                                super::math::paint_radical(
                                                    window,
                                                    position,
                                                    line.width,
                                                    *height,
                                                    *stroke,
                                                    reader.color(),
                                                );
                                            } else if let Some(t) = transform {
                                                let spans = reader.chapters.get(href).and_then(
                                                    |ch| match ch.blocks.get(*block)? {
                                                        Block::Text { spans, .. } => Some(spans),
                                                        _ => None,
                                                    },
                                                );
                                                t.paint_line(
                                                    position,
                                                    line,
                                                    *height,
                                                    |i| {
                                                        if spans.is_some_and(|spans| {
                                                            let offset = range.start + i;
                                                            spans
                                                                .get(spans.partition_point(|s| {
                                                                    s.range.end <= offset
                                                                }))
                                                                .is_some_and(|s| {
                                                                    s.range.contains(&offset)
                                                                        && s.style.link.is_some()
                                                                })
                                                        }) {
                                                            reader.link_color()
                                                        } else {
                                                            reader.color()
                                                        }
                                                    },
                                                    window,
                                                );
                                            } else {
                                                let _ =
                                                    line.paint(position, px(*height), window, cx);
                                            }
                                        }
                                        PageItem::Image { asset, block, .. } => {
                                            let transform = page.transforms.get(&(*block, 0));
                                            let (x, y, w, h) = page.item_bounds(item);
                                            let image_bounds = Bounds::new(
                                                origin + point(px(x), px(y)),
                                                size(px(w), px(h)),
                                            );
                                            if let Some(asset) = asset {
                                                let _ = window.paint_image(
                                                    image_bounds,
                                                    Default::default(),
                                                    transform
                                                        .and_then(|t| t.image.clone())
                                                        .unwrap_or_else(|| asset.image.clone()),
                                                    0,
                                                    false,
                                                );
                                            } else {
                                                window.paint_quad(fill(
                                                    image_bounds,
                                                    rgb(if light { 0xe7e7e7 } else { 0x303030 }),
                                                ));
                                                let label = reader
                                                    .chapters
                                                    .get(href)
                                                    .and_then(|chapter| chapter.blocks.get(*block))
                                                    .and_then(|block| match block {
                                                        Block::Image { alt, .. }
                                                            if !alt.is_empty() =>
                                                        {
                                                            Some(alt.as_str())
                                                        }
                                                        _ => None,
                                                    })
                                                    .unwrap_or("Image");
                                                let run = gpui::TextRun {
                                                    len: label.len(),
                                                    font: gpui::font(reader.font_family.clone()),
                                                    color: reader.color(),
                                                    background_color: None,
                                                    underline: None,
                                                    strikethrough: None,
                                                };
                                                let line = window.text_system().shape_line(
                                                    label.to_owned().into(),
                                                    px(14.0),
                                                    &[run],
                                                    None,
                                                );
                                                let _ = line.paint(
                                                    image_bounds.origin + point(px(8.0), px(8.0)),
                                                    px(21.0),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        }
                                    }
                                }
                                if let Some((scene, image)) = composite {
                                    let extent = image.size(0);
                                    let _ = window.paint_image(
                                        Bounds::new(
                                            origin
                                                + point(
                                                    px(scene.left + scene.offset.0),
                                                    px(scene.top + scene.offset.1),
                                                ),
                                            size(
                                                px(extent.width.0 as f32),
                                                px(extent.height.0 as f32),
                                            ),
                                        ),
                                        Default::default(),
                                        image.clone(),
                                        0,
                                        false,
                                    );
                                }
                            }
                        });
                    });
                }
                let entity = paint_entity.clone();
                window.on_mouse_event(move |event: &ScrollWheelEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble || !bounds.contains(&event.position) {
                        return;
                    }
                    entity.update(cx, |reader, cx| {
                        if reader.preferences.mode == ReadingMode::Continuous {
                            reader.scroll(event.delta, cx);
                            window.prevent_default();
                            cx.stop_propagation();
                            return;
                        }
                        let turns = reader.wheel.turn(
                            normalized_wheel_delta(event.delta),
                            ordinary_lines_per_notch(),
                            Instant::now(),
                        );
                        if turns != 0 {
                            if reader.active == Panel::Contents {
                                reader.active = Panel::None;
                            }
                        }
                        reader.turn(turns, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    });
                });
                let entity = paint_entity.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                    if phase != DispatchPhase::Bubble
                        || event.button != MouseButton::Left
                        || !bounds.contains(&event.position)
                    {
                        return;
                    }
                    entity.update(cx, |reader, cx| {
                        if reader.active == Panel::Contents {
                            return;
                        }
                        if reader.active != Panel::None
                            || reader.note.is_some()
                            || reader.enlarged_image.is_some()
                        {
                            return;
                        }
                        reader.focus_handle.focus(window);
                        let pos = event.position - origin;
                        let Some((href, page)) = reader.surface_at(pos) else {
                            return;
                        };
                        let href = href.to_owned();
                        if event.click_count >= 2 {
                            let front = page.front_at(pos);
                            if let Some((asset, source)) =
                                page.items.iter().rev().find_map(|item| {
                                    if let PageItem::Image {
                                        asset: Some(asset),
                                        block,
                                        x,
                                        y,
                                        width,
                                        height,
                                    } = item
                                        && !page.ignores_pointer(*block)
                                        && front.is_none_or(|b| b == *block)
                                        && Bounds::new(
                                            point(px(*x), px(*y)),
                                            size(px(*width), px(*height)),
                                        )
                                        .contains(
                                            &page
                                                .transforms
                                                .get(&(*block, 0))
                                                .map_or(pos, |t| t.local(pos, *x, *y)),
                                        )
                                        && let Block::Image { source, .. } =
                                            reader.chapters.get(&href)?.blocks.get(*block)?
                                    {
                                        Some((asset.clone(), source.clone()))
                                    } else {
                                        None
                                    }
                                })
                            {
                                reader.zoom = 1.;
                                reader.pan = Point::default();
                                reader.dragging_image = None;
                                reader.enlarged_image = Some(asset);
                                reader.enhance_image(source, cx);
                                cx.notify();
                                cx.stop_propagation();
                                return;
                            }
                        }
                        if let Some(point) = hit_point(page, pos) {
                            let mut selection = reader.local_selection(&href, point, point);
                            reader.selection = if event.modifiers.shift {
                                selection.anchor = reader
                                    .selection
                                    .as_ref()
                                    .map_or_else(|| reader.location(), |s| s.anchor.clone());
                                Some(selection)
                            } else {
                                let range = if event.click_count >= 3 {
                                    reader
                                        .chapters
                                        .get(&href)
                                        .and_then(|chapter| chapter.blocks.get(point.block))
                                        .and_then(|block| match block {
                                            Block::Text { text, .. } => Some((
                                                ContentPoint {
                                                    block: point.block,
                                                    offset: 0,
                                                },
                                                ContentPoint {
                                                    block: point.block,
                                                    offset: text.len(),
                                                },
                                            )),
                                            _ => None,
                                        })
                                } else if event.click_count == 2 {
                                    reader
                                        .chapters
                                        .get(&href)
                                        .and_then(|chapter| word_selection(chapter, point))
                                } else {
                                    Some((point, point))
                                };
                                range.map(|(a, b)| reader.local_selection(&href, a, b))
                            };
                            reader.selecting = true;
                            reader.mouse_down = (event.click_count == 1 && !event.modifiers.shift)
                                .then_some(event.position);
                            cx.stop_propagation();
                            cx.notify();
                        }
                    });
                });
                let entity = paint_entity.clone();
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    entity.update(cx, |reader, cx| {
                        if reader.selecting && event.pressed_button == Some(MouseButton::Left) {
                            let direction = if event.position.y >= bounds.bottom() - px(8.) {
                                1
                            } else if event.position.y <= bounds.top() + px(8.) {
                                -1
                            } else {
                                0
                            };
                            reader.drag_selection(event.position - origin, direction, cx);
                        }
                    });
                });
                let mouse_up_entity = paint_entity.clone();
                window.on_mouse_event(move |event: &MouseUpEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble || event.button != MouseButton::Left {
                        return;
                    }
                    mouse_up_entity.update(cx, |reader, cx| {
                        if !reader.selecting {
                            return;
                        }
                        reader.selecting = false;
                        reader.drag_task = None;
                        reader.drag_edge = None;
                        let clicked = reader.mouse_down.take().is_some_and(|down| {
                            (f32::from(down.x - event.position.x)).abs() < 4.0
                                && (f32::from(down.y - event.position.y)).abs() < 4.0
                        });
                        if clicked && bounds.contains(&event.position) {
                            let pos = event.position - origin;
                            let target = reader.surface_at(pos).and_then(|(href, page)| {
                                let chapter = reader.chapters.get(href)?;
                                let link = link_at(page, chapter, pos)?;
                                let note = hit_point(page, pos)
                                    .and_then(|p| match chapter.blocks.get(p.block)? {
                                        Block::Text { spans, .. } => spans
                                            .iter()
                                            .find(|s| s.range.contains(&p.offset))
                                            .map(|s| s.style.noteref),
                                        _ => None,
                                    })
                                    .unwrap_or(false);
                                Some((link, note))
                            });
                            reader.clear_selection();
                            if let Some((target, is_note)) = target {
                                if is_note {
                                    reader.open_note(target, cx);
                                } else {
                                    reader.follow_link(target, cx);
                                }
                            }
                        }
                        cx.notify();
                    });
                });
                let entity = paint_entity.clone();
                window.on_mouse_event(move |event: &MouseDownEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble
                        && event.button == MouseButton::Right
                        && bounds.contains(&event.position)
                    {
                        entity.update(cx, |reader, cx| {
                            if reader.selection.as_ref().is_some_and(|s| !s.collapsed()) {
                                reader.copy_menu = Some(event.position - bounds.origin);
                                cx.notify();
                                cx.stop_propagation();
                            }
                        });
                    }
                });
            },
        )
        .size_full()
        .cursor(
            if self.cursor_idle && self.fullscreen && self.active == Panel::None {
                CursorStyle::None
            } else {
                CursorStyle::IBeam
            },
        )
        .into_any_element()
    }

    fn button(
        &self,
        id: &'static str,
        label: String,
        enabled: bool,
        action: Control,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.palette();
        let active = match action {
            Control::Chapters => self.active == Panel::Contents,
            Control::Settings => self.active == Panel::Settings,
            Control::Find => self.active == Panel::Search,
            Control::Bookmark => self.active == Panel::Bookmark,
            _ => false,
        };
        let setting = matches!(
            action,
            Control::Smaller
                | Control::Larger
                | Control::Sans
                | Control::Spacing(_)
                | Control::Width(_)
                | Control::Alignment
                | Control::Publisher
                | Control::Theme
        );
        div()
            .id(id)
            .debug_selector(move || id.to_owned())
            .key_context("EpubControl")
            .h(px(32.0))
            .min_w(px(32.0))
            .px(px(10.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(gpui::transparent_black())
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .when(
                matches!(action, Control::Previous | Control::Next),
                |button| button.text_size(px(22.0)),
            )
            .when(setting, |button| button.bg(palette.control))
            .when(active, |button| button.bg(palette.selected))
            .cursor(if enabled {
                CursorStyle::PointingHand
            } else {
                CursorStyle::Arrow
            })
            .text_color(if enabled { self.color() } else { palette.muted })
            .when(!enabled, |button| button.opacity(0.5))
            .when(enabled, |button| {
                button.hover(|style| {
                    style.bg(if active {
                        palette.selected
                    } else {
                        palette.hover
                    })
                })
            })
            .when(enabled, |button| {
                button
                    .tab_index(
                        if matches!(id, "epub-back" | "epub-forward" | "epub-more") {
                            1
                        } else {
                            0
                        },
                    )
                    .focus(|style| style.bg(palette.selected).border_color(palette.accent))
            })
            .tooltip(reader_tooltip(control_tooltip(action)))
            .on_click(cx.listener(move |reader, _, window, cx| {
                if enabled {
                    reader.control(action, window, cx);
                }
            }))
            .on_action(cx.listener(move |reader, _: &EpubActivate, window, cx| {
                if enabled {
                    reader.control(action, window, cx);
                }
                cx.stop_propagation();
            }))
            .child(label)
            .into_any_element()
    }

    fn page_label(&self) -> String {
        let total = self
            .layouts
            .get(&self.href)
            .filter(|layout| layout.complete)
            .map(|layout| layout.starts.len());
        total.map_or_else(
            || format!("Page {} of …", self.page_index + 1),
            |total| format!("Page {} of {}", self.page_index + 1, total),
        )
    }

    fn render_toolbar(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = self.palette();
        let entity = cx.entity();
        let ready = self.current_page.is_some();
        let cover = self
            .book
            .as_ref()
            .is_some_and(|book| book.is_cover(&self.href));
        let percentage = self.index.as_ref().and_then(|index| {
            index.progress(
                &self.href,
                if self.at_boundary(true) {
                    self.current_page
                        .as_ref()
                        .map_or(self.anchor, |page| page.end)
                } else {
                    self.anchor
                },
            )
        });
        let page_label = if cover {
            "Cover".to_owned()
        } else if ready {
            self.page_label()
        } else {
            String::new()
        };
        let label_selector = format!("epub-page-label: {page_label}");
        div()
            .id("epub-toolbar")
            .when(self.fullscreen, |bar| {
                bar.absolute().bottom_0().left_0().occlude()
            })
            .debug_selector(|| "epub-toolbar".to_owned())
            .w_full()
            .flex()
            .flex_col()
            .px(px(12.0))
            .py(px(8.0))
            .gap(px(6.0))
            .flex_shrink_0()
            .border_t_1()
            .border_color(palette.border)
            .text_size(px(12.0))
            .text_color(palette.text)
            .bg(palette.surface)
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .px(px(10.0))
                    .min_h(px(20.0))
                    .text_color(palette.muted)
                    .child(self.button(
                        "epub-back",
                        "←".into(),
                        !self.history.is_empty(),
                        Control::Back,
                        cx,
                    ))
                    .child(self.button(
                        "epub-forward",
                        "→".into(),
                        !self.forward.is_empty(),
                        Control::Tool(Tool::Forward),
                        cx,
                    ))
                    .child(
                        div()
                            .id("epub-progress-title")
                            .debug_selector(|| "epub-progress-title".to_owned())
                            .flex_1()
                            .min_w(px(0.0))
                            .text_ellipsis()
                            .child(if cover {
                                "Cover".into()
                            } else {
                                self.heading()
                            }),
                    )
                    .child(self.button(
                        "epub-more",
                        "•••".into(),
                        ready,
                        Control::Tool(Tool::More),
                        cx,
                    ))
                    .when(!cover, |row| {
                        row.when_some(percentage, |row, percentage| {
                            row.child(
                                div()
                                    .id("epub-progress-percentage")
                                    .cursor_pointer()
                                    .on_click(cx.listener(|r, _, w, cx| r.tool(Tool::Go, w, cx)))
                                    .debug_selector(|| "epub-progress-percentage".to_owned())
                                    .flex_shrink_0()
                                    .child(format!("{percentage}% read")),
                            )
                        })
                    }),
            )
            .child(
                div()
                    .on_children_prepainted(move |bounds, _, cx| {
                        entity.update(cx, |reader, _| {
                            reader.panel_trigger_bounds = bounds.iter().take(4).copied().collect();
                        });
                    })
                    .id("epub-reading-tools")
                    .debug_selector(|| "epub-reading-tools".to_owned())
                    .w_full()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(4.0))
                    .child(self.button(
                        "epub-chapters",
                        "Contents".into(),
                        self.book.is_some(),
                        Control::Chapters,
                        cx,
                    ))
                    .child(self.button("epub-settings", "Aa".into(), true, Control::Settings, cx))
                    .child(self.button(
                        "epub-find",
                        "Search".into(),
                        self.book.is_some(),
                        Control::Find,
                        cx,
                    ))
                    .child(self.button(
                        "epub-bookmark",
                        "Bookmark".into(),
                        ready,
                        Control::Bookmark,
                        cx,
                    ))
                    .child(
                        self.button(
                            "epub-fullscreen",
                            if self.fullscreen {
                                "Exit fullscreen"
                            } else {
                                "Fullscreen"
                            }
                            .into(),
                            true,
                            Control::Fullscreen,
                            cx,
                        ),
                    )
                    .when(
                        self.search_return.is_some() && self.search_highlight.is_some(),
                        |row| {
                            row.child(self.button(
                                "epub-return",
                                "Return to reading".into(),
                                true,
                                Control::Return,
                                cx,
                            ))
                        },
                    )
                    .child(
                        div()
                            .id("epub-page-controls")
                            .debug_selector(|| "epub-page-controls".to_owned())
                            .flex_1()
                            .min_w(px(180.0))
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(4.0))
                            .flex_shrink_0()
                            .child(self.button(
                                "epub-previous",
                                "‹".into(),
                                ready && !self.at_boundary(false),
                                Control::Previous,
                                cx,
                            ))
                            .child(
                                div()
                                    .id("epub-progress-pages")
                                    .cursor_pointer()
                                    .on_click(cx.listener(|r, _, w, cx| r.tool(Tool::Go, w, cx)))
                                    .debug_selector(|| "epub-progress-pages".to_owned())
                                    .min_w(px(100.0))
                                    .text_center()
                                    .text_color(palette.muted)
                                    .child(
                                        div()
                                            .debug_selector(move || label_selector.clone())
                                            .child(page_label),
                                    ),
                            )
                            .child(self.button(
                                "epub-next",
                                "›".into(),
                                ready && !self.at_boundary(true),
                                Control::Next,
                                cx,
                            )),
                    ),
            )
            .into_any_element()
    }
}

#[derive(Clone, Copy)]
enum Control {
    Tool(Tool),
    Previous,
    Next,
    Chapters,
    Smaller,
    Larger,
    Theme,
    Back,
    Retry,
    Skip,
    Settings,
    Find,
    Bookmark,
    SaveBookmark,
    Return,
    Fullscreen,
    Dismiss,
    Copy,
    Sans,
    Spacing(i16),
    Width(i16),
    Alignment,
    Publisher,
}

fn control_tooltip(action: Control) -> &'static str {
    match action {
        Control::Tool(tool) => tool.label(),
        Control::Previous => "Previous page (Left / Page Up)",
        Control::Next => "Next page (Right / Page Down)",
        Control::Chapters => "Contents and bookmarks (Ctrl/Cmd+T)",
        Control::Settings => "Reading settings (Ctrl/Cmd+,)",
        Control::Find => "Search book (Ctrl/Cmd+F)",
        Control::Bookmark => "Bookmark passage (Ctrl/Cmd+D)",
        Control::Fullscreen => "Toggle fullscreen (F11)",
        Control::Back => "Back (Alt+Left)",
        Control::Theme => "Switch light/dark theme",
        Control::Sans => "Choose serif or sans serif",
        Control::Smaller => "Smaller text",
        Control::Larger => "Larger text",
        Control::Spacing(_) => "Adjust line spacing",
        Control::Width(_) => "Adjust reading width",
        Control::Alignment => "Choose left or justified alignment",
        Control::Publisher => "Use supported publisher layout or override with reader settings",
        Control::Retry => "Retry this section",
        Control::Skip => "Skip unreadable section",
        Control::Return => "Return to the passage before search",
        Control::SaveBookmark => "Save bookmark",
        Control::Copy => "Copy selected text (Ctrl/Cmd+C)",
        Control::Dismiss => "Close (Escape)",
    }
}

struct ReaderTooltip(gpui::SharedString);
impl Render for ReaderTooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .p(px(6.0))
            .max_w(px(260.0))
            .bg(rgb(0xf5f5f5))
            .text_color(rgb(0x202020))
            .text_size(px(12.0))
            .border_1()
            .border_color(rgb(0x808080))
            .child(self.0.clone())
    }
}
fn reader_tooltip(
    label: impl Into<gpui::SharedString>,
) -> impl Fn(&mut Window, &mut App) -> gpui::AnyView {
    let label = label.into();
    move |_, cx| cx.new(|_| ReaderTooltip(label.clone())).into()
}

impl Render for Reader {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_loading_feedback(cx);
        let loading = self.loading_visible && self.page_pending();
        let body = div()
            .id("epub-body")
            .debug_selector(|| "epub-body".to_owned())
            .relative()
            .flex_1()
            .min_h(px(0.0))
            .w_full()
            .overflow_hidden()
            .child(self.render_surface(cx))
            .when(loading, |body| {
                body.child(div().absolute().top(px(0.0)).left(px(0.0)).w_full().child(
                    linear_indeterminate(
                        "epub-loading",
                        LinearProgressStyle {
                            color: 0x62a6ff,
                            track_color: if self.preferences.light {
                                0xdddddd
                            } else {
                                0x333333
                            },
                            height: 3.0,
                        },
                    ),
                ))
            })
            .when(self.error.is_some(), |body| {
                body.child(
                    div()
                        .absolute()
                        .inset_0()
                        .p(px(32.0))
                        .flex()
                        .flex_col()
                        .gap(px(12.0))
                        .child(
                            self.book
                                .as_ref()
                                .and_then(|book| {
                                    book.sections
                                        .iter()
                                        .find(|section| section.href == self.href)
                                })
                                .map(|section| format!("Could not read {}", section.title))
                                .unwrap_or_else(|| "Could not open book".into()),
                        )
                        .child(self.error.clone().unwrap_or_default())
                        .when(self.book.is_some(), |panel| {
                            panel.child(
                                div()
                                    .flex()
                                    .gap(px(8.0))
                                    .child(self.button(
                                        "epub-retry",
                                        "Retry".into(),
                                        true,
                                        Control::Retry,
                                        cx,
                                    ))
                                    .child(self.button(
                                        "epub-error-back",
                                        "Back".into(),
                                        !self.history.is_empty()
                                            || self.book.as_ref().is_some_and(|book| {
                                                book.sections.first().is_some_and(|section| {
                                                    section.href != self.href
                                                })
                                            }),
                                        Control::Back,
                                        cx,
                                    ))
                                    .child(self.button(
                                        "epub-skip",
                                        "Skip section".into(),
                                        self.book.as_ref().is_some_and(|book| {
                                            book.sections
                                                .iter()
                                                .position(|section| section.href == self.href)
                                                .is_some_and(|index| {
                                                    index + 1 < book.sections.len()
                                                })
                                        }),
                                        Control::Skip,
                                        cx,
                                    )),
                            )
                        }),
                )
            })
            .when(
                loading && self.current_page.is_none() && self.error.is_none(),
                |body| {
                    body.child(
                        div()
                            .absolute()
                            .id("epub-loading-message")
                            .debug_selector(|| "epub-loading-message".to_owned())
                            .top(px(32.0))
                            .left(px(48.0))
                            .child("Loading book…"),
                    )
                },
            )
            .when_some(
                state::warning(cx).or_else(|| {
                    self.changed_file.then(|| {
                        "File changed on disk. Close and reopen to read the new version.".into()
                    })
                }),
                |body, msg| {
                    body.child(
                        div()
                            .absolute()
                            .top_0()
                            .w_full()
                            .p_2()
                            .bg(self.palette().surface)
                            .text_sm()
                            .child(msg),
                    )
                },
            )
            .when(matches!(self.active, Panel::Extra(_)), |content| {
                content.child(self.panel_overlay(self.render_extra(cx)))
            })
            .when(self.active == Panel::Contents, |content| {
                content.child(self.panel_overlay(self.render_chapters(cx)))
            })
            .when(self.active == Panel::Settings, |content| {
                content.child(self.panel_overlay(self.render_settings(cx)))
            })
            .when(self.active == Panel::Search, |content| {
                content.child(self.panel_overlay(self.render_search(cx)))
            })
            .when(self.active == Panel::Bookmark, |content| {
                content.child(self.panel_overlay(self.render_bookmark_input(cx)))
            })
            .when(self.note.is_some(), |content| {
                let (title, text) = self.note.as_ref().unwrap();
                content.child(
                    self.panel_overlay(
                        self.panel("epub-note-preview")
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .child(div().flex_1().child(title.clone()))
                                    .child(self.button(
                                        "epub-note-close",
                                        "×".into(),
                                        true,
                                        Control::Dismiss,
                                        cx,
                                    )),
                            )
                            .child(text.clone())
                            .on_mouse_down_out(
                                cx.listener(|reader, _, window, cx| reader.dismiss(window, cx)),
                            )
                            .into_any_element(),
                    ),
                )
            });
        let content = div()
            .key_context("EpubReader")
            .on_action(cx.listener(|reader, _: &super::EpubForward, window, cx| {
                reader.tool(Tool::Forward, window, cx)
            }))
            .on_action(cx.listener(|reader, _: &super::EpubGo, window, cx| {
                reader.tool(Tool::Go, window, cx)
            }))
            .on_action(cx.listener(|reader, _: &super::EpubFindNext, window, cx| {
                reader.step_match(false, window, cx)
            }))
            .on_action(cx.listener(|reader, _: &super::EpubFindPrev, window, cx| {
                reader.step_match(true, window, cx)
            }))
            .on_action(
                cx.listener(|reader, _: &super::EpubChapterNext, window, cx| {
                    reader.tool(Tool::Chapter(true), window, cx)
                }),
            )
            .on_action(
                cx.listener(|reader, _: &super::EpubChapterPrev, window, cx| {
                    reader.tool(Tool::Chapter(false), window, cx)
                }),
            )
            .on_action(cx.listener(|reader, _: &super::EpubSelectAll, window, cx| {
                reader.tool(Tool::SelectAll, window, cx)
            }))
            .on_action(cx.listener(|reader, _: &super::EpubExtendLeft, _, cx| {
                reader.extend_selection(false, cx)
            }))
            .on_action(cx.listener(|reader, _: &super::EpubExtendRight, _, cx| {
                reader.extend_selection(true, cx)
            }))
            .on_mouse_down(
                MouseButton::Navigate(gpui::NavigationDirection::Back),
                cx.listener(|reader, _, _, cx| reader.back(cx)),
            )
            .on_mouse_down(
                MouseButton::Navigate(gpui::NavigationDirection::Forward),
                cx.listener(|reader, _, window, cx| reader.tool(Tool::Forward, window, cx)),
            )
            .track_focus(&self.focus_handle)
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .overflow_hidden()
            .bg(rgb(if self.preferences.sepia {
                0xf2e6cc
            } else if self.preferences.light {
                0xfaf9f6
            } else {
                0x1c1c1c
            }))
            .text_color(self.color())
            .on_action(cx.listener(|reader, _: &EpubNext, _, cx| reader.turn(1, cx)))
            .on_action(cx.listener(|reader, _: &EpubPrevious, _, cx| reader.turn(-1, cx)))
            .on_action(cx.listener(|reader, _: &EpubBeginning, _, cx| reader.boundary(false, cx)))
            .on_action(cx.listener(|reader, _: &EpubEnd, _, cx| reader.boundary(true, cx)))
            .on_action(cx.listener(|reader, _: &EpubBack, _, cx| reader.back(cx)))
            .on_action(cx.listener(|reader, _: &EpubCopy, window, cx| {
                reader.use_selection(None, window, cx)
            }))
            .on_action(
                cx.listener(|reader, _: &EpubDismiss, window, cx| reader.dismiss(window, cx)),
            )
            .on_action(cx.listener(|reader, _: &EpubContents, window, cx| {
                reader.toggle_contents(window, cx)
            }))
            .on_action(cx.listener(|reader, _: &EpubSettings, window, cx| {
                reader.control(Control::Settings, window, cx)
            }))
            .on_action(
                cx.listener(|reader, _: &EpubFind, window, cx| reader.toggle_search(window, cx)),
            )
            .on_action(
                cx.listener(|reader, _: &EpubBookmark, window, cx| {
                    reader.open_bookmark(window, cx)
                }),
            )
            .on_action(cx.listener(|reader, _: &EpubFullscreen, window, cx| {
                reader.control(Control::Fullscreen, window, cx)
            }))
            .on_action(cx.listener(|_, _: &EpubFocusNext, window, cx| {
                window.focus_next();
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|_, _: &EpubFocusPrevious, window, cx| {
                window.focus_prev();
                cx.stop_propagation();
            }))
            .on_key_down(cx.listener(|reader, event: &KeyDownEvent, window, cx| {
                if (reader.active == Panel::Search
                    || reader.active == Panel::None && reader.search_highlight.is_some())
                    && event.keystroke.key == "enter"
                    && event.keystroke.modifiers.shift
                {
                    reader.step_match(true, window, cx);
                    cx.stop_propagation();
                } else {
                    reader.contents_key(event, window, cx);
                }
            }))
            .on_action(cx.listener(|reader, _: &EpubActivate, window, cx| {
                if reader.active == Panel::None && reader.search_highlight.is_some() {
                    reader.step_match(false, window, cx);
                } else if reader.active == Panel::Contents {
                    if let Some(target) = reader
                        .book
                        .as_ref()
                        .and_then(|book| book.toc.get(reader.contents_cursor))
                        .and_then(|item| item.target.clone())
                    {
                        reader.follow_link(target, cx);
                        reader.focus_handle.focus(window);
                    }
                }
                cx.stop_propagation();
            }))
            .on_children_prepainted({
                let entity = cx.entity();
                move |bounds, window, cx| {
                    entity.update(cx, |reader, cx| {
                        if reader.fullscreen && bounds.len() > 1 {
                            let h = f32::from(bounds[1].size.height);
                            if reader.toolbar_height != h {
                                reader.toolbar_height = h;
                                reader.refresh_after_frame(window, cx);
                            }
                        }
                    });
                }
            })
            .on_mouse_move(cx.listener(|reader, event: &MouseMoveEvent, window, cx| {
                if reader.fullscreen {
                    let revealed = event.position.y
                        >= window.viewport_size().height - px(reader.toolbar_height.max(90.));
                    if reader.cursor_idle {
                        reader.cursor_idle = false;
                        cx.notify();
                    }
                    reader.fullscreen_timer = Some(cx.spawn(async move |this, cx| {
                        cx.background_executor().timer(Duration::from_secs(3)).await;
                        let _ = this.update(cx, |r, cx| {
                            r.controls_revealed = false;
                            r.cursor_idle = true;
                            cx.notify();
                        });
                    }));
                    if reader.controls_revealed != revealed {
                        reader.controls_revealed = revealed;
                        cx.notify();
                    }
                }
            }))
            .when(!self.fullscreen, |content| {
                content.child(self.render_titlebar(window, cx))
            })
            .child(body)
            .when(
                !self.fullscreen || self.controls_revealed || self.active != Panel::None,
                |content| content.child(self.render_toolbar(cx)),
            )
            .when(self.enlarged_image.is_some(), |content| {
                content.child(self.image_view(window, cx))
            })
            .when(self.copy_menu.is_some(), |content| {
                content.child(
                    div()
                        .id("epub-copy-menu")
                        .absolute()
                        .occlude()
                        .left(px(f32::from(self.copy_menu.unwrap().x).clamp(
                            0.0,
                            (f32::from(window.viewport_size().width) - 180.0).max(0.0),
                        )))
                        .top(px((f32::from(self.copy_menu.unwrap().y)
                            + if self.fullscreen {
                                0.0
                            } else {
                                TITLEBAR_HEIGHT
                            })
                        .clamp(
                            0.0,
                            (f32::from(window.viewport_size().height) - 104.0).max(0.0),
                        )))
                        .bg(rgb(if self.preferences.light {
                            0xf5f5f5
                        } else {
                            0x252525
                        }))
                        .border_1()
                        .border_color(rgb(0x808080))
                        .w(px(180.0))
                        .flex()
                        .flex_col()
                        .child(self.tool_button(
                            "epub-highlight",
                            "Highlight / Note",
                            Tool::Annotate,
                            cx,
                        ))
                        .child(self.tool_button(
                            "epub-find-selection",
                            "Search selection",
                            Tool::FindSelection,
                            cx,
                        ))
                        .child(self.button(
                            "epub-copy-selection",
                            "Copy".into(),
                            true,
                            Control::Copy,
                            cx,
                        ))
                        .on_mouse_down_out(cx.listener(|reader, _, _, cx| {
                            reader.copy_menu = None;
                            cx.notify();
                        })),
                )
            })
            .into_any_element();
        render_platform_window_frame(content, window)
    }
}

#[cfg(target_os = "windows")]
fn ordinary_lines_per_notch() -> f32 {
    use windows::Win32::UI::WindowsAndMessaging::{
        SPI_GETWHEELSCROLLLINES, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
    };
    let mut lines = 3u32;
    unsafe {
        let _ = SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some((&mut lines as *mut u32).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
    }
    lines.max(1) as f32
}

#[cfg(target_os = "linux")]
fn ordinary_lines_per_notch() -> f32 {
    3.0
}

#[cfg(target_os = "macos")]
fn ordinary_lines_per_notch() -> f32 {
    1.0
}

fn normalized_wheel_delta(delta: gpui::ScrollDelta) -> gpui::ScrollDelta {
    #[cfg(target_os = "macos")]
    if let gpui::ScrollDelta::Lines(delta) = delta {
        // Discrete macOS events may report multiple lines for a wheel notch.
        // Precise trackpad deltas retain their measured pixel magnitude.
        return gpui::ScrollDelta::Lines(point(delta.x.signum(), delta.y.signum()));
    }
    delta
}

#[cfg(test)]
mod tests;
