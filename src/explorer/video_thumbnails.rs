use std::{
    ffi::OsString,
    io::{BufRead, BufReader, Read},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, RecvTimeoutError},
    },
    thread,
    time::{Duration, Instant},
};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

use crate::explorer::video::{ffmpeg_executable_path, ffmpeg_seek_argument};

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x08000000;
const STATIC_THUMBNAIL_SEEK_SECONDS: f64 = 4.0;
const CHILD_POLL_INTERVAL: Duration = Duration::from_millis(4);
const STDERR_LIMIT: u64 = 64 * 1024;
const MAX_PPM_DIMENSION: u32 = 16_384;
const MAX_PPM_FRAME_BYTES: usize = 512 * 1024 * 1024;
const WINDOWS_COMMAND_LINE_SAFETY_LIMIT: usize = 24 * 1024;

/// Share a bounded CPU budget between independent static FFmpeg processes.
/// Filtering and encoding only work on one small output frame.
#[derive(Clone, Copy, Debug)]
pub(super) struct VideoThumbnailBudget {
    pub(super) shared: usize,
    pub(super) total: usize,
    decoder_threads: usize,
}

impl VideoThumbnailBudget {
    pub(super) fn current() -> Self {
        static BUDGET: std::sync::OnceLock<VideoThumbnailBudget> = std::sync::OnceLock::new();
        *BUDGET.get_or_init(|| {
            Self::for_cpus(
                thread::available_parallelism()
                    .map(usize::from)
                    .unwrap_or(4),
            )
        })
    }

    pub(super) fn for_cpus(cpus: usize) -> Self {
        let shared = super::thumbnail_io::concurrency_for(cpus);
        let total = (cpus / 3).clamp(shared, 8);
        Self {
            shared,
            total,
            decoder_threads: (cpus / total).clamp(1, 3),
        }
    }
}

// Launching eight Windows processes at once can delay both the first frame
// and the UI timer. Give the first group a head start on a cold grid. Apply
// this only after a cache miss, never to an individual seek retry.
#[cfg(any(target_os = "windows", test))]
#[derive(Default)]
struct VideoLaunchBurst {
    started: Option<Instant>,
    count: usize,
}

#[cfg(any(target_os = "windows", test))]
impl VideoLaunchBurst {
    fn delay(&mut self, now: Instant, budget: VideoThumbnailBudget) -> Duration {
        const HEAD_START: Duration = Duration::from_millis(10);
        if budget.total == budget.shared {
            return Duration::ZERO;
        }
        let started = self.started.get_or_insert(now);
        if now.duration_since(*started) >= HEAD_START {
            *started = now;
            self.count = 0;
        }
        self.count += 1;
        if self.count > budget.shared {
            HEAD_START.saturating_sub(now.duration_since(*started))
        } else {
            Duration::ZERO
        }
    }
}

#[cfg(target_os = "windows")]
fn pace_video_launch() {
    use std::sync::{LazyLock, Mutex};
    static BURST: LazyLock<Mutex<VideoLaunchBurst>> = LazyLock::new(Default::default);
    let delay = BURST
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .delay(Instant::now(), VideoThumbnailBudget::current());
    if !delay.is_zero() {
        thread::sleep(delay);
    }
}

#[derive(Debug)]
pub(super) struct VideoFrameRgba {
    pub(super) image: image::RgbaImage,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct VideoExtractionMetrics {
    pub(super) processes: usize,
    pub(super) frames: usize,
    pub(super) spawn: Duration,
    pub(super) first_frame: Option<Duration>,
    pub(super) stream_parse: Duration,
    pub(super) render_prepare: Duration,
    pub(super) total: Duration,
    pub(super) used_fallback: bool,
}

#[derive(Debug)]
pub(super) struct VideoExtraction<T> {
    pub(super) value: T,
    pub(super) metrics: VideoExtractionMetrics,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum VideoExtractionErrorKind {
    Cancelled,
    Spawn,
    Process,
    InvalidFrame,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct VideoExtractionError {
    pub(super) kind: VideoExtractionErrorKind,
    pub(super) message: String,
}

impl VideoExtractionError {
    fn new(kind: VideoExtractionErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }

    fn cancelled() -> Self {
        Self::new(
            VideoExtractionErrorKind::Cancelled,
            "Video frame extraction was cancelled.",
        )
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.kind == VideoExtractionErrorKind::Cancelled
    }

    fn permits_fallback(&self) -> bool {
        self.kind == VideoExtractionErrorKind::InvalidFrame
    }
}

impl std::fmt::Display for VideoExtractionError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub(super) fn load_video_thumbnail_rgba(
    path: &Path,
    size: u32,
    cancel: &AtomicBool,
) -> Result<VideoExtraction<image::RgbaImage>, VideoExtractionError> {
    if size == 0 {
        return Err(VideoExtractionError::new(
            VideoExtractionErrorKind::InvalidFrame,
            "Thumbnail target has no dimensions.",
        ));
    }
    if cancel.load(Ordering::Relaxed) {
        return Err(VideoExtractionError::cancelled());
    }

    let total_started = Instant::now();
    #[cfg(target_os = "windows")]
    pace_video_launch();
    match extract_static_video_thumbnail(path, size, cancel, |args| {
        run_ffmpeg_ppm_stream(args, cancel, |_, frame| Some(frame))
    }) {
        Ok(mut extraction) => {
            extraction.metrics.total = total_started.elapsed();
            log_video_thumbnail_metrics(path, &extraction.metrics, "ready");
            Ok(extraction)
        }
        Err(error) => {
            if crate::debug_options::icon_timings_enabled() {
                crate::debug_options::log_icon_timing(format_args!(
                    "video_thumbnails path={} outcome=failed total={:.3}ms error={}",
                    path.display(),
                    total_started.elapsed().as_secs_f64() * 1000.0,
                    error
                ));
            }
            Err(error)
        }
    }
}

fn extract_static_video_thumbnail(
    path: &Path,
    size: u32,
    cancel: &AtomicBool,
    mut run: impl FnMut(
        &[OsString],
    ) -> Result<VideoExtraction<Vec<VideoFrameRgba>>, VideoExtractionError>,
) -> Result<VideoExtraction<image::RgbaImage>, VideoExtractionError> {
    let mut extract = |seek, limited_probe| {
        if cancel.load(Ordering::Relaxed) {
            return Err(VideoExtractionError::cancelled());
        }
        let args = static_video_thumbnail_args(path, seek, size, limited_probe);
        let mut extraction = run(&args)?;
        let frame = extraction.value.pop().ok_or_else(|| {
            VideoExtractionError::new(
                VideoExtractionErrorKind::InvalidFrame,
                "ffmpeg did not return a video thumbnail frame.",
            )
        })?;
        Ok(VideoExtraction {
            value: frame.image,
            metrics: extraction.metrics,
        })
    };

    let seek = Some(STATIC_THUMBNAIL_SEEK_SECONDS);
    let mut previous_processes = 0;
    if path
        .extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("m2ts"))
    {
        match extract(seek, true) {
            Err(error)
                if matches!(
                    error.kind,
                    VideoExtractionErrorKind::Process | VideoExtractionErrorKind::InvalidFrame
                ) =>
            {
                previous_processes += 1;
            }
            result => return result,
        }
    }

    let mut extraction = match extract(seek, false) {
        Ok(extraction) => extraction,
        Err(error) if error.permits_fallback() => {
            previous_processes += 1;
            let mut extraction = extract(None, false)?;
            extraction.metrics.used_fallback = true;
            extraction
        }
        Err(error) => return Err(error),
    };
    extraction.metrics.processes += previous_processes;
    Ok(extraction)
}

pub(super) fn extract_video_frame_batch(
    path: &Path,
    seek_seconds: &[f64],
    cancel: &AtomicBool,
    mut on_frame: impl FnMut(usize, VideoFrameRgba),
) -> Result<VideoExtractionMetrics, VideoExtractionError> {
    if seek_seconds.is_empty() {
        return Ok(VideoExtractionMetrics::default());
    }

    let total_started = Instant::now();
    let batches = video_frame_batch_ranges(path, seek_seconds);
    let mut metrics = VideoExtractionMetrics::default();
    let mut emitted = 0usize;
    for range in batches {
        if cancel.load(Ordering::Relaxed) {
            return Err(VideoExtractionError::cancelled());
        }
        let args = video_frame_batch_args(path, &seek_seconds[range.clone()]);
        let extraction = run_ffmpeg_ppm_stream(&args, cancel, |index, frame| {
            on_frame(range.start + index, frame);
            None
        })?;
        emitted += extraction.metrics.frames;
        merge_metrics(&mut metrics, extraction.metrics);
    }
    if emitted == 0 {
        return Err(VideoExtractionError::new(
            VideoExtractionErrorKind::InvalidFrame,
            "ffmpeg did not return any video frames.",
        ));
    }
    metrics.total = total_started.elapsed();
    Ok(metrics)
}

fn merge_metrics(total: &mut VideoExtractionMetrics, next: VideoExtractionMetrics) {
    total.processes += next.processes;
    total.frames += next.frames;
    total.spawn += next.spawn;
    total.stream_parse += next.stream_parse;
    total.render_prepare += next.render_prepare;
    if total.first_frame.is_none() {
        total.first_frame = next.first_frame;
    }
}

fn static_video_thumbnail_args(
    path: &Path,
    seek_seconds: Option<f64>,
    size: u32,
    limited_probe: bool,
) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-nostdin"),
        OsString::from("-threads"),
        OsString::from(VideoThumbnailBudget::current().decoder_threads.to_string()),
        OsString::from("-filter_threads"),
        OsString::from("1"),
    ];
    if limited_probe {
        // A single frame at a fixed timestamp does not need an end-of-file duration scan.
        args.extend(
            ["-probesize", "2M", "-skip_estimate_duration_from_pts", "1"].map(OsString::from),
        );
    }
    if let Some(seek_seconds) = seek_seconds {
        args.extend([
            OsString::from("-ss"),
            OsString::from(ffmpeg_seek_argument(seek_seconds)),
        ]);
    }
    args.extend([
        OsString::from("-i"),
        crate::os_paths::native_path(path),
        OsString::from("-map"),
        OsString::from("0:v:0"),
        OsString::from("-an"),
        OsString::from("-sn"),
        OsString::from("-dn"),
        OsString::from("-frames:v"),
        OsString::from("1"),
        OsString::from("-vf"),
        OsString::from(format!(
            "scale={size}:{size}:force_original_aspect_ratio=decrease:flags=fast_bilinear,setsar=1,format=rgb24"
        )),
        OsString::from("-f"),
        OsString::from("image2pipe"),
        OsString::from("-vcodec"),
        OsString::from("ppm"),
        OsString::from("-threads"),
        OsString::from("1"),
        OsString::from("-"),
    ]);
    args
}

pub(super) fn video_frame_batch_args(path: &Path, seek_seconds: &[f64]) -> Vec<OsString> {
    let mut args = vec![
        OsString::from("-v"),
        OsString::from("error"),
        OsString::from("-nostdin"),
    ];
    let mut filters = Vec::with_capacity(seek_seconds.len());
    let mut concat_inputs = String::new();
    for (index, seek) in seek_seconds.iter().copied().enumerate() {
        args.extend([
            OsString::from("-ss"),
            OsString::from(ffmpeg_seek_argument(seek)),
            OsString::from("-i"),
            crate::os_paths::native_path(path),
        ]);
        filters.push(format!(
            "[{index}:v:0]trim=end_frame=1,setpts=PTS-STARTPTS,settb=AVTB[v{index}]"
        ));
        concat_inputs.push_str(&format!("[v{index}]"));
    }
    filters.push(format!(
        "{concat_inputs}concat=n={}:v=1:a=0[out]",
        seek_seconds.len()
    ));
    args.extend([
        OsString::from("-filter_complex"),
        OsString::from(filters.join(";")),
        OsString::from("-map"),
        OsString::from("[out]"),
        OsString::from("-an"),
        OsString::from("-sn"),
        OsString::from("-dn"),
        OsString::from("-fps_mode"),
        OsString::from("passthrough"),
        OsString::from("-frames:v"),
        OsString::from(seek_seconds.len().to_string()),
        OsString::from("-f"),
        OsString::from("image2pipe"),
        OsString::from("-vcodec"),
        OsString::from("ppm"),
        OsString::from("-"),
    ]);
    args
}

fn video_frame_batch_ranges(path: &Path, seek_seconds: &[f64]) -> Vec<std::ops::Range<usize>> {
    let all = 0..seek_seconds.len();
    if !cfg!(target_os = "windows")
        || estimated_command_line_len(&video_frame_batch_args(path, seek_seconds))
            <= WINDOWS_COMMAND_LINE_SAFETY_LIMIT
    {
        return vec![all];
    }

    let mut ranges = Vec::new();
    let mut start = 0usize;
    while start < seek_seconds.len() {
        let mut end = start + 1;
        while end < seek_seconds.len()
            && estimated_command_line_len(&video_frame_batch_args(path, &seek_seconds[start..=end]))
                <= WINDOWS_COMMAND_LINE_SAFETY_LIMIT
        {
            end += 1;
        }
        ranges.push(start..end);
        start = end;
    }
    ranges
}

fn estimated_command_line_len(args: &[OsString]) -> usize {
    args.iter()
        .map(|argument| argument.to_string_lossy().len().saturating_add(3))
        .sum()
}

enum ReaderEvent {
    Frame {
        frame: VideoFrameRgba,
        parse: Duration,
    },
    Done,
    Failed(String),
}

fn run_ffmpeg_ppm_stream(
    args: &[OsString],
    cancel: &AtomicBool,
    mut on_frame: impl FnMut(usize, VideoFrameRgba) -> Option<VideoFrameRgba>,
) -> Result<VideoExtraction<Vec<VideoFrameRgba>>, VideoExtractionError> {
    let program = ffmpeg_executable_path();
    run_program_ppm_stream(&program, args, cancel, &mut on_frame)
}

fn run_program_ppm_stream(
    program: &Path,
    args: &[OsString],
    cancel: &AtomicBool,
    mut on_frame: impl FnMut(usize, VideoFrameRgba) -> Option<VideoFrameRgba>,
) -> Result<VideoExtraction<Vec<VideoFrameRgba>>, VideoExtractionError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(VideoExtractionError::cancelled());
    }
    let total_started = Instant::now();
    let spawn_started = Instant::now();
    let mut command = Command::new(crate::os_paths::native_path(program));
    command
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(target_os = "windows")]
    command.creation_flags(CREATE_NO_WINDOW);

    let mut child = command.spawn().map_err(|error| {
        VideoExtractionError::new(
            VideoExtractionErrorKind::Spawn,
            format!("could not start ffmpeg: {error}"),
        )
    })?;
    let spawn_elapsed = spawn_started.elapsed();
    let stdout = child.stdout.take().ok_or_else(|| {
        VideoExtractionError::new(
            VideoExtractionErrorKind::Process,
            "ffmpeg did not provide frame output.",
        )
    })?;
    let stderr = child.stderr.take();

    let stderr_task = stderr.map(|stderr| {
        thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = stderr.take(STDERR_LIMIT).read_to_end(&mut bytes);
            bytes
        })
    });
    let (sender, receiver) = mpsc::channel();
    let reader_task = thread::spawn(move || {
        let mut reader = BufReader::new(stdout);
        loop {
            let parse_started = Instant::now();
            match read_ppm_frame(&mut reader) {
                Ok(Some(frame)) => {
                    if sender
                        .send(ReaderEvent::Frame {
                            frame,
                            parse: parse_started.elapsed(),
                        })
                        .is_err()
                    {
                        return;
                    }
                }
                Ok(None) => {
                    let _ = sender.send(ReaderEvent::Done);
                    return;
                }
                Err(error) => {
                    let _ = sender.send(ReaderEvent::Failed(error));
                    return;
                }
            }
        }
    });

    let mut metrics = VideoExtractionMetrics {
        processes: 1,
        spawn: spawn_elapsed,
        ..VideoExtractionMetrics::default()
    };
    let mut frames = Vec::new();
    let mut reader_done = false;
    let mut reader_error = None;
    let mut status = None;
    let mut owned_child = Some(child);

    loop {
        if cancel.load(Ordering::Relaxed) {
            if let Some(child) = owned_child.as_mut() {
                let _ = child.kill();
            }
            status = wait_for_child(owned_child.as_mut());
            break;
        }

        match receiver.recv_timeout(CHILD_POLL_INTERVAL) {
            Ok(ReaderEvent::Frame { frame, parse }) => {
                let parsed_at = total_started.elapsed();
                metrics.first_frame.get_or_insert(parsed_at);
                metrics.stream_parse += parse;
                let index = metrics.frames;
                metrics.frames += 1;
                let render_started = Instant::now();
                if let Some(frame) = on_frame(index, frame) {
                    frames.push(frame);
                }
                metrics.render_prepare += render_started.elapsed();
            }
            Ok(ReaderEvent::Done) => reader_done = true,
            Ok(ReaderEvent::Failed(error)) => {
                reader_error = Some(error);
                reader_done = true;
            }
            Err(RecvTimeoutError::Disconnected) => reader_done = true,
            Err(RecvTimeoutError::Timeout) => {}
        }

        if status.is_none()
            && let Some(child) = owned_child.as_mut()
        {
            status = child.try_wait().ok().flatten();
        }
        if reader_done && status.is_some() {
            break;
        }
    }

    if status.is_none() {
        status = wait_for_child(owned_child.as_mut());
    }
    drop(owned_child.take());
    let _ = reader_task.join();
    let stderr = stderr_task
        .and_then(|task| task.join().ok())
        .unwrap_or_default();
    metrics.total = total_started.elapsed();

    if cancel.load(Ordering::Relaxed) {
        return Err(VideoExtractionError::cancelled());
    }
    if let Some(error) = reader_error {
        return Err(VideoExtractionError::new(
            VideoExtractionErrorKind::InvalidFrame,
            format!("ffmpeg returned an invalid PPM frame: {error}"),
        ));
    }
    let Some(status) = status else {
        return Err(VideoExtractionError::new(
            VideoExtractionErrorKind::Process,
            "could not wait for ffmpeg.",
        ));
    };
    if !status.success() {
        return Err(process_error(status, &stderr));
    }
    if frames.is_empty() {
        return Err(VideoExtractionError::new(
            VideoExtractionErrorKind::InvalidFrame,
            "ffmpeg completed without returning a PPM frame.",
        ));
    }

    Ok(VideoExtraction {
        value: frames,
        metrics,
    })
}

fn wait_for_child(child: Option<&mut Child>) -> Option<ExitStatus> {
    child.and_then(|child| child.wait().ok())
}

fn process_error(status: ExitStatus, stderr: &[u8]) -> VideoExtractionError {
    let stderr = String::from_utf8_lossy(stderr).trim().to_owned();
    let message = if stderr.is_empty() {
        format!("ffmpeg exited with {status}")
    } else {
        format!("ffmpeg exited with {status}: {stderr}")
    };
    VideoExtractionError::new(VideoExtractionErrorKind::Process, message)
}

fn read_ppm_frame(reader: &mut impl BufRead) -> Result<Option<VideoFrameRgba>, String> {
    let Some(magic) = read_ppm_token(reader)? else {
        return Ok(None);
    };
    if magic != b"P6" {
        return Err(format!(
            "expected P6 magic, received {:?}",
            String::from_utf8_lossy(&magic)
        ));
    }
    let width = parse_ppm_u32(read_ppm_token(reader)?, "width")?;
    let height = parse_ppm_u32(read_ppm_token(reader)?, "height")?;
    let max_value = parse_ppm_u32(read_ppm_token(reader)?, "maximum channel value")?;
    if width == 0 || height == 0 || width > MAX_PPM_DIMENSION || height > MAX_PPM_DIMENSION {
        return Err(format!("invalid PPM dimensions {width}x{height}"));
    }
    if max_value != 255 {
        return Err(format!("unsupported PPM maximum channel value {max_value}"));
    }

    let rgb_len = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(3))
        .filter(|length| *length <= MAX_PPM_FRAME_BYTES)
        .ok_or_else(|| format!("PPM frame {width}x{height} is too large"))?;
    let mut rgb = vec![0u8; rgb_len];
    reader
        .read_exact(&mut rgb)
        .map_err(|error| format!("truncated PPM pixel data: {error}"))?;
    let rgba_len = usize::try_from(width)
        .ok()
        .and_then(|width| {
            usize::try_from(height)
                .ok()
                .and_then(|height| width.checked_mul(height))
        })
        .and_then(|pixels| pixels.checked_mul(4))
        .ok_or_else(|| format!("PPM frame {width}x{height} is too large"))?;
    let mut rgba = Vec::with_capacity(rgba_len);
    for pixel in rgb.chunks_exact(3) {
        rgba.extend_from_slice(&[pixel[0], pixel[1], pixel[2], 255]);
    }
    let image = image::RgbaImage::from_raw(width, height, rgba)
        .ok_or_else(|| "could not construct PPM image".to_owned())?;
    Ok(Some(VideoFrameRgba { image }))
}

fn read_ppm_token(reader: &mut impl BufRead) -> Result<Option<Vec<u8>>, String> {
    let mut token = Vec::new();
    let mut in_comment = false;
    loop {
        let available = reader
            .fill_buf()
            .map_err(|error| format!("could not read PPM header: {error}"))?;
        if available.is_empty() {
            return Ok((!token.is_empty()).then_some(token));
        }
        let mut consumed = 0usize;
        while consumed < available.len() {
            let byte = available[consumed];
            if in_comment {
                consumed += 1;
                if byte == b'\n' {
                    in_comment = false;
                }
                continue;
            }
            if byte == b'#' && token.is_empty() {
                in_comment = true;
                consumed += 1;
                continue;
            }
            if byte.is_ascii_whitespace() {
                consumed += 1;
                if !token.is_empty() {
                    reader.consume(consumed);
                    return Ok(Some(token));
                }
                continue;
            }
            token.push(byte);
            consumed += 1;
        }
        reader.consume(consumed);
    }
}

fn parse_ppm_u32(token: Option<Vec<u8>>, label: &str) -> Result<u32, String> {
    let token = token.ok_or_else(|| format!("missing PPM {label}"))?;
    std::str::from_utf8(&token)
        .ok()
        .and_then(|token| token.parse::<u32>().ok())
        .ok_or_else(|| format!("invalid PPM {label}"))
}

fn log_video_thumbnail_metrics(path: &Path, metrics: &VideoExtractionMetrics, outcome: &str) {
    if crate::debug_options::icon_timings_enabled() {
        crate::debug_options::log_icon_timing(format_args!(
            "video_thumbnails path={} outcome={} processes={} fallback={} spawn={:.3}ms first_frame={:.3}ms stream_parse={:.3}ms render_prepare={:.3}ms total={:.3}ms",
            path.display(),
            outcome,
            metrics.processes,
            metrics.used_fallback,
            metrics.spawn.as_secs_f64() * 1000.0,
            metrics.first_frame.unwrap_or_default().as_secs_f64() * 1000.0,
            metrics.stream_parse.as_secs_f64() * 1000.0,
            metrics.render_prepare.as_secs_f64() * 1000.0,
            metrics.total.as_secs_f64() * 1000.0,
        ));
    }
}

#[cfg(feature = "benchmarks")]
pub mod benchmark_support {
    use std::{
        path::Path,
        sync::{Arc, atomic::AtomicBool},
        thread,
    };

    pub fn load_video_thumbnail_for_benchmark(path: &Path, size: u32) -> usize {
        super::load_video_thumbnail_rgba(path, size, &AtomicBool::new(false))
            .map(|result| result.value.len())
            .unwrap_or_default()
    }

    pub fn load_video_thumbnail_batch_for_benchmark(paths: &[&Path], size: u32) -> usize {
        let paths = Arc::new(
            paths
                .iter()
                .map(|path| path.to_path_buf())
                .collect::<Vec<_>>(),
        );
        let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let ready = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let workers = super::VideoThumbnailBudget::current().total;
        thread::scope(|scope| {
            for _ in 0..workers {
                let paths = paths.clone();
                let next = next.clone();
                let ready = ready.clone();
                scope.spawn(move || {
                    loop {
                        let index = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(path) = paths.get(index) else {
                            break;
                        };
                        match super::load_video_thumbnail_rgba(path, size, &AtomicBool::new(false))
                        {
                            Ok(_) => {
                                ready.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            }
                            Err(error) => {
                                eprintln!(
                                    "video thumbnail benchmark failed for {}: {error}",
                                    path.display()
                                );
                            }
                        }
                    }
                });
            }
        });
        ready.load(std::sync::atomic::Ordering::Relaxed)
    }

    pub fn load_video_frame_batch_for_benchmark(path: &Path, seeks: &[f64]) -> usize {
        let mut frames = 0usize;
        let result =
            super::extract_video_frame_batch(path, seeks, &AtomicBool::new(false), |_, _| {
                frames += 1
            });
        result.map(|_| frames).unwrap_or_default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Cursor, path::PathBuf};

    fn ppm(width: u32, height: u32, rgb: &[u8]) -> Vec<u8> {
        let mut bytes = format!("P6\n{width} {height}\n255\n").into_bytes();
        bytes.extend_from_slice(rgb);
        bytes
    }

    #[test]
    fn parses_multiple_ppm_frames_and_comments() {
        let mut bytes = b"P6\n# frame one\n1 1\n255\n".to_vec();
        bytes.extend_from_slice(&[10, 20, 30]);
        bytes.extend(ppm(2, 1, &[40, 50, 60, 70, 80, 90]));
        let mut reader = BufReader::new(Cursor::new(bytes));

        let first = read_ppm_frame(&mut reader).unwrap().unwrap();
        let second = read_ppm_frame(&mut reader).unwrap().unwrap();

        assert_eq!(first.image.dimensions(), (1, 1));
        assert_eq!(first.image.as_raw(), &[10, 20, 30, 255]);
        assert_eq!(second.image.dimensions(), (2, 1));
        assert_eq!(second.image.as_raw(), &[40, 50, 60, 255, 70, 80, 90, 255]);
        assert!(read_ppm_frame(&mut reader).unwrap().is_none());
    }

    #[test]
    fn rejects_truncated_and_oversized_ppm_frames() {
        let mut truncated = BufReader::new(Cursor::new(ppm(2, 1, &[1, 2, 3])));
        assert!(
            read_ppm_frame(&mut truncated)
                .unwrap_err()
                .contains("truncated")
        );

        let bytes = format!("P6\n{} 1\n255\n", MAX_PPM_DIMENSION + 1).into_bytes();
        let mut oversized = BufReader::new(Cursor::new(bytes));
        assert!(
            read_ppm_frame(&mut oversized)
                .unwrap_err()
                .contains("dimensions")
        );
    }

    #[test]
    fn missing_ffmpeg_and_pre_cancelled_requests_are_distinct() {
        let missing = Path::new("definitely-missing-explorer-ffmpeg-test-binary");
        let active = AtomicBool::new(false);
        let missing_error =
            run_program_ppm_stream(missing, &[], &active, |_, frame| Some(frame)).unwrap_err();
        assert_eq!(missing_error.kind, VideoExtractionErrorKind::Spawn);

        let cancelled = AtomicBool::new(true);
        let cancelled_error =
            run_program_ppm_stream(missing, &[], &cancelled, |_, frame| Some(frame)).unwrap_err();
        assert_eq!(cancelled_error.kind, VideoExtractionErrorKind::Cancelled);
    }

    #[test]
    fn ppm_comments_may_cross_reader_buffer_boundaries() {
        let mut bytes = b"P6\n# comment longer than the tiny buffer\n1 1\n255\n".to_vec();
        bytes.extend_from_slice(&[1, 2, 3]);
        let mut reader = BufReader::with_capacity(4, Cursor::new(bytes));

        let frame = read_ppm_frame(&mut reader).unwrap().unwrap();
        assert_eq!(frame.image.as_raw(), &[1, 2, 3, 255]);
    }

    #[test]
    fn windows_only_delays_extra_launches_within_the_same_burst() {
        let mut burst = VideoLaunchBurst::default();
        let budget = VideoThumbnailBudget::for_cpus(32);
        let start = Instant::now();
        for _ in 0..4 {
            assert!(burst.delay(start, budget).is_zero());
        }
        assert_eq!(
            burst.delay(start + Duration::from_millis(3), budget),
            Duration::from_millis(7)
        );
        assert!(
            burst
                .delay(start + Duration::from_millis(10), budget)
                .is_zero()
        );
        for _ in 0..8 {
            assert!(
                burst
                    .delay(start, VideoThumbnailBudget::for_cpus(8))
                    .is_zero()
            );
        }
    }

    #[test]
    fn static_thumbnail_budget_bounds_processes_and_decoder_threads() {
        for (cpus, shared, total, decoder) in [
            (1, 2, 2, 1),
            (2, 2, 2, 1),
            (3, 3, 3, 1),
            (4, 4, 4, 1),
            (8, 4, 4, 2),
            (12, 4, 4, 3),
            (16, 4, 5, 3),
            (24, 4, 8, 3),
            (32, 4, 8, 3),
            (128, 4, 8, 3),
        ] {
            let budget = VideoThumbnailBudget::for_cpus(cpus);
            assert_eq!(
                (budget.shared, budget.total, budget.decoder_threads),
                (shared, total, decoder)
            );
        }
    }

    #[test]
    fn static_thumbnail_primary_args_seek_to_four_seconds_with_bounded_threads() {
        let args = static_video_thumbnail_args(
            Path::new("clip.mp4"),
            Some(STATIC_THUMBNAIL_SEEK_SECONDS),
            128,
            false,
        );
        let args = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        let index = |needle: &str| args.iter().position(|arg| arg == needle).unwrap();

        assert!(index("-ss") < index("-i"));
        assert_eq!(args[index("-ss") + 1], "4.000");
        assert!(!args.iter().any(|arg| arg == "-noaccurate_seek"));
        assert!(!args.iter().any(|arg| arg == "-skip_frame"));
        let threads = args
            .iter()
            .enumerate()
            .filter(|(_, arg)| *arg == "-threads")
            .map(|(i, _)| (i, args[i + 1].as_str()))
            .collect::<Vec<_>>();
        assert_eq!(threads.len(), 2);
        assert!(threads[0].0 < index("-i"));
        assert_eq!(
            threads[0].1,
            VideoThumbnailBudget::current().decoder_threads.to_string()
        );
        assert!(threads[1].0 > index("-i"));
        assert_eq!(threads[1].1, "1");
        assert_eq!(args[index("-filter_threads") + 1], "1");
        assert_eq!(args[index("-i") + 1], "clip.mp4");
        assert_eq!(args[index("-map") + 1], "0:v:0");
        assert_eq!(args[index("-frames:v") + 1], "1");
        assert_eq!(args[index("-vcodec") + 1], "ppm");
        assert!(args[index("-vf") + 1].contains("fast_bilinear"));
        assert!(args[index("-vf") + 1].contains("format=rgb24"));
    }

    #[cfg(feature = "benchmarks")]
    #[test]
    #[ignore = "requires FFmpeg with libx264 and MPEG-2 encoding"]
    fn static_grid_matches_single_threaded_pixels_and_fallbacks() {
        let temp = tempfile::tempdir().unwrap();
        let grid = crate::performance::fixtures::ensure_video_grid(temp.path(), 6).unwrap();
        let cancel = AtomicBool::new(false);
        for entry in std::fs::read_dir(grid).unwrap() {
            let path = entry.unwrap().path();
            let reference = extract_static_video_thumbnail(&path, 128, &cancel, |args| {
                // Reproduce the old invocation with one decoder thread and FFmpeg's
                // default filter and encoder settings.
                let mut original = Vec::new();
                let mut args = args.iter();
                while let Some(arg) = args.next() {
                    if arg == "-threads" || arg == "-filter_threads" {
                        args.next().unwrap();
                    } else {
                        original.push(arg.clone());
                    }
                }
                original.splice(3..3, ["-threads", "1"].map(OsString::from));
                run_ffmpeg_ppm_stream(&original, &cancel, |_, frame| Some(frame))
            })
            .unwrap();
            let actual = load_video_thumbnail_rgba(&path, 128, &cancel).unwrap();
            assert!(
                actual.value == reference.value,
                "pixel mismatch for {path:?}"
            );
            assert_eq!(
                actual.metrics.used_fallback,
                path.ends_with("video-05.mp4"),
                "{path:?}"
            );
            assert_eq!(
                actual.metrics.processes, reference.metrics.processes,
                "{path:?}"
            );
        }
        let malformed = temp.path().join("malformed.mp4");
        std::fs::write(&malformed, b"not a video").unwrap();
        assert_eq!(
            load_video_thumbnail_rgba(&malformed, 128, &cancel)
                .unwrap_err()
                .kind,
            VideoExtractionErrorKind::Process
        );
    }

    fn static_frame_result(frames: Vec<VideoFrameRgba>) -> VideoExtraction<Vec<VideoFrameRgba>> {
        VideoExtraction {
            metrics: VideoExtractionMetrics {
                processes: 1,
                frames: frames.len(),
                ..VideoExtractionMetrics::default()
            },
            value: frames,
        }
    }

    fn test_static_frame() -> VideoFrameRgba {
        VideoFrameRgba {
            image: image::RgbaImage::new(1, 1),
        }
    }

    #[test]
    fn only_m2ts_static_thumbnails_use_the_limited_probe() {
        for (name, limited) in [
            ("clip.M2tS", true),
            ("clip.mp4", false),
            ("clip.mts", false),
        ] {
            let path = Path::new(name);
            let seek = Some(STATIC_THUMBNAIL_SEEK_SECONDS);
            let original_args = static_video_thumbnail_args(path, seek, 128, false);
            let mut attempts = 0;
            let result =
                extract_static_video_thumbnail(path, 128, &AtomicBool::new(false), |args| {
                    attempts += 1;
                    let mut expected = original_args.clone();
                    if limited {
                        let seek_index = expected.iter().position(|arg| arg == "-ss").unwrap();
                        expected.splice(
                            seek_index..seek_index,
                            ["-probesize", "2M", "-skip_estimate_duration_from_pts", "1"]
                                .map(OsString::from),
                        );
                    }
                    assert_eq!(args, expected);
                    Ok(static_frame_result(vec![test_static_frame()]))
                })
                .unwrap();
            assert_eq!(attempts, 1);
            assert_eq!(result.metrics.processes, 1);
            assert!(!result.metrics.used_fallback);
        }
    }

    #[test]
    fn m2ts_retries_the_full_probe_before_falling_back_to_the_opening_frame() {
        let path = Path::new("clip.m2ts");
        let seek = Some(STATIC_THUMBNAIL_SEEK_SECONDS);
        let cancel = AtomicBool::new(false);

        for full_probe_has_frame in [true, false] {
            let mut attempts = Vec::new();
            let result = extract_static_video_thumbnail(path, 128, &cancel, |args| {
                attempts.push(args.to_vec());
                match attempts.len() {
                    1 if full_probe_has_frame => Err(VideoExtractionError::new(
                        VideoExtractionErrorKind::Process,
                        "error",
                    )),
                    1 => Ok(static_frame_result(vec![])),
                    2 if !full_probe_has_frame => Ok(static_frame_result(vec![])),
                    _ => Ok(static_frame_result(vec![test_static_frame()])),
                }
            })
            .unwrap();
            let mut expected = vec![
                static_video_thumbnail_args(path, seek, 128, true),
                static_video_thumbnail_args(path, seek, 128, false),
            ];
            if !full_probe_has_frame {
                expected.push(static_video_thumbnail_args(path, None, 128, false));
            }
            assert_eq!(attempts, expected);
            assert_eq!(result.metrics.processes, expected.len());
            assert_eq!(result.metrics.used_fallback, !full_probe_has_frame);
        }
    }

    #[test]
    fn m2ts_does_not_retry_spawn_errors_or_cancelled_extraction() {
        let path = Path::new("clip.m2ts");
        for (failure, cancelled, expected) in [
            (
                VideoExtractionErrorKind::Spawn,
                false,
                VideoExtractionErrorKind::Spawn,
            ),
            (
                VideoExtractionErrorKind::Cancelled,
                false,
                VideoExtractionErrorKind::Cancelled,
            ),
            (
                VideoExtractionErrorKind::Process,
                true,
                VideoExtractionErrorKind::Cancelled,
            ),
        ] {
            let cancel = AtomicBool::new(false);
            let mut attempts = 0;
            let error = extract_static_video_thumbnail(path, 128, &cancel, |_| {
                attempts += 1;
                cancel.store(cancelled, Ordering::Relaxed);
                Err(VideoExtractionError::new(failure.clone(), "error"))
            })
            .unwrap_err();
            assert_eq!(attempts, 1);
            assert_eq!(error.kind, expected);
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_media_arguments_normalize_input_paths_only() {
        let path = Path::new(r"C:/videos\子 clip.mp4");
        for args in [
            static_video_thumbnail_args(path, None, 128, false),
            video_frame_batch_args(path, &[0.0, 2.0]),
            super::super::video_hover_preview::video_hover_preview_ffmpeg_args(path, 128),
        ] {
            let mut inputs = 0;
            for pair in args.windows(2) {
                if pair[0] == "-i" {
                    assert_eq!(pair[1], r"C:\videos\子 clip.mp4");
                    inputs += 1;
                }
            }
            assert!(inputs > 0);
        }
    }

    #[test]
    fn static_thumbnail_fallback_decodes_opening_frame_without_seeking() {
        let args = static_video_thumbnail_args(Path::new("clip.mp4"), None, 128, false);
        let args = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert!(!args.iter().any(|arg| arg == "-ss"));
        assert!(!args.iter().any(|arg| arg == "-noaccurate_seek"));
        assert!(!args.iter().any(|arg| arg == "-skip_frame"));
    }

    #[test]
    fn only_unusable_frame_errors_permit_a_second_extraction_attempt() {
        for kind in [
            VideoExtractionErrorKind::Cancelled,
            VideoExtractionErrorKind::Spawn,
            VideoExtractionErrorKind::Process,
        ] {
            assert!(!VideoExtractionError::new(kind, "error").permits_fallback());
        }
        assert!(
            VideoExtractionError::new(VideoExtractionErrorKind::InvalidFrame, "error")
                .permits_fallback()
        );
    }

    #[test]
    fn zero_sized_thumbnail_is_rejected_before_starting_ffmpeg() {
        let error = load_video_thumbnail_rgba(
            Path::new("definitely-missing-explorer-video.mp4"),
            0,
            &AtomicBool::new(false),
        )
        .unwrap_err();
        assert_eq!(error.kind, VideoExtractionErrorKind::InvalidFrame);
    }

    #[test]
    fn frame_batch_args_preserve_seek_and_output_order() {
        let args = video_frame_batch_args(Path::new("clip.mp4"), &[0.0, 5.0, 10.0]);
        let args = args
            .iter()
            .map(|arg| arg.to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        assert_eq!(args.iter().filter(|arg| *arg == "-i").count(), 3);
        let filter = &args[args
            .iter()
            .position(|arg| arg == "-filter_complex")
            .unwrap()
            + 1];
        assert!(filter.contains("[v0][v1][v2]concat=n=3:v=1:a=0[out]"));
        assert_eq!(
            args[args.iter().position(|arg| arg == "-frames:v").unwrap() + 1],
            "3"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn frame_batches_split_before_the_windows_command_line_safety_limit() {
        let path = PathBuf::from(format!("C:/{}.mp4", "x".repeat(13_000)));
        let seeks = (0..20).map(f64::from).collect::<Vec<_>>();
        let ranges = video_frame_batch_ranges(&path, &seeks);

        assert!(ranges.len() > 1);
        assert_eq!(ranges.first().unwrap().start, 0);
        assert_eq!(ranges.last().unwrap().end, seeks.len());
        for pair in ranges.windows(2) {
            assert_eq!(pair[0].end, pair[1].start);
        }
        for range in ranges {
            let args = video_frame_batch_args(&path, &seeks[range]);
            assert!(estimated_command_line_len(&args) <= WINDOWS_COMMAND_LINE_SAFETY_LIMIT);
        }
    }
}
