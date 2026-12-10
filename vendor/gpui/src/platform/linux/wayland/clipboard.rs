use std::{
    fs::File,
    io::{ErrorKind, Read, Write},
    os::fd::{AsRawFd, BorrowedFd, IntoRawFd, OwnedFd},
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use calloop::{LoopHandle, PostAction};
use filedescriptor::Pipe;
use strum::IntoEnumIterator;
use wayland_client::{Connection, protocol::wl_data_offer::WlDataOffer};
use wayland_protocols::wp::primary_selection::zv1::client::zwp_primary_selection_offer_v1::ZwpPrimarySelectionOfferV1;

use crate::{
    BackgroundExecutor, ClipboardEntry, ClipboardFileOperation, ClipboardFiles, ClipboardItem,
    Image, ImageFormat, Task, WaylandClientStatePtr, hash, platform::linux::platform::read_fd,
};

/// Text mime types that we'll offer to other programs.
pub(crate) const TEXT_MIME_TYPES: [&str; 3] =
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];
pub(crate) const MARKDOWN_MIME_TYPE: &str = "text/markdown";
pub(crate) const FILE_LIST_MIME_TYPE: &str = "text/uri-list";
pub(crate) const GNOME_COPIED_FILES_MIME_TYPE: &str = "x-special/gnome-copied-files";
pub(crate) const KDE_FILE_LIST_MIME_TYPE: &str = "application/x-kde4-urilist";
pub(crate) const KDE_CUTSELECTION_MIME_TYPE: &str = "application/x-kde-cutselection";
const CLIPBOARD_READ_TIMEOUT: Duration = Duration::from_secs(4);

pub(crate) const FILE_CLIPBOARD_MIME_TYPES: [&str; 4] = [
    GNOME_COPIED_FILES_MIME_TYPE,
    FILE_LIST_MIME_TYPE,
    KDE_FILE_LIST_MIME_TYPE,
    KDE_CUTSELECTION_MIME_TYPE,
];

/// Text mime types that we'll accept from other programs.
pub(crate) const ALLOWED_TEXT_MIME_TYPES: [&str; 3] =
    ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"];

pub(crate) struct Clipboard {
    connection: Connection,
    loop_handle: LoopHandle<'static, WaylandClientStatePtr>,
    self_mime: String,

    // Internal clipboard
    contents: Option<ClipboardItem>,
    primary_contents: Option<ClipboardItem>,

    // External clipboard
    cached_read: Option<ClipboardItem>,
    offer_revision: Arc<AtomicU64>,
    async_cached_read: Arc<OnceLock<ClipboardItem>>,
    current_offer: Option<DataOffer<WlDataOffer>>,
    cached_primary_read: Option<ClipboardItem>,
    current_primary_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>,
}

pub(crate) trait ReceiveData {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>);
}

impl ReceiveData for WlDataOffer {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) {
        self.receive(mime_type, fd);
    }
}

impl ReceiveData for ZwpPrimarySelectionOfferV1 {
    fn receive_data(&self, mime_type: String, fd: BorrowedFd<'_>) {
        self.receive(mime_type, fd);
    }
}

#[derive(Clone, Debug)]
/// Wrapper for `WlDataOffer` and `ZwpPrimarySelectionOfferV1`, used to help track mime types.
pub(crate) struct DataOffer<T: ReceiveData> {
    pub inner: T,
    mime_types: Vec<String>,
    deadline: Option<Instant>,
}

impl<T: ReceiveData> DataOffer<T> {
    pub fn new(offer: T) -> Self {
        Self {
            inner: offer,
            mime_types: Vec::new(),
            deadline: None,
        }
    }

    pub fn add_mime_type(&mut self, mime_type: String) {
        self.mime_types.push(mime_type)
    }

    pub(super) fn has_mime_type(&self, mime_type: &str) -> bool {
        self.mime_types.iter().any(|t| t == mime_type)
    }

    fn read_bytes(&self, connection: &Connection, mime_type: &str) -> Option<Vec<u8>> {
        if self
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
        {
            return None;
        }
        let pipe = Pipe::new().ok()?;
        self.inner.receive_data(mime_type.to_string(), unsafe {
            BorrowedFd::borrow_raw(pipe.write.as_raw_fd())
        });
        let fd = pipe.read;
        drop(pipe.write);

        connection.flush().ok()?;
        if let Some(deadline) = self.deadline {
            return read_offer_pipe(fd, deadline).ok();
        }

        match unsafe { read_fd(fd) } {
            Ok(bytes) => Some(bytes),
            Err(err) => {
                log::error!("error reading clipboard pipe: {err:?}");
                None
            }
        }
    }

    fn read_text(&self, connection: &Connection) -> Option<ClipboardItem> {
        let plain_text = self.mime_types.iter().find(|&mime_type| {
            ALLOWED_TEXT_MIME_TYPES
                .iter()
                .any(|&allowed| allowed == mime_type)
        }).and_then(|mime_type| self.read_bytes(connection, mime_type))
            .and_then(|bytes| String::from_utf8(bytes).ok());
        let markdown = self
            .has_mime_type(MARKDOWN_MIME_TYPE)
            .then(|| self.read_bytes(connection, MARKDOWN_MIME_TYPE))
            .flatten()
            .and_then(|bytes| String::from_utf8(bytes).ok());
        if plain_text.is_none() && markdown.is_none() {
            return None;
        }

        // Normalize the text to unix line endings, otherwise
        // copying from eg: firefox inserts a lot of blank
        // lines, and that is super annoying.
        let mut item = ClipboardItem::new_string(
            plain_text.unwrap_or_default().replace("\r\n", "\n"),
        );
        if let Some(markdown) = markdown {
            item.attach_markdown(markdown);
        }
        Some(item)
    }

    fn read_files(&self, connection: &Connection) -> Option<ClipboardItem> {
        if self.has_mime_type(GNOME_COPIED_FILES_MIME_TYPE) {
            let bytes = self.read_bytes(connection, GNOME_COPIED_FILES_MIME_TYPE)?;
            let text = String::from_utf8(bytes).ok()?;
            if let Some(files) = ClipboardFiles::from_gnome_copied_files(&text) {
                return Some(ClipboardItem::from(files));
            }
        }

        let uri_list_mime_type = if self.has_mime_type(FILE_LIST_MIME_TYPE) {
            FILE_LIST_MIME_TYPE
        } else if self.has_mime_type(KDE_FILE_LIST_MIME_TYPE) {
            KDE_FILE_LIST_MIME_TYPE
        } else {
            return None;
        };

        let operation = if self.has_mime_type(KDE_CUTSELECTION_MIME_TYPE)
            && self
                .read_bytes(connection, KDE_CUTSELECTION_MIME_TYPE)
                .and_then(|bytes| String::from_utf8(bytes).ok())
                .is_some_and(|text| kde_cutselection_is_move(&text))
        {
            ClipboardFileOperation::Move
        } else {
            ClipboardFileOperation::Copy
        };
        let bytes = self.read_bytes(connection, uri_list_mime_type)?;
        let text = String::from_utf8(bytes).ok()?;
        ClipboardFiles::from_uri_list(&text, operation)
            .map(ClipboardItem::from)
            .or_else(|| {
                crate::ExternalPaths::from_uri_list(&text)
                    .filter(|payload| payload.paths().is_empty())
                    .map(|payload| {
                        ClipboardItem::new_string(
                            payload
                                .urls()
                                .iter()
                                .map(|url| url.url.as_str())
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                    })
            })
    }

    fn read_image(&self, connection: &Connection) -> Option<ClipboardItem> {
        for format in ImageFormat::iter() {
            let mime_type = format.mime_type();
            if !self.has_mime_type(mime_type) {
                continue;
            }

            if let Some(bytes) = self.read_bytes(connection, mime_type) {
                let id = hash(&bytes);
                return Some(ClipboardItem {
                    entries: vec![ClipboardEntry::Image(Image { format, bytes, id })],
                });
            }
        }
        None
    }
}

pub(super) fn read_offer_pipe(
    descriptor: filedescriptor::FileDescriptor,
    deadline: Instant,
) -> std::io::Result<Vec<u8>> {
    use std::os::fd::FromRawFd;
    let mut file = unsafe { File::from_raw_fd(descriptor.into_raw_fd()) };
    let mut bytes = Vec::new();
    let mut buffer = [0; 8192];
    let mut descriptor = libc::pollfd {
        fd: file.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        // The offer pipe has exactly one reader. After poll, reading an
        // available chunk cannot wait for the writer to close the pipe.
        let ready = unsafe { libc::poll(&mut descriptor, 1, remaining.as_millis().max(1) as i32) };
        if ready == 0 {
            return Err(ErrorKind::TimedOut.into());
        }
        if ready < 0 {
            let error = std::io::Error::last_os_error();
            if error.kind() == ErrorKind::Interrupted {
                continue;
            }
            return Err(error);
        }
        match file.read(&mut buffer) {
            Ok(0) => return Ok(bytes),
            Ok(count) => bytes.extend_from_slice(&buffer[..count]),
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
}

impl Clipboard {
    pub fn new(
        connection: Connection,
        loop_handle: LoopHandle<'static, WaylandClientStatePtr>,
    ) -> Self {
        Self {
            connection,
            loop_handle,
            self_mime: format!("pid/{}", std::process::id()),

            contents: None,
            primary_contents: None,

            cached_read: None,
            offer_revision: Arc::new(AtomicU64::new(0)),
            async_cached_read: Arc::new(OnceLock::new()),
            current_offer: None,
            cached_primary_read: None,
            current_primary_offer: None,
        }
    }

    pub fn set(&mut self, item: ClipboardItem) {
        self.contents = Some(item);
    }

    pub fn set_primary(&mut self, item: ClipboardItem) {
        self.primary_contents = Some(item);
    }

    pub fn set_offer(&mut self, data_offer: Option<DataOffer<WlDataOffer>>) {
        self.offer_revision.fetch_add(1, Ordering::Release);
        self.cached_read = None;
        self.async_cached_read = Arc::new(OnceLock::new());
        self.current_offer = data_offer;
    }

    pub fn set_primary_offer(&mut self, data_offer: Option<DataOffer<ZwpPrimarySelectionOfferV1>>) {
        self.cached_primary_read = None;
        self.current_primary_offer = data_offer;
    }

    pub fn self_mime(&self) -> String {
        self.self_mime.clone()
    }

    pub fn send(&self, mime_type: String, fd: OwnedFd) {
        if let Some(bytes) = self
            .contents
            .as_ref()
            .and_then(|contents| clipboard_bytes_for_mime(contents, &mime_type))
        {
            self.send_internal(fd, bytes);
        }
    }

    pub fn send_primary(&self, mime_type: String, fd: OwnedFd) {
        if let Some(bytes) = self
            .primary_contents
            .as_ref()
            .and_then(|contents| clipboard_bytes_for_mime(contents, &mime_type))
        {
            self.send_internal(fd, bytes);
        }
    }

    pub fn read_async(&self, executor: &BackgroundExecutor) -> Task<Option<ClipboardItem>> {
        let Some(mut offer) = self.current_offer.clone() else {
            return Task::ready(None);
        };
        if offer.has_mime_type(&self.self_mime) {
            return Task::ready(self.contents.clone());
        }
        if let Some(item) = self
            .cached_read
            .as_ref()
            .or_else(|| self.async_cached_read.get())
        {
            return Task::ready(Some(item.clone()));
        }
        let cache = self.async_cached_read.clone();
        let connection = self.connection.clone();
        let revision = self.offer_revision.clone();
        let current = revision.load(Ordering::Acquire);
        executor.spawn(async move {
            offer.deadline = Some(Instant::now() + CLIPBOARD_READ_TIMEOUT);
            let item = offer
                .read_files(&connection)
                .or_else(|| offer.read_text(&connection))
                .or_else(|| offer.read_image(&connection));
            if revision.load(Ordering::Acquire) != current {
                return None;
            }
            if let Some(item) = &item {
                let _ = cache.set(item.clone());
            }
            item
        })
    }

    pub fn read(&mut self) -> Option<ClipboardItem> {
        let offer = self.current_offer.as_ref()?;
        if let Some(cached) = self.cached_read.clone() {
            return Some(cached);
        }

        if offer.has_mime_type(&self.self_mime) {
            return self.contents.clone();
        }

        let item = offer
            .read_files(&self.connection)
            .or_else(|| offer.read_text(&self.connection))
            .or_else(|| offer.read_image(&self.connection))?;

        self.cached_read = Some(item.clone());
        Some(item)
    }

    pub fn read_primary(&mut self) -> Option<ClipboardItem> {
        let offer = self.current_primary_offer.as_ref()?;
        if let Some(cached) = self.cached_primary_read.clone() {
            return Some(cached);
        }

        if offer.has_mime_type(&self.self_mime) {
            return self.primary_contents.clone();
        }

        let item = offer
            .read_files(&self.connection)
            .or_else(|| offer.read_text(&self.connection))
            .or_else(|| offer.read_image(&self.connection))?;

        self.cached_primary_read = Some(item.clone());
        Some(item)
    }

    fn send_internal(&self, fd: OwnedFd, bytes: Vec<u8>) {
        let mut written = 0;
        self.loop_handle
            .insert_source(
                calloop::generic::Generic::new(
                    File::from(fd),
                    calloop::Interest::WRITE,
                    calloop::Mode::Level,
                ),
                move |_, file, _| {
                    let mut file = unsafe { file.get_mut() };
                    loop {
                        match file.write(&bytes[written..]) {
                            Ok(n) if written + n == bytes.len() => {
                                written += n;
                                break Ok(PostAction::Remove);
                            }
                            Ok(n) => written += n,
                            Err(err) if err.kind() == ErrorKind::WouldBlock => {
                                break Ok(PostAction::Continue);
                            }
                            Err(_) => break Ok(PostAction::Remove),
                        }
                    }
                },
            )
            .unwrap();
    }
}

fn clipboard_bytes_for_mime(item: &ClipboardItem, mime_type: &str) -> Option<Vec<u8>> {
    if let Some(files) = item.files() {
        match mime_type {
            FILE_LIST_MIME_TYPE | KDE_FILE_LIST_MIME_TYPE => {
                return Some(files.uri_list().into_bytes());
            }
            GNOME_COPIED_FILES_MIME_TYPE => {
                return Some(files.gnome_copied_files().into_bytes());
            }
            KDE_CUTSELECTION_MIME_TYPE => {
                let cut = match files.operation {
                    ClipboardFileOperation::Copy => "0",
                    ClipboardFileOperation::Move => "1",
                };
                return Some(cut.as_bytes().to_owned());
            }
            _ => {}
        }
    }

    if TEXT_MIME_TYPES.iter().any(|text_mime| text_mime == &mime_type) {
        item.text().map(|text| text.into_bytes())
    } else if mime_type == MARKDOWN_MIME_TYPE {
        item.markdown().map(|markdown| markdown.into_bytes())
    } else {
        None
    }
}

fn kde_cutselection_is_move(text: &str) -> bool {
    matches!(text.trim(), "1" | "true" | "cut")
}
