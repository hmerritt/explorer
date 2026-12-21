//! Preflight and progress for copies between a computer and an MTP device.
use super::*;
use crate::explorer::filesystem::{
    FileOperationKind, FileOperationPhase, FileOperationProgress, FileProgressMode,
};

enum ScannedItem {
    Folder(Vec<PathBuf>),
    File(Option<u64>),
}

// MTP may omit the size (reported as zero by WPD) or saturate a 32-bit
// field when the device cannot supply the real 64-bit size.
pub(super) fn device_size(size: u64) -> Option<u64> {
    (size != 0 && size != u64::from(u32::MAX) && size != u64::MAX).then_some(size)
}

pub(in crate::explorer) struct CopyPlan {
    items: HashMap<PathBuf, ScannedItem>,
    cancel: mtp_rs::CancelToken,
    progress: FileOperationProgress,
    publish: Box<dyn FnMut(&FileOperationProgress) + Send>,
    known_bytes: u128,
    unknown_files: usize,
    file_size: Option<u64>,
    file_start: u64,
}

impl CopyPlan {
    pub(in crate::explorer) async fn prepare(
        sources: &[PathBuf],
        destination: &Path,
        move_sources: bool,
        cancel: Arc<AtomicBool>,
        mut publish: impl FnMut(&FileOperationProgress) + Send + 'static,
    ) -> Result<Option<Self>, String> {
        let to_device = is_portable_path(destination);
        let streamed_copy =
            !move_sources && sources.iter().all(|s| is_portable_path(s) != to_device);
        let progress = FileOperationProgress {
            kind: if move_sources {
                FileOperationKind::Move
            } else {
                FileOperationKind::Copy
            },
            phase: if move_sources {
                FileOperationPhase::Moving
            } else {
                FileOperationPhase::Copying
            },
            mode: if streamed_copy {
                FileProgressMode::PortableCopy
            } else {
                FileProgressMode::Items
            },
            total_files: if streamed_copy { 0 } else { sources.len() },
            current_item: sources.first().cloned(),
            completed_files: 0,
            total_bytes: 0,
            copied_bytes: 0,
            verified_bytes: 0,
            work_total_bytes: 0,
            work_completed_bytes: 0,
            cancellable: true,
        };
        if !streamed_copy {
            publish(&progress);
            return Ok(None);
        }
        let mut plan = Self {
            items: HashMap::new(),
            cancel: mtp_rs::CancelToken::from_arc(cancel),
            progress,
            publish: Box::new(publish),
            known_bytes: 0,
            unknown_files: 0,
            file_size: None,
            file_start: 0,
        };
        for source in sources {
            let device = transfer_device(source, destination);
            let path = source.clone();
            plan = run_work(device, Priority::Transfer, move || {
                plan.scan(&path)?;
                Ok(plan)
            })
            .await?;
        }
        plan.report();
        Ok(Some(plan))
    }

    fn scan(&mut self, path: &Path) -> Result<(), String> {
        if self.cancelled() {
            return Err("Transfer cancelled.".into());
        }
        let (directory, size) = if is_portable_path(path) {
            let item = node(path).ok_or("Portable location not found.")?;
            (item.is_directory, item.size.and_then(device_size))
        } else {
            let meta = local_source_metadata(path)?;
            (meta.is_dir(), Some(meta.len()))
        };
        let item = if directory {
            let children = source_children(path, Some(&self.cancel))?;
            for child in &children {
                self.scan(child)?;
            }
            ScannedItem::Folder(children)
        } else {
            self.progress.total_files += 1;
            if let Some(bytes) = size {
                self.known_bytes += u128::from(bytes);
            } else {
                self.unknown_files += 1;
            }
            ScannedItem::File(size)
        };
        self.items.insert(path.to_owned(), item);
        Ok(())
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.is_cancelled()
    }

    fn report(&mut self) {
        let total = if self.unknown_files == 0 {
            u64::try_from(self.known_bytes).unwrap_or(0)
        } else {
            0
        };
        self.progress.total_bytes = total;
        self.progress.work_total_bytes = total;
        (self.publish)(&self.progress);
    }

    pub(super) fn begin(&mut self, path: &Path, directory: bool) -> Result<Vec<PathBuf>, String> {
        self.progress.current_item = Some(path.to_owned());
        let children = match self.items.remove(path) {
            Some(ScannedItem::Folder(children)) if directory => children,
            Some(ScannedItem::File(size)) if !directory => {
                self.file_size = size;
                self.file_start = self.progress.copied_bytes;
                Vec::new()
            }
            _ => return Err(format!("{} changed during transfer.", path.display())),
        };
        self.report();
        Ok(children)
    }

    // A stream can have better metadata than the folder listing. Replace
    // just this file's contribution without losing earlier files' progress.
    fn set_size(&mut self, size: Option<u64>) {
        if self.file_size == size {
            return;
        }
        if let Some(old) = self.file_size {
            self.known_bytes -= u128::from(old);
        } else {
            self.unknown_files -= 1;
        }
        if let Some(new) = size {
            self.known_bytes += u128::from(new);
        } else {
            self.unknown_files += 1;
        }
        self.file_size = size;
        self.report();
    }

    pub(super) fn download_size(&mut self, bytes: u64) {
        self.set_size(device_size(bytes));
    }

    pub(super) fn upload_size(&mut self, bytes: u64) {
        self.set_size(Some(bytes));
    }

    pub(super) fn transferred(&mut self, bytes: u64) {
        let copied = self.progress.copied_bytes - self.file_start;
        if self.file_size.is_some_and(|size| bytes > size) {
            self.set_size(None);
        }
        self.progress.add_copied_bytes(bytes.saturating_sub(copied));
        self.report();
    }

    pub(super) fn finish_file(&mut self) {
        self.set_size(Some(self.progress.copied_bytes - self.file_start));
        self.progress.completed_files += 1;
        self.report();
    }

    pub(in crate::explorer) fn finish(&mut self) {
        self.progress.phase = FileOperationPhase::Finished;
        self.report();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::portable_devices::tests::with_phone;
    use std::fs;

    fn copy(sources: &[PathBuf], target: &Path) -> (Vec<PathBuf>, Vec<FileOperationProgress>) {
        let cancel = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel();
        let mut plan = block_on(CopyPlan::prepare(
            sources,
            target,
            false,
            cancel.clone(),
            move |p| {
                tx.send(p.clone()).unwrap();
            },
        ))
        .unwrap();
        let mut paths = Vec::new();
        for source in sources {
            paths.push(
                block_on(transfer_item(
                    source.clone(),
                    target.to_owned(),
                    false,
                    cancel.clone(),
                    &mut plan,
                ))
                .unwrap(),
            );
        }
        plan.unwrap().finish();
        (paths, rx.try_iter().collect())
    }

    #[test]
    fn portable_copy_reports_in_file_progress_in_both_directions() {
        with_phone(|storage, backing| {
            let local = tempfile::tempdir().unwrap();
            let download = tempfile::tempdir().unwrap();
            let data = vec![42; 9 * 1024 * 1024];
            let size = data.len() as u64;
            let source = local.path().join("video.bin");
            fs::write(&source, &data).unwrap();
            let (remote, upload) = copy(&[source], &storage);
            assert_eq!(fs::read(backing.join("video.bin")).unwrap(), data);
            let (_, download_progress) = copy(&remote, download.path());
            assert_eq!(fs::read(download.path().join("video.bin")).unwrap(), data);
            for snapshots in [upload, download_progress] {
                assert!(
                    snapshots
                        .iter()
                        .all(|p| p.total_files == 1 && p.total_bytes == size)
                );
                assert!(snapshots.iter().any(|p| p.completed_files == 0
                    && p.copied_bytes > 0
                    && p.copied_bytes < size));
                assert!(
                    snapshots
                        .windows(2)
                        .all(|pair| pair[0].copied_bytes <= pair[1].copied_bytes)
                );
                assert!(snapshots.iter().all(|p| p.copied_bytes == p.work_completed_bytes && p.copied_bytes <= size));
                assert!(
                    snapshots
                        .iter()
                        .all(|p| p.phase == FileOperationPhase::Finished
                            || p.percent().unwrap() < 1.0)
                );
                let last = snapshots.last().unwrap();
                assert_eq!(last.completed_files, 1);
                assert_eq!(last.copied_bytes, size);
                assert_eq!(last.percent(), Some(1.0));
            }
        });
    }

    #[test]
    fn portable_copy_scans_nested_folders_and_counts_bytes_across_selections() {
        with_phone(|storage, backing| {
            let local = tempfile::tempdir().unwrap();
            let target = tempfile::tempdir().unwrap();
            let folder = local.path().join("album");
            let extra = local.path().join("extra");
            fs::create_dir_all(folder.join("nested/empty")).unwrap();
            fs::write(folder.join("nested/video"), [1; 900]).unwrap();
            fs::write(folder.join("picture"), [2; 100]).unwrap();
            fs::write(&extra, [3; 250]).unwrap();
            let (paths, upload) = copy(&[folder, extra], &storage);
            assert!(backing.join("album/nested/empty").is_dir());
            let (_, download) = copy(&paths, target.path());
            for snapshots in [upload, download] {
                assert!(
                    snapshots
                        .iter()
                        .all(|p| p.total_files == 3 && p.total_bytes == 1250)
                );
                assert!(
                    snapshots
                        .iter()
                        .any(|p| p.completed_files == 2 && p.percent() == Some(0.8))
                );
                assert_eq!(snapshots.last().unwrap().copied_bytes, 1250);
            }
            assert_eq!(
                fs::read(target.path().join("album/nested/video")).unwrap(),
                [1; 900]
            );
            assert!(target.path().join("album/nested/empty").is_dir());
        });
    }

    #[test]
    fn portable_copy_resolves_missing_sizes_without_resetting_completed_bytes() {
        with_phone(|storage, _| {
            let target = tempfile::tempdir().unwrap();
            let first = write_file(&storage, "first", &[1; 100]).unwrap();
            let second = write_file(&storage, "second", &[2; 900]).unwrap();
            state_lock().nodes.get_mut(&second).unwrap().size = None;
            let (_, snapshots) = copy(&[first, second], target.path());
            assert!(
                snapshots.iter().any(|p| p.total_bytes == 0
                    && p.copied_bytes == 100
                    && p.percent() == Some(0.5))
            );
            assert!(snapshots.iter().any(|p| p.total_bytes == 1000
                && p.copied_bytes == 100
                && p.percent() == Some(0.1)));
            assert_eq!(snapshots.last().unwrap().copied_bytes, 1000);
        });
    }

    #[test]
    fn portable_copy_of_empty_files_and_folders_finishes_without_a_byte_total() {
        with_phone(|storage, _| {
            let source = tempfile::tempdir().unwrap();
            let target = tempfile::tempdir().unwrap();
            let empty_file = source.path().join("empty.txt");
            let empty_dir = source.path().join("empty");
            fs::write(&empty_file, []).unwrap();
            fs::create_dir(&empty_dir).unwrap();
            let (paths, upload) = copy(&[empty_file, empty_dir], &storage);
            let (_, download) = copy(&paths, target.path());
            for snapshots in [upload, download] {
                assert!(
                    snapshots
                        .iter()
                        .all(|p| p.total_bytes == 0 && p.copied_bytes == 0)
                );
                assert!(
                    snapshots.iter().all(
                        |p| p.phase == FileOperationPhase::Finished || p.percent() != Some(1.0)
                    )
                );
                assert_eq!(snapshots.last().unwrap().percent(), Some(1.0));
            }
            assert!(target.path().join("empty").is_dir());
            assert_eq!(
                fs::metadata(target.path().join("empty.txt")).unwrap().len(),
                0
            );
        });
    }

    #[test]
    fn portable_copy_disconnect_does_not_confirm_or_keep_the_download() {
        with_phone(|storage, _| {
            let target = tempfile::tempdir().unwrap();
            let source =
                write_file(&storage, "lost.bin", &vec![1; 2 * TRANSFER_BLOCK_SIZE]).unwrap();
            let cancel = Arc::new(AtomicBool::new(false));
            let (tx, rx) = std::sync::mpsc::channel();
            let mut disconnected = false;
            let mut plan = block_on(CopyPlan::prepare(
                std::slice::from_ref(&source),
                target.path(),
                false,
                cancel.clone(),
                move |p| {
                    tx.send(p.clone()).unwrap();
                    if !disconnected && p.copied_bytes > 0 {
                        apply_device_discovery(Vec::new());
                        disconnected = true;
                    }
                },
            ))
            .unwrap();
            let result = block_on(transfer_item(
                source,
                target.path().to_owned(),
                false,
                cancel,
                &mut plan,
            ));
            assert!(result.unwrap_err().contains("disconnected"));
            let last = rx.try_iter().last().unwrap();
            assert!(last.copied_bytes > 0);
            assert_eq!(last.completed_files, 0);
            assert!(last.percent().unwrap() < 1.0);
            assert!(!target.path().join("lost.bin").exists());
        });
    }

    #[test]
    fn portable_copy_cancels_during_a_file_and_removes_partial_output() {
        with_phone(|storage, backing| {
            let local = tempfile::tempdir().unwrap();
            let source = local.path().join("partial.bin");
            fs::write(&source, vec![1; 1024 * 1024]).unwrap();
            let remote = write_file(&storage, "remote.bin", &vec![2; 1024 * 1024]).unwrap();
            for (path, destination) in
                [(source.clone(), storage), (remote, local.path().to_owned())]
            {
                let cancel = Arc::new(AtomicBool::new(false));
                let flag = cancel.clone();
                let mut plan = block_on(CopyPlan::prepare(
                    std::slice::from_ref(&path),
                    &destination,
                    false,
                    cancel.clone(),
                    move |p| {
                        if p.copied_bytes > 0 {
                            flag.store(true, Ordering::Release);
                        }
                    },
                ))
                .unwrap();
                let result = block_on(transfer_item(
                    path,
                    destination,
                    false,
                    cancel.clone(),
                    &mut plan,
                ));
                assert!(cancel.load(Ordering::Acquire));
                assert!(result.is_err());
            }
            assert!(!local.path().join("remote.bin").exists());
            assert!(backing.join("remote.bin").exists());
            assert!(!backing.join("partial.bin").exists());
            assert!(source.exists());
        });
    }
}
