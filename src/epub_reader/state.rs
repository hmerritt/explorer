use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, UNIX_EPOCH},
};

use gpui::{App, Global, Task};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::book::{Block, Chapter, ContentPoint};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Location {
    pub href: String,
    pub point: ContentPoint,
    #[serde(default)]
    pub quote: String,
    #[serde(default)]
    pub prefix: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Bookmark {
    pub name: String,
    pub location: Location,
}

impl Location {
    pub fn at(href: String, point: ContentPoint, chapter: Option<&Chapter>) -> Self {
        let mut location = Self {
            href,
            point,
            ..Self::default()
        };
        if let Some(Block::Text { text, .. }) =
            chapter.and_then(|chapter| chapter.blocks.get(point.block))
        {
            let mut offset = point.offset.min(text.len());
            while !text.is_char_boundary(offset) {
                offset -= 1;
            }
            location.quote = text[offset..].chars().take(64).collect();
            location.prefix = text[..offset]
                .chars()
                .rev()
                .take(24)
                .collect::<String>()
                .chars()
                .rev()
                .collect();
        }
        location
    }

    pub fn recover(&self, chapter: &Chapter) -> ContentPoint {
        if self.quote.is_empty() {
            return super::pagination::normalize_point(chapter, self.point);
        }
        if let Some(Block::Text { text, .. }) = chapter.blocks.get(self.point.block)
            && text
                .get(self.point.offset..)
                .is_some_and(|tail| tail.starts_with(&self.quote))
            && text[..self.point.offset].ends_with(&self.prefix)
        {
            return self.point;
        }
        let mut best = None;
        for (block, content) in chapter.blocks.iter().enumerate() {
            if let Block::Text { text, .. } = content {
                for (offset, _) in text.match_indices(&self.quote) {
                    let prefix_match = text[..offset].ends_with(&self.prefix);
                    let candidate = (
                        !prefix_match,
                        block.abs_diff(self.point.block),
                        offset.abs_diff(self.point.offset),
                        ContentPoint { block, offset },
                    );
                    best = Some(best.map_or(candidate, |previous| candidate.min(previous)));
                }
            }
        }
        best.map(|entry| entry.3)
            .unwrap_or_else(|| super::pagination::normalize_point(chapter, self.point))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Preferences {
    pub font_size: u8,
    pub light: bool,
    pub sans: bool,
    pub line_spacing: u8,
    pub reading_width: u16,
    pub justify: bool,
    pub publisher_styles: bool,
    pub sepia: bool,
    pub follow_system: bool,
    pub margin: u8,
    pub paragraph_gap: u8,
    pub mode: ReadingMode,
    pub font_id: Option<u64>,
    pub embedded_fonts: bool,
    pub hyphenate: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize, Serialize)]
pub(super) enum ReadingMode {
    #[default]
    Paged,
    Spread,
    Continuous,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            font_size: 20,
            light: false,
            sans: true,
            line_spacing: 16,
            reading_width: 900,
            justify: true,
            publisher_styles: false,
            sepia: false,
            follow_system: false,
            margin: 48,
            paragraph_gap: 5,
            mode: ReadingMode::Paged,
            font_id: None,
            embedded_fonts: false,
            hyphenate: false,
        }
    }
}

impl Preferences {
    pub fn layout_key(mut self) -> Self {
        self.light = false;
        self.sepia = false;
        self.follow_system = false;
        self
    }
    pub fn validated(mut self) -> Self {
        self.margin = self.margin.min(96);
        self.paragraph_gap = self.paragraph_gap.min(20);
        self.font_size = self.font_size.clamp(12, 36) / 2 * 2;
        self.line_spacing = self.line_spacing.clamp(12, 22);
        self.reading_width = self.reading_width.clamp(400, 1000);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub(super) struct Fingerprint {
    pub size: u64,
    pub modified: u64,
    pub nanos: u32,
}

impl Fingerprint {
    pub fn for_path(path: &Path) -> io::Result<Self> {
        let metadata = fs::metadata(path)?;
        let modified = metadata
            .modified()?
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Ok(Self {
            size: metadata.len(),
            modified: modified.as_secs(),
            nanos: modified.subsec_nanos(),
        })
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Annotation {
    pub start: Location,
    pub end: Location,
    pub quote: String,
    pub note: String,
    pub color: u8,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct SavedLayout {
    pub id: u64,
    pub starts: Vec<ContentPoint>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct ReadingData {
    pub annotations: Vec<Annotation>,
    pub preferences: Option<Preferences>,
    pub last_opened: i64,
    pub progress: Option<u8>,
    pub path: PathBuf,
    pub finished: bool,
    pub words: u64,
    pub seconds: u64,
    pub track_speed: bool,
    pub page_cache: Option<SavedLayout>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct SavedBook {
    #[serde(default)]
    data: ReadingData,
    fingerprint: Fingerprint,
    location: Location,
    #[serde(default)]
    bookmarks: Vec<Bookmark>,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Store {
    version: u32,
    #[serde(skip)]
    problem: Option<String>,
    preferences: Preferences,
    books: BTreeMap<String, SavedBook>,
}

impl Store {
    pub fn load(path: &Path) -> Self {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e)
                if e.kind() == io::ErrorKind::NotFound && !path.with_extension("bak").exists() =>
            {
                return Self::default();
            }
            Err(_) => Vec::new(),
        };
        if let Some(store) = Self::parse(&bytes) {
            return store;
        }
        let mut store = fs::read(path.with_extension("bak"))
            .ok()
            .and_then(|bytes| Self::parse(&bytes))
            .unwrap_or_default();
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&bytes)
            && value
                .get("version")
                .is_none_or(|v| v.as_u64().is_some_and(|n| n <= 1))
        {
            if let Some(records) = value.get("books").and_then(|v| v.as_object()) {
                for (key, record) in records {
                    if let Ok(book) = serde_json::from_value(record.clone()) {
                        store.books.insert(key.clone(), book);
                    }
                }
            }
            if let Ok(prefs) = serde_json::from_value::<Preferences>(value["preferences"].clone()) {
                store.preferences = prefs.validated();
            }
        }
        store.problem=Some("Reading state could not be fully loaded. Recovered what was available. Saving is paused to protect the original file.".into());
        store
    }
    fn parse(bytes: &[u8]) -> Option<Self> {
        let value = serde_json::from_slice::<serde_json::Value>(bytes).ok()?;
        value.get("books")?.as_object()?;
        let mut store: Self = serde_json::from_value(value).ok()?;
        if store.version > 1 {
            return None;
        }
        store.preferences = store.preferences.validated();
        Some(store)
    }
    pub fn resume(&self, key: &str, fingerprint: &Fingerprint) -> Option<Location> {
        self.books
            .get(key)
            .filter(|book| key.starts_with("sha256:") || book.fingerprint == *fingerprint)
            .map(|book| book.location.clone())
    }
    pub fn remember(&mut self, key: String, fingerprint: Fingerprint, location: Location) {
        let entry = self.books.entry(key).or_insert_with(|| SavedBook {
            fingerprint: fingerprint.clone(),
            location: Location::default(),
            bookmarks: vec![],
            data: ReadingData::default(),
        });
        entry.location = location;
        entry.fingerprint = fingerprint;
    }

    pub fn migrate(&mut self, key: &str, legacy: &str, fingerprint: &Fingerprint) -> bool {
        if !self.books.contains_key(key) {
            if let Some(book) = self
                .books
                .get(legacy)
                .filter(|book| book.fingerprint == *fingerprint)
                .cloned()
            {
                self.books.insert(key.to_owned(), book);
                return true;
            }
        }
        false
    }
}

/// Stream the archive on the worker rather than allocating the whole book.
pub(super) fn content_key(
    path: &Path,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<String, String> {
    let mut file = fs::File::open(path).map_err(|error| error.to_string())?;
    let mut digest = Sha256::new();
    let mut buffer = [0; 64 * 1024];
    loop {
        super::book::check_cancel(cancel)?;
        let count = file.read(&mut buffer).map_err(|error| error.to_string())?;
        if count == 0 {
            break;
        }
        digest.update(&buffer[..count]);
    }
    Ok(format!("sha256:{}", hex::encode(digest.finalize())))
}

pub(super) fn book_key(path: &Path) -> String {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    format!(
        "{:016x}",
        xxhash_rust::xxh3::xxh3_64(canonical.as_os_str().as_encoded_bytes())
    )
}

struct Writer {
    revision: AtomicU64,
    lock: Mutex<()>,
}

struct ReaderState {
    store: Store,
    path: Option<PathBuf>,
    writer: Arc<Writer>,
    task: Option<Task<()>>,
    error: Option<String>,
}

impl Global for ReaderState {}

pub(super) fn needs_load(cx: &App) -> bool {
    !cx.has_global::<ReaderState>()
}

pub(super) fn load_store() -> (Option<PathBuf>, Store) {
    let path = if cfg!(test) {
        None
    } else {
        crate::settings::config_dir().map(|path| path.join("epub-reader-state.json"))
    };
    let store = path.as_deref().map(Store::load).unwrap_or_default();
    (path, store)
}

#[cfg(test)]
pub(super) fn initialize(cx: &mut App) {
    install_store(cx, load_store());
}

pub(super) fn install_store(cx: &mut App, (path, store): (Option<PathBuf>, Store)) {
    if !needs_load(cx) {
        return;
    }
    cx.set_global(ReaderState {
        store,
        path,
        writer: Arc::new(Writer {
            revision: AtomicU64::new(0),
            lock: Mutex::new(()),
        }),
        task: None,
        error: None,
    });
    cx.on_app_quit(|cx| {
        let state = cx.global::<ReaderState>();
        if state.writer.revision.load(Ordering::SeqCst) == 0 {
            return futures::future::Either::Left(std::future::ready(()));
        }
        let writer = state.writer.clone();
        let revision = writer.revision.fetch_add(1, Ordering::SeqCst) + 1;
        let store = state.store.clone();
        let path = state.path.clone();
        let task = cx.background_executor().spawn(async move {
            let _ = write_snapshot(path, &store, &writer, revision);
        });
        futures::future::Either::Right(async move {
            task.await;
        })
    })
    .detach();
}

pub(super) fn preferences(cx: &App) -> Preferences {
    cx.global::<ReaderState>().store.preferences
}

pub(super) fn resume(cx: &App, key: &str, fingerprint: &Fingerprint) -> Option<Location> {
    cx.global::<ReaderState>().store.resume(key, fingerprint)
}

pub(super) fn migrate(cx: &mut App, key: &str, legacy: &str, fingerprint: &Fingerprint) {
    if cx
        .global_mut::<ReaderState>()
        .store
        .migrate(key, legacy, fingerprint)
    {
        schedule_save(cx);
    }
}

pub(super) fn bookmarks(cx: &App, key: &str) -> Vec<Bookmark> {
    cx.global::<ReaderState>()
        .store
        .books
        .get(key)
        .map(|book| book.bookmarks.clone())
        .unwrap_or_default()
}

pub(super) fn set_bookmarks(cx: &mut App, key: &str, bookmarks: Vec<Bookmark>) {
    if let Some(book) = cx.global_mut::<ReaderState>().store.books.get_mut(key) {
        book.bookmarks = bookmarks;
        schedule_save(cx);
    }
}

pub(super) fn remember(cx: &mut App, key: String, fingerprint: Fingerprint, location: Location) {
    cx.global_mut::<ReaderState>()
        .store
        .remember(key, fingerprint, location);
    schedule_save(cx);
}

pub(super) fn set_preferences(cx: &mut App, preferences: Preferences) {
    cx.global_mut::<ReaderState>().store.preferences = preferences.validated();
    schedule_save(cx);
}

pub(super) fn data<'a>(cx: &'a App, key: &str) -> Option<&'a ReadingData> {
    cx.global::<ReaderState>()
        .store
        .books
        .get(key)
        .map(|b| &b.data)
}

pub(super) fn update_data(cx: &mut App, key: &str, edit: impl FnOnce(&mut ReadingData)) {
    if let Some(book) = cx.global_mut::<ReaderState>().store.books.get_mut(key) {
        edit(&mut book.data);
        schedule_save(cx);
    }
}

pub(super) fn warning(cx: &App) -> Option<String> {
    let state = cx.global::<ReaderState>();
    state.store.problem.clone().or_else(|| state.error.clone())
}

fn schedule_save(cx: &mut App) {
    let state = cx.global::<ReaderState>();
    if state.store.problem.is_some() {
        return;
    }
    let writer = state.writer.clone();
    let revision = writer.revision.fetch_add(1, Ordering::SeqCst) + 1;
    let task = cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(250))
            .await;
        // Snapshot only after rapid page turns and resize events settle.
        let Ok((path, store)) = cx.update(|cx| {
            let state = cx.global::<ReaderState>();
            (state.path.clone(), state.store.clone())
        }) else {
            return;
        };
        let result = cx
            .background_executor()
            .spawn(async move { write_snapshot(path, &store, &writer, revision) })
            .await;
        let _ = cx.update(|cx| {
            let error = result
                .err()
                .map(|e| format!("Could not save reading progress. {e}"));
            let state = cx.global_mut::<ReaderState>();
            if state.error != error {
                state.error = error;
                cx.refresh_windows();
            }
        });
    });
    cx.global_mut::<ReaderState>().task = Some(task);
}

fn write_snapshot(
    path: Option<PathBuf>,
    store: &Store,
    writer: &Writer,
    revision: u64,
) -> io::Result<()> {
    let _guard = writer
        .lock
        .lock()
        .map_err(|_| io::Error::other("Reader writer unavailable"))?;
    if writer.revision.load(Ordering::SeqCst) == revision
        && store.problem.is_none()
        && let Some(path) = path
    {
        save_store(&path, store)?;
    }
    Ok(())
}

pub(super) fn save_store(path: &Path, store: &Store) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("State path has no parent."))?;
    fs::create_dir_all(parent)?;
    if store.problem.is_some() {
        return Err(io::Error::other("Reading state needs recovery."));
    }
    #[derive(Serialize)]
    struct Snapshot<'a> {
        version: u32,
        preferences: Preferences,
        books: &'a BTreeMap<String, SavedBook>,
    }
    let bytes = serde_json::to_vec(&Snapshot {
        version: 1,
        preferences: store.preferences,
        books: &store.books,
    })
    .map_err(io::Error::other)?;
    let replace = |dest: &Path, content: &[u8]| -> io::Result<()> {
        let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
        temporary.write_all(content)?;
        temporary.as_file().sync_all()?;
        temporary.persist(dest).map_err(|e| e.error)?;
        Ok(())
    };
    match fs::read(path) {
        Ok(previous) if Store::parse(&previous).is_some() => {
            replace(&path.with_extension("bak"), &previous)?
        }
        Ok(_) => {
            return Err(io::Error::other(
                "The existing file is unreadable. It was preserved.",
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    replace(path, &bytes)?;
    Ok(())
}

struct Loading;
impl Global for Loading {}

pub(crate) fn progress_label(path: &Path, cx: &mut App) -> Option<String> {
    if !path
        .extension()
        .is_some_and(|s| s.eq_ignore_ascii_case("epub"))
    {
        return None;
    }
    if needs_load(cx) {
        if !cx.has_global::<Loading>() {
            cx.set_global(Loading);
            cx.spawn(async move |cx| {
                let store = cx.background_executor().spawn(async { load_store() }).await;
                let _ = cx.update(|cx| {
                    install_store(cx, store);
                    cx.refresh_windows();
                });
            })
            .detach();
        }
        return None;
    }
    let same_path = |stored: &Path| {
        if stored == path {
            return true;
        }
        #[cfg(windows)]
        if let (Some(a), Some(b)) = (stored.to_str(), path.to_str()) {
            return a
                .trim_start_matches(r"\\?\")
                .eq_ignore_ascii_case(b.trim_start_matches(r"\\?\"));
        }
        false
    };
    let d = &cx
        .global::<ReaderState>()
        .store
        .books
        .values()
        .filter(|b| same_path(&b.data.path))
        .max_by_key(|b| b.data.last_opened)?
        .data;
    if d.finished {
        Some("Read".into())
    } else {
        d.progress.map(|p| format!("{p}%"))
    }
}
