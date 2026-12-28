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
    provider_photo: OnceLock<Photo>,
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
            provider_photo: OnceLock::new(),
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

    // EXIF and dimensions share a single bounded provider read. Only the
    // extracted values are retained, never the image bytes.
    fn provider_photo(&self) -> Option<&Photo> {
        let path = &self.entry.path;
        if !remote::is_remote(path) && !portable::is_portable_path(path) {
            return None;
        }
        Some(self.provider_photo.get_or_init(|| {
            let Some(bytes) = provider_header(self) else {
                return Photo::default();
            };
            let taken = read_date(&mut Cursor::new(&bytes));
            let dimensions = image::ImageReader::new(Cursor::new(bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok());
            Photo { taken, dimensions }
        }))
    }

    pub fn dimensions(&self) -> Option<(u32, u32)> {
        *self.dimensions.get_or_init(|| {
            if self.entry.is_directory_like() {
                return None;
            }
            let path = &self.entry.path;
            if let Some(photo) = self.provider_photo() {
                return photo.dimensions;
            }
            if !fs::symlink_metadata(path).ok()?.is_file() {
                return None;
            }
            image::ImageReader::open(path)
                .ok()?
                .with_guessed_format()
                .ok()?
                .into_dimensions()
                .ok()
        })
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
                    if let Some(photo) = self.provider_photo() {
                        return photo.taken;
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
    let identity = super::super::trash::fingerprint(path).map_err(|e| e.to_string())?;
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

fn provider_header(source: &Source) -> Option<Vec<u8>> {
    let path = &source.entry.path;
    if portable::is_portable_path(path) {
        return portable::photo_header(path, HEADER_LIMIT).ok();
    }
    let location = remote::RemoteLocation::from_provider(path)?;
    let length = source.size()?.min(HEADER_LIMIT as u64) as usize;
    remote::runtime()
        .block_on(remote_header(location, length))
        .ok()
}

#[derive(Default)]
struct Photo {
    taken: Option<NaiveDateTime>,
    dimensions: Option<(u32, u32)>,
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

async fn remote_header(loc: remote::RemoteLocation, length: usize) -> io::Result<Vec<u8>> {
    use russh_sftp::protocol::{FileAttributes, OpenFlags};
    let session = remote::session(&loc.site, 0).await?;
    let handle = session
        .raw
        .open(&loc.path, OpenFlags::READ, FileAttributes::empty())
        .await
        .map_err(remote::sftp_error)?
        .handle;
    let result = async {
        let mut data = Vec::new();
        while data.len() < length {
            let count = session.chunk_size.min((length - data.len()) as u32);
            let chunk = session
                .raw
                .read(&handle, data.len() as u64, count)
                .await
                .map_err(remote::sftp_error)?
                .data;
            if chunk.is_empty() {
                break;
            }
            data.extend_from_slice(&chunk);
        }
        Ok(data)
    }
    .await;
    let _ = session.raw.close(handle).await;
    result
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
