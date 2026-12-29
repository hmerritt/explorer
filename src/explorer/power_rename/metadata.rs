use super::super::{entry::FileEntry, portable_devices as portable, remote_fs as remote};
use super::rules::DateSource;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use std::{
    fs,
    io::{self, BufReader, Cursor},
    path::Path,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};

pub(super) struct Source {
    pub entry: FileEntry,
    // Keep the first observed identity across refreshes. A replacement at
    // the same path must never silently become a new rename target.
    identity: Arc<OnceLock<String>>,
    info: OnceLock<Info>,
    error: Mutex<Option<(Instant, String)>>,
    photo: OnceLock<Option<NaiveDateTime>>,
    dimensions: OnceLock<Option<(u32, u32)>>,
}

pub(super) struct Info {
    pub identity: String,
    pub size: Option<u64>,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
}

impl Source {
    pub fn new(entry: FileEntry) -> Self {
        Self {
            entry,
            identity: Arc::default(),
            info: OnceLock::new(),
            error: Mutex::default(),
            photo: OnceLock::new(),
            dimensions: OnceLock::new(),
        }
    }
    pub fn refreshed(&self) -> Self {
        Self {
            identity: self.identity.clone(),
            ..Self::new(self.entry.clone())
        }
    }

    fn is_local(&self) -> bool {
        !remote::is_remote(&self.entry.path) && !portable::is_portable_path(&self.entry.path)
    }

    pub fn pin_local(&self) {
        if self.is_local() {
            let _ = self.info();
        }
    }

    pub fn size(&self) -> Option<u64> {
        if self.entry.is_directory_like() {
            return self.entry.size;
        }
        self.info().ok()?.size
    }

    pub fn info(&self) -> Result<&Info, String> {
        if let Some(info) = self.info.get() {
            return Ok(info);
        }
        let mut error = self.error.lock().unwrap();
        if let Some((time, message)) = &*error
            && time.elapsed() < Duration::from_secs(2)
        {
            return Err(message.clone());
        }
        let info = inspect(&self.entry.path, &self.entry.name).inspect_err(|e| {
            *error = Some((Instant::now(), e.clone()));
        })?;
        // Bridge the time between Explorer listing a file and the worker
        // pinning its identity. Later edits to the same file are fine on F5.
        if self.identity.get().is_none()
            && self.entry.regular_file
            && self.is_local()
            && (self.entry.size.is_some_and(|n| Some(n) != info.size)
                || self
                    .entry
                    .modified
                    .is_some_and(|t| Some(t) != info.modified))
        {
            return Err("Item changed since selection. Reopen the selection.".into());
        }
        if *self.identity.get_or_init(|| info.identity.clone()) != info.identity {
            return Err("Item replaced since preview. Reopen the selection.".into());
        }
        *error = None;
        Ok(self.info.get_or_init(|| info))
    }

    // Cache only definitive answers. An interrupted read or a transport error
    // must not permanently turn into "no metadata" on the next edit.
    fn read_provider(&self, need_date: bool, cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        let path = &self.entry.path;
        if cancelled() {
            return Err("Cancelled".into());
        }
        let photo = if portable::is_portable_path(path) {
            let bytes = portable::photo_header(path, INITIAL_HEADER)?;
            let mut photo = Photo::parse(&bytes);
            if !photo.sufficient(need_date)
                && bytes.len() == INITIAL_HEADER as usize
                && !cancelled()
            {
                photo = Photo::parse(&portable::photo_header(path, HEADER_LIMIT)?);
            }
            photo
        } else {
            let location = remote::RemoteLocation::from_provider(path)
                .ok_or("Remote location unavailable.")?;
            let length = self
                .info()?
                .size
                .ok_or("Image size unavailable.")?
                .min(HEADER_LIMIT as u64) as usize;
            remote::runtime()
                .block_on(remote_header(location, length, need_date, cancelled))
                .map_err(|e| format!("Could not read the remote image. {e}"))?
        };
        if cancelled() {
            return Err("Cancelled".into());
        }
        if need_date || photo.taken.is_some() {
            let _ = self.photo.set(photo.taken);
        }
        if !need_date || photo.dimensions.is_some() {
            let _ = self.dimensions.set(photo.dimensions);
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        self.image_dimensions(&|| false).ok().flatten()
    }

    pub fn image_dimensions(
        &self,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<(u32, u32)>, String> {
        if self.entry.is_directory_like() {
            return Ok(None);
        }
        if self.dimensions.get().is_none() && !self.is_local() {
            self.read_provider(false, cancelled)?;
        }
        Ok(*self.dimensions.get_or_init(|| {
            let path = &self.entry.path;
            if !fs::symlink_metadata(path).ok()?.is_file() {
                return None;
            }
            image::ImageReader::open(path)
                .ok()?
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()
        }))
    }

    pub fn checked_date(
        &self,
        source: DateSource,
        now: NaiveDateTime,
        utc: bool,
        cancelled: &dyn Fn() -> bool,
    ) -> Result<Option<NaiveDateTime>, String> {
        if source == DateSource::Taken
            && !self.entry.is_directory_like()
            && self.photo.get().is_none()
            && !self.is_local()
        {
            self.read_provider(true, cancelled)?;
        }
        if matches!(source, DateSource::Created | DateSource::Modified) {
            self.info()?;
        }
        Ok(self.date(source, now, utc))
    }

    pub fn date(&self, source: DateSource, now: NaiveDateTime, utc: bool) -> Option<NaiveDateTime> {
        let time = match source {
            DateSource::Now => {
                return if utc {
                    Local
                        .from_local_datetime(&now)
                        .earliest()
                        .map(|t| t.naive_utc())
                } else {
                    Some(now)
                };
            }
            DateSource::Taken => {
                return *self.photo.get_or_init(|| {
                    if self.entry.is_directory_like() {
                        return None;
                    }
                    photo_date(&self.entry)
                });
            }
            DateSource::Created => self.info().ok()?.created,
            DateSource::Modified => self.info().ok()?.modified,
        }?;
        let dt = DateTime::<Local>::from(time);
        Some(if utc {
            dt.naive_utc()
        } else {
            dt.naive_local()
        })
    }
}

pub(super) fn inspect(path: &Path, name: &str) -> Result<Info, String> {
    if remote::is_remote(path) {
        let attrs = remote::metadata(path)?;
        let modified = attrs.modified().ok();
        // SFTP v3 has no inode. Renaming a selected child can legitimately
        // change a directory's size and mtime during the same batch.
        let file_version = (!attrs.is_dir()).then_some((attrs.size, modified));
        let identity = format!(
            "SFTP:{:?}:{:?}:{:?}:{file_version:?}",
            attrs.permissions, attrs.uid, attrs.gid
        );
        return Ok(Info {
            identity,
            size: attrs.size,
            created: None,
            modified,
        });
    }
    if portable::is_portable_path(path) {
        let (identity, created, modified, size) = portable::rename_info(path, name)?;
        return Ok(Info {
            identity,
            size: Some(size),
            created,
            modified,
        });
    }
    if path.file_name().and_then(|n| n.to_str()) != Some(name) {
        return Err("The original name cannot be represented accurately.".into());
    }
    let m = fs::symlink_metadata(path).map_err(|e| e.to_string())?;
    let created = m.created().ok();
    let modified = m.modified().ok();
    #[cfg(windows)]
    let identity = {
        // NTFS can carry a vacated name's creation time over to the next
        // file renamed into it. Track the file across staging and undo by ID.
        let info = super::super::trash::windows_file_info(path).map_err(|e| e.to_string())?;
        format!(
            "{}:{}:{}",
            info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow
        )
    };
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}:{created:?}", m.dev(), m.ino())
    };
    Ok(Info {
        identity,
        size: Some(m.len()),
        created,
        modified,
    })
}

// Bound remote reads for EXIF and dimensions. If a header is incomplete,
// the rule can use its configured fallback for missing metadata.
const HEADER_LIMIT: u32 = 2 * 1024 * 1024;

const INITIAL_HEADER: u32 = 16 * 1024;

#[derive(Default)]
struct Photo {
    taken: Option<NaiveDateTime>,
    dimensions: Option<(u32, u32)>,
}

impl Photo {
    fn parse(bytes: &[u8]) -> Self {
        Self {
            taken: read_date(&mut Cursor::new(bytes)),
            dimensions: image::ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok()),
        }
    }
    fn sufficient(&self, need_date: bool) -> bool {
        if need_date {
            self.taken.is_some()
        } else {
            self.dimensions.is_some()
        }
    }
}

fn photo_date(entry: &FileEntry) -> Option<NaiveDateTime> {
    if !fs::symlink_metadata(&entry.path).ok()?.is_file() {
        return None;
    }
    let file = fs::File::open(&entry.path).ok()?;
    read_date(&mut BufReader::new(file))
}

fn read_date(input: &mut (impl io::BufRead + io::Seek)) -> Option<NaiveDateTime> {
    let mut reader = exif::Reader::new();
    reader.continue_on_error(true);
    let data = reader
        .read_from_container(input)
        .or_else(|e| e.distill_partial_result(|_| {}))
        .ok()?;
    let field = data.get_field(exif::Tag::DateTimeOriginal, exif::In::PRIMARY)?;
    let exif::Value::Ascii(raw) = &field.value else {
        return None;
    };
    NaiveDateTime::parse_from_str(
        std::str::from_utf8(raw.first()?).ok()?.trim(),
        "%Y:%m:%d %H:%M:%S",
    )
    .ok()
}

async fn remote_header(
    loc: remote::RemoteLocation,
    length: usize,
    need_date: bool,
    cancelled: &dyn Fn() -> bool,
) -> io::Result<Photo> {
    use russh_sftp::protocol::{FileAttributes, OpenFlags};
    let session = remote::session(&loc.site, 0).await?;
    let handle = session
        .raw
        .open(&loc.path, OpenFlags::READ, FileAttributes::empty())
        .await
        .map_err(remote::sftp_error)?
        .handle;
    let result = read_chunks(
        length,
        session.chunk_size,
        need_date,
        cancelled,
        |offset, count| {
            let session = &session;
            let handle = &handle;
            async move {
                session
                    .raw
                    .read(handle, offset, count)
                    .await
                    .map(|v| v.data)
                    .map_err(remote::sftp_error)
            }
        },
    )
    .await;
    let _ = session.raw.close(handle).await;
    result
}

// Probe at exponentially increasing boundaries, independently of the SFTP
// packet size. Always close the handle in the caller, including on cancellation.
async fn read_chunks<F: std::future::Future<Output = io::Result<Vec<u8>>>>(
    length: usize,
    packet: u32,
    need_date: bool,
    cancelled: &dyn Fn() -> bool,
    mut read: impl FnMut(u64, u32) -> F,
) -> io::Result<Photo> {
    let mut bytes = Vec::new();
    let mut end = length.min(INITIAL_HEADER as usize);
    loop {
        while bytes.len() < end {
            if cancelled() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let chunk = read(bytes.len() as u64, packet.min((end - bytes.len()) as u32)).await?;
            if chunk.is_empty() {
                return Ok(Photo::parse(&bytes));
            }
            bytes.extend_from_slice(&chunk);
        }
        if cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let photo = Photo::parse(&bytes);
        if end >= length || photo.sufficient(need_date) {
            return Ok(photo);
        }
        end = length.min(end * 4);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_recovers_from_failures_without_accepting_a_replaced_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("image.png");
        image::RgbImage::new(9, 7).save(&path).unwrap();
        let source = Source::new(FileEntry::from_path(path.clone()).unwrap());
        let moved = dir.path().join("moved.png");
        fs::rename(&path, &moved).unwrap();
        assert!(source.info().is_err());
        assert_eq!(source.dimensions(), None);
        fs::rename(&moved, &path).unwrap();
        let refreshed = source.refreshed();
        assert!(refreshed.info().is_ok());
        assert_eq!(refreshed.dimensions(), Some((9, 7)));
        fs::rename(&path, &moved).unwrap();
        fs::write(&path, "replacement").unwrap();
        assert!(refreshed.refreshed().info().is_err());
    }

    #[test]
    fn remote_header_stops_early_and_checks_every_packet() {
        let mut image = Cursor::new(Vec::new());
        image::RgbImage::new(24, 12)
            .write_to(&mut image, image::ImageFormat::Png)
            .unwrap();
        let mut bytes = image.into_inner();
        bytes.resize(HEADER_LIMIT as usize, 0);
        let calls = std::cell::Cell::new(0);
        let read = |offset: u64, count: u32| {
            calls.set(calls.get() + 1);
            let start = offset as usize;
            std::future::ready(Ok(bytes[start..start + count as usize].to_vec()))
        };
        let result =
            futures::executor::block_on(read_chunks(bytes.len(), 65536, false, &|| false, read))
                .unwrap();
        assert_eq!(result.dimensions, Some((24, 12)));
        assert_eq!(calls.get(), 1);
        calls.set(0);
        let result = futures::executor::block_on(read_chunks(
            bytes.len(),
            4096,
            true,
            &|| calls.get() == 2,
            read,
        ));
        assert_eq!(result.err().unwrap().kind(), io::ErrorKind::Interrupted);
        assert_eq!(calls.get(), 2);
    }

    #[test]
    fn capture_date_uses_the_exif_camera_clock() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("photo.tiff");
        let field = exif::Field {
            tag: exif::Tag::DateTimeOriginal,
            ifd_num: exif::In::PRIMARY,
            value: exif::Value::Ascii(vec![b"2021:06:18 23:05:47".to_vec()]),
        };
        let mut writer = exif::experimental::Writer::new();
        writer.push_field(&field);
        writer
            .write(&mut fs::File::create(&path).unwrap(), true)
            .unwrap();
        let file = FileEntry::from_path(path.clone()).unwrap();
        assert_eq!(
            photo_date(&file).unwrap().to_string(),
            "2021-06-18 23:05:47"
        );
        fs::write(path, b"no metadata").unwrap();
        assert_eq!(photo_date(&file), None);
    }
}
