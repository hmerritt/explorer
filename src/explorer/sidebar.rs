#[cfg(not(test))]
use std::time::Duration;
use std::{
    cell::Cell,
    path::{Path, PathBuf},
};

use gpui::{App, BorrowAppContext, Global};

use crate::explorer::directory_kind::{DIRECTORY_KINDS, DirectoryKinds, discover_known_folders};
#[cfg(target_os = "windows")]
use crate::explorer::entry::shell_shortcut_target;
use crate::explorer::filesystem::{
    NetworkDrive, NetworkDriveState, network_drives, path_is_remote_drive,
    windows_local_os_drive_root,
};
use crate::explorer::portable_devices::{
    PortableDeviceRoot, discover_portable_device_roots, portable_device_roots,
};
use crate::explorer::{DirectoryKind, drive_display_label, local_drive_roots, wsl_drive_roots};
use crate::settings::{
    SidebarHiddenItem, SidebarOrderItem, SidebarSettings, expand_configured_path,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct SidebarItem {
    pub(super) label: String,
    pub(super) path: PathBuf,
    pub(super) kind: SidebarItemKind,
    pub(super) configured_index: Option<usize>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum SidebarItemKind {
    Directory(DirectoryKind),
    CustomDirectory,
    Drive,
    DriveWindows,
    DriveNetwork(NetworkDriveState),
    Remote(NetworkDriveState),
    Media,
    GoogleDrive,
    OneDrive,
    PortableDevice,
    DriveWsl,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum SidebarDragIdentity {
    Pinned(usize),
    Ordered {
        group: crate::settings::SidebarGroupKind,
        item: SidebarOrderItem,
    },
}

pub(super) fn sidebar_sections(
    settings: &SidebarSettings,
    filesystem_name: &str,
) -> SidebarSections {
    let _span = crate::startup_trace::Span::new("sidebar_discovery");
    let roots = local_drive_roots();
    let wsl_roots = wsl_drive_roots();
    DIRECTORY_KINDS.preload_drives(&roots, &wsl_roots);
    let (network_roots, drive_roots) = roots
        .into_iter()
        .partition(|path| path_is_remote_drive(path));
    let google_drive_visible = !settings
        .hide_items
        .contains(&SidebarHiddenItem::GoogleDrive);
    let onedrive_visible = !settings.hide_items.contains(&SidebarHiddenItem::OneDrive);
    let mut sections = sidebar_sections_from_roots_internal(
        settings,
        filesystem_name,
        drive_roots,
        network_roots,
        network_drives(),
        google_drive_item(google_drive_visible),
        onedrive_item(onedrive_visible),
        wsl_roots,
        portable_device_roots(),
    );
    append_remote_items(&mut sections, settings, super::remote_fs::site_is_connected);
    apply_sidebar_orders(&mut sections, settings);
    sections
}

#[derive(Clone, Copy)]
enum Discovery {
    Pins,
    Mounts,
    Devices,
}

#[derive(Default)]
pub(super) struct SidebarCatalog {
    pins: Vec<SidebarItem>,
    pin_paths: Vec<PathBuf>,
    mounts: SidebarSections,
    devices: Option<Vec<SidebarItem>>,
    running: [Cell<bool>; 3],
    queued: [Cell<bool>; 3],
}

impl Global for SidebarCatalog {}

impl SidebarCatalog {
    #[cfg(not(test))]
    pub(super) fn start(cx: &mut App) {
        if cx.has_global::<Self>() {
            return;
        }
        cx.set_global(Self::default());
        Self::refresh(cx);
        cx.spawn(async move |cx| {
            loop {
                cx.background_executor().timer(Duration::from_secs(2)).await;
                if cx.update(Self::refresh).is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn(async move |cx| {
            let (mut tx, mut rx) = futures::channel::mpsc::channel(0);
            let _watch = cx.background_executor().spawn(async move {
                use futures::StreamExt as _;
                let Ok(mut events) = mtp_rs::mtp::watch_devices() else {
                    return;
                };
                // Polling this stream can enumerate USB devices synchronously.
                while events.next().await.is_some() {
                    if tx.try_send(()).is_err_and(|err| err.is_disconnected()) {
                        break;
                    }
                }
            });
            use futures::StreamExt as _;
            while rx.next().await.is_some() {
                if cx
                    .update(|cx| Self::refresh_part(Discovery::Devices, cx))
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn refresh(cx: &mut App) {
        if !cx.has_global::<Self>() {
            return;
        }
        for part in [Discovery::Pins, Discovery::Mounts, Discovery::Devices] {
            Self::refresh_part(part, cx);
        }
    }

    fn refresh_part(part: Discovery, cx: &mut App) {
        Self::refresh_part_with(part, cx, |settings, filesystem_name| async move {
            let _span = crate::startup_trace::Span::new("sidebar_discovery");
            scan_sidebar_part(part, &settings, &filesystem_name)
        });
    }

    fn refresh_part_with<Fut>(
        part: Discovery,
        cx: &mut App,
        scan: impl FnOnce(SidebarSettings, String) -> Fut,
    ) where
        Fut: Future<Output = Option<SidebarSections>> + Send + 'static,
    {
        let index = part as usize;
        let catalog = cx.global::<Self>();
        if catalog.running[index].replace(true) {
            catalog.queued[index].set(true);
            return;
        }
        let settings = &cx.global::<crate::settings::SettingsState>().value;
        let filesystem_name = crate::settings::filesystem_name(settings);
        let settings = settings.sidebar.clone();
        let scan = cx
            .background_executor()
            .spawn(scan(settings.clone(), filesystem_name.clone()));
        cx.spawn(async move |cx| {
            let sections = scan.await;
            let _ = cx.update(|cx| {
                let current = &cx.global::<crate::settings::SettingsState>().value;
                let superseded = match part {
                    Discovery::Pins => {
                        settings.pinned != current.sidebar.pinned
                            || filesystem_name != crate::settings::filesystem_name(current)
                    }
                    Discovery::Mounts => {
                        settings.hide_items != current.sidebar.hide_items
                            || filesystem_name != crate::settings::filesystem_name(current)
                    }
                    Discovery::Devices => false,
                };
                let queued = cx.update_global::<Self, _>(|catalog, _| {
                    catalog.running[index].set(false);
                    if !superseded && let Some(sections) = sections {
                        match part {
                            Discovery::Pins => {
                                catalog.pins = sections.user_directories;
                                catalog.pin_paths = settings.pinned;
                            }
                            Discovery::Mounts => catalog.mounts = sections,
                            Discovery::Devices => catalog.devices = Some(sections.drives),
                        }
                    }
                    catalog.queued[index].replace(false)
                });
                if superseded || queued {
                    Self::refresh_part(part, cx);
                }
            });
        })
        .detach();
    }

    pub(super) fn sections(&self, settings: &SidebarSettings) -> SidebarSections {
        let mut sections = self.mounts.clone();
        for (index, path) in settings.pinned.iter().enumerate() {
            if let Some(mut item) = self
                .pins
                .iter()
                .find(|item| {
                    item.configured_index
                        .and_then(|old| self.pin_paths.get(old))
                        == Some(path)
                })
                .cloned()
            {
                item.configured_index = Some(index);
                sections.user_directories.push(item);
            }
        }
        sections
            .drives
            .extend(self.devices.iter().flatten().cloned());
        filter_sidebar_items(&mut sections, settings);
        append_remote_items(&mut sections, settings, super::remote_fs::site_is_connected);
        apply_sidebar_orders(&mut sections, settings);
        sections
    }

    #[cfg(not(test))]
    pub(super) fn device_disconnected(&self, root: &Path) -> bool {
        self.devices
            .as_ref()
            .is_some_and(|devices| !devices.iter().any(|item| item.path == root))
    }
}

fn scan_sidebar_part(
    part: Discovery,
    settings: &SidebarSettings,
    filesystem_name: &str,
) -> Option<SidebarSections> {
    Some(match part {
        Discovery::Pins => SidebarSections {
            user_directories: configured_sidebar_items(&settings.pinned, filesystem_name),
            ..SidebarSections::default()
        },
        Discovery::Mounts => {
            let roots = local_drive_roots();
            let wsl_roots = wsl_drive_roots();
            DIRECTORY_KINDS.preload_drives(&roots, &wsl_roots);
            let (network_roots, drive_roots) = roots
                .into_iter()
                .partition(|path| path_is_remote_drive(path));
            let mut network = network_drive_items_from_roots(network_roots, &filesystem_name);
            network.extend(network_drive_items(network_drives()));
            network.extend(google_drive_item(
                !settings
                    .hide_items
                    .contains(&SidebarHiddenItem::GoogleDrive),
            ));
            network.extend(onedrive_item(
                !settings.hide_items.contains(&SidebarHiddenItem::OneDrive),
            ));
            SidebarSections {
                drives: drive_items_from_roots(drive_roots, &filesystem_name),
                network_drives: network,
                wsl_drives: wsl_drive_items_from_roots(wsl_roots),
                ..SidebarSections::default()
            }
        }
        Discovery::Devices => SidebarSections {
            drives: portable_device_items(discover_portable_device_roots()?),
            ..SidebarSections::default()
        },
    })
}

fn apply_sidebar_orders(sections: &mut SidebarSections, settings: &SidebarSettings) {
    apply_sidebar_order(&mut sections.drives, &settings.order.drives);
    apply_sidebar_order(&mut sections.network_drives, &settings.order.network);
    apply_sidebar_order(&mut sections.wsl_drives, &settings.order.wsl);
}

fn apply_sidebar_order(items: &mut [SidebarItem], order: &[SidebarOrderItem]) {
    items.sort_by_key(|item| {
        order
            .iter()
            .position(|ordered| ordered == &sidebar_order_item(item))
            .unwrap_or(usize::MAX)
    });
}

pub(super) fn sidebar_order_item(item: &SidebarItem) -> SidebarOrderItem {
    match item.kind {
        SidebarItemKind::GoogleDrive => SidebarOrderItem::GoogleDrive,
        SidebarItemKind::OneDrive => SidebarOrderItem::OneDrive,
        SidebarItemKind::Media => super::media::key(&item.path)
            .map(SidebarOrderItem::Media)
            .unwrap_or_else(|| SidebarOrderItem::Path(item.path.clone())),
        SidebarItemKind::Remote(_) => super::remote_fs::RemoteLocation::from_provider(&item.path)
            .and_then(|location| {
                let mut url = gpui::http_client::Url::parse(&location.site).ok()?;
                url.set_path(&location.path);
                Some(SidebarOrderItem::Remote(url.to_string()))
            })
            .unwrap_or_else(|| SidebarOrderItem::Path(item.path.clone())),
        _ => SidebarOrderItem::Path(item.path.clone()),
    }
}

fn append_remote_items(
    sections: &mut SidebarSections,
    settings: &SidebarSettings,
    is_connected: impl Fn(&str) -> bool,
) {
    let remote_items = settings
        .remote
        .iter()
        .filter_map(|item| {
            let location = super::remote_fs::RemoteLocation::from_bookmark(item).ok()?;
            let state = if is_connected(&location.site) {
                NetworkDriveState::Connected
            } else {
                NetworkDriveState::Disconnected
            };
            Some(SidebarItem {
                label: item.display_label(),
                path: location.provider_path(),
                kind: SidebarItemKind::Remote(state),
                configured_index: None,
            })
        })
        .filter(|item| !sidebar_item_is_hidden(item, settings))
        .collect::<Vec<_>>();
    let media = settings
        .media
        .iter()
        .map(|b| SidebarItem {
            label: b.name(),
            path: b.path(),
            kind: SidebarItemKind::Media,
            configured_index: None,
        })
        .filter(|item| !sidebar_item_is_hidden(item, settings));
    let cloud_start = sections
        .network_drives
        .iter()
        .position(|item| {
            matches!(
                item.kind,
                SidebarItemKind::GoogleDrive | SidebarItemKind::OneDrive
            )
        })
        .unwrap_or(sections.network_drives.len());
    drop(sections.network_drives.splice(
        cloud_start..cloud_start,
        remote_items.into_iter().chain(media),
    ));
}

fn sidebar_sections_from_roots_internal(
    settings: &SidebarSettings,
    filesystem_name: &str,
    drive_roots: Vec<PathBuf>,
    network_roots: Vec<PathBuf>,
    discovered_network_drives: Vec<NetworkDrive>,
    google_drive: Option<SidebarItem>,
    onedrive: Option<SidebarItem>,
    wsl_roots: Vec<PathBuf>,
    portable_roots: Vec<PortableDeviceRoot>,
) -> SidebarSections {
    let mut network_drives = network_drive_items_from_roots(network_roots, filesystem_name);
    network_drives.extend(network_drive_items(discovered_network_drives));
    network_drives.extend(google_drive);
    network_drives.extend(onedrive);
    let mut sections = SidebarSections {
        user_directories: configured_sidebar_items(&settings.pinned, filesystem_name),
        drives: {
            let mut drives = drive_items_from_roots(drive_roots, filesystem_name);
            drives.extend(portable_device_items(portable_roots));
            drives
        },
        network_drives,
        wsl_drives: wsl_drive_items_from_roots(wsl_roots),
    };
    filter_sidebar_items(&mut sections, settings);
    sections
}

fn filter_sidebar_items(sections: &mut SidebarSections, settings: &SidebarSettings) {
    sections.user_directories.retain(|item| {
        item.kind != SidebarItemKind::Directory(DirectoryKind::Bin)
            && !super::trash::is_root(&item.path)
    });
    sections
        .drives
        .retain(|item| !sidebar_item_is_hidden(item, settings));
    sections
        .network_drives
        .retain(|item| !sidebar_item_is_hidden(item, settings));
    sections
        .wsl_drives
        .retain(|item| !sidebar_item_is_hidden(item, settings));
}

#[cfg(test)]
fn sidebar_sections_from_roots(
    settings: &SidebarSettings,
    filesystem_name: &str,
    drive_roots: Vec<PathBuf>,
    wsl_roots: Vec<PathBuf>,
) -> SidebarSections {
    sidebar_sections_from_roots_internal(
        settings,
        filesystem_name,
        drive_roots,
        Vec::new(),
        Vec::new(),
        None,
        None,
        wsl_roots,
        Vec::new(),
    )
}

#[cfg(test)]
fn sidebar_sections_from_sources(
    settings: &SidebarSettings,
    filesystem_name: &str,
    drive_roots: Vec<PathBuf>,
    network_roots: Vec<PathBuf>,
    network_drives: Vec<NetworkDrive>,
    google_drive: Option<SidebarItem>,
    onedrive: Option<SidebarItem>,
    wsl_roots: Vec<PathBuf>,
) -> SidebarSections {
    sidebar_sections_from_roots_internal(
        settings,
        filesystem_name,
        drive_roots,
        network_roots,
        network_drives,
        google_drive,
        onedrive,
        wsl_roots,
        Vec::new(),
    )
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct SidebarSections {
    pub(super) user_directories: Vec<SidebarItem>,
    pub(super) drives: Vec<SidebarItem>,
    pub(super) network_drives: Vec<SidebarItem>,
    pub(super) wsl_drives: Vec<SidebarItem>,
}

#[cfg(test)]
fn user_directory_items_from_paths(
    home: Option<PathBuf>,
    desktop: Option<PathBuf>,
    documents: Option<PathBuf>,
    downloads: Option<PathBuf>,
) -> Vec<SidebarItem> {
    [
        (
            home.as_deref()
                .map(home_sidebar_label)
                .unwrap_or_else(|| "Home".to_owned()),
            home,
            DirectoryKind::Home,
        ),
        ("Desktop".to_owned(), desktop, DirectoryKind::Desktop),
        ("Documents".to_owned(), documents, DirectoryKind::Documents),
        ("Downloads".to_owned(), downloads, DirectoryKind::Downloads),
    ]
    .into_iter()
    .filter_map(|(label, path, kind)| {
        path.filter(|path| path.is_dir()).map(|path| SidebarItem {
            label,
            path,
            kind: SidebarItemKind::Directory(kind),
            configured_index: None,
        })
    })
    .collect()
}

fn configured_sidebar_items(
    configured_items: &[PathBuf],
    filesystem_name: &str,
) -> Vec<SidebarItem> {
    configured_sidebar_items_with(
        configured_items,
        filesystem_name,
        &DIRECTORY_KINDS,
        discover_known_folders,
    )
}

fn configured_sidebar_items_with(
    configured_items: &[PathBuf],
    filesystem_name: &str,
    kinds: &DirectoryKinds,
    discover: impl FnOnce() -> Vec<(PathBuf, DirectoryKind)>,
) -> Vec<SidebarItem> {
    // Classify the first snapshot even when mount discovery hasn't finished.
    kinds.preload_known_folders(discover);
    configured_items
        .iter()
        .enumerate()
        .filter_map(|(configured_index, configured_path)| {
            let path = expand_configured_path(configured_path)?;
            if !path.is_dir() {
                return None;
            }
            let kind = sidebar_item_kind(kinds.resolve(&path));
            let label = sidebar_item_label_for_path(&path, kind, filesystem_name);
            Some(SidebarItem {
                label,
                path,
                kind,
                configured_index: Some(configured_index),
            })
        })
        .collect()
}

fn sidebar_item_kind(kind: Option<DirectoryKind>) -> SidebarItemKind {
    match kind {
        Some(DirectoryKind::Drive) => SidebarItemKind::Drive,
        Some(DirectoryKind::DriveWindows) => SidebarItemKind::DriveWindows,
        Some(DirectoryKind::DriveWsl) => SidebarItemKind::DriveWsl,
        Some(kind) => SidebarItemKind::Directory(kind),
        None => SidebarItemKind::CustomDirectory,
    }
}

fn sidebar_item_label_for_path(
    path: &Path,
    kind: SidebarItemKind,
    filesystem_name: &str,
) -> String {
    match kind {
        SidebarItemKind::Directory(DirectoryKind::Home) => home_sidebar_label(path),
        SidebarItemKind::Directory(DirectoryKind::Desktop) => "Desktop".to_owned(),
        SidebarItemKind::Directory(DirectoryKind::Documents) => "Documents".to_owned(),
        SidebarItemKind::Directory(DirectoryKind::Downloads) => "Downloads".to_owned(),
        SidebarItemKind::Directory(DirectoryKind::Music) => "Music".to_owned(),
        SidebarItemKind::Directory(DirectoryKind::Pictures) => "Pictures".to_owned(),
        SidebarItemKind::Directory(DirectoryKind::Videos) => "Videos".to_owned(),
        SidebarItemKind::Directory(DirectoryKind::Applications) => "Applications".to_owned(),
        SidebarItemKind::Directory(DirectoryKind::Bin) => "Bin".to_owned(),
        SidebarItemKind::Directory(DirectoryKind::Drive | DirectoryKind::DriveWindows) => {
            sidebar_drive_label(path, filesystem_name)
        }
        SidebarItemKind::Directory(DirectoryKind::DriveWsl) => sidebar_wsl_drive_label(path),
        SidebarItemKind::Drive | SidebarItemKind::DriveWindows => {
            sidebar_drive_label(path, filesystem_name)
        }
        SidebarItemKind::DriveNetwork(_) => home_sidebar_label(path),
        SidebarItemKind::Media => super::media::display_name(path).unwrap_or_default(),
        SidebarItemKind::Remote(_) => home_sidebar_label(path),
        SidebarItemKind::GoogleDrive => "Google Drive".to_owned(),
        SidebarItemKind::OneDrive => "OneDrive".to_owned(),
        SidebarItemKind::PortableDevice => home_sidebar_label(path),
        SidebarItemKind::DriveWsl => sidebar_wsl_drive_label(path),
        SidebarItemKind::CustomDirectory => home_sidebar_label(path),
    }
}

fn portable_device_items(devices: Vec<PortableDeviceRoot>) -> Vec<SidebarItem> {
    let mut items = devices
        .into_iter()
        .map(|device| SidebarItem {
            label: device.label,
            path: device.path,
            kind: SidebarItemKind::PortableDevice,
            configured_index: None,
        })
        .collect::<Vec<_>>();
    items.sort_by(|left, right| {
        left.label
            .to_ascii_lowercase()
            .cmp(&right.label.to_ascii_lowercase())
            .then_with(|| left.label.cmp(&right.label))
    });
    items
}

fn home_sidebar_label(path: &Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .unwrap_or("Home")
        .to_owned()
}

fn drive_items_from_roots(roots: Vec<PathBuf>, filesystem_name: &str) -> Vec<SidebarItem> {
    roots
        .into_iter()
        .map(|path| {
            let kind = if windows_local_os_drive_root().as_ref() == Some(&path) {
                SidebarItemKind::DriveWindows
            } else {
                SidebarItemKind::Drive
            };

            SidebarItem {
                label: sidebar_drive_label(&path, filesystem_name),
                path,
                kind,
                configured_index: None,
            }
        })
        .collect()
}

fn network_drive_items(drives: Vec<NetworkDrive>) -> Vec<SidebarItem> {
    drives
        .into_iter()
        .map(|drive| SidebarItem {
            label: drive.label,
            path: drive.path,
            kind: SidebarItemKind::DriveNetwork(drive.state),
            configured_index: None,
        })
        .collect()
}

fn network_drive_items_from_roots(roots: Vec<PathBuf>, filesystem_name: &str) -> Vec<SidebarItem> {
    roots
        .into_iter()
        .map(|path| SidebarItem {
            label: sidebar_drive_label(&path, filesystem_name),
            path,
            kind: SidebarItemKind::DriveNetwork(NetworkDriveState::Connected),
            configured_index: None,
        })
        .collect()
}

#[cfg(target_os = "windows")]
fn google_drive_item(enabled: bool) -> Option<SidebarItem> {
    let local_app_data = std::env::var_os("LOCALAPPDATA").map(PathBuf::from)?;
    google_drive_item_from_local_app_data(enabled, &local_app_data)
}

#[cfg(not(target_os = "windows"))]
fn google_drive_item(_: bool) -> Option<SidebarItem> {
    None
}

#[cfg(target_os = "windows")]
fn google_drive_item_from_local_app_data(
    enabled: bool,
    local_app_data: &Path,
) -> Option<SidebarItem> {
    if !enabled {
        return None;
    }

    let shortcut = local_app_data
        .join("Google")
        .join("Google Drive Streaming")
        .join("My Drive.lnk");
    let target = shell_shortcut_target(&shortcut)?;
    if !target.is_dir() {
        return None;
    }

    Some(SidebarItem {
        label: "Google Drive".to_owned(),
        path: target,
        kind: SidebarItemKind::GoogleDrive,
        configured_index: None,
    })
}

#[cfg(target_os = "windows")]
fn onedrive_item(enabled: bool) -> Option<SidebarItem> {
    onedrive_item_with_env(enabled, |name| std::env::var_os(name))
}

#[cfg(not(target_os = "windows"))]
fn onedrive_item(_: bool) -> Option<SidebarItem> {
    None
}

#[cfg(target_os = "windows")]
fn onedrive_item_with_env(
    enabled: bool,
    mut env_var: impl FnMut(&str) -> Option<std::ffi::OsString>,
) -> Option<SidebarItem> {
    if !enabled {
        return None;
    }

    let configured = env_var("OneDrive").map(PathBuf::from);
    let fallback = env_var("USERPROFILE")
        .map(PathBuf::from)
        .map(|path| path.join("OneDrive"));
    configured
        .into_iter()
        .chain(fallback)
        .find(|path| path.is_dir())
        .map(|path| SidebarItem {
            label: "OneDrive".to_owned(),
            path,
            kind: SidebarItemKind::OneDrive,
            configured_index: None,
        })
}

pub(super) fn sidebar_hidden_item(item: &SidebarItem) -> Option<SidebarHiddenItem> {
    if item.configured_index.is_some() {
        return None;
    }
    Some(match item.kind {
        SidebarItemKind::GoogleDrive => SidebarHiddenItem::GoogleDrive,
        SidebarItemKind::OneDrive => SidebarHiddenItem::OneDrive,
        _ => SidebarHiddenItem::Path(item.path.clone()),
    })
}

fn sidebar_item_is_hidden(item: &SidebarItem, settings: &SidebarSettings) -> bool {
    sidebar_hidden_item(item).is_some_and(|item| settings.hide_items.contains(&item))
}

fn wsl_drive_items_from_roots(roots: Vec<PathBuf>) -> Vec<SidebarItem> {
    roots
        .into_iter()
        .map(|path| SidebarItem {
            label: sidebar_wsl_drive_label(&path),
            path,
            kind: SidebarItemKind::DriveWsl,
            configured_index: None,
        })
        .collect()
}

fn sidebar_drive_label(path: &Path, filesystem_name: &str) -> String {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        unix_sidebar_drive_label(path, filesystem_name)
    }

    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = filesystem_name;
        drive_display_label(path)
    }
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn unix_sidebar_drive_label(path: &Path, filesystem_name: &str) -> String {
    if path == Path::new("/") {
        return filesystem_name.to_owned();
    }

    path.file_name()
        .filter(|name| !name.is_empty())
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| drive_display_label(path))
}

fn sidebar_wsl_drive_label(path: &Path) -> String {
    path.display()
        .to_string()
        .trim_end_matches(['\\', '/'])
        .rsplit(['\\', '/'])
        .next()
        .filter(|name| !name.is_empty())
        .unwrap_or("Linux")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::test_support::TempDir;
    use crate::settings::{RemoteSidebarItem, SidebarGroupKind, SidebarSettings};
    use std::fs;

    #[gpui::test]
    fn first_pins_have_known_folder_icons_while_mounts_are_stalled(cx: &mut gpui::TestAppContext) {
        use futures::channel::oneshot;

        let temp = TempDir::new();
        let downloads = temp.path().join("Downloads");
        let documents = temp.path().join("redirected").join("Work");
        let pictures = temp.path().join("Pictures");
        let custom = temp.path().join("other").join("Downloads");
        let pins = vec![
            downloads.clone(),
            custom,
            documents.clone(),
            pictures.clone(),
        ];
        for path in &pins {
            fs::create_dir_all(path).unwrap();
        }

        let kinds = DirectoryKinds::default();
        assert_eq!(kinds.resolve(&downloads), None);
        let (release, gate) = oneshot::channel();
        cx.update(|cx| {
            let mut settings = crate::settings::ExplorerSettings::default();
            settings.sidebar.pinned = pins;
            cx.set_global(crate::settings::SettingsState::for_test(settings));
            cx.set_global(SidebarCatalog::default());
            SidebarCatalog::refresh_part_with(Discovery::Mounts, cx, |_, _| async move {
                gate.await.unwrap();
                None
            });
            SidebarCatalog::refresh_part_with(Discovery::Pins, cx, |settings, name| async move {
                let user_directories =
                    configured_sidebar_items_with(&settings.pinned, &name, &kinds, || {
                        vec![
                            (downloads, DirectoryKind::Downloads),
                            (documents, DirectoryKind::Documents),
                            (pictures, DirectoryKind::Pictures),
                        ]
                    });
                Some(SidebarSections {
                    user_directories,
                    ..Default::default()
                })
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let catalog = cx.global::<SidebarCatalog>();
            assert!(catalog.running[Discovery::Mounts as usize].get());
            let sections =
                catalog.sections(&cx.global::<crate::settings::SettingsState>().value.sidebar);
            let items = sections.user_directories;
            assert_eq!(
                items
                    .iter()
                    .map(|item| (item.label.as_str(), item.kind))
                    .collect::<Vec<_>>(),
                [
                    (
                        "Downloads",
                        SidebarItemKind::Directory(DirectoryKind::Downloads)
                    ),
                    ("Downloads", SidebarItemKind::CustomDirectory),
                    (
                        "Documents",
                        SidebarItemKind::Directory(DirectoryKind::Documents)
                    ),
                    (
                        "Pictures",
                        SidebarItemKind::Directory(DirectoryKind::Pictures)
                    ),
                ]
            );
        });
        release.send(()).unwrap();
        cx.run_until_parked();
    }

    #[gpui::test]
    fn stalled_pins_keep_their_snapshot_while_mount_discovery_completes(
        cx: &mut gpui::TestAppContext,
    ) {
        use futures::channel::oneshot;

        let temp = TempDir::new();
        let pin = temp.path().join("pin");
        let drive = temp.path().join("drive");
        let (release, gate) = oneshot::channel();
        cx.update(|cx| {
            let mut settings = crate::settings::ExplorerSettings::default();
            settings.sidebar.pinned = vec![pin.clone()];
            cx.set_global(crate::settings::SettingsState::for_test(settings));
            cx.set_global(SidebarCatalog {
                pin_paths: vec![pin.clone()],
                pins: vec![SidebarItem {
                    label: "Last known pin".into(),
                    path: pin.clone(),
                    kind: SidebarItemKind::CustomDirectory,
                    configured_index: Some(0),
                }],
                ..SidebarCatalog::default()
            });
            SidebarCatalog::refresh_part_with(Discovery::Pins, cx, |_, _| async {
                let _ = gate.await;
                None
            });
            let drive = drive.clone();
            SidebarCatalog::refresh_part_with(Discovery::Mounts, cx, |_, _| async move {
                Some(SidebarSections {
                    drives: vec![SidebarItem {
                        label: "Discovered drive".into(),
                        path: drive,
                        kind: SidebarItemKind::Drive,
                        configured_index: None,
                    }],
                    ..SidebarSections::default()
                })
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let catalog = cx.global::<SidebarCatalog>();
            assert!(catalog.running[Discovery::Pins as usize].get());
            assert!(!catalog.running[Discovery::Mounts as usize].get());
            let sections =
                catalog.sections(&cx.global::<crate::settings::SettingsState>().value.sidebar);
            assert_eq!(sections.user_directories[0].path, pin);
            assert_eq!(sections.drives[0].path, drive);
        });
        release.send(()).unwrap();
        cx.run_until_parked();
    }

    #[test]
    fn user_directory_items_preserve_windows_explorer_order() {
        let temp = TempDir::new();
        let home = temp.path().join("home");
        let desktop = home.join("Desktop");
        let documents = home.join("Documents");
        let downloads = home.join("Downloads");
        fs::create_dir_all(&desktop).expect("create desktop");
        fs::create_dir_all(&documents).expect("create documents");
        fs::create_dir_all(&downloads).expect("create downloads");

        let items = user_directory_items_from_paths(
            Some(home.clone()),
            Some(desktop.clone()),
            Some(documents.clone()),
            Some(downloads.clone()),
        );

        assert_eq!(
            items,
            vec![
                SidebarItem {
                    label: "home".to_owned(),
                    path: home,
                    kind: SidebarItemKind::Directory(DirectoryKind::Home),
                    configured_index: None,
                },
                SidebarItem {
                    label: "Desktop".to_owned(),
                    path: desktop,
                    kind: SidebarItemKind::Directory(DirectoryKind::Desktop),
                    configured_index: None,
                },
                SidebarItem {
                    label: "Documents".to_owned(),
                    path: documents,
                    kind: SidebarItemKind::Directory(DirectoryKind::Documents),
                    configured_index: None,
                },
                SidebarItem {
                    label: "Downloads".to_owned(),
                    path: downloads,
                    kind: SidebarItemKind::Directory(DirectoryKind::Downloads),
                    configured_index: None,
                },
            ]
        );
    }

    #[test]
    fn user_directory_items_omit_missing_paths() {
        let temp = TempDir::new();
        let home = temp.path().join("home");
        let missing_desktop = home.join("Desktop");
        let missing_documents = home.join("Documents");
        let downloads = temp.path().join("Downloads");
        fs::create_dir_all(&downloads).expect("create downloads");

        let items = user_directory_items_from_paths(
            None,
            Some(missing_desktop),
            Some(missing_documents),
            Some(downloads),
        );

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "Downloads");
    }

    #[test]
    fn configured_custom_items_preserve_order_infer_labels_and_omit_missing_paths() {
        let temp = TempDir::new();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        fs::create_dir_all(&first).expect("create first");
        fs::create_dir_all(&second).expect("create second");

        let items = configured_sidebar_items(
            &[second.clone(), temp.path().join("missing"), first.clone()],
            "Filesystem",
        );

        assert_eq!(
            items,
            vec![
                SidebarItem {
                    label: "second".to_owned(),
                    path: second,
                    kind: SidebarItemKind::CustomDirectory,
                    configured_index: Some(0),
                },
                SidebarItem {
                    label: "first".to_owned(),
                    path: first,
                    kind: SidebarItemKind::CustomDirectory,
                    configured_index: Some(2),
                },
            ]
        );
    }

    #[test]
    fn configured_remote_items_track_connection_state() {
        let settings = SidebarSettings {
            remote: vec![RemoteSidebarItem {
                address: "music-seed".to_owned(),
                path: "/library".to_owned(),
                label: Some("Music".to_owned()),
            }],
            ..SidebarSettings::default()
        };
        let mut disconnected = SidebarSections::default();
        append_remote_items(&mut disconnected, &settings, |_| false);
        assert_eq!(disconnected.network_drives.len(), 1);
        assert_eq!(
            disconnected.network_drives[0].kind,
            SidebarItemKind::Remote(NetworkDriveState::Disconnected)
        );

        let mut connected = SidebarSections::default();
        append_remote_items(&mut connected, &settings, |_| true);
        assert_eq!(
            connected.network_drives[0].kind,
            SidebarItemKind::Remote(NetworkDriveState::Connected)
        );
    }

    #[test]
    fn home_sidebar_label_falls_back_when_path_has_no_file_name() {
        let path = Path::new(if cfg!(target_os = "windows") {
            r"C:\"
        } else {
            "/"
        });

        assert_eq!(home_sidebar_label(path), "Home");
    }

    #[test]
    fn unix_sidebar_drive_label_uses_filesystem_for_root_and_mount_tail() {
        assert_eq!(
            unix_sidebar_drive_label(Path::new("/"), "Filesystem"),
            "Filesystem"
        );
        assert_eq!(
            unix_sidebar_drive_label(Path::new("/"), "System Root"),
            "System Root"
        );
        assert_eq!(
            unix_sidebar_drive_label(Path::new("/run/media/hrmer/CDROM"), "Filesystem"),
            "CDROM"
        );
        assert_eq!(
            unix_sidebar_drive_label(Path::new("/run/media/hrmer/Ubuntu 26"), "Filesystem"),
            "Ubuntu 26"
        );
        assert_eq!(
            unix_sidebar_drive_label(Path::new("/media/hrmer/disk"), "Filesystem"),
            "disk"
        );
        assert_eq!(
            unix_sidebar_drive_label(Path::new("/Volumes/Backup Disk"), "Filesystem"),
            "Backup Disk"
        );
        assert_eq!(
            unix_sidebar_drive_label(Path::new("/mnt/share"), "Filesystem"),
            "share"
        );
    }

    #[test]
    fn drive_items_use_final_path_component_for_unix_mounts() {
        if cfg!(target_os = "windows") {
            return;
        }

        let items = drive_items_from_roots(
            vec![
                PathBuf::from("/"),
                PathBuf::from("/run/media/hrmer/CDROM"),
                PathBuf::from("/run/media/hrmer/Ubuntu 26"),
                PathBuf::from("/Volumes/Backup Disk"),
            ],
            "Filesystem",
        );
        let labels = items
            .iter()
            .map(|item| item.label.as_str())
            .collect::<Vec<_>>();

        assert_eq!(
            labels,
            vec!["Filesystem", "CDROM", "Ubuntu 26", "Backup Disk"]
        );

        let custom_root = drive_items_from_roots(vec![PathBuf::from("/")], "System Root");
        assert_eq!(custom_root[0].label, "System Root");
    }

    #[test]
    fn drive_items_use_local_disk_labels_on_windows_and_filesystem_for_unix_root_elsewhere() {
        let items = drive_items_from_roots(
            vec![PathBuf::from(if cfg!(target_os = "windows") {
                r"C:\"
            } else {
                "/"
            })],
            "Filesystem",
        );

        assert_eq!(items.len(), 1);
        if cfg!(target_os = "windows") {
            assert_eq!(items[0].kind, SidebarItemKind::DriveWindows);
        } else {
            assert_eq!(items[0].kind, SidebarItemKind::Drive);
        }

        if cfg!(target_os = "windows") {
            let fallback_items = drive_items_from_roots(vec![PathBuf::from(r"?:\")], "Filesystem");
            assert_eq!(fallback_items[0].label, "Local Disk (?:)");
        } else {
            assert_eq!(items[0].label, "Filesystem");
        }
    }

    #[test]
    fn wsl_drive_items_use_distribution_labels_and_wsl_kind() {
        let roots = vec![
            PathBuf::from("\\\\wsl.localhost\\Ubuntu-24.04\\"),
            PathBuf::from("\\\\wsl.localhost\\docker-desktop\\"),
        ];

        let items = wsl_drive_items_from_roots(roots.clone());

        assert_eq!(
            items,
            vec![
                SidebarItem {
                    label: "Ubuntu-24.04".to_owned(),
                    path: roots[0].clone(),
                    kind: SidebarItemKind::DriveWsl,
                    configured_index: None,
                },
                SidebarItem {
                    label: "docker-desktop".to_owned(),
                    path: roots[1].clone(),
                    kind: SidebarItemKind::DriveWsl,
                    configured_index: None,
                },
            ]
        );
    }

    #[test]
    fn sidebar_sections_keep_wsl_drives_separate_from_local_drives() {
        let sections = sidebar_sections_from_roots(
            &SidebarSettings {
                pinned: Vec::new(),
                ..SidebarSettings::default()
            },
            "Filesystem",
            vec![PathBuf::from("X:\\")],
            vec![PathBuf::from("\\\\wsl.localhost\\Ubuntu-24.04\\")],
        );

        assert_eq!(sections.drives.len(), 1);
        assert_eq!(sections.wsl_drives.len(), 1);
        assert_eq!(sections.wsl_drives[0].label, "Ubuntu-24.04");
        assert_eq!(sections.wsl_drives[0].kind, SidebarItemKind::DriveWsl);
    }

    #[test]
    fn portable_devices_follow_native_volumes_and_are_sorted_case_insensitively() {
        let native = PathBuf::from(if cfg!(windows) { r"C:\" } else { "/" });
        let sections = sidebar_sections_from_roots_internal(
            &SidebarSettings::default(),
            "Filesystem",
            vec![native.clone()],
            Vec::new(),
            Vec::new(),
            None,
            None,
            Vec::new(),
            vec![
                PortableDeviceRoot {
                    label: "zeta phone".to_owned(),
                    path: PathBuf::from("portable-zeta"),
                    unavailable_reason: None,
                },
                PortableDeviceRoot {
                    label: "Alpha camera".to_owned(),
                    path: PathBuf::from("portable-alpha"),
                    unavailable_reason: Some("locked".to_owned()),
                },
            ],
        );

        assert_eq!(sections.drives[0].path, native);
        assert_eq!(sections.drives[1].label, "Alpha camera");
        assert_eq!(sections.drives[2].label, "zeta phone");
        assert!(
            sections.drives[1..]
                .iter()
                .all(|item| item.kind == SidebarItemKind::PortableDevice)
        );
    }

    #[test]
    fn sidebar_sections_keep_network_drives_separate_from_local_drives_and_wsl() {
        let mapped_path = PathBuf::from(r"S:\");
        let mounted_path = PathBuf::from("/mnt/team");
        let sections = sidebar_sections_from_sources(
            &SidebarSettings {
                pinned: Vec::new(),
                ..SidebarSettings::default()
            },
            "Filesystem",
            vec![PathBuf::from("X:\\")],
            vec![mounted_path.clone()],
            vec![NetworkDrive {
                label: "Team Share (S:)".to_owned(),
                path: mapped_path.clone(),
                state: NetworkDriveState::Connected,
                local_name: Some("S:".to_owned()),
                remote_name: r"\\server\team".to_owned(),
            }],
            None,
            None,
            vec![PathBuf::from("\\\\wsl.localhost\\Ubuntu-24.04\\")],
        );

        assert_eq!(sections.drives.len(), 1);
        assert_eq!(sections.drives[0].path, PathBuf::from("X:\\"));
        assert_eq!(sections.drives[0].kind, SidebarItemKind::Drive);
        assert_eq!(sections.network_drives.len(), 2);
        assert_eq!(sections.network_drives[0].path, mounted_path);
        assert_eq!(
            sections.network_drives[0].kind,
            SidebarItemKind::DriveNetwork(NetworkDriveState::Connected)
        );
        assert_eq!(
            sections.network_drives[1],
            SidebarItem {
                label: "Team Share (S:)".to_owned(),
                path: mapped_path,
                kind: SidebarItemKind::DriveNetwork(NetworkDriveState::Connected),
                configured_index: None,
            }
        );
        assert_eq!(sections.wsl_drives.len(), 1);
        assert_eq!(sections.wsl_drives[0].kind, SidebarItemKind::DriveWsl);
    }

    #[test]
    fn remote_items_precede_cloud_drives_at_the_end_of_the_network_group() {
        let mapped_path = PathBuf::from(r"S:\");
        let google_path = PathBuf::from("google-drive");
        let google_drive = SidebarItem {
            label: "Google Drive".to_owned(),
            path: google_path.clone(),
            kind: SidebarItemKind::GoogleDrive,
            configured_index: None,
        };
        let onedrive = SidebarItem {
            label: "OneDrive".to_owned(),
            path: PathBuf::from("onedrive"),
            kind: SidebarItemKind::OneDrive,
            configured_index: None,
        };
        let settings = SidebarSettings {
            pinned: Vec::new(),
            remote: vec![
                RemoteSidebarItem {
                    address: "alpha.example".to_owned(),
                    path: "/shared".to_owned(),
                    label: Some("Alpha remote".to_owned()),
                },
                RemoteSidebarItem {
                    address: "beta.example".to_owned(),
                    path: "/archive".to_owned(),
                    label: Some("Beta remote".to_owned()),
                },
            ],
            ..SidebarSettings::default()
        };
        let mut sections = sidebar_sections_from_sources(
            &settings,
            "Filesystem",
            Vec::new(),
            Vec::new(),
            vec![NetworkDrive {
                label: "Team Share (S:)".to_owned(),
                path: mapped_path.clone(),
                state: NetworkDriveState::Connected,
                local_name: Some("S:".to_owned()),
                remote_name: r"\\server\team".to_owned(),
            }],
            Some(google_drive.clone()),
            Some(onedrive.clone()),
            Vec::new(),
        );
        append_remote_items(&mut sections, &settings, |site| {
            site == "sftp://alpha.example/"
        });

        assert!(sections.drives.is_empty());
        assert!(sections.wsl_drives.is_empty());
        assert_eq!(sections.network_drives.len(), 5);
        assert_eq!(sections.network_drives[0].path, mapped_path);
        assert_eq!(sections.network_drives[1].label, "Alpha remote");
        assert_eq!(
            sections.network_drives[1].kind,
            SidebarItemKind::Remote(NetworkDriveState::Connected)
        );
        assert_eq!(sections.network_drives[2].label, "Beta remote");
        assert_eq!(
            sections.network_drives[2].kind,
            SidebarItemKind::Remote(NetworkDriveState::Disconnected)
        );
        assert_eq!(sections.network_drives[3], google_drive);
        assert_eq!(sections.network_drives[4], onedrive);
    }

    #[test]
    fn stored_order_applies_after_all_sidebar_group_sources_are_assembled() {
        let first_drive = PathBuf::from(if cfg!(target_os = "windows") {
            r"C:\"
        } else {
            "/"
        });
        let second_drive = PathBuf::from(if cfg!(target_os = "windows") {
            r"D:\"
        } else {
            "/mnt/archive"
        });
        let mapped_path = PathBuf::from(if cfg!(target_os = "windows") {
            r"S:\"
        } else {
            "/mnt/team"
        });
        let first_wsl = PathBuf::from(r"\\wsl.localhost\Ubuntu\");
        let second_wsl = PathBuf::from(r"\\wsl.localhost\Debian\");
        let onedrive = SidebarItem {
            label: "OneDrive".to_owned(),
            path: PathBuf::from("onedrive"),
            kind: SidebarItemKind::OneDrive,
            configured_index: None,
        };
        let mut settings = SidebarSettings {
            pinned: Vec::new(),
            remote: vec![RemoteSidebarItem {
                address: "files.example".to_owned(),
                path: "/team".to_owned(),
                label: Some("Files".to_owned()),
            }],
            ..SidebarSettings::default()
        };
        let mut sections = sidebar_sections_from_sources(
            &settings,
            "Filesystem",
            vec![first_drive.clone(), second_drive.clone()],
            Vec::new(),
            vec![NetworkDrive {
                label: "Team Share".to_owned(),
                path: mapped_path.clone(),
                state: NetworkDriveState::Connected,
                local_name: None,
                remote_name: r"\\server\team".to_owned(),
            }],
            None,
            Some(onedrive),
            vec![first_wsl.clone(), second_wsl.clone()],
        );
        append_remote_items(&mut sections, &settings, |_| false);
        let remote = sections
            .network_drives
            .iter()
            .find(|item| matches!(item.kind, SidebarItemKind::Remote(_)))
            .map(sidebar_order_item)
            .unwrap();
        settings.order.drives = vec![SidebarOrderItem::Path(second_drive.clone())];
        settings.order.network = vec![SidebarOrderItem::OneDrive, remote];
        settings.order.wsl = vec![SidebarOrderItem::Path(second_wsl.clone())];

        apply_sidebar_orders(&mut sections, &settings);

        assert_eq!(
            sections
                .drives
                .iter()
                .map(|item| item.path.clone())
                .collect::<Vec<_>>(),
            vec![second_drive, first_drive]
        );
        assert_eq!(
            sections
                .network_drives
                .iter()
                .map(|item| item.label.as_str())
                .collect::<Vec<_>>(),
            vec!["OneDrive", "Files", "Team Share"]
        );
        assert_eq!(
            sections
                .wsl_drives
                .iter()
                .map(|item| item.path.clone())
                .collect::<Vec<_>>(),
            vec![second_wsl, first_wsl]
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn google_drive_discovery_requires_an_enabled_valid_directory_shortcut() {
        let local_app_data = TempDir::new();
        let shortcut = local_app_data
            .path()
            .join("Google")
            .join("Google Drive Streaming")
            .join("My Drive.lnk");
        fs::create_dir_all(shortcut.parent().unwrap()).expect("create Google Drive metadata path");

        let target = local_app_data.path().join("synced-drive");
        fs::create_dir(&target).expect("create Google Drive target");
        crate::explorer::windows_shell::create_shell_shortcut(&shortcut, &target)
            .expect("create Google Drive shortcut");

        assert_eq!(
            google_drive_item_from_local_app_data(true, local_app_data.path()),
            Some(SidebarItem {
                label: "Google Drive".to_owned(),
                path: target.clone(),
                kind: SidebarItemKind::GoogleDrive,
                configured_index: None,
            })
        );
        assert_eq!(
            google_drive_item_from_local_app_data(false, local_app_data.path()),
            None
        );

        let file_target = local_app_data.path().join("drive.txt");
        fs::write(&file_target, b"not a directory").expect("create file shortcut target");
        crate::explorer::windows_shell::create_shell_shortcut(&shortcut, &file_target)
            .expect("replace shortcut with file target");
        assert_eq!(
            google_drive_item_from_local_app_data(true, local_app_data.path()),
            None
        );

        crate::explorer::windows_shell::create_shell_shortcut(
            &shortcut,
            &local_app_data.path().join("missing"),
        )
        .expect("replace shortcut with broken target");
        assert_eq!(
            google_drive_item_from_local_app_data(true, local_app_data.path()),
            None
        );

        fs::write(&shortcut, b"not a shell shortcut").expect("create malformed shortcut");
        assert_eq!(
            google_drive_item_from_local_app_data(true, local_app_data.path()),
            None
        );

        fs::remove_file(&shortcut).expect("remove shortcut");
        assert_eq!(
            google_drive_item_from_local_app_data(true, local_app_data.path()),
            None
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn onedrive_discovery_prefers_the_environment_root_and_falls_back_to_the_profile() {
        let temp = TempDir::new();
        let configured = temp.path().join("configured-onedrive");
        let profile = temp.path().join("profile");
        let fallback = profile.join("OneDrive");
        fs::create_dir(&configured).expect("create configured OneDrive root");
        fs::create_dir(&profile).expect("create user profile");
        fs::create_dir(&fallback).expect("create fallback OneDrive root");

        let discovered = onedrive_item_with_env(true, |name| match name {
            "OneDrive" => Some(configured.clone().into_os_string()),
            "USERPROFILE" => Some(profile.clone().into_os_string()),
            _ => None,
        });
        assert_eq!(
            discovered,
            Some(SidebarItem {
                label: "OneDrive".to_owned(),
                path: configured,
                kind: SidebarItemKind::OneDrive,
                configured_index: None,
            })
        );

        let discovered = onedrive_item_with_env(true, |name| match name {
            "OneDrive" => Some(temp.path().join("missing").into_os_string()),
            "USERPROFILE" => Some(profile.clone().into_os_string()),
            _ => None,
        });
        assert_eq!(discovered.unwrap().path, fallback);
        assert!(onedrive_item_with_env(false, |_| None).is_none());

        let file = temp.path().join("onedrive.txt");
        fs::write(&file, b"not a directory").expect("create OneDrive file candidate");
        assert!(
            onedrive_item_with_env(true, |name| {
                (name == "OneDrive").then(|| file.clone().into_os_string())
            })
            .is_none()
        );
    }

    #[test]
    fn hidden_items_filter_dynamic_sections_without_filtering_pinned_items() {
        let temp = TempDir::new();
        let pinned_and_drive = temp.path().join("drive");
        let network = temp.path().join("network");
        let portable = temp.path().join("portable");
        let wsl = temp.path().join("wsl");
        fs::create_dir(&pinned_and_drive).expect("create pinned directory");
        let settings = SidebarSettings {
            hide_items: vec![
                SidebarHiddenItem::Path(pinned_and_drive.clone()),
                SidebarHiddenItem::Path(network.clone()),
                SidebarHiddenItem::Path(portable.clone()),
                SidebarHiddenItem::Path(wsl.clone()),
                SidebarHiddenItem::GoogleDrive,
                SidebarHiddenItem::OneDrive,
            ],
            pinned: vec![pinned_and_drive.clone()],
            ..SidebarSettings::default()
        };
        let google_drive = SidebarItem {
            label: "Google Drive".to_owned(),
            path: temp.path().join("google"),
            kind: SidebarItemKind::GoogleDrive,
            configured_index: None,
        };
        let onedrive = SidebarItem {
            label: "OneDrive".to_owned(),
            path: temp.path().join("onedrive"),
            kind: SidebarItemKind::OneDrive,
            configured_index: None,
        };

        let sections = sidebar_sections_from_roots_internal(
            &settings,
            "Filesystem",
            vec![pinned_and_drive.clone()],
            vec![network],
            Vec::new(),
            Some(google_drive),
            Some(onedrive),
            vec![wsl],
            vec![PortableDeviceRoot {
                label: "Phone".to_owned(),
                path: portable,
                unavailable_reason: None,
            }],
        );

        assert_eq!(sections.user_directories.len(), 1);
        assert_eq!(sections.user_directories[0].path, pinned_and_drive);
        assert!(sections.drives.is_empty());
        assert!(sections.network_drives.is_empty());
        assert!(sections.wsl_drives.is_empty());
    }

    #[test]
    fn hidden_wsl_group_keeps_underlying_sidebar_items() {
        let sections = sidebar_sections_from_roots(
            &SidebarSettings {
                hide_groups: vec![SidebarGroupKind::Wsl],
                pinned: Vec::new(),
                ..SidebarSettings::default()
            },
            "Filesystem",
            vec![PathBuf::from("X:\\")],
            vec![PathBuf::from("\\\\wsl.localhost\\Ubuntu-24.04\\")],
        );

        assert_eq!(sections.drives.len(), 1);
        assert_eq!(sections.wsl_drives.len(), 1);
    }
}
