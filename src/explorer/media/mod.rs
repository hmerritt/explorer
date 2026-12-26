//! A media library is a hierarchy of opaque ContentDirectory IDs, not filesystem paths.
mod copy;
mod dialog;
mod playback;
mod protocol;

use super::{entry::FileEntry, remote_fs::runtime};
use protocol::Device;
use reqwest::{Client, Url};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{LazyLock, Mutex},
};

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Server {
    id: String,
    name: String,
    address: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
struct Target {
    id: String,
    name: String,
    folder: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct Bookmark {
    server: Server,
    #[serde(default)]
    trail: Vec<Target>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    label: Option<String>,
}

#[derive(Debug)]
struct Item {
    target: Target,
    url: Option<Url>,
    mime: String,
    size: Option<u64>,
}

// Keep the last usable address outside the path. IP changes must not invalidate
// tabs, clipboard selections, or saved folder identities.
static SERVERS: LazyLock<Mutex<HashMap<String, Server>>> = LazyLock::new(Default::default);

fn root() -> &'static Path {
    #[cfg(windows)]
    {
        Path::new(r"\\?\explorer.dlna\servers")
    }
    #[cfg(not(windows))]
    {
        Path::new("/__explorer_dlna__/servers")
    }
}

pub(super) fn is_media(path: &Path) -> bool {
    path.starts_with(root())
}

fn encoded(t: &Target) -> String {
    hex::encode(serde_json::to_vec(t).expect("media target contains only strings and a bool"))
}

impl Bookmark {
    pub(crate) fn update_server(&mut self, source: &Self) {
        if self.server.id == source.server.id {
            self.server = source.server.clone();
        }
    }
    pub(crate) fn valid(&self) -> bool {
        !self.server.id.is_empty()
            && protocol::http_url(&self.server.address).is_ok()
            && self.trail.iter().all(|t| t.folder && !t.id.is_empty())
    }

    pub(crate) fn key(&self) -> String {
        format!(
            "dlna:{}/{}",
            hex::encode(&self.server.id),
            hex::encode(self.id())
        )
    }

    fn id(&self) -> &str {
        self.trail.last().map_or("0", |t| &t.id)
    }

    pub(crate) fn name(&self) -> String {
        self.label
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| self.title())
            .into()
    }
    fn title(&self) -> &str {
        self.trail.last().map_or(&self.server.name, |t| &t.name)
    }
    fn register(&self) {
        SERVERS
            .lock()
            .unwrap()
            .insert(self.server.id.clone(), self.server.clone());
    }
    pub(crate) fn path(&self) -> PathBuf {
        SERVERS
            .lock()
            .unwrap()
            .entry(self.server.id.clone())
            .or_insert_with(|| self.server.clone());
        let mut path = root().join(hex::encode(&self.server.id));
        path.extend(self.trail.iter().map(encoded));
        path
    }

    pub(super) fn from_path(path: &Path) -> Option<Self> {
        let mut parts = path.strip_prefix(root()).ok()?.iter();
        let id = String::from_utf8(hex::decode(parts.next()?.to_str()?).ok()?).ok()?;
        let server = SERVERS.lock().unwrap().get(&id)?.clone();
        let trail = parts
            .map(|part| serde_json::from_slice::<Target>(&hex::decode(part.to_str()?).ok()?).ok())
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            server,
            trail,
            label: None,
        })
    }

    async fn connect(&self, client: &Client) -> Result<Device, String> {
        if let Ok(device) =
            protocol::describe(client, protocol::http_url(&self.server.address)?).await
            && device.server.id == self.server.id
        {
            return Ok(device);
        }
        let mut current = None;
        protocol::discover(None, |d| {
            if d.server.id == self.server.id {
                current = Some(d)
            }
        })
        .await?;
        let device = current.ok_or("Media server unavailable. Retry or edit the saved address.")?;
        SERVERS
            .lock()
            .unwrap()
            .insert(self.server.id.clone(), device.server.clone());
        Ok(device)
    }
}

pub(super) fn key(path: &Path) -> Option<String> {
    Some(Bookmark::from_path(path)?.key())
}
pub(super) fn is_folder(path: &Path) -> bool {
    Bookmark::from_path(path).is_some_and(|b| b.trail.last().is_none_or(|t| t.folder))
}
pub(super) fn display_name(path: &Path) -> Option<String> {
    Some(Bookmark::from_path(path)?.title().into())
}
pub(super) fn breadcrumbs(path: &Path) -> Option<Vec<(String, PathBuf)>> {
    let bookmark = Bookmark::from_path(path)?;
    let mut current = root().join(hex::encode(&bookmark.server.id));
    let mut result = vec![(bookmark.server.name, current.clone())];
    for target in bookmark.trail {
        current.push(encoded(&target));
        result.push((target.name, current.clone()));
    }
    Some(result)
}
pub(super) fn address(path: &Path) -> Option<String> {
    let mut url = Url::parse("dlna://library").ok()?;
    let bookmark = Bookmark::from_path(path)?;
    url.path_segments_mut()
        .ok()?
        .push(&bookmark.server.id)
        .extend(bookmark.trail.iter().map(|t| t.name.as_str()));
    Some(url.into())
}
pub(super) fn resolve_address(input: &str, current: &Path) -> Result<PathBuf, String> {
    current
        .ancestors()
        .find(|p| address(p).as_deref() == Some(input))
        .map(Path::to_owned)
        .ok_or_else(|| "Choose a media server under Drives or Network.".to_owned())
}
pub(super) fn server_root(path: &Path) -> Option<PathBuf> {
    let mut b = Bookmark::from_path(path)?;
    if b.trail.is_empty() {
        return None;
    }
    b.trail.clear();
    Some(b.path())
}

pub(super) fn parent(path: &Path) -> Option<PathBuf> {
    path.parent().filter(|p| *p != root()).map(Path::to_owned)
}

async fn entries(path: &Path) -> Result<Vec<FileEntry>, String> {
    let bookmark = Bookmark::from_path(path).ok_or("Unknown media server.")?;
    let client = protocol::client()?;
    let device = bookmark.connect(&client).await?;
    let items = device
        .children(&client, bookmark.id())
        .await
        .map_err(|error| {
            if bookmark.trail.is_empty() {
                error
            } else {
                format!(
                    "{error} If this folder was removed, open the server root to find it again."
                )
            }
        })?;
    Ok(items
        .into_iter()
        .map(|item| {
            let target = item.target;
            FileEntry::from_provider(
                path.join(encoded(&target)),
                target.name,
                target.folder,
                item.size,
                None,
            )
        })
        .collect())
}

pub(super) fn list_dir(path: &Path) -> io::Result<Vec<FileEntry>> {
    runtime().block_on(entries(path)).map_err(io::Error::other)
}

#[cfg(test)]
mod tests;
