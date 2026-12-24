//! Transfer only the contents of a new file. Publication, verification, undo
//! and the other kinds of file operation stay in the resumable engine.
use super::*;
use crate::debug_options::log_copy_method;
#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(windows)]
mod windows;

struct Transfer<'a> {
    len: u64,
    written: u64,
    cancel: &'a AtomicBool,
    publish: &'a mut dyn FnMut(u64),
}

pub(super) fn write(
    source: &Path,
    partial: &Path,
    metadata: &fs::Metadata,
    cancel: &AtomicBool,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    options: CopyOptions,
) -> io::Result<DeltaCopyStats> {
    let len = metadata.len();
    let mut transfer = Transfer {
        len,
        written: 0,
        cancel,
        publish: &mut |bytes| {
            progress.add_copied_bytes(bytes);
            on_progress(progress.clone());
        },
    };
    transfer.check_cancel()?;
    let result = time_copy_stage("writing", partial, || {
        let output = transfer.copy(source, partial)?;
        if transfer.written != len || output.metadata()?.len() != len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "incomplete file copy",
            ));
        }
        transfer.check_cancel()?;
        // A bounded transfer could otherwise silently publish only the old
        // length of a growing file, or bytes from two versions of the file.
        let current = fs::metadata(source)?;
        if current.len() != len || current.modified().ok() != metadata.modified().ok() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "source changed during copy",
            ));
        }
        Ok(output)
    });
    progress.begin_finalizing(on_progress);
    let output = match result {
        Ok(output) => output,
        Err(error) => {
            if options.should_sync() && error.kind() != io::ErrorKind::AlreadyExists {
                sync_file(partial);
            }
            return Err(error);
        }
    };
    if options.should_sync() {
        time_copy_stage("flush", partial, || output.sync_all())?;
    }
    // A clone also accounts for the full logical file. Delta verification is
    // mandatory only for a reused basis or prefix, not shared storage blocks.
    Ok(DeltaCopyStats {
        literal_bytes: len,
        reused_blocks: 0,
    })
}

impl Transfer<'_> {
    fn check_cancel(&self) -> io::Result<()> {
        if self.cancel.load(Ordering::Acquire) {
            Err(cancelled_error())
        } else {
            Ok(())
        }
    }

    fn advance_to(&mut self, end: u64) -> io::Result<()> {
        if end > self.len {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "source grew during copy",
            ));
        }
        if end > self.written {
            let delta = end - self.written;
            self.written = end;
            (self.publish)(delta);
        }
        self.check_cancel()
    }

    // Both handles must be at the first uncopied byte. Limit allocations for
    // small files, even with many parallel folder workers.
    fn buffered(&mut self, input: &mut File, output: &mut File) -> io::Result<()> {
        self.buffered_with_size(input, output, 1024 * 1024)
    }

    fn buffered_with_size(
        &mut self,
        input: &mut File,
        output: &mut File,
        buffer_size: usize,
    ) -> io::Result<()> {
        let mut buf = vec![0; (self.len - self.written).min(buffer_size as u64) as usize];
        while self.written < self.len {
            self.check_cancel()?;
            let count = (self.len - self.written).min(buf.len() as u64) as usize;
            input.read_exact(&mut buf[..count])?;
            output.write_all(&buf[..count])?;
            self.advance_to(self.written + count as u64)?;
        }
        Ok(())
    }

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    fn copy(&mut self, source: &Path, partial: &Path) -> io::Result<File> {
        let mut output = File::create_new(partial)?;
        log_copy_method("buffered", partial, self.len);
        self.buffered(&mut File::open(source)?, &mut output)?;
        Ok(output)
    }
}

// Native callbacks may run on a system thread. Keep the non-Send progress
// handler on the transfer worker and wait for its pause checkpoint before
// allowing the next chunk. There is at most one outstanding update.
#[cfg(any(windows, target_os = "macos"))]
mod callbacks {
    use super::*;
    use std::sync::mpsc::{SyncSender, sync_channel};

    pub(super) struct Reporter {
        tx: SyncSender<(u64, SyncSender<bool>)>,
    }

    impl Reporter {
        pub(super) fn report(&self, bytes: u64) -> bool {
            let (ack, wait) = sync_channel(0);
            self.tx.send((bytes, ack)).is_ok() && wait.recv().unwrap_or(false)
        }
    }

    impl Transfer<'_> {
        pub(super) fn native<T: Send>(
            &mut self,
            run: impl FnOnce(&Reporter) -> io::Result<T> + Send,
        ) -> io::Result<T> {
            std::thread::scope(|scope| {
                let (tx, rx) = sync_channel(0);
                let worker = std::thread::Builder::new()
                    .spawn_scoped(scope, move || run(&Reporter { tx }))?;
                for (end, ack) in rx {
                    // Windows totals can also include alternate streams. The
                    // job only budgets the primary stream, checked on close.
                    let result = self.advance_to(end.min(self.len));
                    let _ = ack.send(result.is_ok());
                    result?;
                }
                worker
                    .join()
                    .map_err(|_| io::Error::other("native copy worker failed"))?
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_continues_from_acknowledged_prefix_without_recounting() {
        let mut input = tempfile::tempfile().unwrap();
        let mut output = tempfile::tempfile().unwrap();
        input.write_all(b"abcdefgh").unwrap();
        input.seek(SeekFrom::Start(3)).unwrap();
        output.write_all(b"abc").unwrap();
        let mut updates = Vec::new();
        let mut transfer = Transfer {
            len: 8,
            written: 0,
            cancel: &AtomicBool::new(false),
            publish: &mut |bytes| updates.push(bytes),
        };
        transfer.advance_to(3).unwrap();
        transfer.advance_to(3).unwrap();
        transfer.buffered(&mut input, &mut output).unwrap();
        assert_eq!(updates, [3, 5]);
        output.rewind().unwrap();
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes).unwrap();
        assert_eq!(bytes, b"abcdefgh");
    }

    #[test]
    fn short_source_cannot_publish_a_padded_copy() {
        let mut input = tempfile::tempfile().unwrap();
        let mut output = tempfile::tempfile().unwrap();
        let mut transfer = Transfer {
            len: 8,
            written: 0,
            cancel: &AtomicBool::new(false),
            publish: &mut |_| panic!("no completed writes"),
        };
        assert_eq!(
            transfer
                .buffered(&mut input, &mut output)
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert_eq!(output.metadata().unwrap().len(), 0);
    }

    #[test]
    fn copied_file_is_independent_after_edits_and_deletion() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("source");
        let partial = temp.path().join("new.partial");
        let data: Vec<u8> = (0..9 * 1024 * 1024 + 71).map(|n| (n % 251) as u8).collect();
        fs::write(&source, &data).unwrap();
        let mut transfer = Transfer {
            len: data.len() as u64,
            written: 0,
            cancel: &AtomicBool::new(false),
            publish: &mut |_| {},
        };
        drop(transfer.copy(&source, &partial).unwrap());
        assert_eq!(transfer.written, transfer.len);
        assert_eq!(fs::read(&partial).unwrap(), data);
        fs::write(&source, b"original changed").unwrap();
        assert_eq!(fs::read(&partial).unwrap(), data);
        fs::write(&partial, b"copy changed").unwrap();
        assert_eq!(fs::read(&source).unwrap(), b"original changed");
        fs::remove_file(source).unwrap();
        assert_eq!(fs::read(partial).unwrap(), b"copy changed");
    }

    #[cfg(any(windows, target_os = "macos"))]
    #[test]
    fn cancellation_stops_the_native_worker_at_the_progress_checkpoint() {
        let cancel = AtomicBool::new(false);
        let mut transfer = Transfer {
            len: 100,
            written: 0,
            cancel: &cancel,
            publish: &mut |_| cancel.store(true, Ordering::Release),
        };
        let result = transfer.native(|reporter| {
            assert!(!reporter.report(50));
            Ok(())
        });
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
        assert_eq!(transfer.written, 50);
    }
}
