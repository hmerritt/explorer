//! The CPU budget and source I/O shared by every image-thumbnail request.
use std::{
    io::{self, BufRead, BufReader, Read, Seek, SeekFrom},
    sync::{
        OnceLock,
        atomic::{AtomicBool, Ordering},
    },
};

#[cfg(feature = "benchmarks")]
pub(super) fn benchmark_workers() -> Option<usize> {
    static COUNT: OnceLock<Option<usize>> = OnceLock::new();
    *COUNT.get_or_init(|| {
        std::env::var("EXPLORER_BENCH_IMAGE_WORKERS")
            .ok()?
            .parse()
            .ok()
            .filter(|n| (1..=8).contains(n))
    })
}

/// Local grids share the total admission limit with video. Keep per-file
/// TIFF strip parallelism separate from the number of files in flight.
pub(super) fn grid_concurrency() -> usize {
    #[cfg(feature = "benchmarks")]
    if let Some(workers) = benchmark_workers() {
        return workers;
    }

    super::video_thumbnails::VideoThumbnailBudget::current().total
}

pub(super) fn concurrency() -> usize {
    concurrency_for(
        std::thread::available_parallelism()
            .map(usize::from)
            .unwrap_or(4),
    )
}

pub(super) fn concurrency_for(cpus: usize) -> usize {
    cpus.clamp(2, 4)
}

pub(super) fn pool() -> &'static rayon::ThreadPool {
    static POOL: OnceLock<rayon::ThreadPool> = OnceLock::new();
    POOL.get_or_init(|| {
        rayon::ThreadPoolBuilder::new()
            .num_threads(grid_concurrency())
            .thread_name(|index| format!("image-thumbnail-{index}"))
            .build()
            .expect("create thumbnail decode pool")
    })
}

/// Unlike BufReader::seek(Start), nearby metadata seeks retain read-ahead.
/// TIFF tag access otherwise discards the same buffer repeatedly.
pub(super) struct BufferedSource<R> {
    inner: BufReader<R>,
    position: u64,
}

impl<R: Read> BufferedSource<R> {
    pub(super) fn new(reader: R) -> Self {
        Self {
            inner: BufReader::new(reader),
            position: 0,
        }
    }
}

impl<R: Read> Read for BufferedSource<R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        let count = self.inner.read(output)?;
        self.position += count as u64;
        Ok(count)
    }
}

impl<R: Read> BufRead for BufferedSource<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.inner.fill_buf()
    }
    fn consume(&mut self, count: usize) {
        self.inner.consume(count);
        self.position += count as u64;
    }
}

impl<R: Read + Seek> Seek for BufferedSource<R> {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let position = match target {
            SeekFrom::Start(position) => Some(position),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
            SeekFrom::End(_) => None,
        };
        if let Some(position) = position {
            if let Ok(offset) = i64::try_from(i128::from(position) - i128::from(self.position)) {
                self.inner.seek_relative(offset)?;
                self.position = position;
                return Ok(position);
            }
        }
        self.position = self.inner.seek(target)?;
        Ok(self.position)
    }
}

/// Read calls reaching the file below BufferedSource. Keep traces bounded
/// even for codecs that stream the entire image in many small reads.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct SourceReads {
    pub bytes: u64,
    pub calls: u64,
    pub ranges: Vec<(u64, usize)>,
}

impl SourceReads {
    pub fn merge(&mut self, other: Self) {
        self.bytes += other.bytes;
        self.calls += other.calls;
        self.ranges
            .extend(other.ranges.into_iter().take(32 - self.ranges.len()));
    }
}

/// Cancellation is checked at actual source reads, including generic codecs.
/// Counters are absent outside diagnostics; no atomic increments in normal use.
pub(super) struct SourceReader<'a, R> {
    pub(super) inner: R,
    pub(super) cancel: &'a AtomicBool,
    pub(super) reads: Option<&'a mut SourceReads>,
    pub(super) offset: u64,
}

impl<R: Read> Read for SourceReader<'_, R> {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.cancel.load(Ordering::Relaxed) {
            // Interrupted is retried by read_exact; use an error that stops it.
            return Err(io::Error::other("Image thumbnail loading was cancelled."));
        }
        let count = self.inner.read(output)?;
        if let Some(reads) = &mut self.reads {
            reads.bytes += count as u64;
            reads.calls += 1;
            if reads.ranges.len() < 32 {
                reads.ranges.push((self.offset, count));
            }
            self.offset += count as u64;
        }
        Ok(count)
    }
}

impl<R: Seek> Seek for SourceReader<'_, R> {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        self.offset = self.inner.seek(position)?;
        Ok(self.offset)
    }
}
