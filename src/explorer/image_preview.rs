use std::{
    fs::{self, File},
    io::{self, BufReader, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use super::thumbnail_io::{BufferedSource, SourceReader, SourceReads, pool};
use gpui::RenderImage;
#[cfg(any(test, feature = "benchmarks"))]
use image::ImageEncoder;
use image::{ImageDecoder, ImageReader};
#[cfg(test)]
use std::time::UNIX_EPOCH;

use crate::explorer::image_resize::{dimensions_for_longest_side, resize_dynamic_to_rgba};

#[cfg(any(test, feature = "benchmarks"))]
const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const TIFF_LITTLE_ENDIAN_SIGNATURE: &[u8] = b"II*\x00";
const TIFF_BIG_ENDIAN_SIGNATURE: &[u8] = b"MM\x00*";
const BIG_TIFF_LITTLE_ENDIAN_SIGNATURE: &[u8] = b"II+\x00";
const BIG_TIFF_BIG_ENDIAN_SIGNATURE: &[u8] = b"MM\x00+";
const TIFF_REDUCED_IMAGE_SUBFILE_BIT: u32 = 1;
const TIFF_OLD_REDUCED_IMAGE_SUBFILE_TYPE: u16 = 2;
const TIFF_ASPECT_RATIO_TOLERANCE: f64 = 0.05;
const TIFF_SPARSE_ROW_MIN_BYTES: usize = 8 * 1024 * 1024;
const TIFF_SPARSE_ROW_READ_RATIO: usize = 8;
#[cfg(test)]
const SVG_IMAGE_RASTER_LONGEST_SIDE: u32 = 500;

macro_rules! thumbnail_stages {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, Debug, Eq, PartialEq)]
        #[repr(usize)]
        pub(super) enum ThumbnailStage { $($variant),+ }

        impl ThumbnailStage {
            pub(super) const ALL: [Self; Self::COUNT] = [$(Self::$variant),+];
            pub(super) const COUNT: usize = [$(stringify!($variant)),+].len();
            pub(super) const fn name(self) -> &'static str {
                const NAMES: [&str; ThumbnailStage::COUNT] = [$($name),+];
                NAMES[self as usize]
            }
        }
    };
}

thumbnail_stages! {
    QueueWait => "queue_wait",
    WriterQueue => "writer_queue",
    CacheRead => "cache_read",
    CacheDecode => "cache_decode",
    CacheEncode => "cache_encode",
    CacheWrite => "cache_write",
    ManifestFlush => "manifest_flush",
    Extract => "extract",
    EmbeddedThumbnailScan => "embedded_thumbnail_scan",
    EmbeddedThumbnailDecode => "embedded_thumbnail_decode",
    SourceRead => "source_read",
    FormatDetect => "format_detect",
    RasterDecode => "raster_decode",
    RgbaConvert => "rgba_convert",
    TiffIfdScan => "tiff_ifd_scan",
    TiffRawSample => "tiff_raw_sample",
    TiffChunkDecode => "tiff_chunk_decode",
    TiffChunkSample => "tiff_chunk_sample",
    SvgParse => "svg_parse",
    SvgRender => "svg_render",
    SvgUnpremultiply => "svg_unpremultiply",
    ResizeCanvas => "resize_canvas",
    PngEncode => "png_encode",
    RenderPrepare => "render_prepare",
    Commit => "commit",
    RequestTotal => "request_total",
}

#[derive(Clone, Debug)]
pub(super) struct PropertyImagePreview {
    pub(super) image: Arc<RenderImage>,
    pub(super) width: u32,
    pub(super) height: u32,
    pub(super) animated_source: Option<AnimatedImageSource>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct AnimatedImageSource {
    pub(super) path: PathBuf,
    pub(super) cache_key: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ImageThumbnailExtractionTimings {
    stages: [Option<Duration>; ThumbnailStage::COUNT],
    pub(super) source_dimensions: Option<(u32, u32)>,
    pub(super) strategy: &'static str,
    pub(super) reads: SourceReads,
    pub(super) chunks_decoded: u64,
}

impl Default for ImageThumbnailExtractionTimings {
    fn default() -> Self {
        Self {
            stages: [None; ThumbnailStage::COUNT],
            source_dimensions: None,
            strategy: "none",
            reads: SourceReads::default(),
            chunks_decoded: 0,
        }
    }
}

impl ImageThumbnailExtractionTimings {
    pub(super) fn get(&self, stage: ThumbnailStage) -> Option<Duration> {
        self.stages[stage as usize]
    }

    pub(super) fn stages(&self) -> impl Iterator<Item = (ThumbnailStage, Option<Duration>)> + '_ {
        ThumbnailStage::ALL
            .into_iter()
            .map(|stage| (stage, self.get(stage)))
    }

    pub(super) fn record(&mut self, stage: ThumbnailStage, elapsed: Duration) {
        self.stages[stage as usize] = Some(elapsed);
    }

    pub(super) fn set(&mut self, stage: ThumbnailStage, elapsed: Option<Duration>) {
        self.stages[stage as usize] = elapsed;
    }

    fn finish(&mut self, stage: ThumbnailStage, started: Option<Instant>) {
        if let Some(started) = started {
            self.stages[stage as usize] = Some(started.elapsed());
        }
    }

    fn add(&mut self, stage: ThumbnailStage, started: Option<Instant>) {
        if let Some(started) = started {
            let slot = &mut self.stages[stage as usize];
            *slot = Some(slot.unwrap_or_default() + started.elapsed());
        }
    }
}

#[cfg(any(test, feature = "benchmarks"))]
#[cfg_attr(all(feature = "benchmarks", not(test)), allow(dead_code))]
pub(super) struct TimedImageThumbnailPng {
    pub(super) result: Result<Vec<u8>, String>,
    pub(super) timings: ImageThumbnailExtractionTimings,
}

pub(super) struct TimedImageThumbnailRgba {
    pub(super) result: Result<image::RgbaImage, String>,
    pub(super) timings: ImageThumbnailExtractionTimings,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct ThumbnailSpec {
    pub(super) longest_side: u32,
    grid: bool,
}

impl ThumbnailSpec {
    pub(super) const fn standard(longest_side: u32) -> Self {
        Self {
            longest_side,
            grid: true,
        }
    }

    pub(super) const fn hover(longest_side: u32) -> Self {
        Self {
            longest_side,
            grid: false,
        }
    }
}

pub(super) fn path_may_have_image_preview(path: &Path) -> bool {
    let Some(extension) = path
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| extension.to_ascii_lowercase())
    else {
        return mime_guess::from_path(path)
            .first_raw()
            .is_some_and(|mime| mime.starts_with("image/"));
    };

    extension == "svg"
        || image::ImageFormat::from_extension(&extension).is_some()
        || mime_guess::from_path(path)
            .first_raw()
            .is_some_and(|mime| mime.starts_with("image/"))
}

#[cfg(test)]
pub(super) fn load_property_image_preview(path: &Path) -> Result<PropertyImagePreview, String> {
    let image = load_image_rgba(path, SVG_IMAGE_RASTER_LONGEST_SIDE)?;
    property_image_preview_from_rgba(image, property_animated_gif_source(path))
}

pub(super) fn path_may_have_animated_gif_preview(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("gif"))
}

pub(super) fn animated_gif_source_for_path(
    path: &Path,
    cache_key: String,
) -> Option<AnimatedImageSource> {
    path_may_have_animated_gif_preview(path).then(|| AnimatedImageSource {
        path: path.to_path_buf(),
        cache_key,
    })
}

#[cfg(test)]
pub(super) fn hover_image_preview_dimensions(
    path: &Path,
    longest_side: u32,
) -> Result<(u32, u32), String> {
    if longest_side == 0 {
        return Err("Image preview target has no dimensions.".to_owned());
    }

    if path_is_svg(path) {
        let bytes = fs::read(path).map_err(|error| format!("Failed to read SVG file: {error}"))?;
        let tree = crate::image_viewer::parse_svg(&bytes)
            .map_err(|error| format!("Failed to parse SVG: {error}"))?;
        let size = tree.size();
        return svg_raster_dimensions(size.width(), size.height(), longest_side)
            .ok_or_else(|| "SVG has no renderable dimensions.".to_owned());
    }

    let (width, height) = image::image_dimensions(path)
        .map_err(|error| format!("Failed to read image dimensions: {error}"))?;
    dimensions_for_longest_side(width, height, longest_side)
        .ok_or_else(|| "Image has no dimensions.".to_owned())
}

#[cfg(test)]
pub(super) fn load_image_thumbnail_png(path: &Path, size: u32) -> Result<Vec<u8>, String> {
    let cancel = AtomicBool::new(false);
    load_image_thumbnail_png_with_cancel(path, size, &cancel)
}

#[cfg(test)]
pub(super) fn load_image_thumbnail_png_with_cancel(
    path: &Path,
    size: u32,
    cancel: &AtomicBool,
) -> Result<Vec<u8>, String> {
    load_image_thumbnail_png_with_cancel_timed(path, size, cancel, false).result
}

#[cfg(any(test, feature = "benchmarks"))]
pub(super) fn load_image_thumbnail_png_with_cancel_timed(
    path: &Path,
    size: u32,
    cancel: &AtomicBool,
    timings_enabled: bool,
) -> TimedImageThumbnailPng {
    load_thumbnail_png_with_cancel_timed(
        path,
        ThumbnailSpec::standard(size),
        cancel,
        timings_enabled,
    )
}

#[cfg(any(test, feature = "benchmarks"))]
fn load_thumbnail_png_with_cancel_timed(
    path: &Path,
    spec: ThumbnailSpec,
    cancel: &AtomicBool,
    timings_enabled: bool,
) -> TimedImageThumbnailPng {
    let loaded = load_thumbnail_rgba_with_cancel_timed(path, spec, cancel, timings_enabled);
    let mut timings = loaded.timings;
    let result = loaded.result.and_then(|image| {
        check_image_cancelled(cancel)?;
        let started = thumbnail_timing_started(timings_enabled);
        let bytes = encode_rgba_png_bytes(image.as_raw(), image.width(), image.height())
            .ok_or_else(|| "Failed to encode image thumbnail.".to_owned());
        timings.finish(ThumbnailStage::PngEncode, started);
        bytes
    });
    TimedImageThumbnailPng { result, timings }
}

pub(super) fn load_thumbnail_rgba_with_cancel_timed(
    path: &Path,
    spec: ThumbnailSpec,
    cancel: &AtomicBool,
    timings_enabled: bool,
) -> TimedImageThumbnailRgba {
    let mut timings = ImageThumbnailExtractionTimings::default();
    let result = pool().install(|| {
        if spec.longest_side == 0 {
            return Err("Thumbnail target has no dimensions.".to_owned());
        }
        check_image_cancelled(cancel)?;
        let image = if path_is_svg(path) {
            load_svg_rgba_with_cancel_timed(
                path,
                spec.longest_side,
                cancel,
                timings_enabled,
                &mut timings,
            )
        } else {
            load_raster_thumbnail_rgba_with_cancel_timed(
                path,
                spec,
                cancel,
                timings_enabled,
                &mut timings,
            )
        }?;
        check_image_cancelled(cancel)?;
        Ok(image)
    });
    TimedImageThumbnailRgba { result, timings }
}

#[cfg(test)]
pub(super) fn load_hover_image_preview_png_with_cancel_timed(
    path: &Path,
    size: u32,
    cancel: &AtomicBool,
    timings_enabled: bool,
) -> TimedImageThumbnailPng {
    load_thumbnail_png_with_cancel_timed(path, ThumbnailSpec::hover(size), cancel, timings_enabled)
}

#[cfg(test)]
fn load_image_rgba(path: &Path, svg_longest_side: u32) -> Result<image::RgbaImage, String> {
    let cancel = AtomicBool::new(false);
    load_image_rgba_with_cancel(path, svg_longest_side, &cancel)
}

#[cfg(test)]
fn load_image_rgba_with_cancel(
    path: &Path,
    svg_longest_side: u32,
    cancel: &AtomicBool,
) -> Result<image::RgbaImage, String> {
    let mut timings = ImageThumbnailExtractionTimings::default();
    load_image_rgba_with_cancel_timed(path, svg_longest_side, cancel, false, &mut timings)
}

#[cfg(test)]
fn load_image_rgba_with_cancel_timed(
    path: &Path,
    svg_longest_side: u32,
    cancel: &AtomicBool,
    timings_enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<image::RgbaImage, String> {
    check_image_cancelled(cancel)?;
    if path_is_svg(path) {
        return load_svg_rgba_with_cancel_timed(
            path,
            svg_longest_side,
            cancel,
            timings_enabled,
            timings,
        );
    }

    let read_started = thumbnail_timing_started(timings_enabled);
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            timings.finish(ThumbnailStage::SourceRead, read_started);
            return Err(format!("Failed to read image file: {error}"));
        }
    };
    timings.finish(ThumbnailStage::SourceRead, read_started);
    check_image_cancelled(cancel)?;
    let format_started = thumbnail_timing_started(timings_enabled);
    let format = image::guess_format(&bytes).or_else(|_| image::ImageFormat::from_path(path));
    timings.finish(ThumbnailStage::FormatDetect, format_started);
    let format = format.map_err(|error| format!("Unsupported image format: {error}"))?;
    check_image_cancelled(cancel)?;
    let decode_started = thumbnail_timing_started(timings_enabled);
    let image = image::load_from_memory_with_format(&bytes, format);
    timings.finish(ThumbnailStage::RasterDecode, decode_started);
    let image = image.map_err(|error| format!("Failed to decode image: {error}"))?;
    check_image_cancelled(cancel)?;
    let rgba_started = thumbnail_timing_started(timings_enabled);
    let image = image.into_rgba8();
    timings.finish(ThumbnailStage::RgbaConvert, rgba_started);
    Ok(image)
}

fn load_raster_thumbnail_rgba_with_cancel_timed(
    path: &Path,
    spec: ThumbnailSpec,
    cancel: &AtomicBool,
    enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<image::RgbaImage, String> {
    let size = spec.longest_side;
    let mut reads = SourceReads::default();
    let started = thumbnail_timing_started(enabled);
    let file = File::open(path).map_err(|error| format!("Failed to read image: {error}"))?;
    timings.finish(ThumbnailStage::SourceRead, started);
    let mut reader = BufferedSource::new(SourceReader {
        inner: file,
        cancel,
        reads: enabled.then_some(&mut reads),
        offset: 0,
    });
    let result = (|| {
        let started = thumbnail_timing_started(enabled);
        let format = ImageReader::new(&mut reader)
            .with_guessed_format()
            .map_err(|error| error.to_string())?
            .format()
            .or_else(|| image::ImageFormat::from_path(path).ok())
            .ok_or_else(|| "Unsupported image format.".to_owned())?;
        reader.rewind().map_err(|error| error.to_string())?;
        timings.finish(ThumbnailStage::FormatDetect, started);
        if format == image::ImageFormat::Tiff {
            if spec.grid && size <= 128 {
                if let Some(image) =
                    direct_tiff_preview(&mut reader, size, cancel, enabled, timings)
                {
                    return Ok(image);
                }
                check_image_cancelled(cancel)?;
                // The TIFF root reader below rewinds even on a failed probe.
            }
            match load_tiff_thumbnail_rgba_with_cancel_timed(
                path,
                &mut reader,
                size,
                cancel,
                enabled,
                timings,
            ) {
                Ok(image) => return Ok(image),
                Err(TiffFastThumbnailError::Cancelled) => {
                    return Err("Image thumbnail loading was cancelled.".to_owned());
                }
                Err(TiffFastThumbnailError::Unsupported) => {}
            }
            reader.rewind().map_err(|error| error.to_string())?;
        }
        if format == image::ImageFormat::Jpeg {
            if let Some(image) = load_embedded_jpeg_thumbnail_rgba_with_cancel_timed(
                &mut reader,
                size,
                cancel,
                enabled,
                timings,
            )? {
                return Ok(image);
            }
            reader.rewind().map_err(|error| error.to_string())?;
        }
        check_image_cancelled(cancel)?;
        let started = thumbnail_timing_started(enabled);
        let mut decoder = ImageReader::with_format(reader, format)
            .into_decoder()
            .map_err(|e| e.to_string())?;
        timings.source_dimensions = Some(decoder.dimensions());
        let orientation = decoder
            .orientation()
            .unwrap_or(image::metadata::Orientation::NoTransforms);
        let mut image = image::DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
        image.apply_orientation(orientation);
        timings.strategy = "raster";
        timings.finish(ThumbnailStage::RasterDecode, started);
        check_image_cancelled(cancel)?;
        let started = thumbnail_timing_started(enabled);
        let image = resize_dynamic_to_rgba(image, size);
        timings.finish(ThumbnailStage::ResizeCanvas, started);
        image
    })();
    timings.reads.merge(reads);
    result
}

#[derive(Debug)]
enum TiffFastThumbnailError {
    Unsupported,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum TiffPixelKind {
    Gray,
    Rgb,
    Rgba,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TiffPixelLayout {
    kind: TiffPixelKind,
    samples: usize,
    bit_depth: u8,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TiffImageMetadata {
    width: u32,
    height: u32,
    layout: TiffPixelLayout,
    white_is_zero: bool,
}

struct TiffDecodedChunk<'a> {
    width: u32,
    height: u32,
    pixels: &'a tiff::decoder::DecodingResult,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct TiffImageCandidate {
    ifd_offset: u64,
    dimensions: (u32, u32),
    reduced: bool,
}

struct TiffRootReader<R> {
    inner: R,
    position: u64,
    patch_start: u64,
    patch: [u8; 8],
    patch_len: usize,
}

impl<R: Read + Seek> TiffRootReader<R> {
    fn new(mut inner: R, root_ifd_offset: Option<u64>) -> io::Result<Self> {
        let mut patch_start = 0;
        let mut patch = [0u8; 8];
        let mut patch_len = 0;

        if let Some(root_ifd_offset) = root_ifd_offset {
            inner.seek(SeekFrom::Start(0))?;
            let mut signature = [0u8; 4];
            inner.read_exact(&mut signature)?;
            match signature.as_slice() {
                TIFF_LITTLE_ENDIAN_SIGNATURE => {
                    patch_start = 4;
                    patch_len = 4;
                    patch[..4].copy_from_slice(
                        &u32::try_from(root_ifd_offset)
                            .map_err(|_| {
                                io::Error::new(
                                    io::ErrorKind::InvalidInput,
                                    "classic TIFF IFD offset exceeds 32 bits",
                                )
                            })?
                            .to_le_bytes(),
                    );
                }
                TIFF_BIG_ENDIAN_SIGNATURE => {
                    patch_start = 4;
                    patch_len = 4;
                    patch[..4].copy_from_slice(
                        &u32::try_from(root_ifd_offset)
                            .map_err(|_| {
                                io::Error::new(
                                    io::ErrorKind::InvalidInput,
                                    "classic TIFF IFD offset exceeds 32 bits",
                                )
                            })?
                            .to_be_bytes(),
                    );
                }
                BIG_TIFF_LITTLE_ENDIAN_SIGNATURE => {
                    patch_start = 8;
                    patch_len = 8;
                    patch.copy_from_slice(&root_ifd_offset.to_le_bytes());
                }
                BIG_TIFF_BIG_ENDIAN_SIGNATURE => {
                    patch_start = 8;
                    patch_len = 8;
                    patch.copy_from_slice(&root_ifd_offset.to_be_bytes());
                }
                _ => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "TIFF signature not found",
                    ));
                }
            }
        }

        inner.seek(SeekFrom::Start(0))?;
        Ok(Self {
            inner,
            position: 0,
            patch_start,
            patch,
            patch_len,
        })
    }
}

impl<R: Read + Seek> Read for TiffRootReader<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read_start = self.position;
        let read = self.inner.read(buffer)?;
        let read_end = read_start.saturating_add(read as u64);
        let patch_end = self.patch_start.saturating_add(self.patch_len as u64);
        let overlap_start = read_start.max(self.patch_start);
        let overlap_end = read_end.min(patch_end);
        if overlap_start < overlap_end {
            let destination_start = (overlap_start - read_start) as usize;
            let source_start = (overlap_start - self.patch_start) as usize;
            let overlap_len = (overlap_end - overlap_start) as usize;
            buffer[destination_start..destination_start + overlap_len]
                .copy_from_slice(&self.patch[source_start..source_start + overlap_len]);
        }
        self.position = read_end;
        Ok(read)
    }
}

impl<R: Read + Seek> Seek for TiffRootReader<R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.position = self.inner.seek(position)?;
        Ok(self.position)
    }
}

struct TiffSamplePlan {
    output_width: u32,
    output_height: u32,
    source_xs: Vec<u32>,
    source_ys: Vec<u32>,
}

impl TiffSamplePlan {
    fn new(
        metadata: TiffImageMetadata,
        thumbnail_longest_side: u32,
    ) -> Result<Self, TiffFastThumbnailError> {
        let (output_width, output_height) =
            dimensions_for_longest_side(metadata.width, metadata.height, thumbnail_longest_side)
                .ok_or(TiffFastThumbnailError::Unsupported)?;
        Ok(Self {
            output_width,
            output_height,
            source_xs: tiff_sampled_source_pixels(output_width, metadata.width),
            source_ys: tiff_sampled_source_pixels(output_height, metadata.height),
        })
    }

    fn source_x_offsets(&self, pixel_bytes: usize) -> Vec<usize> {
        self.source_xs
            .iter()
            .map(|source_x| *source_x as usize * pixel_bytes)
            .collect()
    }
}

/// Photoshop commonly puts the strip tables beside the preview, far from the
/// first IFD. Inspect only the bytes already read during format detection.
/// Unusual layouts go through the full TIFF reader below.
struct TiffPreviewLocation {
    dimensions: (u32, u32),
    offset: u64,
    length: usize,
}

fn tiff_preview_location(header: &[u8]) -> Option<TiffPreviewLocation> {
    let (short, long): (fn([u8; 2]) -> u16, fn([u8; 4]) -> u32) = match header.get(..4)? {
        TIFF_LITTLE_ENDIAN_SIGNATURE => (u16::from_le_bytes, u32::from_le_bytes),
        TIFF_BIG_ENDIAN_SIGNATURE => (u16::from_be_bytes, u32::from_be_bytes),
        _ => return None,
    };
    let start = long(header.get(4..8)?.try_into().ok()?) as usize;
    if start < 8 {
        return None;
    }
    let ifd = header.get(start..)?;
    let count = usize::from(short(ifd.get(..2)?.try_into().ok()?));
    let entries = ifd.get(2..2 + count * 12)?;
    let mut dimensions = [0, 0];
    let mut resource = None;
    // Photoshop can write tags out of order. Reject ambiguous duplicates
    // of the fields we use, regardless of unrelated private tags.
    let mut seen = 0u8;
    for entry in entries.chunks_exact(12) {
        let tag = short([entry[0], entry[1]]);
        let bit = match tag {
            256 => 1,
            257 => 2,
            274 => 4,
            34377 => 8,
            _ => continue,
        };
        if seen & bit != 0 {
            return None;
        }
        seen |= bit;
        let kind = short([entry[2], entry[3]]);
        let count = long(entry[4..8].try_into().ok()?);
        let value = long(entry[8..12].try_into().ok()?);
        match tag {
            256 | 257 | 274 => {
                let scalar = match (kind, count) {
                    (3, 1) => u32::from(short([entry[8], entry[9]])),
                    (4, 1) => value,
                    _ => return None,
                };
                if tag == 274 {
                    if scalar != 1 {
                        return None;
                    }
                } else {
                    dimensions[usize::from(tag - 256)] = scalar;
                }
            }
            34377 if kind == 1 && (40..=1_048_576).contains(&count) => {
                value.checked_add(count)?;
                resource = Some((u64::from(value), count as usize));
            }
            _ => {}
        }
    }
    let (offset, length) = resource?;
    if dimensions.contains(&0) || offset < (start + 2 + entries.len() + 4) as u64 {
        return None;
    }
    Some(TiffPreviewLocation {
        dimensions: dimensions.into(),
        offset,
        length,
    })
}

fn direct_tiff_preview<R: io::BufRead + Seek>(
    reader: &mut R,
    size: u32,
    cancel: &AtomicBool,
    enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Option<image::RgbaImage> {
    let started = thumbnail_timing_started(enabled);
    let location = tiff_preview_location(reader.fill_buf().ok()?)?;
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    reader.seek(SeekFrom::Start(location.offset)).ok()?;
    let mut resource = vec![0; location.length];
    reader.read_exact(&mut resource).ok()?;
    let (jpeg, bgr) = photoshop_thumbnail(&resource)?;
    timings.finish(ThumbnailStage::TiffIfdScan, started);
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let image = decode_embedded_preview(jpeg, location.dimensions, size, bgr, enabled, timings)?;
    timings.source_dimensions = Some(location.dimensions);
    Some(image)
}

fn load_tiff_thumbnail_rgba_with_cancel_timed<R: Read + Seek>(
    path: &Path,
    reader: &mut R,
    size: u32,
    cancel: &AtomicBool,
    enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<image::RgbaImage, TiffFastThumbnailError> {
    check_tiff_cancelled(cancel)?;
    let started = thumbnail_timing_started(enabled);
    let root =
        TiffRootReader::new(reader, None).map_err(|_| TiffFastThumbnailError::Unsupported)?;
    let mut scanner =
        tiff::decoder::Decoder::new(root).map_err(|_| TiffFastThumbnailError::Unsupported)?;
    let primary = scanner
        .dimensions()
        .map_err(|_| TiffFastThumbnailError::Unsupported)?;
    timings.source_dimensions = Some(primary);
    // The generic decoder handles transformations. Do not silently return an
    // unrotated sparse sample or transform an already-oriented embedded preview.
    if scanner
        .find_tag_unsigned::<u16>(tiff::tags::Tag::Orientation)
        .ok()
        .flatten()
        .unwrap_or(1)
        != 1
    {
        return Err(TiffFastThumbnailError::Unsupported);
    }
    if let Ok(Some(value)) = scanner.find_tag(tiff::tags::Tag::Unknown(34377)) {
        if let Ok(resource) = value.into_u8_vec() {
            if let Some((jpeg, bgr)) = photoshop_thumbnail(&resource) {
                if let Some(image) =
                    decode_embedded_preview(jpeg, primary, size, bgr, enabled, timings)
                {
                    timings.finish(ThumbnailStage::TiffIfdScan, started);
                    return Ok(image);
                }
            }
        }
    }
    let candidates = tiff_image_candidates(&mut scanner, size, cancel)?;
    timings.finish(ThumbnailStage::TiffIfdScan, started);
    for candidate in candidates {
        check_tiff_cancelled(cancel)?;
        let result = if scanner.ifd_pointer().map(|p| p.0) == Some(candidate.ifd_offset) {
            decode_tiff_candidate(
                &mut scanner,
                path,
                candidate,
                size,
                cancel,
                enabled,
                timings,
            )
        } else {
            // Rebase the existing seekable source, retaining SubIFD support
            // without reopening the file or scanning the directory chain again.
            let reader = TiffRootReader::new(scanner.inner(), Some(candidate.ifd_offset))
                .map_err(|_| TiffFastThumbnailError::Unsupported)?;
            match tiff::decoder::Decoder::new(reader) {
                Ok(mut decoder) => decode_tiff_candidate(
                    &mut decoder,
                    path,
                    candidate,
                    size,
                    cancel,
                    enabled,
                    timings,
                ),
                Err(_) => continue,
            }
        };
        match result {
            Ok(image) => return Ok(image),
            Err(TiffFastThumbnailError::Cancelled) => {
                return Err(TiffFastThumbnailError::Cancelled);
            }
            Err(TiffFastThumbnailError::Unsupported) => {}
        }
    }
    Err(TiffFastThumbnailError::Unsupported)
}

/// Photoshop image resources have big-endian lengths regardless of TIFF byte
/// order. The TIFF decoder bounds the tag allocation (1 MiB by default), so no
/// other metadata or Photoshop layer payload is fetched while finding a JPEG.
fn photoshop_thumbnail(mut resource: &[u8]) -> Option<(&[u8], bool)> {
    while !resource.is_empty() {
        if resource.get(..4)? != b"8BIM" {
            return None;
        }
        let id = u16::from_be_bytes(resource.get(4..6)?.try_into().ok()?);
        let name_bytes = usize::from(*resource.get(6)?) + 1;
        let header = 6 + name_bytes.next_multiple_of(2);
        let length =
            u32::from_be_bytes(resource.get(header..header + 4)?.try_into().ok()?) as usize;
        let payload = resource.get(header + 4..header + 4 + length)?;
        if matches!(id, 1033 | 1036) && payload.len() >= 28 {
            let word = |offset| {
                Some(u32::from_be_bytes(
                    payload.get(offset..offset + 4)?.try_into().ok()?,
                ))
            };
            let compressed = word(20)? as usize;
            if word(0)? == 1
                && word(4)? > 0
                && word(8)? > 0
                && payload.get(24..28)? == [0, 24, 0, 1]
            {
                if let Some(jpeg) = payload.get(28..28usize.checked_add(compressed)?) {
                    return Some((jpeg, id == 1033));
                }
            }
        }
        resource = resource.get(header + 4 + length.checked_add(length % 2)?..)?;
    }
    None
}

fn decode_tiff_candidate<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    path: &Path,
    candidate: TiffImageCandidate,
    thumbnail_longest_side: u32,
    cancel: &AtomicBool,
    timings_enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<image::RgbaImage, TiffFastThumbnailError> {
    check_tiff_cancelled(cancel)?;
    let metadata = tiff_current_image_metadata(decoder)?;
    if metadata.width != candidate.dimensions.0 || metadata.height != candidate.dimensions.1 {
        return Err(TiffFastThumbnailError::Unsupported);
    }
    match load_uncompressed_stripped_tiff_thumbnail_rgba(
        decoder,
        metadata,
        thumbnail_longest_side,
        cancel,
        timings_enabled,
        timings,
    ) {
        Ok(image) => {
            timings.strategy = "tiff_raw";
            Ok(image)
        }
        Err(TiffFastThumbnailError::Unsupported) => load_chunked_tiff_thumbnail_rgba(
            decoder,
            path,
            candidate.ifd_offset,
            metadata,
            thumbnail_longest_side,
            cancel,
            timings_enabled,
            timings,
        ),
        Err(TiffFastThumbnailError::Cancelled) => Err(TiffFastThumbnailError::Cancelled),
    }
}

fn tiff_image_candidates<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    thumbnail_longest_side: u32,
    cancel: &AtomicBool,
) -> Result<Vec<TiffImageCandidate>, TiffFastThumbnailError> {
    check_tiff_cancelled(cancel)?;
    let primary = decoder
        .dimensions()
        .map_err(|_| TiffFastThumbnailError::Unsupported)?;
    let target = dimensions_for_longest_side(primary.0, primary.1, thumbnail_longest_side)
        .ok_or(TiffFastThumbnailError::Unsupported)?;
    let primary_ifd_offset = decoder
        .ifd_pointer()
        .map(|pointer| pointer.0)
        .ok_or(TiffFastThumbnailError::Unsupported)?;
    let mut reduced = Vec::new();
    let mut index = 0usize;

    loop {
        check_tiff_cancelled(cancel)?;
        let dimensions = decoder
            .dimensions()
            .map_err(|_| TiffFastThumbnailError::Unsupported)?;
        if index > 0
            && tiff_current_ifd_is_reduced(decoder).unwrap_or(false)
            && tiff_aspect_ratio_compatible(primary, dimensions)
        {
            if let Some(ifd_offset) = decoder.ifd_pointer().map(|pointer| pointer.0) {
                push_tiff_candidate(
                    &mut reduced,
                    TiffImageCandidate {
                        ifd_offset,
                        dimensions,
                        reduced: true,
                    },
                );
            }
        }

        if let Ok(Some(value)) = decoder.find_tag(tiff::tags::Tag::SubIfd) {
            if let Ok(sub_ifds) = value.into_ifd_vec() {
                for sub_ifd in sub_ifds {
                    check_tiff_cancelled(cancel)?;
                    let Ok(directory) = decoder.read_directory(sub_ifd) else {
                        continue;
                    };
                    let Some(candidate) = tiff_sub_ifd_candidate(decoder, &directory, sub_ifd.0)
                    else {
                        continue;
                    };
                    if candidate.reduced
                        && tiff_aspect_ratio_compatible(primary, candidate.dimensions)
                    {
                        push_tiff_candidate(&mut reduced, candidate);
                    }
                }
            }
        }

        if !decoder.more_images() {
            break;
        }
        decoder
            .next_image()
            .map_err(|_| TiffFastThumbnailError::Unsupported)?;
        index += 1;
    }

    reduced.sort_unstable_by(|left, right| {
        let left_sufficient = left.dimensions.0 >= target.0 && left.dimensions.1 >= target.1;
        let right_sufficient = right.dimensions.0 >= target.0 && right.dimensions.1 >= target.1;
        match (left_sufficient, right_sufficient) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            (true, true) => tiff_candidate_area(*left)
                .cmp(&tiff_candidate_area(*right))
                .then_with(|| left.ifd_offset.cmp(&right.ifd_offset)),
            (false, false) => tiff_candidate_area(*right)
                .cmp(&tiff_candidate_area(*left))
                .then_with(|| left.ifd_offset.cmp(&right.ifd_offset)),
        }
    });
    reduced.retain(|candidate| {
        candidate.dimensions.0 >= target.0 && candidate.dimensions.1 >= target.1
    });
    reduced.push(TiffImageCandidate {
        ifd_offset: primary_ifd_offset,
        dimensions: primary,
        reduced: false,
    });
    Ok(reduced)
}

fn tiff_sub_ifd_candidate<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    directory: &tiff::Directory,
    ifd_offset: u64,
) -> Option<TiffImageCandidate> {
    let mut tags = decoder.read_directory_tags(directory);
    let width = tags
        .find_tag_unsigned::<u32>(tiff::tags::Tag::ImageWidth)
        .ok()??;
    let height = tags
        .find_tag_unsigned::<u32>(tiff::tags::Tag::ImageLength)
        .ok()??;
    if width == 0 || height == 0 {
        return None;
    }
    let new_subfile_type = tags
        .find_tag_unsigned::<u32>(tiff::tags::Tag::NewSubfileType)
        .ok()
        .flatten()
        .is_some_and(|value| value & TIFF_REDUCED_IMAGE_SUBFILE_BIT != 0);
    let old_subfile_type = tags
        .find_tag_unsigned::<u16>(tiff::tags::Tag::SubfileType)
        .ok()
        .flatten()
        .is_some_and(|value| value == TIFF_OLD_REDUCED_IMAGE_SUBFILE_TYPE);
    Some(TiffImageCandidate {
        ifd_offset,
        dimensions: (width, height),
        reduced: new_subfile_type || old_subfile_type,
    })
}

fn push_tiff_candidate(candidates: &mut Vec<TiffImageCandidate>, candidate: TiffImageCandidate) {
    if !candidates
        .iter()
        .any(|existing| existing.ifd_offset == candidate.ifd_offset)
    {
        candidates.push(candidate);
    }
}

fn tiff_candidate_area(candidate: TiffImageCandidate) -> u64 {
    u64::from(candidate.dimensions.0).saturating_mul(u64::from(candidate.dimensions.1))
}

fn tiff_current_ifd_is_reduced<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
) -> Result<bool, TiffFastThumbnailError> {
    let new_subfile_type = decoder
        .find_tag_unsigned::<u32>(tiff::tags::Tag::NewSubfileType)
        .map_err(|_| TiffFastThumbnailError::Unsupported)?
        .is_some_and(|value| value & TIFF_REDUCED_IMAGE_SUBFILE_BIT != 0);
    let old_subfile_type = decoder
        .find_tag_unsigned::<u16>(tiff::tags::Tag::SubfileType)
        .map_err(|_| TiffFastThumbnailError::Unsupported)?
        .is_some_and(|value| value == TIFF_OLD_REDUCED_IMAGE_SUBFILE_TYPE);
    Ok(new_subfile_type || old_subfile_type)
}

fn tiff_aspect_ratio_compatible(primary: (u32, u32), candidate: (u32, u32)) -> bool {
    if primary.0 == 0 || primary.1 == 0 || candidate.0 == 0 || candidate.1 == 0 {
        return false;
    }

    let lhs = f64::from(primary.0) * f64::from(candidate.1);
    let rhs = f64::from(primary.1) * f64::from(candidate.0);
    let scale = lhs.max(rhs).max(1.0);
    ((lhs - rhs).abs() / scale) <= TIFF_ASPECT_RATIO_TOLERANCE
}

fn tiff_current_image_metadata<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
) -> Result<TiffImageMetadata, TiffFastThumbnailError> {
    let (width, height) = decoder
        .dimensions()
        .map_err(|_| TiffFastThumbnailError::Unsupported)?;
    if width == 0 || height == 0 {
        return Err(TiffFastThumbnailError::Unsupported);
    }

    let color_type = decoder
        .colortype()
        .map_err(|_| TiffFastThumbnailError::Unsupported)?;
    let layout = tiff_pixel_layout(color_type)?;
    if !tiff_current_image_is_chunky(decoder)? || !tiff_current_image_is_unsigned(decoder)? {
        return Err(TiffFastThumbnailError::Unsupported);
    }
    let white_is_zero = decoder
        .find_tag_unsigned::<u16>(tiff::tags::Tag::PhotometricInterpretation)
        .map_err(|_| TiffFastThumbnailError::Unsupported)?
        .is_some_and(|value| value == 0);
    Ok(TiffImageMetadata {
        width,
        height,
        layout,
        white_is_zero,
    })
}

fn tiff_pixel_layout(
    color_type: tiff::ColorType,
) -> Result<TiffPixelLayout, TiffFastThumbnailError> {
    let (kind, samples, bit_depth) = match color_type {
        tiff::ColorType::Gray(8) => (TiffPixelKind::Gray, 1, 8),
        tiff::ColorType::Gray(16) => (TiffPixelKind::Gray, 1, 16),
        tiff::ColorType::RGB(8) => (TiffPixelKind::Rgb, 3, 8),
        tiff::ColorType::RGB(16) => (TiffPixelKind::Rgb, 3, 16),
        tiff::ColorType::RGBA(8) => (TiffPixelKind::Rgba, 4, 8),
        tiff::ColorType::RGBA(16) => (TiffPixelKind::Rgba, 4, 16),
        _ => return Err(TiffFastThumbnailError::Unsupported),
    };
    Ok(TiffPixelLayout {
        kind,
        samples,
        bit_depth,
    })
}

fn tiff_current_image_is_chunky<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
) -> Result<bool, TiffFastThumbnailError> {
    decoder
        .find_tag_unsigned::<u16>(tiff::tags::Tag::PlanarConfiguration)
        .map(|value| value.unwrap_or(1) == 1)
        .map_err(|_| TiffFastThumbnailError::Unsupported)
}

fn tiff_current_image_is_unsigned<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
) -> Result<bool, TiffFastThumbnailError> {
    decoder
        .find_tag_unsigned_vec::<u16>(tiff::tags::Tag::SampleFormat)
        .map(|formats| formats.is_none_or(|formats| formats.iter().all(|format| *format == 1)))
        .map_err(|_| TiffFastThumbnailError::Unsupported)
}

fn load_uncompressed_stripped_tiff_thumbnail_rgba<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    metadata: TiffImageMetadata,
    thumbnail_longest_side: u32,
    cancel: &AtomicBool,
    timings_enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<image::RgbaImage, TiffFastThumbnailError> {
    if decoder.get_chunk_type() != tiff::decoder::ChunkType::Strip {
        return Err(TiffFastThumbnailError::Unsupported);
    }
    if decoder
        .find_tag_unsigned::<u16>(tiff::tags::Tag::Compression)
        .map_err(|_| TiffFastThumbnailError::Unsupported)?
        .unwrap_or(1)
        != 1
    {
        return Err(TiffFastThumbnailError::Unsupported);
    }
    if decoder
        .find_tag_unsigned::<u16>(tiff::tags::Tag::Predictor)
        .map_err(|_| TiffFastThumbnailError::Unsupported)?
        .unwrap_or(1)
        != 1
    {
        return Err(TiffFastThumbnailError::Unsupported);
    }

    let sample_started = thumbnail_timing_started(timings_enabled);
    let result = load_uncompressed_stripped_tiff_thumbnail_rgba_result(
        decoder,
        metadata,
        thumbnail_longest_side,
        cancel,
    );
    timings.finish(ThumbnailStage::TiffRawSample, sample_started);
    result
}

fn load_uncompressed_stripped_tiff_thumbnail_rgba_result<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    metadata: TiffImageMetadata,
    thumbnail_longest_side: u32,
    cancel: &AtomicBool,
) -> Result<image::RgbaImage, TiffFastThumbnailError> {
    check_tiff_cancelled(cancel)?;
    let rows_per_strip = decoder
        .find_tag_unsigned::<u32>(tiff::tags::Tag::RowsPerStrip)
        .map_err(|_| TiffFastThumbnailError::Unsupported)?
        .unwrap_or(metadata.height);
    if rows_per_strip == 0 {
        return Err(TiffFastThumbnailError::Unsupported);
    }

    let strip_offsets = decoder
        .find_tag_unsigned_vec::<u64>(tiff::tags::Tag::StripOffsets)
        .map_err(|_| TiffFastThumbnailError::Unsupported)?
        .ok_or(TiffFastThumbnailError::Unsupported)?;
    let strip_byte_counts = decoder
        .find_tag_unsigned_vec::<u64>(tiff::tags::Tag::StripByteCounts)
        .map_err(|_| TiffFastThumbnailError::Unsupported)?
        .ok_or(TiffFastThumbnailError::Unsupported)?;
    let strip_count = metadata.height.div_ceil(rows_per_strip) as usize;
    if strip_offsets.len() < strip_count || strip_byte_counts.len() < strip_count {
        return Err(TiffFastThumbnailError::Unsupported);
    }

    let row_bytes = tiff_row_bytes(metadata)?;
    let row_len = usize::try_from(row_bytes).map_err(|_| TiffFastThumbnailError::Unsupported)?;
    let pixel_bytes = tiff_pixel_bytes(metadata)?;
    let byte_order = decoder.byte_order();
    let plan = TiffSamplePlan::new(metadata, thumbnail_longest_side)?;
    let mut thumbnail = image::RgbaImage::new(plan.output_width, plan.output_height);
    let source_x_offsets = plan.source_x_offsets(pixel_bytes);
    let sampled_row_len = source_x_offsets
        .len()
        .checked_mul(pixel_bytes)
        .ok_or(TiffFastThumbnailError::Unsupported)?;
    let use_sparse_rows = tiff_should_read_sparse_rows(row_len, sampled_row_len);
    let mut full_row = (!use_sparse_rows).then(|| vec![0u8; row_len]);
    let mut sampled_row = use_sparse_rows.then(|| vec![0u8; sampled_row_len]);
    let mut cached_row_start = None;
    let thumbnail_stride = usize::try_from(plan.output_width)
        .ok()
        .and_then(|width| width.checked_mul(4))
        .ok_or(TiffFastThumbnailError::Unsupported)?;
    let thumbnail_pixels: &mut [u8] = thumbnail.as_mut();

    for (thumbnail_y, source_y) in plan.source_ys.iter().copied().enumerate() {
        check_tiff_cancelled(cancel)?;
        let strip_index = (source_y / rows_per_strip) as usize;
        let row_in_strip = source_y % rows_per_strip;
        let row_start = u64::from(row_in_strip)
            .checked_mul(row_bytes)
            .and_then(|offset| strip_offsets[strip_index].checked_add(offset))
            .ok_or(TiffFastThumbnailError::Unsupported)?;
        let row_end_in_strip = u64::from(row_in_strip + 1)
            .checked_mul(row_bytes)
            .ok_or(TiffFastThumbnailError::Unsupported)?;
        if row_end_in_strip > strip_byte_counts[strip_index] {
            return Err(TiffFastThumbnailError::Unsupported);
        }

        if cached_row_start != Some(row_start) {
            let reader = decoder.inner();
            if use_sparse_rows {
                let row = sampled_row
                    .as_mut()
                    .ok_or(TiffFastThumbnailError::Unsupported)?;
                read_tiff_sparse_row(reader, row_start, &source_x_offsets, pixel_bytes, row)?;
            } else {
                let row = full_row
                    .as_mut()
                    .ok_or(TiffFastThumbnailError::Unsupported)?;
                reader
                    .seek(SeekFrom::Start(row_start))
                    .map_err(|_| TiffFastThumbnailError::Unsupported)?;
                reader
                    .read_exact(row)
                    .map_err(|_| TiffFastThumbnailError::Unsupported)?;
            }
            cached_row_start = Some(row_start);
        }

        let output_row_start = thumbnail_y
            .checked_mul(thumbnail_stride)
            .ok_or(TiffFastThumbnailError::Unsupported)?;
        let output_row = thumbnail_pixels
            .get_mut(output_row_start..output_row_start + thumbnail_stride)
            .ok_or(TiffFastThumbnailError::Unsupported)?;
        if use_sparse_rows {
            write_tiff_raw_row(
                output_row,
                sampled_row
                    .as_deref()
                    .ok_or(TiffFastThumbnailError::Unsupported)?,
                (0..sampled_row_len).step_by(pixel_bytes),
                metadata,
                byte_order,
            )?;
        } else {
            write_tiff_raw_row(
                output_row,
                full_row
                    .as_deref()
                    .ok_or(TiffFastThumbnailError::Unsupported)?,
                source_x_offsets.iter().copied(),
                metadata,
                byte_order,
            )?;
        }
    }

    Ok(thumbnail)
}

fn write_tiff_raw_row(
    output: &mut [u8],
    source: &[u8],
    offsets: impl Iterator<Item = usize>,
    metadata: TiffImageMetadata,
    byte_order: tiff::tags::ByteOrder,
) -> Result<(), TiffFastThumbnailError> {
    for (pixel, offset) in output.chunks_exact_mut(4).zip(offsets) {
        pixel.copy_from_slice(&tiff_raw_pixel_to_rgba(
            source, offset, metadata, byte_order,
        )?);
    }
    Ok(())
}

fn load_chunked_tiff_thumbnail_rgba<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    path: &Path,
    ifd: u64,
    metadata: TiffImageMetadata,
    size: u32,
    cancel: &AtomicBool,
    enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<image::RgbaImage, TiffFastThumbnailError> {
    use rayon::prelude::*;
    check_tiff_cancelled(cancel)?;
    let (chunk_width, chunk_height) = decoder.chunk_dimensions();
    if chunk_width == 0 || chunk_height == 0 {
        return Err(TiffFastThumbnailError::Unsupported);
    }
    let plan = TiffSamplePlan::new(metadata, size)?;
    let mut thumbnail = image::RgbaImage::new(plan.output_width, plan.output_height);
    let stride = plan.output_width as usize * 4;
    let started = thumbnail_timing_started(enabled);
    let chunk_bytes =
        u64::from(chunk_width) * u64::from(chunk_height) * tiff_pixel_bytes(metadata)? as u64;
    let workers = super::thumbnail_io::concurrency()
        .min((256 * 1024 * 1024 / chunk_bytes.max(1)) as usize)
        .max(1);
    if workers > 1 && u64::from(metadata.width) * u64::from(metadata.height) >= 4_000_000 {
        // All file requests and their child batches use this same pool. A large
        // image can use idle workers, without creating a pool for every file.
        let rows = (plan.output_height as usize).div_ceil(workers);
        let results: Result<Vec<_>, _> = thumbnail
            .as_flat_samples_mut()
            .samples
            .par_chunks_mut(stride * rows)
            .enumerate()
            .map(|(batch, output)| {
                let mut reads = SourceReads::default();
                let file = File::open(path).map_err(|_| TiffFastThumbnailError::Unsupported)?;
                let reader = SourceReader {
                    inner: file,
                    cancel,
                    reads: enabled.then_some(&mut reads),
                    offset: 0,
                };
                let root = TiffRootReader::new(BufferedSource::new(reader), Some(ifd))
                    .map_err(|_| TiffFastThumbnailError::Unsupported)?;
                let mut decoder = tiff::decoder::Decoder::new(root)
                    .map_err(|_| TiffFastThumbnailError::Unsupported)?;
                let mut metrics = ImageThumbnailExtractionTimings::default();
                sample_tiff_rows(
                    &mut decoder,
                    metadata,
                    &plan,
                    batch * rows,
                    output,
                    cancel,
                    enabled,
                    &mut metrics,
                )?;
                metrics.reads = reads;
                Ok(metrics)
            })
            .collect();
        for metrics in results? {
            let decode_elapsed = metrics.get(ThumbnailStage::TiffChunkDecode);
            timings.reads.merge(metrics.reads);
            timings.chunks_decoded += metrics.chunks_decoded;
            if let Some(elapsed) = decode_elapsed {
                timings.record(
                    ThumbnailStage::TiffChunkDecode,
                    timings
                        .get(ThumbnailStage::TiffChunkDecode)
                        .unwrap_or_default()
                        + elapsed,
                );
            }
        }
    } else {
        sample_tiff_rows(
            decoder,
            metadata,
            &plan,
            0,
            thumbnail.as_mut(),
            cancel,
            enabled,
            timings,
        )?;
    }
    timings.finish(ThumbnailStage::TiffChunkSample, started);
    timings.strategy = "tiff_chunks";
    Ok(thumbnail)
}

fn sample_tiff_rows<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    metadata: TiffImageMetadata,
    plan: &TiffSamplePlan,
    first_row: usize,
    output: &mut [u8],
    cancel: &AtomicBool,
    enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<(), TiffFastThumbnailError> {
    let (chunk_width, chunk_height) = decoder.chunk_dimensions();
    let across = metadata.width.div_ceil(chunk_width);
    let stride = plan.output_width as usize * 4;
    let mut pixels = None;
    let ys = &plan.source_ys[first_row..first_row + output.len() / stride];
    let mut row = 0;
    for group_y in ys.chunk_by(|a, b| a / chunk_height == b / chunk_height) {
        let mut column = 0;
        for group_x in plan
            .source_xs
            .chunk_by(|a, b| a / chunk_width == b / chunk_width)
        {
            check_tiff_cancelled(cancel)?;
            let index = (group_y[0] / chunk_height)
                .checked_mul(across)
                .and_then(|n| n.checked_add(group_x[0] / chunk_width))
                .ok_or(TiffFastThumbnailError::Unsupported)?;
            let (width, height) = read_tiff_chunk(decoder, index, &mut pixels, enabled, timings)?;
            let chunk = TiffDecodedChunk {
                width,
                height,
                pixels: pixels.as_ref().ok_or(TiffFastThumbnailError::Unsupported)?,
            };
            for (dy, source_y) in group_y.iter().enumerate() {
                for (dx, source_x) in group_x.iter().enumerate() {
                    let pixel = tiff_chunk_pixel_to_rgba(
                        &chunk,
                        source_x % chunk_width,
                        source_y % chunk_height,
                        metadata.layout,
                    )?;
                    let offset = (row + dy) * stride + (column + dx) * 4;
                    output[offset..offset + 4].copy_from_slice(&pixel);
                }
            }
            column += group_x.len();
        }
        row += group_y.len();
    }
    Ok(())
}

fn read_tiff_chunk<R: Read + Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
    chunk_index: u32,
    pixels: &mut Option<tiff::decoder::DecodingResult>,
    timings_enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<(u32, u32), TiffFastThumbnailError> {
    let (width, height) = decoder.chunk_data_dimensions(chunk_index);
    let decode_started = thumbnail_timing_started(timings_enabled);
    let result = if let Some(pixels) = pixels.as_mut() {
        match decoder.read_chunk_bytes(chunk_index, pixels.as_buffer(0).as_bytes_mut()) {
            Err(tiff::TiffError::UsageError(_)) => decoder
                .read_chunk(chunk_index)
                .map(|decoded| *pixels = decoded),
            result => result,
        }
    } else {
        decoder.read_chunk(chunk_index).map(|decoded| {
            *pixels = Some(decoded);
        })
    };
    timings.add(ThumbnailStage::TiffChunkDecode, decode_started);
    timings.chunks_decoded += 1;
    result.map_err(|_| TiffFastThumbnailError::Unsupported)?;
    Ok((width, height))
}

fn tiff_raw_pixel_to_rgba(
    row: &[u8],
    offset: usize,
    metadata: TiffImageMetadata,
    byte_order: tiff::tags::ByteOrder,
) -> Result<[u8; 4], TiffFastThumbnailError> {
    let sample = |index| tiff_raw_sample_to_u8(row, offset, metadata.layout, index, byte_order);
    tiff_samples_to_rgba(metadata.layout.kind, metadata.white_is_zero, sample)
}

fn tiff_raw_sample_to_u8(
    row: &[u8],
    offset: usize,
    layout: TiffPixelLayout,
    index: usize,
    byte_order: tiff::tags::ByteOrder,
) -> Result<u8, TiffFastThumbnailError> {
    let sample_offset = offset
        .checked_add(
            index
                .checked_mul(usize::from(layout.bit_depth / 8))
                .ok_or(TiffFastThumbnailError::Unsupported)?,
        )
        .ok_or(TiffFastThumbnailError::Unsupported)?;
    match layout.bit_depth {
        8 => row
            .get(sample_offset)
            .copied()
            .ok_or(TiffFastThumbnailError::Unsupported),
        16 => {
            let bytes = row
                .get(sample_offset..sample_offset + 2)
                .ok_or(TiffFastThumbnailError::Unsupported)?;
            Ok(if byte_order == tiff::tags::ByteOrder::LittleEndian {
                bytes[1]
            } else {
                bytes[0]
            })
        }
        _ => Err(TiffFastThumbnailError::Unsupported),
    }
}

fn tiff_chunk_pixel_to_rgba(
    chunk: &TiffDecodedChunk,
    local_x: u32,
    local_y: u32,
    layout: TiffPixelLayout,
) -> Result<[u8; 4], TiffFastThumbnailError> {
    if local_x >= chunk.width || local_y >= chunk.height {
        return Err(TiffFastThumbnailError::Unsupported);
    }
    let pixel_index = usize::try_from(local_y)
        .ok()
        .and_then(|y| {
            usize::try_from(chunk.width)
                .ok()
                .and_then(|width| y.checked_mul(width))
        })
        .and_then(|row| {
            usize::try_from(local_x)
                .ok()
                .and_then(|x| row.checked_add(x))
        })
        .ok_or(TiffFastThumbnailError::Unsupported)?;
    let base = pixel_index
        .checked_mul(layout.samples)
        .ok_or(TiffFastThumbnailError::Unsupported)?;

    match chunk.pixels {
        tiff::decoder::DecodingResult::U8(pixels) => {
            tiff_samples_to_rgba(layout.kind, false, |index| {
                pixels
                    .get(base + index)
                    .copied()
                    .ok_or(TiffFastThumbnailError::Unsupported)
            })
        }
        tiff::decoder::DecodingResult::U16(pixels) => {
            tiff_samples_to_rgba(layout.kind, false, |index| {
                pixels
                    .get(base + index)
                    .map(|sample| (sample >> 8) as u8)
                    .ok_or(TiffFastThumbnailError::Unsupported)
            })
        }
        _ => Err(TiffFastThumbnailError::Unsupported),
    }
}

fn tiff_samples_to_rgba(
    kind: TiffPixelKind,
    white_is_zero: bool,
    mut sample: impl FnMut(usize) -> Result<u8, TiffFastThumbnailError>,
) -> Result<[u8; 4], TiffFastThumbnailError> {
    match kind {
        TiffPixelKind::Gray => {
            let value = sample(0)?;
            let value = if white_is_zero { 255 - value } else { value };
            Ok([value, value, value, 255])
        }
        TiffPixelKind::Rgb => Ok([sample(0)?, sample(1)?, sample(2)?, 255]),
        TiffPixelKind::Rgba => Ok([sample(0)?, sample(1)?, sample(2)?, sample(3)?]),
    }
}

fn tiff_row_bytes(metadata: TiffImageMetadata) -> Result<u64, TiffFastThumbnailError> {
    u64::from(metadata.width)
        .checked_mul(u64::try_from(metadata.layout.samples).unwrap_or(u64::MAX))
        .and_then(|bytes| bytes.checked_mul(u64::from(metadata.layout.bit_depth / 8)))
        .ok_or(TiffFastThumbnailError::Unsupported)
}

fn tiff_pixel_bytes(metadata: TiffImageMetadata) -> Result<usize, TiffFastThumbnailError> {
    metadata
        .layout
        .samples
        .checked_mul(usize::from(metadata.layout.bit_depth / 8))
        .ok_or(TiffFastThumbnailError::Unsupported)
}

fn tiff_sampled_source_pixels(destination_len: u32, source_len: u32) -> Vec<u32> {
    (0..destination_len)
        .map(|destination| nearest_source_pixel(destination, destination_len, source_len))
        .collect()
}

fn tiff_should_read_sparse_rows(row_len: usize, sampled_row_len: usize) -> bool {
    row_len >= TIFF_SPARSE_ROW_MIN_BYTES
        && row_len
            > sampled_row_len
                .saturating_mul(TIFF_SPARSE_ROW_READ_RATIO)
                .max(sampled_row_len)
}

fn read_tiff_sparse_row<R: Read + Seek>(
    reader: &mut R,
    row_start: u64,
    source_x_offsets: &[usize],
    pixel_bytes: usize,
    row: &mut [u8],
) -> Result<(), TiffFastThumbnailError> {
    for (index, source_offset) in source_x_offsets.iter().copied().enumerate() {
        let target_start = index
            .checked_mul(pixel_bytes)
            .ok_or(TiffFastThumbnailError::Unsupported)?;
        let target_end = target_start
            .checked_add(pixel_bytes)
            .ok_or(TiffFastThumbnailError::Unsupported)?;
        let source_start = row_start
            .checked_add(source_offset as u64)
            .ok_or(TiffFastThumbnailError::Unsupported)?;
        reader
            .seek(SeekFrom::Start(source_start))
            .map_err(|_| TiffFastThumbnailError::Unsupported)?;
        reader
            .read_exact(
                row.get_mut(target_start..target_end)
                    .ok_or(TiffFastThumbnailError::Unsupported)?,
            )
            .map_err(|_| TiffFastThumbnailError::Unsupported)?;
    }
    Ok(())
}

fn nearest_source_pixel(destination: u32, destination_len: u32, source_len: u32) -> u32 {
    if destination_len == 0 || source_len == 0 {
        return 0;
    }
    let source = (u64::from(destination)
        .saturating_mul(u64::from(source_len))
        .saturating_add(u64::from(destination_len / 2)))
        / u64::from(destination_len);
    (source as u32).min(source_len - 1)
}

fn check_tiff_cancelled(cancel: &AtomicBool) -> Result<(), TiffFastThumbnailError> {
    if cancel.load(Ordering::Relaxed) {
        Err(TiffFastThumbnailError::Cancelled)
    } else {
        Ok(())
    }
}

fn load_embedded_jpeg_thumbnail_rgba_with_cancel_timed<R: io::BufRead + Seek>(
    reader: &mut R,
    size: u32,
    cancel: &AtomicBool,
    enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<Option<image::RgbaImage>, String> {
    check_image_cancelled(cancel)?;
    let started = thumbnail_timing_started(enabled);
    let thumbnail = exif::Reader::new()
        .read_from_container(&mut BufReader::new(&mut *reader))
        .ok()
        .and_then(|exif| embedded_jpeg_thumbnail_bytes(&exif).map(Vec::from));
    timings.finish(ThumbnailStage::EmbeddedThumbnailScan, started);
    let Some(thumbnail) = thumbnail else {
        return Ok(None);
    };
    reader.rewind().map_err(|e| e.to_string())?;
    let primary = ImageReader::with_format(&mut *reader, image::ImageFormat::Jpeg)
        .into_dimensions()
        .map_err(|e| e.to_string())?;
    timings.source_dimensions = Some(primary);
    Ok(decode_embedded_preview(
        &thumbnail, primary, size, false, enabled, timings,
    ))
}

fn decode_embedded_preview(
    bytes: &[u8],
    primary: (u32, u32),
    size: u32,
    bgr: bool,
    enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Option<image::RgbaImage> {
    let mut reader = ImageReader::with_format(io::Cursor::new(bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let decoder = reader.into_decoder().ok()?;
    let dimensions = decoder.dimensions();
    let target = dimensions_for_longest_side(primary.0, primary.1, size)?;
    if dimensions.0 < target.0
        || dimensions.1 < target.1
        || !tiff_aspect_ratio_compatible(primary, dimensions)
    {
        return None;
    }
    let started = thumbnail_timing_started(enabled);
    let image = image::DynamicImage::from_decoder(decoder).ok()?;
    timings.finish(ThumbnailStage::EmbeddedThumbnailDecode, started);
    let started = thumbnail_timing_started(enabled);
    let mut image = resize_dynamic_to_rgba(image, size).ok()?;
    if bgr {
        for pixel in image.pixels_mut() {
            pixel.0.swap(0, 2);
        }
    }
    timings.finish(ThumbnailStage::ResizeCanvas, started);
    timings.strategy = "embedded_jpeg";
    Some(image)
}

fn embedded_jpeg_thumbnail_bytes(exif: &exif::Exif) -> Option<&[u8]> {
    let offset = exif
        .get_field(exif::Tag::JPEGInterchangeFormat, exif::In::THUMBNAIL)?
        .value
        .get_uint(0)? as usize;
    let len = exif
        .get_field(exif::Tag::JPEGInterchangeFormatLength, exif::In::THUMBNAIL)?
        .value
        .get_uint(0)? as usize;
    let end = offset.checked_add(len)?;
    exif.buf().get(offset..end)
}

fn load_svg_rgba_with_cancel_timed(
    path: &Path,
    longest_side: u32,
    cancel: &AtomicBool,
    timings_enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<image::RgbaImage, String> {
    check_image_cancelled(cancel)?;
    let read_started = thumbnail_timing_started(timings_enabled);
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) => {
            timings.finish(ThumbnailStage::SourceRead, read_started);
            return Err(format!("Failed to read SVG file: {error}"));
        }
    };
    timings.finish(ThumbnailStage::SourceRead, read_started);
    load_svg_rgba_from_bytes_with_cancel_timed(
        &bytes,
        longest_side,
        cancel,
        timings_enabled,
        timings,
    )
}

pub(crate) fn load_svg_rgba_from_bytes(
    bytes: &[u8],
    longest_side: u32,
    cancel: &AtomicBool,
) -> Result<image::RgbaImage, String> {
    load_svg_rgba_from_bytes_with_cancel_timed(
        bytes,
        longest_side,
        cancel,
        false,
        &mut ImageThumbnailExtractionTimings::default(),
    )
}

fn load_svg_rgba_from_bytes_with_cancel_timed(
    bytes: &[u8],
    longest_side: u32,
    cancel: &AtomicBool,
    timings_enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<image::RgbaImage, String> {
    check_image_cancelled(cancel)?;
    let parse_started = thumbnail_timing_started(timings_enabled);
    let tree = crate::image_viewer::parse_svg(bytes);
    timings.finish(ThumbnailStage::SvgParse, parse_started);
    let tree = tree.map_err(|error| format!("Failed to parse SVG: {error}"))?;
    timings.source_dimensions = Some((tree.size().width() as u32, tree.size().height() as u32));
    timings.strategy = "svg";
    timings.reads.bytes = bytes.len() as u64;
    load_svg_rgba_from_tree_with_cancel_timed(&tree, longest_side, cancel, timings_enabled, timings)
}

pub(crate) fn load_svg_rgba_from_tree(
    tree: &usvg::Tree,
    longest_side: u32,
    cancel: &AtomicBool,
) -> Result<image::RgbaImage, String> {
    load_svg_rgba_from_tree_with_cancel_timed(
        tree,
        longest_side,
        cancel,
        false,
        &mut ImageThumbnailExtractionTimings::default(),
    )
}

fn load_svg_rgba_from_tree_with_cancel_timed(
    tree: &usvg::Tree,
    longest_side: u32,
    cancel: &AtomicBool,
    timings_enabled: bool,
    timings: &mut ImageThumbnailExtractionTimings,
) -> Result<image::RgbaImage, String> {
    check_image_cancelled(cancel)?;
    let render_started = thumbnail_timing_started(timings_enabled);
    let image = render_svg_rgba(tree, longest_side);
    timings.finish(ThumbnailStage::SvgRender, render_started);
    let mut image = image?;
    check_image_cancelled(cancel)?;

    let unpremultiply_started = thumbnail_timing_started(timings_enabled);
    for pixel in image.chunks_exact_mut(4) {
        unpremultiply_rgba(pixel);
    }
    timings.finish(ThumbnailStage::SvgUnpremultiply, unpremultiply_started);

    Ok(image)
}

fn render_svg_rgba(tree: &usvg::Tree, longest_side: u32) -> Result<image::RgbaImage, String> {
    let svg_size = tree.size();
    let (width, height) = svg_raster_dimensions(svg_size.width(), svg_size.height(), longest_side)
        .ok_or_else(|| "SVG has no renderable dimensions.".to_owned())?;
    let scale = width as f32 / svg_size.width();
    let mut pixmap = resvg::tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| "SVG raster target has invalid dimensions.".to_owned())?;
    resvg::render(
        tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pixmap.as_mut(),
    );

    image::RgbaImage::from_raw(width, height, pixmap.take())
        .ok_or_else(|| "SVG rasterizer returned invalid pixel data.".to_owned())
}

fn check_image_cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) {
        Err("Image thumbnail loading was cancelled.".to_owned())
    } else {
        Ok(())
    }
}

#[cfg(test)]
fn property_image_preview_from_rgba(
    mut image: image::RgbaImage,
    animated_source: Option<AnimatedImageSource>,
) -> Result<PropertyImagePreview, String> {
    let width = image.width();
    let height = image.height();
    if width == 0 || height == 0 {
        return Err("Image has no dimensions.".to_owned());
    }

    for pixel in image.chunks_exact_mut(4) {
        pixel.swap(0, 2);
    }

    Ok(PropertyImagePreview {
        image: Arc::new(RenderImage::new(vec![image::Frame::new(image)])),
        width,
        height,
        animated_source,
    })
}

#[cfg(test)]
fn property_animated_gif_source(path: &Path) -> Option<AnimatedImageSource> {
    animated_gif_source_for_path(path, property_animated_gif_cache_key(path))
}

#[cfg(test)]
fn property_animated_gif_cache_key(path: &Path) -> String {
    let mut key = String::from("property-gif:");
    key.push_str(&path.to_string_lossy().replace('\\', "/"));

    match fs::metadata(path) {
        Ok(metadata) => {
            key.push(':');
            key.push_str(&metadata.len().to_string());
            key.push(':');
            key.push_str(
                &metadata
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
                    .map(|duration| {
                        duration
                            .as_secs()
                            .saturating_mul(1_000_000_000)
                            .saturating_add(u64::from(duration.subsec_nanos()))
                    })
                    .unwrap_or(0)
                    .to_string(),
            );
        }
        Err(_) => key.push_str(":missing:0"),
    }

    key
}

pub(super) fn svg_raster_dimensions(
    width: f32,
    height: f32,
    longest_side: u32,
) -> Option<(u32, u32)> {
    if !width.is_finite() || !height.is_finite() || width <= 0.0 || height <= 0.0 {
        return None;
    }
    if longest_side == 0 {
        return None;
    }

    let scale = longest_side as f32 / width.max(height);
    let raster_width = (width * scale).round().max(1.0) as u32;
    let raster_height = (height * scale).round().max(1.0) as u32;
    Some((raster_width, raster_height))
}

#[cfg(any(test, feature = "benchmarks"))]
pub(super) fn encode_rgba_png_bytes(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    image::codecs::png::PngEncoder::new_with_quality(
        &mut bytes,
        image::codecs::png::CompressionType::Fast,
        image::codecs::png::FilterType::NoFilter,
    )
    .write_image(rgba, width, height, image::ExtendedColorType::Rgba8)
    .ok()?;
    bytes.starts_with(PNG_SIGNATURE).then_some(bytes)
}

fn path_is_svg(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extension.eq_ignore_ascii_case("svg"))
}

fn unpremultiply_rgba(color: &mut [u8]) {
    if color[3] > 0 {
        let alpha = color[3] as f32 / 255.0;
        color[0] = (color[0] as f32 / alpha) as u8;
        color[1] = (color[1] as f32 / alpha) as u8;
        color[2] = (color[2] as f32 / alpha) as u8;
    }
}

fn thumbnail_timing_started(enabled: bool) -> Option<Instant> {
    enabled.then(Instant::now)
}

#[cfg(feature = "benchmarks")]
pub mod benchmark_support {
    use super::*;

    pub fn load_image_thumbnail_for_benchmark(path: &Path, size: u32) -> Result<Vec<u8>, String> {
        let cancel = AtomicBool::new(false);
        load_image_thumbnail_png_with_cancel_timed(path, size, &cancel, false).result
    }

    pub fn load_image_thumbnail_ready_for_benchmark(
        path: &Path,
        size: u32,
    ) -> Result<image::RgbaImage, String> {
        let cancel = AtomicBool::new(false);
        load_thumbnail_rgba_with_cancel_timed(path, ThumbnailSpec::standard(size), &cancel, false)
            .result
    }

    pub fn profile_image_thumbnail_for_benchmark(path: &Path, size: u32) -> serde_json::Value {
        let started = Instant::now();
        let loaded = load_thumbnail_rgba_with_cancel_timed(
            path,
            ThumbnailSpec::standard(size),
            &AtomicBool::new(false),
            true,
        );
        let decode_ms = started.elapsed().as_secs_f64() * 1000.0;
        let pixels = loaded.result.expect("profile thumbnail decode");
        let dimensions = pixels.dimensions();
        let render_started = Instant::now();
        let rendered =
            super::super::image_thumbnails::benchmark_support::prepare_rgba_thumbnail_for_benchmark(
                pixels,
            );
        std::hint::black_box(rendered);
        let timings = loaded.timings;
        serde_json::json!({
            "source_and_resize_ms": decode_ms, "render_prepare_ms": render_started.elapsed().as_secs_f64() * 1000.0,
            "source_dimensions": timings.source_dimensions, "output_dimensions": dimensions,
            "strategy": timings.strategy, "bytes_read": timings.reads.bytes, "read_calls": timings.reads.calls, "read_ranges": timings.reads.ranges, "chunks_decoded": timings.chunks_decoded,
            "stages_ms": timings.stages().filter_map(|(s,t)| t.map(|t| (s.name(), t.as_secs_f64()*1000.0))).collect::<std::collections::BTreeMap<_,_>>()
        })
    }

    pub fn resize_rgba_for_benchmark(
        image: image::RgbaImage,
        longest_side: u32,
    ) -> Result<image::RgbaImage, String> {
        crate::explorer::image_resize::resize_rgba_to_longest_side(image, longest_side)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::test_support::TempDir;
    use std::io::{self, Cursor, Read, Seek, SeekFrom};

    mod fixtures {
        include!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/benches/support/thumbnail_fixtures.rs"
        ));
    }

    #[test]
    fn direct_preview_reads_only_header_and_resource_and_matches_decoder() {
        let temp = TempDir::new();
        let jpeg = fixtures::jpeg(160, 150, [40, 190, 65]);
        let resource = fixtures::photoshop_resource(1036, &jpeg, 160, 150);
        let mut bytes = fixtures::deflate_rgb16(320, 300, Some(&resource));
        let offset = 512 * 1024;
        let tag_value = 10 + 11 * 12 + 8;
        bytes[tag_value..tag_value + 4].copy_from_slice(&(offset as u32).to_be_bytes());
        bytes.resize(offset, 0);
        bytes.extend_from_slice(&resource);
        let file = temp.path().join("distant.tif");
        fs::write(&file, &bytes).unwrap();
        let cancel = AtomicBool::new(false);
        let reference =
            load_thumbnail_rgba_with_cancel_timed(&file, ThumbnailSpec::hover(128), &cancel, true);
        let result = load_thumbnail_rgba_with_cancel_timed(
            &file,
            ThumbnailSpec::standard(128),
            &cancel,
            true,
        );
        assert_eq!(result.result.unwrap(), reference.result.unwrap());
        assert_eq!(result.timings.reads.calls, 2);
        assert_eq!(result.timings.reads.ranges[0].0, 0);
        assert_eq!(result.timings.reads.ranges[1].0, offset as u64);
        assert_eq!(result.timings.strategy, "embedded_jpeg");
        assert_eq!(result.timings.chunks_decoded, 0);

        // Convert the directory and its inline values to little endian.
        // The direct reader must never follow the unrelated strip tables.
        bytes[..4].copy_from_slice(b"II*\0");
        bytes[4..8].reverse();
        bytes[8..10].reverse();
        for entry in bytes[10..10 + 12 * 12].chunks_exact_mut(12) {
            let short = entry[2..8] == [0, 3, 0, 0, 0, 1];
            entry[..2].reverse();
            entry[2..4].reverse();
            entry[4..8].reverse();
            entry[8..if short { 10 } else { 12 }].reverse();
        }
        let mut reader = BufferedSource::new(Cursor::new(&bytes));
        let mut timings = ImageThumbnailExtractionTimings::default();
        let image = direct_tiff_preview(&mut reader, 128, &cancel, true, &mut timings).unwrap();
        assert_eq!(image.dimensions(), (128, 120));
        assert_eq!(timings.source_dimensions, Some((320, 300)));
        assert_eq!(timings.strategy, "embedded_jpeg");
        let cancelled = AtomicBool::new(true);
        reader.rewind().unwrap();
        assert!(direct_tiff_preview(&mut reader, 128, &cancelled, true, &mut timings).is_none());
        assert_eq!(reader.stream_position().unwrap(), 0);
    }

    #[test]
    fn tiff_probe_rejects_truncated_oversized_rotated_and_overflowing_tags() {
        let resource =
            fixtures::photoshop_resource(1036, &fixtures::jpeg(160, 150, [1, 2, 3]), 160, 150);
        let bytes = fixtures::deflate_rgb16(160, 150, Some(&resource));
        let tag = 10 + 11 * 12;
        let mut reordered = bytes.clone();
        reordered[10..10 + 12 * 12].rotate_right(12);
        assert!(tiff_preview_location(&reordered).is_some());
        reordered[10 + 12..10 + 14].copy_from_slice(&34377u16.to_be_bytes());
        assert!(tiff_preview_location(&reordered).is_none());
        for end in 0..tag + 12 {
            assert!(tiff_preview_location(&bytes[..end]).is_none());
        }
        for (position, value) in [
            (4, u32::MAX),
            (tag + 4, 1_048_577),
            (tag + 8, u32::MAX),
            (tag + 8, 8),
            (10 + 6 * 12 + 8, 6 << 16),
        ] {
            let mut malformed = bytes.clone();
            malformed[position..position + 4].copy_from_slice(&value.to_be_bytes());
            assert!(tiff_preview_location(&malformed).is_none());
        }
    }

    #[test]
    fn damaged_direct_preview_falls_back_to_valid_strips() {
        let temp = TempDir::new();
        let file = temp.path().join("broken-preview.tif");
        let resource = fixtures::photoshop_resource(1036, b"invalid jpeg", 160, 150);
        fs::write(&file, fixtures::deflate_rgb16(320, 300, Some(&resource))).unwrap();
        let result = load_thumbnail_rgba_with_cancel_timed(
            &file,
            ThumbnailSpec::standard(128),
            &AtomicBool::new(false),
            true,
        );
        assert_eq!(result.result.unwrap().dimensions(), (128, 120));
        assert_eq!(result.timings.strategy, "tiff_chunks");
    }

    #[test]
    fn photoshop_preview_is_used_only_when_sufficient_for_the_target() {
        let temp = TempDir::new();
        let path = temp.path().join("photoshop.tif");
        let jpeg = fixtures::jpeg(160, 150, [20, 220, 20]);
        let resource = fixtures::photoshop_resource(1036, &jpeg, 160, 150);
        fs::write(&path, fixtures::deflate_rgb16(640, 600, Some(&resource))).unwrap();
        let cancel = AtomicBool::new(false);
        for size in [1, 128, 160, 400] {
            let loaded = load_thumbnail_rgba_with_cancel_timed(
                &path,
                ThumbnailSpec::standard(size),
                &cancel,
                true,
            );
            let pixels = loaded.result.unwrap();
            assert_eq!(loaded.timings.source_dimensions, Some((640, 600)));
            assert_eq!(
                pixels.dimensions(),
                dimensions_for_longest_side(640, 600, size).unwrap()
            );
            if size <= 160 {
                assert_eq!(loaded.timings.strategy, "embedded_jpeg");
                assert_eq!(loaded.timings.chunks_decoded, 0);
                assert!(loaded.timings.reads.bytes < 32 * 1024);
                assert!(pixels.get_pixel(0, 0)[1] > 200);
            } else {
                assert_eq!(loaded.timings.strategy, "tiff_chunks");
                assert!(loaded.timings.chunks_decoded > 0);
                assert_eq!(pixels.get_pixel(0, 0).0, [180, 90, 30, 255]);
            }
        }
    }

    #[test]
    fn photoshop_resources_validate_lengths_padding_and_legacy_channels() {
        let jpeg = fixtures::jpeg(160, 150, [20, 40, 220]);
        let resource = fixtures::photoshop_resource(1033, &jpeg, 160, 150);
        let (bytes, bgr) = photoshop_thumbnail(&resource).unwrap();
        assert!(bgr);
        let pixels = decode_embedded_preview(
            bytes,
            (640, 600),
            128,
            bgr,
            false,
            &mut ImageThumbnailExtractionTimings::default(),
        )
        .unwrap();
        assert!(pixels.get_pixel(0, 0)[0] > 200);
        for length in 0..resource.len() - 1 {
            assert!(
                photoshop_thumbnail(&resource[..length]).is_none(),
                "accepted truncation at {length}"
            );
        }
        let mut invalid = resource.clone();
        invalid[10..14].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(photoshop_thumbnail(&invalid).is_none());
        let mut prefixed = b"8BIM\x04\x00\0\0\0\0\0\x01x\0".to_vec();
        prefixed.extend(&resource);
        assert_eq!(
            photoshop_thumbnail(&prefixed),
            Some((jpeg.as_slice(), true))
        );
    }

    #[test]
    fn invalid_embedded_jpeg_falls_back_to_source_and_orientation_is_preserved() {
        let temp = TempDir::new();
        let path = temp.path().join("rotated.tif");
        let resource = fixtures::photoshop_resource(1036, b"not a jpeg", 160, 150);
        let mut bytes = fixtures::deflate_rgb16(640, 600, Some(&resource));
        let orientation_entry = 10 + 6 * 12 + 8;
        bytes[orientation_entry..orientation_entry + 2].copy_from_slice(&6u16.to_be_bytes());
        fs::write(&path, bytes).unwrap();
        let result = load_thumbnail_rgba_with_cancel_timed(
            &path,
            ThumbnailSpec::standard(400),
            &AtomicBool::new(false),
            true,
        );
        assert_eq!(result.result.unwrap().dimensions(), (375, 400));
        assert_eq!(result.timings.strategy, "raster");
    }

    #[test]
    #[ignore = "set EXPLORER_TIFF_PREVIEW_DIR to a folder of TIFFs with embedded Photoshop JPEGs"]
    fn real_tiff_grid_matches_full_metadata_reader() {
        let dir = std::env::var_os("EXPLORER_TIFF_PREVIEW_DIR").expect("supply a TIFF directory");
        let cancel = AtomicBool::new(false);
        let mut checked = 0;
        let mut bytes = [0u64; 2];
        let mut calls = [0u64; 2];
        for file in fs::read_dir(dir).unwrap() {
            let path = file.unwrap().path();
            if image::ImageFormat::from_path(&path).ok() != Some(image::ImageFormat::Tiff)
                || !path.is_file()
            {
                continue;
            }
            let grid = load_thumbnail_rgba_with_cancel_timed(
                &path,
                ThumbnailSpec::standard(128),
                &cancel,
                true,
            );
            let reference = load_thumbnail_rgba_with_cancel_timed(
                &path,
                ThumbnailSpec::hover(128),
                &cancel,
                true,
            );
            for (i, sample) in [&reference, &grid].into_iter().enumerate() {
                assert_eq!(sample.timings.strategy, "embedded_jpeg", "{path:?}");
                assert_eq!(sample.timings.chunks_decoded, 0);
                calls[i] += sample.timings.reads.calls;
                bytes[i] += sample.timings.reads.bytes;
            }
            assert!(
                grid.result.unwrap() == reference.result.unwrap(),
                "{path:?}"
            );
            checked += 1;
        }
        assert!(checked > 0);
        eprintln!("{checked} matching TIFFs, reference/grid read calls {calls:?}, bytes {bytes:?}");
    }

    #[test]
    fn supplied_tiff_reads_embedded_preview_without_source_strips() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("example-large.tif");
        if !path.exists() {
            eprintln!("optional example-large.tif fixture absent");
            return;
        }
        let result = load_thumbnail_rgba_with_cancel_timed(
            &path,
            ThumbnailSpec::standard(128),
            &AtomicBool::new(false),
            true,
        );
        assert_eq!(result.result.unwrap().dimensions(), (128, 120));
        assert_eq!(result.timings.source_dimensions, Some((4696, 4414)));
        assert_eq!(result.timings.strategy, "embedded_jpeg");
        assert_eq!(result.timings.chunks_decoded, 0);
        assert!(
            result.timings.reads.bytes < 64 * 1024,
            "{}",
            result.timings.reads.bytes
        );
    }

    #[test]
    fn jpeg_hover_can_use_a_sufficient_embedded_preview() {
        let temp = TempDir::new();
        let path = temp.path().join("hover.jpg");
        let primary = jpeg_bytes(800, 400, [200, 20, 20]);
        let embedded = jpeg_bytes(400, 200, [20, 200, 20]);
        fs::write(&path, jpeg_with_embedded_thumbnail(&primary, &embedded)).unwrap();
        let result = load_hover_image_preview_png_with_cancel_timed(
            &path,
            400,
            &AtomicBool::new(false),
            true,
        );
        assert!(result.result.is_ok());
        assert_eq!(result.timings.strategy, "embedded_jpeg");
    }

    #[test]
    fn image_preview_accepts_webp_extension() {
        assert!(path_may_have_image_preview(Path::new("poster.webp")));
    }

    #[test]
    fn image_preview_detects_gif_animation_source_by_extension() {
        assert!(path_may_have_animated_gif_preview(Path::new("loop.gif")));
        assert!(path_may_have_animated_gif_preview(Path::new("loop.GIF")));
        assert!(!path_may_have_animated_gif_preview(Path::new("loop.gifv")));
    }

    #[test]
    fn image_preview_accepts_tiff_extensions() {
        assert!(path_may_have_image_preview(Path::new("scan.tif")));
        assert!(path_may_have_image_preview(Path::new("scan.tiff")));
    }

    #[test]
    fn svg_raster_dimensions_scale_longest_side() {
        assert_eq!(svg_raster_dimensions(1000.0, 250.0, 500), Some((500, 125)));
        assert_eq!(svg_raster_dimensions(250.0, 1000.0, 500), Some((125, 500)));
        assert_eq!(svg_raster_dimensions(400.0, 400.0, 500), Some((500, 500)));
        assert_eq!(svg_raster_dimensions(3.0, 1.0, 500), Some((500, 167)));
    }

    #[test]
    fn svg_raster_dimensions_reject_invalid_inputs() {
        assert_eq!(svg_raster_dimensions(0.0, 100.0, 500), None);
        assert_eq!(svg_raster_dimensions(100.0, 0.0, 500), None);
        assert_eq!(svg_raster_dimensions(f32::NAN, 100.0, 500), None);
        assert_eq!(svg_raster_dimensions(100.0, f32::INFINITY, 500), None);
        assert_eq!(svg_raster_dimensions(100.0, 100.0, 0), None);
    }

    #[test]
    fn hover_preview_dimensions_probe_raster_aspect_ratio() {
        let temp = TempDir::new();
        let landscape = temp.path().join("landscape.png");
        let portrait = temp.path().join("portrait.png");
        write_test_png(&landscape, 8, 4);
        write_test_png(&portrait, 3, 6);

        assert_eq!(
            hover_image_preview_dimensions(&landscape, 400).unwrap(),
            (400, 200)
        );
        assert_eq!(
            hover_image_preview_dimensions(&portrait, 400).unwrap(),
            (200, 400)
        );
    }

    #[test]
    fn hover_preview_dimensions_probe_svg_aspect_ratio() {
        let temp = TempDir::new();
        let path = temp.path().join("image.svg");
        fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="250"></svg>"#,
        )
        .unwrap();

        assert_eq!(
            hover_image_preview_dimensions(&path, 400).unwrap(),
            (400, 100)
        );
    }

    #[test]
    fn hover_preview_dimensions_reject_invalid_images() {
        let temp = TempDir::new();
        let path = temp.path().join("broken.png");
        fs::write(&path, b"not an image").unwrap();

        assert!(hover_image_preview_dimensions(&path, 400).is_err());
    }

    #[test]
    fn image_preview_decodes_png_dimensions() {
        let temp = TempDir::new();
        let path = temp.path().join("image.png");
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(4, 2));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        fs::write(&path, bytes).unwrap();

        let preview = load_property_image_preview(&path).unwrap();

        assert_eq!(preview.width, 4);
        assert_eq!(preview.height, 2);
        assert_render_image_size(&preview, 4, 2);
        assert!(!preview.image.as_bytes(0).unwrap().is_empty());
    }

    #[test]
    fn image_preview_records_animated_gif_source_and_keeps_static_copy_frame() {
        let temp = TempDir::new();
        let path = temp.path().join("loop.GIF");
        fs::write(&path, animated_gif_bytes(4, 2)).unwrap();

        let preview = load_property_image_preview(&path).unwrap();

        assert_eq!(preview.width, 4);
        assert_eq!(preview.height, 2);
        assert_render_image_size(&preview, 4, 2);
        assert_eq!(preview.image.frame_count(), 1);
        assert_eq!(
            preview.animated_source.as_ref().map(|source| &source.path),
            Some(&path)
        );
    }

    #[test]
    fn text_only_svg_renders_visible_pixels_in_previews() {
        let svg = br#"<svg xmlns="http://www.w3.org/2000/svg" width="120" height="40">
            <text x="5" y="28" font-family="Arial, DejaVu Sans, Liberation Sans, sans-serif" font-size="22">Explorer</text>
        </svg>"#;
        let image = load_svg_rgba_from_bytes(svg, 120, &AtomicBool::new(false)).unwrap();
        assert!(image.pixels().any(|pixel| pixel[3] != 0));
    }

    #[test]
    fn image_preview_rasterizes_svg_to_500px_longest_side() {
        let temp = TempDir::new();
        let path = temp.path().join("vector.svg");
        fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="250"><rect width="1000" height="250" fill="red"/></svg>"#,
        )
        .unwrap();

        let preview = load_property_image_preview(&path).unwrap();

        assert_eq!(preview.width, 500);
        assert_eq!(preview.height, 125);
        assert_render_image_size(&preview, 500, 125);
        assert!(!preview.image.as_bytes(0).unwrap().is_empty());
    }

    #[test]
    fn image_thumbnail_png_preserves_landscape_aspect_ratio() {
        let temp = TempDir::new();
        let path = temp.path().join("image.png");
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(4, 2));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        fs::write(&path, bytes).unwrap();

        let thumbnail = load_image_thumbnail_png(&path, 128).unwrap();
        let decoded = image::load_from_memory(&thumbnail).unwrap().into_rgba8();

        assert!(thumbnail.starts_with(PNG_SIGNATURE));
        assert_eq!(decoded.dimensions(), (128, 64));
    }

    #[test]
    fn image_thumbnail_png_preserves_portrait_aspect_ratio() {
        let temp = TempDir::new();
        let path = temp.path().join("portrait.png");
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(2, 4));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        fs::write(&path, bytes).unwrap();

        let thumbnail = load_image_thumbnail_png(&path, 128).unwrap();
        let decoded = image::load_from_memory(&thumbnail).unwrap().into_rgba8();

        assert_eq!(decoded.dimensions(), (64, 128));
    }

    #[test]
    fn image_thumbnail_png_upscales_small_images_to_128px_longest_side() {
        let temp = TempDir::new();
        let path = temp.path().join("small.png");
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(8, 4));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        fs::write(&path, bytes).unwrap();

        let thumbnail = load_image_thumbnail_png(&path, 128).unwrap();
        let decoded = image::load_from_memory(&thumbnail).unwrap().into_rgba8();

        assert_eq!(decoded.dimensions(), (128, 64));
    }

    #[test]
    fn timed_raster_thumbnail_records_extraction_stages() {
        let temp = TempDir::new();
        let path = temp.path().join("image.png");
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(4, 2));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        fs::write(&path, bytes).unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(thumbnail.timings.get(ThumbnailStage::SourceRead).is_some());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::FormatDetect)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_some()
        );
        assert!(thumbnail.timings.get(ThumbnailStage::RgbaConvert).is_none());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::ResizeCanvas)
                .is_some()
        );
        assert!(thumbnail.timings.get(ThumbnailStage::PngEncode).is_some());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::EmbeddedThumbnailScan)
                .is_none()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::EmbeddedThumbnailDecode)
                .is_none()
        );
        assert!(thumbnail.timings.get(ThumbnailStage::SvgParse).is_none());
        assert!(thumbnail.timings.get(ThumbnailStage::SvgRender).is_none());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::SvgUnpremultiply)
                .is_none()
        );
        assert!(thumbnail.timings.get(ThumbnailStage::TiffIfdScan).is_none());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffRawSample)
                .is_none()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffChunkDecode)
                .is_none()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffChunkSample)
                .is_none()
        );
    }

    #[test]
    fn tiff_thumbnail_uses_fast_raw_sampler_for_large_uncompressed_rgb_and_rgba() {
        let temp = TempDir::new();
        let fixtures = [
            (
                temp.path().join("rgb.tif"),
                tiff_rgb8_bytes(512, 384, &[30, 140, 220]),
            ),
            (
                temp.path().join("rgba.tiff"),
                tiff_rgba8_bytes(512, 384, &[220, 120, 30, 200]),
            ),
        ];

        for (path, bytes) in fixtures {
            fs::write(&path, bytes).unwrap();
            let cancel = AtomicBool::new(false);

            let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

            assert!(thumbnail.result.is_ok());
            assert!(thumbnail.timings.get(ThumbnailStage::TiffIfdScan).is_some());
            assert!(
                thumbnail
                    .timings
                    .get(ThumbnailStage::TiffRawSample)
                    .is_some()
            );
            assert!(
                thumbnail
                    .timings
                    .get(ThumbnailStage::TiffChunkDecode)
                    .is_none()
            );
            assert!(
                thumbnail
                    .timings
                    .get(ThumbnailStage::RasterDecode)
                    .is_none()
            );
            let decoded = image::load_from_memory(&thumbnail.result.unwrap())
                .unwrap()
                .into_rgba8();
            assert_eq!(decoded.dimensions(), (128, 96));
        }
    }

    #[test]
    fn tiff_thumbnail_reuses_chunk_decoder_for_lzw_rgb8() {
        let temp = TempDir::new();
        let path = temp.path().join("lzw-rgb.tif");
        fs::write(&path, tiff_rgb8_lzw_bytes(512, 384, 8, &[30, 140, 220])).unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffChunkDecode)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_none()
        );
        let decoded = image::load_from_memory(&thumbnail.result.unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (128, 96));
    }

    #[test]
    fn tiff_thumbnail_fast_path_detects_tiff_magic_without_known_extension() {
        let temp = TempDir::new();
        let path = temp.path().join("scan");
        fs::write(&path, tiff_rgb8_bytes(64, 64, &[30, 140, 220])).unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(thumbnail.timings.get(ThumbnailStage::TiffIfdScan).is_some());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffRawSample)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_none()
        );
    }

    #[test]
    fn tiff_thumbnail_selects_smallest_sufficient_reduced_ifd() {
        let temp = TempDir::new();
        let path = temp.path().join("reduced.tif");
        fs::write(
            &path,
            tiff_rgb8_directories_bytes(&[
                (1024, 768, [220, 30, 30], false),
                (96, 72, [30, 220, 30], true),
                (256, 192, [30, 30, 220], true),
            ]),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(thumbnail.timings.get(ThumbnailStage::TiffIfdScan).is_some());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffRawSample)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_none()
        );
        let decoded = image::load_from_memory(&thumbnail.result.unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (128, 96));
        let pixel = decoded.get_pixel(64, 48);
        assert!(
            pixel[2] > pixel[0] && pixel[2] > pixel[1],
            "expected sufficient reduced blue IFD to be selected, got {pixel:?}"
        );
    }

    #[test]
    fn tiff_thumbnail_selects_smallest_sufficient_reduced_sub_ifd_for_each_target() {
        let temp = TempDir::new();
        let path = temp.path().join("sub-ifd-pyramid.tif");
        fs::write(
            &path,
            tiff_rgb8_sub_ifd_bytes(
                (1024, 768, [220, 30, 30]),
                &[
                    (96, 72, [30, 220, 30], false),
                    (256, 192, [30, 30, 220], false),
                    (512, 384, [220, 220, 30], false),
                ],
                false,
            ),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);

        let standard = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);
        let hover = load_hover_image_preview_png_with_cancel_timed(&path, 400, &cancel, true);

        let standard = image::load_from_memory(&standard.result.unwrap())
            .unwrap()
            .into_rgba8();
        let hover = image::load_from_memory(&hover.result.unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(standard.dimensions(), (128, 96));
        assert_eq!(hover.dimensions(), (400, 300));
        let standard_pixel = standard.get_pixel(64, 48);
        assert!(standard_pixel[2] > standard_pixel[0] && standard_pixel[2] > standard_pixel[1]);
        let hover_pixel = hover.get_pixel(200, 150);
        assert!(hover_pixel[0] > 180 && hover_pixel[1] > 180 && hover_pixel[2] < 80);
    }

    #[test]
    fn tiff_thumbnail_skips_malformed_and_unsupported_reduced_sub_ifds() {
        let temp = TempDir::new();
        let path = temp.path().join("sub-ifd-fallback.tif");
        fs::write(
            &path,
            tiff_rgb8_sub_ifd_bytes(
                (1024, 768, [220, 30, 30]),
                &[
                    (256, 192, [30, 220, 30], true),
                    (512, 384, [30, 30, 220], false),
                ],
                true,
            ),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_none()
        );
        let decoded = image::load_from_memory(&thumbnail.result.unwrap())
            .unwrap()
            .into_rgba8();
        let pixel = decoded.get_pixel(64, 48);
        assert!(pixel[2] > pixel[0] && pixel[2] > pixel[1]);
    }

    #[test]
    fn tiff_root_reader_patches_classic_and_big_tiff_offsets_in_both_byte_orders() {
        let fixtures = [
            (
                b"II*\0\x08\0\0\0".as_slice(),
                0x1234u64,
                4usize,
                4usize,
                true,
            ),
            (
                b"MM\0*\0\0\0\x08".as_slice(),
                0x1234u64,
                4usize,
                4usize,
                false,
            ),
            (
                b"II+\0\x08\0\0\0\x10\0\0\0\0\0\0\0".as_slice(),
                0x1234_5678_9abcu64,
                8usize,
                8usize,
                true,
            ),
            (
                b"MM\0+\0\x08\0\0\0\0\0\0\0\0\0\x10".as_slice(),
                0x1234_5678_9abcu64,
                8usize,
                8usize,
                false,
            ),
        ];

        for (header, offset, start, len, little_endian) in fixtures {
            let mut reader =
                TiffRootReader::new(Cursor::new(header.to_vec()), Some(offset)).unwrap();
            let mut patched = Vec::new();
            reader.read_to_end(&mut patched).unwrap();
            let expected = if len == 4 {
                if little_endian {
                    (offset as u32).to_le_bytes().to_vec()
                } else {
                    (offset as u32).to_be_bytes().to_vec()
                }
            } else if little_endian {
                offset.to_le_bytes().to_vec()
            } else {
                offset.to_be_bytes().to_vec()
            };
            assert_eq!(&patched[start..start + len], expected.as_slice());
        }
    }

    #[test]
    fn tiff_thumbnail_decoder_downcasts_16_bit_samples_before_resize() {
        let temp = TempDir::new();
        let path = temp.path().join("rgb16.tif");
        fs::write(&path, tiff_rgb16_bytes(64, 64, &[0xf000, 0x1000, 0x8000])).unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffRawSample)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_none()
        );
        let decoded = image::load_from_memory(&thumbnail.result.unwrap())
            .unwrap()
            .into_rgba8();
        let pixel = decoded.get_pixel(64, 64);
        assert!(
            pixel[0] > 220 && pixel[1] < 32 && pixel[2] > 110 && pixel[2] < 150,
            "expected 16-bit samples to be downcast, got {pixel:?}"
        );
    }

    #[test]
    fn tiff_thumbnail_decoder_handles_white_is_zero_grayscale() {
        let temp = TempDir::new();
        let path = temp.path().join("white-is-zero.tif");
        let mut data = Vec::new();
        for _ in 0..4 {
            data.extend_from_slice(&[0, 0, 255, 255]);
        }
        fs::write(
            &path,
            tiff_white_is_zero_gray8_deflate_bytes(4, 4, 1, &data),
        )
        .unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(thumbnail.timings.get(ThumbnailStage::TiffIfdScan).is_some());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffRawSample)
                .is_none()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffChunkDecode)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffChunkSample)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_none()
        );
        let decoded = image::load_from_memory(&thumbnail.result.unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (128, 128));

        let white = decoded.get_pixel(16, 64);
        assert!(
            white[0] > 240 && white[1] > 240 && white[2] > 240 && white[3] == 255,
            "expected encoded zero to render white, got {white:?}"
        );
        let black = decoded.get_pixel(96, 64);
        assert!(
            black[0] < 16 && black[1] < 16 && black[2] < 16 && black[3] == 255,
            "expected encoded 255 to render black, got {black:?}"
        );
    }

    #[test]
    fn tiff_thumbnail_falls_back_to_content_sniffing_for_png_payload() {
        let temp = TempDir::new();
        let path = temp.path().join("actually-png.tif");
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(4, 2));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        fs::write(&path, bytes).unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(thumbnail.timings.get(ThumbnailStage::TiffIfdScan).is_none());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffRawSample)
                .is_none()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_some()
        );
        let decoded = image::load_from_memory(&thumbnail.result.unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (128, 64));
    }

    #[test]
    fn unsupported_tiff_fast_path_falls_back_to_generic_decoder() {
        let temp = TempDir::new();
        let path = temp.path().join("cmyk.tif");
        fs::write(&path, tiff_cmyk8_bytes(16, 16, &[0, 255, 255, 0])).unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(thumbnail.timings.get(ThumbnailStage::TiffIfdScan).is_some());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::TiffRawSample)
                .is_none()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_some()
        );
        let decoded = image::load_from_memory(&thumbnail.result.unwrap())
            .unwrap()
            .into_rgba8();
        assert_eq!(decoded.dimensions(), (128, 128));
    }

    #[test]
    fn tiff_fast_decoder_honors_cancellation_during_decode() {
        let bytes = tiff_rgb8_bytes(512, 384, &[30, 140, 220]);
        let cancel = Arc::new(AtomicBool::new(false));
        let reader = CancellingReader {
            inner: Cursor::new(bytes),
            cancel: cancel.clone(),
            read_count: 0,
            cancel_after_read: usize::MAX,
        };
        let mut decoder =
            tiff::decoder::Decoder::new(BufReader::new(reader)).expect("open test tiff");
        let metadata = tiff_current_image_metadata(&mut decoder).expect("read tiff metadata");
        {
            let reader = decoder.inner().get_mut();
            reader.cancel_after_read = reader.read_count + 1;
        }
        let mut timings = ImageThumbnailExtractionTimings::default();

        let result = load_uncompressed_stripped_tiff_thumbnail_rgba(
            &mut decoder,
            metadata,
            128,
            cancel.as_ref(),
            true,
            &mut timings,
        );

        assert!(matches!(result, Err(TiffFastThumbnailError::Cancelled)));
        assert!(timings.get(ThumbnailStage::TiffRawSample).is_some());
    }

    #[test]
    fn tiff_fast_decoder_reads_sparse_rows_for_very_wide_uncompressed_strips() {
        let width = 3_000_000;
        let height = 2;
        let bytes = tiff_rgb8_bytes(width, height, &[30, 140, 220]);
        let cancel = AtomicBool::new(false);
        let reader = CountingReader {
            inner: Cursor::new(bytes),
            read_bytes: 0,
        };
        let mut decoder = tiff::decoder::Decoder::new(BufReader::with_capacity(1, reader))
            .expect("open test tiff");
        let metadata = tiff_current_image_metadata(&mut decoder).expect("read tiff metadata");
        let row_bytes = tiff_row_bytes(metadata).unwrap();
        let read_before_sample = decoder.inner().get_ref().read_bytes;
        let mut timings = ImageThumbnailExtractionTimings::default();

        let thumbnail = load_uncompressed_stripped_tiff_thumbnail_rgba(
            &mut decoder,
            metadata,
            128,
            &cancel,
            true,
            &mut timings,
        )
        .expect("decode sparse thumbnail");

        let sample_read_bytes = decoder.inner().get_ref().read_bytes - read_before_sample;
        assert_eq!(thumbnail.dimensions(), (128, 1));
        assert!(timings.get(ThumbnailStage::TiffRawSample).is_some());
        assert!(
            sample_read_bytes < row_bytes / 8,
            "expected sparse sampling to read far less than a full row; read {sample_read_bytes} of {row_bytes} bytes"
        );
    }

    #[test]
    fn svg_thumbnail_png_preserves_aspect_ratio() {
        let temp = TempDir::new();
        let path = temp.path().join("vector.svg");
        fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="250"><rect width="1000" height="250" fill="red"/></svg>"#,
        )
        .unwrap();

        let thumbnail = load_image_thumbnail_png(&path, 128).unwrap();
        let decoded = image::load_from_memory(&thumbnail).unwrap().into_rgba8();

        assert_eq!(decoded.dimensions(), (128, 32));
    }

    #[test]
    fn timed_svg_thumbnail_records_extraction_stages() {
        let temp = TempDir::new();
        let path = temp.path().join("vector.svg");
        fs::write(
            &path,
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="1000" height="250"><rect width="1000" height="250" fill="red"/></svg>"#,
        )
        .unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(thumbnail.timings.get(ThumbnailStage::SourceRead).is_some());
        assert!(thumbnail.timings.get(ThumbnailStage::SvgParse).is_some());
        assert!(thumbnail.timings.get(ThumbnailStage::SvgRender).is_some());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::SvgUnpremultiply)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::ResizeCanvas)
                .is_none()
        );
        assert!(thumbnail.timings.get(ThumbnailStage::PngEncode).is_some());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::EmbeddedThumbnailScan)
                .is_none()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::EmbeddedThumbnailDecode)
                .is_none()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::FormatDetect)
                .is_none()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_none()
        );
        assert!(thumbnail.timings.get(ThumbnailStage::RgbaConvert).is_none());
    }

    #[test]
    fn thumbnail_decode_falls_back_to_content_sniffing_for_mismatched_extension() {
        let temp = TempDir::new();
        let path = temp.path().join("actually-png.jpg");
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(4, 2));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        fs::write(&path, bytes).unwrap();

        let thumbnail = load_image_thumbnail_png(&path, 128).unwrap();
        let decoded = image::load_from_memory(&thumbnail).unwrap().into_rgba8();

        assert_eq!(decoded.dimensions(), (128, 64));
    }

    #[test]
    fn jpeg_thumbnail_uses_embedded_exif_thumbnail_when_present() {
        let temp = TempDir::new();
        let path = temp.path().join("photo.jpg");
        let primary = jpeg_bytes(320, 160, [220, 20, 20]);
        let embedded = jpeg_bytes(160, 80, [20, 220, 20]);
        fs::write(&path, jpeg_with_embedded_thumbnail(&primary, &embedded)).unwrap();
        let cancel = AtomicBool::new(false);

        let thumbnail = load_image_thumbnail_png_with_cancel_timed(&path, 128, &cancel, true);

        assert!(thumbnail.result.is_ok());
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::EmbeddedThumbnailScan)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::EmbeddedThumbnailDecode)
                .is_some()
        );
        assert!(
            thumbnail
                .timings
                .get(ThumbnailStage::RasterDecode)
                .is_none()
        );

        let bytes = thumbnail.result.unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap().into_rgba8();
        let pixel = decoded.get_pixel(64, 32);
        assert!(
            pixel[1] > pixel[0],
            "expected embedded green thumbnail to be used, got {pixel:?}"
        );
    }

    #[test]
    fn jpeg_hover_preview_rejects_an_undersized_embedded_thumbnail() {
        let temp = TempDir::new();
        let path = temp.path().join("photo.jpg");
        let primary = jpeg_bytes(16, 16, [220, 20, 20]);
        let embedded = jpeg_bytes(2, 1, [20, 220, 20]);
        fs::write(&path, jpeg_with_embedded_thumbnail(&primary, &embedded)).unwrap();
        let cancel = AtomicBool::new(false);

        let preview = load_hover_image_preview_png_with_cancel_timed(&path, 400, &cancel, true);

        assert!(preview.result.is_ok());
        assert!(
            preview
                .timings
                .get(ThumbnailStage::EmbeddedThumbnailScan)
                .is_some()
        );
        assert!(
            preview
                .timings
                .get(ThumbnailStage::EmbeddedThumbnailDecode)
                .is_none()
        );
        assert!(preview.timings.get(ThumbnailStage::RasterDecode).is_some());

        let bytes = preview.result.unwrap();
        let decoded = image::load_from_memory(&bytes).unwrap().into_rgba8();
        let pixel = decoded.get_pixel(200, 200);
        assert!(
            pixel[0] > pixel[1],
            "expected primary red image to be used, got {pixel:?}"
        );
    }

    fn jpeg_bytes(width: u32, height: u32, rgb: [u8; 3]) -> Vec<u8> {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb(rgb),
        ));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Jpeg)
            .unwrap();
        bytes
    }

    fn tiff_rgb8_bytes(width: u32, height: u32, rgb: &[u8; 3]) -> Vec<u8> {
        let mut data = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..(width * height) {
            data.extend_from_slice(rgb);
        }
        encode_tiff::<tiff::encoder::colortype::RGB8, u8>(width, height, 16, &data)
    }

    fn tiff_rgba8_bytes(width: u32, height: u32, rgba: &[u8; 4]) -> Vec<u8> {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            data.extend_from_slice(rgba);
        }
        encode_tiff::<tiff::encoder::colortype::RGBA8, u8>(width, height, 16, &data)
    }

    fn tiff_rgb16_bytes(width: u32, height: u32, rgb: &[u16; 3]) -> Vec<u8> {
        let mut data = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..(width * height) {
            data.extend_from_slice(rgb);
        }
        encode_tiff::<tiff::encoder::colortype::RGB16, u16>(width, height, 16, &data)
    }

    fn tiff_rgb8_lzw_bytes(width: u32, height: u32, rows_per_strip: u32, rgb: &[u8; 3]) -> Vec<u8> {
        let mut data = Vec::with_capacity((width * height * 3) as usize);
        for _ in 0..(width * height) {
            data.extend_from_slice(rgb);
        }
        let mut bytes = Vec::new();
        {
            let cursor = Cursor::new(&mut bytes);
            let mut encoder = tiff::encoder::TiffEncoder::new(cursor)
                .unwrap()
                .with_compression(tiff::encoder::Compression::Lzw);
            let mut image = encoder
                .new_image::<tiff::encoder::colortype::RGB8>(width, height)
                .unwrap();
            image.rows_per_strip(rows_per_strip).unwrap();
            image.write_data(data.as_slice()).unwrap();
        }
        bytes
    }

    fn tiff_cmyk8_bytes(width: u32, height: u32, cmyk: &[u8; 4]) -> Vec<u8> {
        let mut data = Vec::with_capacity((width * height * 4) as usize);
        for _ in 0..(width * height) {
            data.extend_from_slice(cmyk);
        }
        encode_tiff::<tiff::encoder::colortype::CMYK8, u8>(width, height, 16, &data)
    }

    fn tiff_rgb8_directories_bytes(images: &[(u32, u32, [u8; 3], bool)]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let cursor = Cursor::new(&mut bytes);
            let mut encoder = tiff::encoder::TiffEncoder::new(cursor).unwrap();
            for (width, height, rgb, reduced) in images {
                let mut data = Vec::with_capacity((*width * *height * 3) as usize);
                for _ in 0..(*width * *height) {
                    data.extend_from_slice(rgb);
                }
                let mut directory = encoder.image_directory().unwrap();
                let strip_offset = directory.write_data(&data[..]).unwrap();
                directory
                    .write_tag(
                        tiff::tags::Tag::NewSubfileType,
                        if *reduced {
                            TIFF_REDUCED_IMAGE_SUBFILE_BIT
                        } else {
                            0
                        },
                    )
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::ImageWidth, *width)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::ImageLength, *height)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::BitsPerSample, &[8u16, 8, 8][..])
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::Compression, 1u16)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::PhotometricInterpretation, 2u16)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::StripOffsets, strip_offset as u32)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::RowsPerStrip, *height)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::StripByteCounts, data.len() as u32)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::SamplesPerPixel, 3u16)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::PlanarConfiguration, 1u16)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::SampleFormat, &[1u16, 1, 1][..])
                    .unwrap();
                directory.finish().unwrap();
            }
        }
        bytes
    }

    fn tiff_rgb8_sub_ifd_bytes(
        primary: (u32, u32, [u8; 3]),
        reduced: &[(u32, u32, [u8; 3], bool)],
        include_malformed_offset: bool,
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let cursor = Cursor::new(&mut bytes);
            let mut encoder = tiff::encoder::TiffEncoder::new(cursor).unwrap();
            let mut sub_ifd_offsets = Vec::new();
            if include_malformed_offset {
                sub_ifd_offsets.push(u32::MAX);
            }

            for (width, height, rgb, unsupported) in reduced {
                let samples = if *unsupported { 4usize } else { 3usize };
                let mut data = Vec::with_capacity((*width * *height) as usize * samples);
                for _ in 0..(*width * *height) {
                    data.extend_from_slice(rgb);
                    if *unsupported {
                        data.push(0);
                    }
                }
                let mut directory = encoder.extra_directory().unwrap();
                let strip_offset = directory.write_data(&data[..]).unwrap();
                directory
                    .write_tag(
                        tiff::tags::Tag::NewSubfileType,
                        TIFF_REDUCED_IMAGE_SUBFILE_BIT,
                    )
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::ImageWidth, *width)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::ImageLength, *height)
                    .unwrap();
                if *unsupported {
                    directory
                        .write_tag(tiff::tags::Tag::BitsPerSample, &[8u16, 8, 8, 8][..])
                        .unwrap();
                } else {
                    directory
                        .write_tag(tiff::tags::Tag::BitsPerSample, &[8u16, 8, 8][..])
                        .unwrap();
                }
                directory
                    .write_tag(tiff::tags::Tag::Compression, 1u16)
                    .unwrap();
                directory
                    .write_tag(
                        tiff::tags::Tag::PhotometricInterpretation,
                        if *unsupported { 5u16 } else { 2u16 },
                    )
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::StripOffsets, strip_offset as u32)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::RowsPerStrip, *height)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::StripByteCounts, data.len() as u32)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::SamplesPerPixel, samples as u16)
                    .unwrap();
                directory
                    .write_tag(tiff::tags::Tag::PlanarConfiguration, 1u16)
                    .unwrap();
                directory
                    .write_tag(
                        tiff::tags::Tag::SampleFormat,
                        vec![1u16; samples].as_slice(),
                    )
                    .unwrap();
                let offset = directory.finish_with_offsets().unwrap().pointer.0;
                sub_ifd_offsets.push(offset as u32);
            }

            let (width, height, rgb) = primary;
            let mut data = Vec::with_capacity((width * height * 3) as usize);
            for _ in 0..(width * height) {
                data.extend_from_slice(&rgb);
            }
            let mut directory = encoder.image_directory().unwrap();
            let strip_offset = directory.write_data(&data[..]).unwrap();
            directory
                .write_tag(tiff::tags::Tag::SubIfd, sub_ifd_offsets.as_slice())
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::NewSubfileType, 0u32)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::ImageWidth, width)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::ImageLength, height)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::BitsPerSample, &[8u16, 8, 8][..])
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::Compression, 1u16)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::PhotometricInterpretation, 2u16)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::StripOffsets, strip_offset as u32)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::RowsPerStrip, height)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::StripByteCounts, data.len() as u32)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::SamplesPerPixel, 3u16)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::PlanarConfiguration, 1u16)
                .unwrap();
            directory
                .write_tag(tiff::tags::Tag::SampleFormat, &[1u16, 1, 1][..])
                .unwrap();
            directory.finish().unwrap();
        }
        bytes
    }

    struct WhiteGray8;

    impl tiff::encoder::colortype::ColorType for WhiteGray8 {
        type Inner = u8;

        const TIFF_VALUE: tiff::tags::PhotometricInterpretation =
            tiff::tags::PhotometricInterpretation::WhiteIsZero;
        const BITS_PER_SAMPLE: &'static [u16] = &[8];
        const SAMPLE_FORMAT: &'static [tiff::tags::SampleFormat] =
            &[tiff::tags::SampleFormat::Uint];

        fn horizontal_predict(row: &[Self::Inner], result: &mut Vec<Self::Inner>) {
            result.extend_from_slice(row);
        }
    }

    fn tiff_white_is_zero_gray8_deflate_bytes(
        width: u32,
        height: u32,
        rows_per_strip: u32,
        data: &[u8],
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let cursor = Cursor::new(&mut bytes);
            let mut encoder = tiff::encoder::TiffEncoder::new(cursor)
                .unwrap()
                .with_compression(tiff::encoder::Compression::Deflate(
                    tiff::encoder::DeflateLevel::Fast,
                ));
            let mut image = encoder.new_image::<WhiteGray8>(width, height).unwrap();
            image.rows_per_strip(rows_per_strip).unwrap();
            image.write_data(data).unwrap();
        }
        bytes
    }

    fn encode_tiff<C, T>(width: u32, height: u32, rows_per_strip: u32, data: &[T]) -> Vec<u8>
    where
        C: tiff::encoder::colortype::ColorType<Inner = T>,
        [T]: tiff::encoder::TiffValue,
    {
        let mut bytes = Vec::new();
        {
            let cursor = Cursor::new(&mut bytes);
            let mut encoder = tiff::encoder::TiffEncoder::new(cursor).unwrap();
            let mut image = encoder.new_image::<C>(width, height).unwrap();
            image.rows_per_strip(rows_per_strip).unwrap();
            image.write_data(data).unwrap();
        }
        bytes
    }

    struct CancellingReader {
        inner: Cursor<Vec<u8>>,
        cancel: Arc<AtomicBool>,
        read_count: usize,
        cancel_after_read: usize,
    }

    impl Read for CancellingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let read = self.inner.read(buf)?;
            self.read_count += 1;
            if self.read_count >= self.cancel_after_read {
                self.cancel.store(true, Ordering::Relaxed);
            }
            Ok(read)
        }
    }

    impl Seek for CancellingReader {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    struct CountingReader {
        inner: Cursor<Vec<u8>>,
        read_bytes: u64,
    }

    impl Read for CountingReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let read = self.inner.read(buf)?;
            self.read_bytes += read as u64;
            Ok(read)
        }
    }

    impl Seek for CountingReader {
        fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    fn jpeg_with_embedded_thumbnail(primary: &[u8], thumbnail: &[u8]) -> Vec<u8> {
        assert!(primary.starts_with(&[0xff, 0xd8]));
        let tiff = exif_tiff_with_jpeg_thumbnail(thumbnail);
        let app1_len = 2 + 6 + tiff.len();
        let mut jpeg = Vec::new();
        jpeg.extend_from_slice(&primary[..2]);
        jpeg.extend_from_slice(&[0xff, 0xe1]);
        jpeg.extend_from_slice(&(app1_len as u16).to_be_bytes());
        jpeg.extend_from_slice(b"Exif\0\0");
        jpeg.extend_from_slice(&tiff);
        jpeg.extend_from_slice(&primary[2..]);
        jpeg
    }

    fn exif_tiff_with_jpeg_thumbnail(thumbnail: &[u8]) -> Vec<u8> {
        let ifd0_offset = 8usize;
        let ifd1_offset = ifd0_offset + 2 + 4;
        let jpeg_offset = ifd1_offset + 2 + 2 * 12 + 4;
        let mut tiff = Vec::new();
        tiff.extend_from_slice(b"II");
        tiff.extend_from_slice(&42u16.to_le_bytes());
        tiff.extend_from_slice(&(ifd0_offset as u32).to_le_bytes());
        tiff.extend_from_slice(&0u16.to_le_bytes());
        tiff.extend_from_slice(&(ifd1_offset as u32).to_le_bytes());
        tiff.extend_from_slice(&2u16.to_le_bytes());
        push_ifd_entry(&mut tiff, 0x0201, 4, 1, jpeg_offset as u32);
        push_ifd_entry(&mut tiff, 0x0202, 4, 1, thumbnail.len() as u32);
        tiff.extend_from_slice(&0u32.to_le_bytes());
        tiff.extend_from_slice(thumbnail);
        tiff
    }

    fn push_ifd_entry(tiff: &mut Vec<u8>, tag: u16, field_type: u16, count: u32, value: u32) {
        tiff.extend_from_slice(&tag.to_le_bytes());
        tiff.extend_from_slice(&field_type.to_le_bytes());
        tiff.extend_from_slice(&count.to_le_bytes());
        tiff.extend_from_slice(&value.to_le_bytes());
    }

    fn assert_render_image_size(preview: &PropertyImagePreview, width: u32, height: u32) {
        let size = preview.image.size(0);
        assert_eq!(size.width.0, width as i32);
        assert_eq!(size.height.0, height as i32);
    }

    fn write_test_png(path: &Path, width: u32, height: u32) {
        let image = image::DynamicImage::ImageRgba8(image::RgbaImage::new(width, height));
        let mut bytes = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut bytes), image::ImageFormat::Png)
            .unwrap();
        fs::write(path, bytes).unwrap();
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
