use super::{Bookmark, Item, protocol, runtime};
use crate::explorer::{
    dialog::{ask_conflict_text, conflict_text},
    filesystem::{
        ConflictChoice, FileOperationKind, FileOperationPhase, FileOperationProgress,
        FileProgressMode,
    },
    transfers::{FileStamp, Phase, Transfer, file_stamp},
    view::ExplorerView,
};
use gpui::{AsyncApp, Context};
use std::{
    collections::HashSet,
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
};

impl Item {
    pub(super) fn file_name(&self) -> String {
        let mut name: String = self
            .target
            .name
            .chars()
            .map(|c| {
                if c.is_control() || r#"\/:*?"<>|"#.contains(c) {
                    '_'
                } else {
                    c
                }
            })
            .collect();
        while name.len() > 210 {
            name.pop();
        }
        let mut name = name.trim().trim_end_matches([' ', '.']).to_owned();
        if name.is_empty() {
            name = "Untitled".into()
        }
        let base = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_uppercase();
        if matches!(
            base.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
        ) || (base.starts_with("COM") || base.starts_with("LPT")) && base.chars().count() == 4
        {
            name.insert(0, '_');
        }
        let extension_matches = mime_guess::from_path(&name).first().is_some_and(|kind| {
            let major = self.mime.split('/').next().unwrap_or("");
            !matches!(major, "audio" | "video" | "image") || kind.type_().as_str() == major
        });
        if !self.target.folder && !extension_matches {
            let ext = match self.mime.as_str() {
                "audio/mpeg" => Some("mp3"),
                "video/mp4" => Some("mp4"),
                "image/jpeg" => Some("jpg"),
                _ => mime_guess::get_mime_extensions_str(&self.mime)
                    .and_then(|ext| ext.first().copied()),
            };
            if let Some(ext) = ext {
                name.push('.');
                name.push_str(ext)
            }
        }
        name
    }
}

pub(super) fn unique_name(item: &Item, used: &mut HashSet<String>) -> String {
    let name = item.file_name();
    if used.insert(name.to_lowercase()) {
        return name;
    }
    let (stem, ext) = if !item.target.folder
        && let Some((stem, ext)) = name.rsplit_once('.')
    {
        (stem, format!(".{ext}"))
    } else {
        (name.as_str(), String::new())
    };
    for index in 2.. {
        let candidate = format!("{stem} ({index}){ext}");
        if used.insert(candidate.to_lowercase()) {
            return candidate;
        }
    }
    unreachable!()
}

struct Download {
    path: PathBuf,
    item: Item,
    existing: Option<FileStamp>,
}
#[derive(Default)]
pub(super) struct Plan {
    directories: Vec<PathBuf>,
    files: Vec<Download>,
}

fn check_path(path: &Path, folder: bool) -> Result<Option<FileStamp>, String> {
    match fs::symlink_metadata(path) {
        Ok(m) => {
            let expected = if folder { m.is_dir() } else { m.is_file() };
            if !expected || crate::explorer::entry::is_filesystem_directory_link(&m) {
                return Err(format!("Cannot copy over {}.", path.display()));
            }
            file_stamp(path).map(Some).map_err(|e| e.to_string())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

fn cancelled(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        Err("Copy cancelled.".into())
    } else {
        Ok(())
    }
}

// A stalled server may not send another chunk for a long time. Dropping the
// future also closes its HTTP response and removes any unfinished temporary file.
async fn cancellable<T>(
    cancel: &AtomicBool,
    work: impl Future<Output = Result<T, String>>,
) -> Result<T, String> {
    use futures::future::{Either, select};
    let stop = async {
        while !cancel.load(Ordering::Acquire) {
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
    };
    match select(std::pin::pin!(work), std::pin::pin!(stop)).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err("Copy cancelled.".into()),
    }
}

#[cfg(test)]
#[test]
fn cancellation_drops_a_stalled_download() {
    let dest = tempfile::tempdir().unwrap();
    let cancel = AtomicBool::new(false);
    let result = runtime().block_on(cancellable(&cancel, async {
        let _unfinished = tempfile::NamedTempFile::new_in(dest.path()).unwrap();
        cancel.store(true, Ordering::Release);
        std::future::pending::<Result<(), String>>().await
    }));
    assert!(result.is_err());
    assert_eq!(fs::read_dir(dest.path()).unwrap().count(), 0);
}

impl Plan {
    pub(super) async fn prepare(
        sources: Vec<PathBuf>,
        dest: &Path,
        cancel: &AtomicBool,
    ) -> Result<Self, String> {
        if !crate::explorer::trash::local_destination(dest) {
            return Err("Paste media into a writable local folder.".into());
        }
        let mut plan = Self::default();
        let mut root_names = HashSet::new();
        let client = protocol::client()?;
        let mut devices = std::collections::HashMap::new();
        for path in sources {
            cancelled(cancel)?;
            let b = Bookmark::from_path(&path).ok_or("Unknown media location.")?;
            if !devices.contains_key(&b.server.id) {
                devices.insert(b.server.id.clone(), b.connect(&client).await?);
            }
            let device = &devices[&b.server.id];
            let item = if super::is_folder(&path) {
                Item {
                    target: super::Target {
                        id: b.id().into(),
                        name: b.title().into(),
                        folder: true,
                    },
                    url: None,
                    mime: String::new(),
                    size: None,
                }
            } else {
                device.item(&client, &b).await?
            };
            let target = dest.join(unique_name(&item, &mut root_names));
            let mut pending = vec![(item, target, Vec::<String>::new())];
            while let Some((item, path, mut ancestors)) = pending.pop() {
                cancelled(cancel)?;
                let existing = check_path(&path, item.target.folder)?;
                if item.target.folder {
                    if ancestors.contains(&item.target.id) {
                        continue;
                    }
                    if ancestors.len() >= 256 {
                        return Err("Media folder tree is too deep.".into());
                    }
                    plan.directories.push(path.clone());
                    let children = device.children(&client, &item.target.id).await?;
                    ancestors.push(item.target.id);
                    let mut names = HashSet::new();
                    for child in children {
                        let target = path.join(unique_name(&child, &mut names));
                        pending.push((child, target, ancestors.clone()));
                    }
                } else {
                    if item.url.is_none() {
                        return Err(format!(
                            "No downloadable resource for {}.",
                            item.target.name
                        ));
                    }
                    plan.files.push(Download {
                        path,
                        item,
                        existing,
                    });
                }
            }
        }
        Ok(plan)
    }

    pub(super) async fn run(
        mut self,
        choice: ConflictChoice,
        cancel: Arc<AtomicBool>,
        progress: Arc<Mutex<Option<FileOperationProgress>>>,
    ) -> Result<(), String> {
        let client = protocol::client()?;
        if choice == ConflictChoice::Skip {
            self.files.retain(|f| f.existing.is_none())
        }
        let total = self
            .files
            .iter()
            .try_fold(0u64, |a, f| a.checked_add(f.item.size?))
            .unwrap_or(0);
        let mut state = FileOperationProgress {
            kind: FileOperationKind::Copy,
            phase: FileOperationPhase::Copying,
            mode: FileProgressMode::PortableCopy,
            total_bytes: total,
            work_total_bytes: total,
            work_completed_bytes: 0,
            copied_bytes: 0,
            verified_bytes: 0,
            current_item: None,
            total_files: self.files.len(),
            completed_files: 0,
            cancellable: true,
        };
        for path in self.directories {
            cancelled(&cancel)?;
            if check_path(&path, true)?.is_none() {
                fs::create_dir(&path).map_err(|e| e.to_string())?
            }
        }
        for file in self.files {
            cancelled(&cancel)?;
            state.current_item = Some(file.path.clone());
            *progress.lock().unwrap() = Some(state.clone());
            let url = file
                .item
                .url
                .ok_or("This item has no downloadable resource.")?;
            let mut response = client
                .get(url)
                .redirect_policy(reqwest::redirect::Policy::limited(5))
                .send()
                .await
                .and_then(|r| r.error_for_status())
                .map_err(|e| e.without_url().to_string())?;
            if !response.status().is_success() {
                return Err("Could not download media.".into());
            }
            let size = response.content_length().or(file.item.size);
            let mut tmp = tempfile::NamedTempFile::new_in(file.path.parent().unwrap())
                .map_err(|e| e.to_string())?;
            let mut received = 0;
            while let Some(chunk) = response
                .chunk()
                .await
                .map_err(|e| e.without_url().to_string())?
            {
                cancelled(&cancel)?;
                tmp.write_all(&chunk).map_err(|e| e.to_string())?;
                received += chunk.len() as u64;
                state.copied_bytes += chunk.len() as u64;
                state.work_completed_bytes = state.copied_bytes;
                *progress.lock().unwrap() = Some(state.clone());
            }
            cancelled(&cancel)?;
            if size.is_some_and(|n| n != received) {
                return Err(format!("Incomplete download of {}.", file.path.display()));
            }
            if file.existing.is_some() {
                if check_path(&file.path, false)? != file.existing {
                    return Err(format!(
                        "{} changed during the copy. Try again.",
                        file.path.display()
                    ));
                }
                tmp.persist(&file.path)
            } else {
                tmp.persist_noclobber(&file.path)
            }
            .map_err(|e| e.error.to_string())?;
            state.completed_files += 1;
        }
        state.phase = FileOperationPhase::Finished;
        *progress.lock().unwrap() = Some(state);
        Ok(())
    }
}

async fn transfer(
    job: &Transfer,
    sources: Vec<PathBuf>,
    dest: PathBuf,
    cx: &mut AsyncApp,
) -> Result<(), String> {
    let source = super::display_name(&sources[0]).unwrap_or_else(|| "Media server".into());
    let count = sources.len();
    let cancel = job.cancel.clone();
    let dir = dest.clone();
    let plan = cx
        .background_executor()
        .spawn(async move {
            runtime().block_on(cancellable(&cancel, Plan::prepare(sources, &dir, &cancel)))
        })
        .await?;
    cancelled(&job.cancel)?;
    let mut conflicts = plan.files.iter().filter(|f| f.existing.is_some());
    let choice = if let Some(first) = conflicts.next() {
        let text = conflict_text(
            1 + conflicts.count(),
            first
                .path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            "Copying",
            if count == 1 {
                "1 item".into()
            } else {
                format!("{count} items")
            },
            source,
            dest.display().to_string(),
        );
        job.phase.set(Phase::Conflict);
        let rx = job
            .owner
            .downgrade()
            .update(cx, |view, cx| ask_conflict_text(view, text, cx))
            .map_err(|_| "Window closed.")??;
        let choice = rx.await;
        job.phase.set(Phase::Running);
        match choice {
            Ok(choice) => choice,
            Err(_) => return Ok(()),
        }
    } else {
        ConflictChoice::Replace
    };
    let cancel = job.cancel.clone();
    let progress = job.progress.clone();
    cx.background_executor()
        .spawn(async move {
            runtime().block_on(cancellable(
                &cancel,
                plan.run(choice, cancel.clone(), progress),
            ))
        })
        .await
}

impl ExplorerView {
    pub(in crate::explorer) fn start_media_copy(
        &mut self,
        paths: Vec<PathBuf>,
        destination: PathBuf,
        cx: &mut Context<Self>,
    ) {
        if paths.is_empty() {
            return;
        }
        let sources = paths.clone();
        let dest = destination.clone();
        self.enqueue_transfer(
            "Copying",
            &paths,
            Some(&destination),
            cx,
            move |job, _, cx| {
                cx.spawn(async move |this, cx| {
                    let mut worker_cx = cx.clone();
                    let result = job
                        .with_progress(cx, transfer(&job, sources, dest.clone(), &mut worker_cx))
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        job.finish(view, cx);
                        if let Err(e) = result
                            && !job.cancel.load(Ordering::Acquire)
                        {
                            view.set_error_notice(e);
                        }
                        if view.path == dest {
                            view.reload_async_with_entry_metadata_resolution(cx);
                        }
                        view.emit_filesystem_changed(cx);
                        cx.notify()
                    });
                })
                .detach();
            },
        );
    }
}
