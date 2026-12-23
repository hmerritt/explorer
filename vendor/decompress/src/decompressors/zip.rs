use std::{
    collections::HashSet,
    fs::File,
    io::{self, BufReader},
    path::{Path, PathBuf},
};

use lazy_static::lazy_static;
use regex::Regex;
use zip::ZipArchive;

#[cfg(unix)]
use crate::decompressors::utils::normalize_mode;
use crate::{DecompressError, Decompression, Decompressor, ExtractOpts, Listing, ObserveEvent};

lazy_static! {
    static ref RE: Regex = Regex::new(r"(?i)\.zip$").unwrap();
}

fn build_archive(archive: &Path) -> Result<ZipArchive<BufReader<File>>, DecompressError> {
    let rdr = ZipArchive::new(BufReader::new(File::open(archive)?))
        .map_err(|err| DecompressError::Error(err.to_string()))?;

    Ok(rdr)
}

fn entry_path(file: &zip::read::ZipFile<'_, impl io::Read>) -> Result<PathBuf, DecompressError> {
    // zip 8 strips leading roots and drive prefixes in enclosed_name(). Reject
    // them before normalization, as the previous reader did.
    let name = file.name();
    if name.starts_with(['/', '\\'])
        || matches!(name.as_bytes(), [drive, b':', ..] if drive.is_ascii_alphabetic())
    {
        return Err(DecompressError::Error("Invalid file path".to_string()));
    }
    file.enclosed_name()
        .ok_or_else(|| DecompressError::Error("Invalid file path".to_string()))
}

#[derive(Default)]
pub struct Zip {
    re: Option<Regex>,
}
impl Zip {
    #[must_use]
    pub fn new(re: Option<Regex>) -> Self {
        Self { re }
    }
    #[must_use]
    pub fn build(re: Option<Regex>) -> Box<Self> {
        Box::new(Self::new(re))
    }
}

impl Decompressor for Zip {
    fn test_mimetype(&self, archive: &str) -> bool {
        archive == "application/zip"
    }

    fn test(&self, archive: &Path) -> bool {
        archive
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .map_or(false, |f| self.re.as_ref().unwrap_or(&*RE).is_match(f))
    }

    fn list(&self, archive: &Path) -> Result<Listing, DecompressError> {
        let mut rdr = build_archive(archive)?;
        let mut entries = vec![];
        for i in 0..rdr.len() {
            let file = rdr
                .by_index(i)
                .map_err(|err| DecompressError::Error(err.to_string()))?;
            let mut filepath = entry_path(&file)?;
            // Listing uses the trailing separator to distinguish empty folders.
            if file.is_dir() {
                filepath.push("");
            }
            entries.push(filepath);
        }
        Ok(Listing { id: "zip", entries })
    }

    fn decompress(
        &self,
        archive: &Path,
        to: &Path,
        opts: &ExtractOpts,
    ) -> Result<Decompression, DecompressError> {
        use std::fs;

        let mut files = vec![];
        let mut prepared_parents = HashSet::new();
        let mut rdr = build_archive(archive)?;
        if !to.exists() {
            fs::create_dir_all(to)?;
        }

        for i in 0..rdr.len() {
            let mut file = rdr
                .by_index(i)
                .map_err(|err| DecompressError::Error(err.to_string()))?;
            let filepath = entry_path(&file)?;

            // strip prefixed components. this can be 0 parts, in which case strip does not happen.
            // it's done for when archives contain an enclosing folder
            let filepath = filepath.components().skip(opts.strip).collect::<PathBuf>();

            // because we potentially stripped a component, we may have an empty path, in which case
            // the joined target will be identical to the target folder
            // we take this approach to avoid hardcoding a check against empty ""
            let outpath = to.join(filepath);
            if outpath == to {
                continue;
            }

            if !(opts.filter)(outpath.as_path()) {
                continue;
            }

            let outpath = (opts.map)(outpath.as_path());
            opts.observer.observe(ObserveEvent::EntryStart {
                path: &outpath,
                is_directory: file.is_dir(),
            });

            if file.is_dir() {
                fs::create_dir_all(&outpath)?;
                opts.observer.observe(ObserveEvent::DirectoryCreate);
                opts.observer.observe(ObserveEvent::EntryComplete {
                    path: &outpath,
                    bytes: 0,
                    is_directory: true,
                });
            } else {
                if let Some(p) = outpath.parent() {
                    if prepared_parents.insert(p.to_path_buf()) {
                        fs::create_dir_all(p)?;
                        opts.observer.observe(ObserveEvent::DirectoryCreate);
                    }
                }
                let mut outfile = fs::File::create(&outpath)?;
                opts.observer.observe(ObserveEvent::FileCreate);
                let started = std::time::Instant::now();
                let bytes = io::copy(&mut file, &mut outfile)?;
                opts.observer.observe(ObserveEvent::OutputWrite {
                    bytes,
                    elapsed: started.elapsed(),
                });
                opts.observer.observe(ObserveEvent::EntryComplete {
                    path: &outpath,
                    bytes,
                    is_directory: false,
                });
                if opts.collect_output_paths {
                    files.push(outpath.to_string_lossy().to_string());
                }
            }
            // Get and Set permissions
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Some(mode) = file.unix_mode() {
                    let mode = normalize_mode(mode);
                    fs::set_permissions(&outpath, fs::Permissions::from_mode(mode))?;
                    opts.observer.observe(ObserveEvent::MetadataOperation);
                }
            }
        }
        Ok(Decompression { id: "zip", files })
    }
}
