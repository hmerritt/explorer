use super::*;
use std::sync::mpsc::{Receiver, SyncSender, sync_channel};

pub(super) struct Monitor {
    pub sink: Sink,
    rx: std::sync::Mutex<Receiver<PathBuf>>,
    pending: Arc<AtomicBool>,
    pub lost: Arc<AtomicBool>,
    #[cfg(unix)]
    _watcher: Option<std::sync::Mutex<notify::RecommendedWatcher>>,
    #[cfg(windows)]
    stopped: Arc<AtomicBool>,
}

#[derive(Clone)]
pub(super) struct Sink {
    pending: Arc<AtomicBool>,
    tx: SyncSender<PathBuf>,
    lost: Arc<AtomicBool>,
    cache: PathBuf,
    record: Record,
    pub matcher: Arc<filters::Matcher>,
}
impl Sink {
    pub fn excluded_by_name(&self, path: &Path, directory: bool) -> bool {
        let rules = &self.record.rules;
        if (rules.dotfiles || !rules.patterns.is_empty())
            && let Ok(relative) = path.strip_prefix(&self.record.root.0)
        {
            for part in relative
                .ancestors()
                .take_while(|p| !p.as_os_str().is_empty())
            {
                if (rules.dotfiles
                    && part
                        .file_name()
                        .is_some_and(|n| n.as_encoded_bytes().starts_with(b".")))
                    || (!rules.patterns.is_empty()
                        && self.matcher.matches(part, directory || part != relative))
                {
                    return true;
                }
            }
        }
        false
    }

    pub fn send(&self, path: PathBuf) {
        // Drop excluded subtrees before they fill the bounded channel. The leaf
        // may have changed type or hidden attributes, so reconcile it in update.
        if path.starts_with(&self.cache)
            || self.record.excluded(&path)
            || self.excluded_by_name(&path, false)
        {
            return;
        }
        if self.tx.try_send(path).is_err() {
            self.lost.store(true, Ordering::Relaxed);
        }
        self.pending.store(true, Ordering::Release);
    }
}

impl Monitor {
    pub fn start(record: &Record, cache: &Path) -> Result<Self> {
        let (tx, rx) = sync_channel(32768);
        let lost = Arc::new(AtomicBool::new(false));
        let pending = Arc::new(AtomicBool::new(false));
        let sink = Sink {
            pending: pending.clone(),
            tx,
            lost: lost.clone(),
            cache: cache.to_owned(),
            record: record.clone(),
            matcher: Arc::new(record.rules.compile()?),
        };
        let recheck = sink.clone();
        #[cfg(unix)]
        {
            use notify::{Config, EventKind, RecursiveMode, Watcher};
            let watcher = notify::RecommendedWatcher::new(
                move |event: notify::Result<notify::Event>| match event {
                    Ok(e) if !e.need_rescan() && !e.paths.is_empty() => {
                        if !matches!(e.kind, EventKind::Access(_)) {
                            for path in e.paths {
                                sink.send(path)
                            }
                        }
                    }
                    _ => sink.lost.store(true, Ordering::Relaxed),
                },
                Config::default().with_follow_symlinks(false),
            )
            .and_then(|mut watcher| {
                let mode = if cfg!(target_os = "macos") {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                };
                watcher.watch(&record.root.0, mode)?;
                Ok(watcher)
            })
            .ok()
            .map(std::sync::Mutex::new);
            if watcher.is_none() {
                lost.store(true, Ordering::Relaxed)
            }
            Ok(Self {
                sink: recheck,
                pending,
                rx: std::sync::Mutex::new(rx),
                lost,
                _watcher: watcher,
            })
        }
        #[cfg(windows)]
        {
            let stopped = Arc::new(AtomicBool::new(false));
            let stop = stopped.clone();
            let (ready, started) = sync_channel(1);
            std::thread::spawn(move || {
                if watch_windows(&sink, stop, ready).is_err() {
                    sink.lost.store(true, Ordering::Relaxed)
                }
            });
            if started.recv().is_err() {
                lost.store(true, Ordering::Relaxed)
            }
            Ok(Self {
                sink: recheck,
                pending,
                rx: std::sync::Mutex::new(rx),
                lost,
                stopped,
            })
        }
    }

    pub fn directory(&self, _path: &Path) {
        #[cfg(target_os = "linux")]
        if !self.lost.load(Ordering::Relaxed)
            && let Some(watcher) = &self._watcher
        {
            use notify::Watcher;
            if watcher
                .lock()
                .unwrap()
                .watch(_path, notify::RecursiveMode::NonRecursive)
                .is_err()
            {
                self.lost.store(true, Ordering::Relaxed);
            }
        }
    }

    pub fn pending(&self) -> bool {
        self.pending.load(Ordering::Acquire)
    }
    pub fn drain(&self) -> Vec<PathBuf> {
        self.pending.store(false, Ordering::Release);
        let mut paths: Vec<_> = self.rx.lock().unwrap().try_iter().take(32768).collect();
        paths.sort_unstable();
        paths.dedup();
        paths
    }
}

#[cfg(windows)]
impl Drop for Monitor {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Relaxed)
    }
}

// notify 8.2 ignores the completed byte count on Windows. A zero byte
// completion means changes were lost, even when the call succeeded.
#[cfg(windows)]
fn watch_windows(sink: &Sink, stop: Arc<AtomicBool>, ready: SyncSender<()>) -> Result<()> {
    use std::os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    };
    use windows_sys::Win32::{
        Foundation::*,
        Storage::FileSystem::*,
        System::{IO::*, Threading::*},
    };
    let root = &sink.record.root.0;
    let dir = fs::OpenOptions::new()
        .access_mode(FILE_LIST_DIRECTORY)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OVERLAPPED)
        .open(root)?;
    let handle = dir.as_raw_handle();
    // SAFETY: no name or custom security descriptor, the event is uniquely owned.
    let raw = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if raw.is_null() {
        return Err(std::io::Error::last_os_error().into());
    }
    let event = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut buf = vec![0u32; 16384];
    let mut ready = Some(ready);
    while !stop.load(Ordering::Relaxed) {
        let mut bytes = 0;
        // SAFETY: aligned storage and OVERLAPPED live until GetOverlappedResult
        // completes, including cancellation. Only one outstanding read.
        unsafe {
            let mut io: OVERLAPPED = std::mem::zeroed();
            io.hEvent = event.as_raw_handle();
            if ReadDirectoryChangesW(
                handle,
                buf.as_mut_ptr().cast(),
                (buf.len() * 4) as u32,
                1,
                FILE_NOTIFY_CHANGE_FILE_NAME
                    | FILE_NOTIFY_CHANGE_DIR_NAME
                    | FILE_NOTIFY_CHANGE_ATTRIBUTES,
                std::ptr::null_mut(),
                &mut io,
                None,
            ) == 0
            {
                return Err(std::io::Error::last_os_error().into());
            }
            if let Some(tx) = ready.take() {
                let _ = tx.send(());
            }
            loop {
                match WaitForSingleObject(io.hEvent, 200) {
                    WAIT_OBJECT_0 => break,
                    WAIT_TIMEOUT if !stop.load(Ordering::Relaxed) => continue,
                    _ => {
                        CancelIoEx(handle, &io);
                        break;
                    }
                }
            }
            if GetOverlappedResult(handle, &io, &mut bytes, 1) == 0 {
                return Err(std::io::Error::last_os_error().into());
            }
        }
        if bytes == 0 {
            sink.lost.store(true, Ordering::Relaxed);
            continue;
        }
        let mut offset = 0;
        let data = &buf[..(bytes as usize) / 4];
        loop {
            let header = data
                .get(offset..offset + 3)
                .ok_or("Invalid change record")?;
            let len = header[2] as usize / 2;
            let units = buf
                .get(offset + 3..offset + 3 + len.div_ceil(2))
                .ok_or("Invalid name length")?
                .iter()
                .flat_map(|v| [*v as u16, (*v >> 16) as u16])
                .take(len)
                .collect::<Vec<_>>();
            sink.send(root.join(std::ffi::OsString::from_wide(&units)));
            if header[0] == 0 {
                break;
            }
            if header[0] < 12 {
                return Err("Invalid change record offset".into());
            }
            offset += header[0] as usize / 4;
        }
    }
    Ok(())
}
