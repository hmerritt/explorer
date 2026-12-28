use super::super::{entry::FileEntry, portable_devices as portable, remote_fs as remote};
use super::rules::DateSource;
use chrono::{DateTime, Local, NaiveDateTime, TimeZone};
use std::{
    fs,
    io::{self, BufReader, Cursor},
    path::Path,
    sync::OnceLock,
    time::SystemTime,
};

pub(super) struct Source {
    pub entry: FileEntry,
    info: OnceLock<Result<Info, String>>,
    photo: OnceLock<Option<NaiveDateTime>>,
    dimensions: OnceLock<Option<(u32, u32)>>,
}

pub(super) struct Info {
    pub identity: String,
    pub created: Option<SystemTime>,
    pub modified: Option<SystemTime>,
}

impl Source {
    pub fn new(entry: FileEntry) -> Self {
        Self {
            entry,
            info: OnceLock::new(),
            photo: OnceLock::new(),
            dimensions: OnceLock::new(),
        }
    }
    pub fn info(&self) -> Result<&Info, String> {
        self.info
            .get_or_init(|| inspect(&self.entry.path, &self.entry.name))
            .as_ref()
            .map_err(Clone::clone)
    }
    pub fn dimensions(&self) -> Option<(u32, u32)> {
        *self.dimensions.get_or_init(|| {
            if self.entry.is_directory_like() {
                return None;
            }
            let path = &self.entry.path;
            if remote::is_remote(path) || portable::is_portable_path(path) {
                return image::ImageReader::new(Cursor::new(provider_header(&self.entry)?))
                    .with_guessed_format()
                    .ok()?
                    .into_dimensions()
                    .ok();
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
            DateSource::Taken => return *self.photo.get_or_init(|| photo_date(&self.entry)),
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
            created: None,
            modified,
        });
    }
    if portable::is_portable_path(path) {
        let (identity, created, modified) = portable::rename_info(path, name)?;
        return Ok(Info {
            identity,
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
        created,
        modified,
    })
}

// Bound remote reads for EXIF and dimensions. If a header is incomplete,
// the rule can use its configured fallback for missing metadata.
const HEADER_LIMIT: u32 = 2 * 1024 * 1024;

fn provider_header(entry: &FileEntry) -> Option<Vec<u8>> {
    let path = &entry.path;
    if portable::is_portable_path(path) {
        return portable::photo_header(path, HEADER_LIMIT).ok();
    }
    let location = remote::RemoteLocation::from_provider(path)?;
    let length = entry.size?.min(HEADER_LIMIT as u64) as usize;
    remote::runtime()
        .block_on(remote_header(location, length))
        .ok()
}

fn photo_date(entry: &FileEntry) -> Option<NaiveDateTime> {
    if entry.is_directory_like() {
        return None;
    }
    let path = &entry.path;
    let mut reader = exif::Reader::new();
    reader.continue_on_error(true);
    let data = if remote::is_remote(path) || portable::is_portable_path(path) {
        reader.read_from_container(&mut Cursor::new(provider_header(entry)?))
    } else {
        let meta = fs::symlink_metadata(path).ok()?;
        if !meta.is_file() {
            return None;
        }
        let file = fs::File::open(path).ok()?;
        reader.read_from_container(&mut BufReader::new(file))
    }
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
