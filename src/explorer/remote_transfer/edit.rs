//! One worker per open SFTP file, independent of the originating view.
//! Only the working file is exposed to the editor. Checkpoints and immutable
//! upload snapshots live outside its watched directory.
use super::*;
use crate::explorer::remote_download::RemoteEndpointKey;
use notify::{RecursiveMode, Watcher};
use tokio::sync::{mpsc, oneshot};

#[cfg(test)]
mod tests;
mod transfer;

type Fingerprint = [u8; 32];
const SETTLE: Duration = Duration::from_millis(450);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(in crate::explorer) enum Status {
    Opening,
    Watching,
    Uploading,
    Stopped,
}

#[derive(Serialize, Deserialize, Clone)]
struct Record {
    target: RemoteLocation,
    endpoint: RemoteEndpointKey,
    synced: Fingerprint,
    // A lost rename reply must be checked even if the user since undid the edit.
    publishing: Option<Fingerprint>,
}

struct Edit {
    id: u64,
    target: RemoteLocation,
    endpoint: RemoteEndpointKey,
    dir: PathBuf,
    local: PathBuf,
    job: Job,
    commands: mpsc::UnboundedSender<Command>,
    watching: AtomicBool,
}

enum Command {
    Open(oneshot::Sender<io::Result<Prepared>>),
    Retry(SftpSettings),
    Stop,
    Quit(oneshot::Sender<()>),
}

pub(in crate::explorer) struct Prepared {
    pub path: PathBuf,
    launched: oneshot::Sender<()>,
}

impl Prepared {
    pub fn opened(self) {
        let _ = self.launched.send(());
    }
}

type Registry = Mutex<BTreeMap<u64, Arc<Edit>>>;
static EDITS: OnceLock<Registry> = OnceLock::new();

fn registry() -> &'static Registry {
    EDITS.get_or_init(|| {
        let edits = Registry::default();
        #[cfg(not(test))]
        if let Ok(entries) = root().and_then(fs::read_dir) {
            for entry in entries.flatten() {
                if entry.file_name().to_string_lossy().starts_with("edit-")
                    && entry.file_type().is_ok_and(|t| t.is_dir())
                {
                    let _ = recover(&edits, entry.path());
                }
            }
        }
        edits
    })
}

fn root() -> io::Result<PathBuf> {
    Ok(state_dir()?.join("edits"))
}

fn local_path(dir: &Path, target: &RemoteLocation) -> io::Result<PathBuf> {
    let name = Location::Remote(target.clone()).name()?;
    if matches!(name.as_str(), "." | "..") {
        return Err(io::Error::other("Invalid SFTP file name"));
    }
    #[cfg(windows)]
    let name = if validate_local_name(&name).is_err()
        || crate::explorer::url_shortcut::is_reserved_shortcut_name(&name)
    {
        crate::explorer::url_shortcut::sanitize_shortcut_name(&name)
    } else {
        name
    };
    validate_local_name(&name)?;
    Ok(dir.join("file").join(name))
}

fn regular(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || !fs::symlink_metadata(path.parent().unwrap())?.is_dir() {
        return Err(io::Error::other(
            "The edit is no longer a regular local file.",
        ));
    }
    Ok(meta)
}

// Read a stable version in bounded memory. Reject a file being rewritten or
// swapped out while copying it, and try again after the next save event.
fn fingerprint(path: &Path, mut output: Option<&mut File>) -> io::Result<Fingerprint> {
    let before = regular(path)?;
    let mut input = File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    let mut size = 0;
    loop {
        let n = input.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        hash.update(&buffer[..n]);
        if let Some(out) = &mut output {
            out.write_all(&buffer[..n])?;
        }
        size += n as u64;
    }
    let after = regular(path)?;
    if before.len() != size || after.len() != size || before.modified()? != after.modified()? {
        return Err(io::Error::new(
            io::ErrorKind::WouldBlock,
            "File is still being saved",
        ));
    }
    Ok(hash.finalize().into())
}

fn recover(edits: &Registry, dir: PathBuf) -> io::Result<()> {
    let saved: Record = serde_json::from_reader(File::open(dir.join("edit.json"))?)?;
    if RemoteLocation::from_provider(&saved.target.provider_path()).as_ref() != Some(&saved.target)
    {
        return Err(io::Error::other("Invalid SFTP recovery path"));
    }
    let local = local_path(&dir, &saved.target)?;
    if !local.try_exists()? {
        // The user moved or removed the working file. There is no local
        // change to recover, and this never implies a remote deletion.
        return Ok(());
    }
    if saved.publishing.is_none() && fingerprint(&local, None).is_ok_and(|f| f == saved.synced) {
        clean(&dir, &local);
        return Ok(());
    }
    let (edit, rx) = Edit::new(
        dir,
        saved.target.clone(),
        saved.endpoint.clone(),
        SftpSettings::default(),
    )?;
    edit.attention("Recovered a local edit. Review it before retrying the upload.");
    edits.lock().unwrap().insert(edit.id, edit.clone());
    remote_fs::runtime().spawn(edit.run(rx, Some(saved)));
    Ok(())
}

// Never recursively delete the editor's directory. It may contain Save As files.
fn clean(dir: &Path, local: &Path) {
    if fs::remove_file(local).is_err_and(|error| error.kind() != io::ErrorKind::NotFound) {
        return;
    }
    let _ = fs::remove_file(dir.join("edit.json"));
    let _ = fs::remove_file(dir.join("progress.json"));
    let _ = fs::remove_dir(dir.join("file"));
    let _ = fs::remove_dir(dir);
}

pub(in crate::explorer) async fn prepare(
    path: PathBuf,
    pipeline: SftpSettings,
) -> io::Result<Prepared> {
    let (send, ready) = oneshot::channel();
    let target = RemoteLocation::from_provider(&path)
        .ok_or_else(|| io::Error::other("Invalid SFTP location"))?;
    let key = endpoint(&target.site)?;
    {
        let mut edits = registry().lock().unwrap();
        let edit = if let Some(active) = edits
            .values()
            .find(|e| e.target == target && e.endpoint == key)
        {
            active.clone()
        } else {
            let base = root()?;
            fs::create_dir_all(&base)?;
            let mut builder = tempfile::Builder::new();
            builder.prefix("edit-");
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                builder.permissions(fs::Permissions::from_mode(0o700));
            }
            let dir = builder.tempdir_in(base)?;
            fs::create_dir(dir.path().join("file"))?;
            let (edit, rx) = Edit::new(dir.path().to_owned(), target, key, pipeline)?;
            let _ = dir.keep();
            edits.insert(edit.id, edit.clone());
            remote_fs::runtime().spawn(edit.clone().run(rx, None));
            edit
        };
        edit.commands
            .send(Command::Open(send))
            .map_err(|_| io::Error::other("Edit closed"))?;
    }
    ready.await.map_err(|_| io::Error::other("Edit closed"))?
}

pub(super) fn control(id: u64, action: &str, pipeline: SftpSettings) {
    if let Some(edit) = registry().lock().unwrap().get(&id) {
        let _ = edit.commands.send(match action {
            "retry_edit" => Command::Retry(pipeline),
            "stop_edit" => Command::Stop,
            _ => return,
        });
    }
}

pub(crate) async fn finish_on_quit() {
    let Some(edits) = EDITS.get() else { return };
    let replies: Vec<_> = edits
        .lock()
        .unwrap()
        .values()
        .map(|edit| {
            let (tx, rx) = oneshot::channel();
            let _ = edit.commands.send(Command::Quit(tx));
            rx
        })
        .collect();
    if !replies.is_empty() {
        // A connection can be waiting for a password with no open window.
        // Every working file already has a durable recovery record.
        let _ = remote_fs::runtime()
            .spawn(async move {
                tokio::time::timeout(Duration::from_secs(2), futures::future::join_all(replies))
                    .await
            })
            .await;
    }
}

pub(super) fn append_snapshots(rows: &mut Vec<JobSnapshot>, now: std::time::Instant) {
    for edit in registry().lock().unwrap().values() {
        let Some(mut row) = job_snapshot(&edit.job, now) else {
            continue;
        };
        let watching = edit.watching.load(Ordering::Acquire);
        row.edit = Some(match (watching, row.state) {
            (false, State::Attention) => Status::Stopped,
            (false, _) => Status::Opening,
            (true, State::Completed | State::Attention) => Status::Watching,
            _ => Status::Uploading,
        });
        row.auto_dismiss = false;
        row.retained_partials = false;
        row.title = edit.target.tab_label();
        row.source_reveal = RevealTarget {
            directory: edit.local.parent().unwrap().to_owned(),
            paths: vec![edit.local.clone()],
        };
        row.destination_reveal.paths = vec![edit.target.provider_path()];
        row.icon_entry = FileEntry::from_provider(
            edit.target.provider_path(),
            row.title.clone(),
            false,
            None,
            None,
        );
        rows.push(row);
    }
}

impl Edit {
    fn new(
        dir: PathBuf,
        target: RemoteLocation,
        endpoint: RemoteEndpointKey,
        pipeline: SftpSettings,
    ) -> io::Result<(Arc<Self>, mpsc::UnboundedReceiver<Command>)> {
        let local = local_path(&dir, &target)?;
        let id = next_id();
        let job = new_job(
            id,
            dir.join("progress.json"),
            endpoint.clone(),
            vec![Location::Local(local.clone())],
            Location::Remote(target.clone()).parent()?,
            false,
            pipeline,
        );
        let (commands, rx) = mpsc::unbounded_channel();
        Ok((
            Arc::new(Self {
                id,
                target,
                endpoint,
                dir,
                local,
                job,
                commands,
                watching: AtomicBool::new(false),
            }),
            rx,
        ))
    }

    fn attention(&self, message: impl std::fmt::Display) {
        set_state(
            &self.job,
            State::Attention,
            format!("{} — {message}", self.target.address()),
        );
    }

    fn persist(&self, record: &Record) -> io::Result<()> {
        remote_fs::atomic_json(&self.dir.join("edit.json"), record).map_err(io::Error::other)
    }

    fn watch(&self, changed: mpsc::Sender<()>) -> io::Result<notify::RecommendedWatcher> {
        let path = self.local.clone();
        let mut watcher =
            notify::recommended_watcher(move |event: notify::Result<notify::Event>| {
                if let Ok(event) = event {
                    if matches!(event.kind, notify::EventKind::Access(_)) {
                        return;
                    }
                    if !event.paths.is_empty() && !event.paths.contains(&path) {
                        return;
                    }
                }
                let _ = changed.try_send(());
            })
            .map_err(io::Error::other)?;
        watcher
            .watch(self.local.parent().unwrap(), RecursiveMode::NonRecursive)
            .map_err(io::Error::other)?;
        Ok(watcher)
    }

    async fn run(
        self: Arc<Self>,
        mut commands: mpsc::UnboundedReceiver<Command>,
        mut saved: Option<Record>,
    ) {
        let (changed, mut events) = mpsc::channel(1);
        let mut watcher = None;
        let mut quitting = None;
        loop {
            let command = tokio::select! {
                biased;
                c = commands.recv() => c,
                Some(()) = events.recv(), if watcher.is_some() => {
                    tokio::time::sleep(SETTLE).await;
                    if events.try_recv().is_ok() {
                        let _ = changed.try_send(());
                        continue;
                    }
                    None
                }
            };
            match command {
                Some(Command::Quit(done)) => {
                    quitting = Some(done);
                    break;
                }
                Some(Command::Stop) => {
                    watcher = None;
                    self.watching.store(false, Ordering::Release);
                    if !self.unsent(&saved).await {
                        break;
                    }
                    self.attention("Stopped watching. Local changes are still available.");
                    continue;
                }
                Some(Command::Open(reply)) => {
                    if saved.is_some() && watcher.is_none() {
                        let _ = reply.send(Err(io::Error::other(
                            "Review the unsent edit in Transfers first.",
                        )));
                        continue;
                    }
                    let first = saved.is_none();
                    let pending = self.unsent(&saved).await;
                    let ready = async {
                        if !pending {
                            self.download(&mut saved).await?;
                        }
                        regular(&self.local)?;
                        if first {
                            watcher = Some(self.watch(changed.clone())?);
                        }
                        Ok::<_, io::Error>(())
                    }
                    .await;
                    if let Err(error) = ready {
                        let _ = reply.send(Err(error));
                        if first {
                            break;
                        }
                        self.attention(
                            "Could not reopen the file. The local copy is still available.",
                        );
                        continue;
                    }
                    let (launched, opened) = oneshot::channel();
                    let _ = reply.send(Ok(Prepared {
                        path: self.local.clone(),
                        launched,
                    }));
                    if opened.await.is_err() && first {
                        break;
                    }
                    self.watching.store(true, Ordering::Release);
                    if !pending {
                        set_state(&self.job, State::Completed, "Watching for changes");
                    }
                    continue;
                }
                Some(Command::Retry(pipeline)) => {
                    *self.job.pipeline.lock().unwrap() = pipeline;
                }
                None => {}
            }
            let Some(record) = saved.as_mut() else {
                continue;
            };
            match self.upload(record).await {
                Ok(()) if watcher.is_none() => {
                    if !self.unsent(&saved).await {
                        break;
                    }
                    self.attention("The file changed again. Review the latest copy.");
                }
                Ok(()) => set_state(&self.job, State::Completed, "Watching for changes"),
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && watcher.is_some() => {
                    let _ = changed.try_send(());
                }
                Err(error) => self.attention(error),
            }
        }
        drop(watcher);
        if !self.unsent(&saved).await {
            clean(&self.dir, &self.local);
        }
        registry().lock().unwrap().remove(&self.id);
        if let Some(done) = quitting {
            let _ = done.send(());
        }
    }

    async fn unsent(&self, saved: &Option<Record>) -> bool {
        let Some(saved) = saved else { return false };
        let path = self.local.clone();
        saved.publishing.is_some()
            || !tokio::task::spawn_blocking(move || fingerprint(&path, None))
                .await
                .is_ok_and(|r| r.is_ok_and(|hash| hash == saved.synced))
    }
}
