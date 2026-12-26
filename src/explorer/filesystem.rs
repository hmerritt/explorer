use std::{
    collections::{HashMap, HashSet},
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant, SystemTime},
};

use filetime::FileTime;
use rayon::prelude::*;
use thousands::Separable;

use crate::debug_options::time_copy_stage;

use crate::explorer::archive_diagnostics::{ArchiveDiagnostics, ArchiveHandle, CountingReader};
use crate::explorer::{
    entry::FileEntry,
    resumable_copy::{
        CopyDurability, CopyOptions, cleanup_resumable_copy_progress,
        copy_file_contents_parallel_with_progress, copy_with_delta_progress_with_options,
        destination_content_matches_source_with_progress, destination_quick_matches_source,
    },
};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;
#[cfg(windows)]
use std::path::Prefix;

const COPY_BUFFER_SIZE: usize = 1024 * 1024;
const COMPOUND_ARCHIVE_EXTENSIONS: &[&str] = &["tar.gz", "tar.bz2", "tar.xz", "tar.zst"];
const SIMPLE_ARCHIVE_EXTENSIONS: &[&str] = &[
    "zip", "tar", "tgz", "tbz", "txz", "tzst", "ar", "gz", "bz", "bz2", "xz", "zst", "rar", "7z",
];
const MACOSX_ARCHIVE_METADATA_DIRECTORY: &str = "__MACOSX";
const ARCHIVE_PROGRESS_PUBLISH_INTERVAL: Duration = Duration::from_millis(100);
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(1);
static COPY_PARALLELISM_OVERRIDE: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum DriveDiscKind {
    BluRay,
    Dvd,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum NetworkDriveState {
    Connected,
    Disconnected,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NetworkDrive {
    pub(super) label: String,
    pub(super) path: PathBuf,
    pub(super) state: NetworkDriveState,
    pub(super) local_name: Option<String>,
    pub(super) remote_name: String,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NetworkConnectionTarget {
    pub(super) label: String,
    pub(super) remote_name: String,
    pub(super) local_name: Option<String>,
}

pub fn default_start_path() -> PathBuf {
    let home_dir = user_home_dir();
    let downloads_dir = user_downloads_dir(home_dir.as_deref());

    preferred_start_path(downloads_dir, home_dir, std::env::current_dir().ok())
}

fn preferred_start_path(
    downloads_dir: Option<PathBuf>,
    home_dir: Option<PathBuf>,
    current_dir: Option<PathBuf>,
) -> PathBuf {
    downloads_dir
        .filter(|path| path.is_dir())
        .or(home_dir)
        .or(current_dir)
        .unwrap_or_else(|| PathBuf::from("."))
}

pub(crate) fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
}

#[cfg(target_os = "windows")]
fn known_folder_path(folder_id: &windows::core::GUID) -> Option<PathBuf> {
    known_folder_path_with_flags(folder_id, windows::Win32::UI::Shell::KF_FLAG_DEFAULT)
}

#[cfg(target_os = "windows")]
pub(super) fn known_folder_path_with_flags(
    folder_id: &windows::core::GUID,
    flags: windows::Win32::UI::Shell::KNOWN_FOLDER_FLAG,
) -> Option<PathBuf> {
    use windows::Win32::{System::Com::CoTaskMemFree, UI::Shell::SHGetKnownFolderPath};

    unsafe {
        let known_folder = SHGetKnownFolderPath(folder_id, flags, None).ok()?;
        let path = known_folder.to_string().ok().map(PathBuf::from);
        CoTaskMemFree(Some(known_folder.as_ptr().cast()));
        path
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn user_desktop_dir(_home_dir: Option<&Path>) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_Desktop;

    known_folder_path(&FOLDERID_Desktop)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn user_desktop_dir(home_dir: Option<&Path>) -> Option<PathBuf> {
    home_dir.map(|home_dir| home_dir.join("Desktop"))
}

#[cfg(target_os = "windows")]
pub(crate) fn user_documents_dir(_home_dir: Option<&Path>) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_Documents;

    known_folder_path(&FOLDERID_Documents)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn user_documents_dir(home_dir: Option<&Path>) -> Option<PathBuf> {
    home_dir.map(|home_dir| home_dir.join("Documents"))
}

#[cfg(target_os = "windows")]
pub(crate) fn user_downloads_dir(_home_dir: Option<&Path>) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_Downloads;

    known_folder_path(&FOLDERID_Downloads)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn user_downloads_dir(home_dir: Option<&Path>) -> Option<PathBuf> {
    home_dir.map(|home_dir| home_dir.join("Downloads"))
}

#[cfg(target_os = "windows")]
pub(crate) fn user_pictures_dir(_home_dir: Option<&Path>) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_Pictures;

    known_folder_path(&FOLDERID_Pictures)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn user_pictures_dir(home_dir: Option<&Path>) -> Option<PathBuf> {
    home_dir.map(|home_dir| home_dir.join("Pictures"))
}

#[cfg(target_os = "windows")]
pub(crate) fn user_videos_dir(_home_dir: Option<&Path>) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_Videos;

    known_folder_path(&FOLDERID_Videos)
}

#[cfg(target_os = "macos")]
pub(crate) fn user_videos_dir(home_dir: Option<&Path>) -> Option<PathBuf> {
    home_dir.map(|home_dir| home_dir.join("Movies"))
}
#[cfg(target_os = "linux")]
pub(crate) fn user_videos_dir(home_dir: Option<&Path>) -> Option<PathBuf> {
    home_dir.map(|home_dir| home_dir.join("Videos"))
}

#[cfg(target_os = "windows")]
pub(crate) fn user_music_dir(_home_dir: Option<&Path>) -> Option<PathBuf> {
    use windows::Win32::UI::Shell::FOLDERID_Music;

    known_folder_path(&FOLDERID_Music)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn user_music_dir(home_dir: Option<&Path>) -> Option<PathBuf> {
    home_dir.map(|home_dir| home_dir.join("Music"))
}

pub(crate) fn macos_applications_dir() -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        Some(PathBuf::from("/Applications"))
    } else {
        None
    }
}

pub(crate) fn macos_bin_dir(home_dir: Option<&Path>) -> Option<PathBuf> {
    if cfg!(target_os = "macos") {
        home_dir.map(|home| home.join(".Trash"))
    } else {
        None
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn windows_local_os_drive_root() -> Option<PathBuf> {
    static CACHE: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            use std::path::Path;
            use windows::Win32::System::SystemInformation::GetSystemDirectoryW;

            let mut buffer = vec![0u16; 260]; // MAX_PATH length
            unsafe {
                let length = GetSystemDirectoryW(Some(&mut buffer));
                if length > 0 {
                    buffer.truncate(length as usize);
                    let system_dir = String::from_utf16(&buffer).ok()?;
                    if let Some(root) = Path::new(&system_dir).components().next() {
                        println!("windows_local_os_drive_root: {:?}", root.as_os_str());
                        return Some(PathBuf::from(format!(
                            "{}\\",
                            root.as_os_str().to_string_lossy()
                        )));
                    }
                }
            }
            None
        })
        .clone()
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn windows_local_os_drive_root() -> Option<PathBuf> {
    None
}

#[cfg(target_os = "windows")]
pub(crate) fn local_drive_roots() -> Vec<PathBuf> {
    use windows::Win32::Storage::FileSystem::{GetDriveTypeW, GetLogicalDrives};
    use windows::core::PCWSTR;

    let mask = unsafe { GetLogicalDrives() };
    let mut roots = Vec::new();

    for drive_index in 0..26 {
        if mask & (1 << drive_index) == 0 {
            continue;
        }

        let letter = char::from(b'A' + drive_index as u8);
        let root = format!("{letter}:\\");
        let mut encoded = root.encode_utf16().collect::<Vec<_>>();
        encoded.push(0);

        let drive_type = unsafe { GetDriveTypeW(PCWSTR(encoded.as_ptr())) };
        if windows_drive_type_is_explorer_local(drive_type) {
            roots.push(PathBuf::from(root));
        }
    }

    roots
}

#[cfg(target_os = "windows")]
pub(crate) fn wsl_drive_roots() -> Vec<PathBuf> {
    wsl_drive_roots_from_distribution_names(windows_wsl_distribution_names())
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn wsl_drive_roots() -> Vec<PathBuf> {
    Vec::new()
}

#[cfg(target_os = "windows")]
pub(super) fn network_drives() -> Vec<NetworkDrive> {
    network_drives_from_resources(windows_network_resources())
}

#[cfg(not(target_os = "windows"))]
pub(super) fn network_drives() -> Vec<NetworkDrive> {
    Vec::new()
}

#[cfg(target_os = "windows")]
pub(super) fn network_connection_target_for_path(path: &Path) -> Option<NetworkConnectionTarget> {
    #[cfg(test)]
    {
        let targets = NETWORK_CONNECTION_TARGETS_FOR_TEST.lock().ok()?;
        if let Some(targets) = targets.as_ref() {
            return network_connection_target_for_path_from_targets(path, targets);
        }
    }

    if !path_is_unc(path)
        && windows_drive_type(path).is_some_and(windows_drive_type_is_explorer_local)
    {
        return None;
    }
    network_connection_target_for_path_from_resources(
        path,
        windows_network_resources(),
        network_drive_explorer_label,
    )
}

#[cfg(target_os = "windows")]
pub(super) fn connect_network_target(
    target: &NetworkConnectionTarget,
    parent: Option<windows::Win32::Foundation::HWND>,
) -> io::Result<()> {
    #[cfg(test)]
    {
        if let Ok(connector) = NETWORK_CONNECTOR_FOR_TEST.lock()
            && let Some(connector) = *connector
        {
            return connector(target, parent);
        }
    }

    let mut request = network_connection_request(target, parent);
    execute_network_connection_request(&mut request)
}

#[cfg(all(test, target_os = "windows"))]
type NetworkConnectorForTest =
    fn(&NetworkConnectionTarget, Option<windows::Win32::Foundation::HWND>) -> io::Result<()>;

#[cfg(all(test, target_os = "windows"))]
static NETWORK_CONNECTION_TARGETS_FOR_TEST: std::sync::Mutex<Option<Vec<NetworkConnectionTarget>>> =
    std::sync::Mutex::new(None);

#[cfg(all(test, target_os = "windows"))]
static NETWORK_CONNECTOR_FOR_TEST: std::sync::Mutex<Option<NetworkConnectorForTest>> =
    std::sync::Mutex::new(None);

#[cfg(all(test, target_os = "windows"))]
static NETWORK_CONNECTION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(all(test, target_os = "windows"))]
pub(super) struct NetworkConnectionTestGuard {
    _lock: std::sync::MutexGuard<'static, ()>,
}

#[cfg(all(test, target_os = "windows"))]
impl Drop for NetworkConnectionTestGuard {
    fn drop(&mut self) {
        set_network_connection_targets_for_test(None);
        set_network_connector_for_test(None);
    }
}

#[cfg(all(test, target_os = "windows"))]
pub(super) fn network_connection_test_guard() -> NetworkConnectionTestGuard {
    let lock = NETWORK_CONNECTION_TEST_LOCK
        .lock()
        .expect("network connection test lock");
    set_network_connection_targets_for_test(None);
    set_network_connector_for_test(None);
    NetworkConnectionTestGuard { _lock: lock }
}

#[cfg(all(test, target_os = "windows"))]
pub(super) fn set_network_connection_targets_for_test(
    targets: Option<Vec<NetworkConnectionTarget>>,
) {
    *NETWORK_CONNECTION_TARGETS_FOR_TEST
        .lock()
        .expect("network test targets lock") = targets;
}

#[cfg(all(test, target_os = "windows"))]
pub(super) fn set_network_connector_for_test(connector: Option<NetworkConnectorForTest>) {
    *NETWORK_CONNECTOR_FOR_TEST
        .lock()
        .expect("network test connector lock") = connector;
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WslDistroKind {
    Alpine,
    Debian,
    Generic,
    Kali,
    OpenSuse,
    Ubuntu,
}

pub(crate) fn wsl_distro_kind_from_name(name: &str) -> WslDistroKind {
    let normalized = name
        .chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect::<String>();

    if normalized.contains("alpine") {
        WslDistroKind::Alpine
    } else if normalized.contains("debian") {
        WslDistroKind::Debian
    } else if normalized.contains("kali") {
        WslDistroKind::Kali
    } else if normalized.contains("opensuse") {
        WslDistroKind::OpenSuse
    } else if normalized.contains("ubuntu") {
        WslDistroKind::Ubuntu
    } else {
        WslDistroKind::Generic
    }
}

#[cfg(target_os = "windows")]
pub(crate) fn wsl_distro_kind_for_path(path: &Path) -> Option<WslDistroKind> {
    if !path_has_no_components_below_prefix_root(path) {
        return None;
    }

    windows_wsl_unc_distribution_name(path)
        .as_deref()
        .map(wsl_distro_kind_from_name)
}

#[cfg(not(target_os = "windows"))]
pub(crate) fn wsl_distro_kind_for_path(_: &Path) -> Option<WslDistroKind> {
    None
}

pub(crate) fn drive_display_label(path: &Path) -> String {
    let display = path.display().to_string();

    #[cfg(target_os = "windows")]
    {
        return windows_drive_display_label(&display, windows_volume_label(path).as_deref());
    }

    #[cfg(not(target_os = "windows"))]
    {
        display
    }
}

pub(super) fn path_is_filesystem_root(path: &Path) -> bool {
    path.has_root() && path.parent().is_none()
}

pub(super) fn path_is_same_or_descendant(path: &Path, root: &Path) -> bool {
    let mut path_components = path.components();
    for root_component in root.components() {
        let Some(path_component) = path_components.next() else {
            return false;
        };
        if !path_components_match(path_component, root_component) {
            return false;
        }
    }
    true
}

#[cfg(target_os = "windows")]
fn path_components_match(left: Component<'_>, right: Component<'_>) -> bool {
    left.as_os_str()
        .to_string_lossy()
        .eq_ignore_ascii_case(&right.as_os_str().to_string_lossy())
}

#[cfg(not(target_os = "windows"))]
fn path_components_match(left: Component<'_>, right: Component<'_>) -> bool {
    left == right
}

pub(super) fn path_is_remote_drive(path: &Path) -> bool {
    if super::portable_devices::is_portable_path(path) {
        return false;
    }
    if super::media::is_media(path) || super::remote_fs::is_remote(path) {
        return true;
    }
    #[cfg(test)]
    if crate::explorer::test_support::path_is_remote_for_test(path) {
        return true;
    }
    platform_path_is_remote_drive(path)
}

#[cfg(target_os = "windows")]
pub(super) fn path_is_wsl_unc(path: &Path) -> bool {
    windows_wsl_unc_distribution_name(path).is_some()
}

#[cfg(not(target_os = "windows"))]
pub(super) fn path_is_wsl_unc(_: &Path) -> bool {
    false
}

#[cfg(target_os = "windows")]
pub(super) fn path_is_wsl_unc_root(path: &Path) -> bool {
    path_is_wsl_unc(path) && path_has_no_components_below_prefix_root(path)
}

#[cfg(not(target_os = "windows"))]
pub(super) fn path_is_wsl_unc_root(_: &Path) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn windows_wsl_unc_distribution_name(path: &Path) -> Option<String> {
    use std::path::Prefix;

    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };

    let (server, share) = match prefix.kind() {
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => (server, share),
        _ => return None,
    };

    let server = server.to_string_lossy();
    if !(server.eq_ignore_ascii_case("wsl.localhost") || server.eq_ignore_ascii_case("wsl$")) {
        return None;
    }

    let share = share.to_string_lossy();
    (!share.is_empty()).then(|| share.into_owned())
}

#[cfg(target_os = "windows")]
fn path_has_no_components_below_prefix_root(path: &Path) -> bool {
    let mut components = path.components();
    if !matches!(components.next(), Some(Component::Prefix(_))) {
        return false;
    }
    if matches!(components.clone().next(), Some(Component::RootDir)) {
        components.next();
    }
    components.next().is_none()
}

#[cfg(target_os = "windows")]
fn windows_volume_label(path: &Path) -> Option<String> {
    use windows::Win32::Storage::FileSystem::GetVolumeInformationW;
    use windows::core::PCWSTR;

    let encoded = crate::os_paths::native_path_wide(path);

    let mut volume_name = [0u16; 261];
    unsafe {
        GetVolumeInformationW(
            PCWSTR(encoded.as_ptr()),
            Some(&mut volume_name),
            None,
            None,
            None,
            None,
        )
        .ok()?;
    }

    let length = volume_name
        .iter()
        .position(|code_unit| *code_unit == 0)
        .unwrap_or(volume_name.len());

    String::from_utf16(&volume_name[..length]).ok()
}

#[cfg(target_os = "windows")]
fn windows_drive_display_label(path_display: &str, volume_label: Option<&str>) -> String {
    let drive = path_display.trim_end_matches(['\\', '/']);
    let label = volume_label
        .map(str::trim)
        .filter(|label| !label.is_empty())
        .unwrap_or("Local Disk");

    format!("{label} ({drive})")
}

#[cfg(target_os = "windows")]
fn windows_drive_type_is_explorer_local(drive_type: u32) -> bool {
    matches!(drive_type, 2 | 3 | 5 | 6)
}

#[cfg(target_os = "windows")]
fn platform_path_is_remote_drive(path: &Path) -> bool {
    path_is_wsl_unc(path)
        || path_is_unc(path)
        || windows_drive_type(path).is_some_and(windows_drive_type_is_remote)
}

#[cfg(any(target_os = "windows", test))]
fn windows_drive_type_is_remote(drive_type: u32) -> bool {
    drive_type == 4
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct NetworkResource {
    local_name: Option<String>,
    remote_name: String,
    state: NetworkDriveState,
}

fn network_drives_from_resources(
    resources: impl IntoIterator<Item = NetworkResource>,
) -> Vec<NetworkDrive> {
    network_drives_from_resources_with_explorer_labels(resources, network_drive_explorer_label)
}

fn network_drives_from_resources_with_explorer_labels(
    resources: impl IntoIterator<Item = NetworkResource>,
    explorer_label_for_remote_name: impl Fn(&str) -> Option<String>,
) -> Vec<NetworkDrive> {
    let mut drives_by_key = HashMap::<String, NetworkDrive>::new();

    for resource in resources {
        let Some(remote_label) = network_remote_label(&resource.remote_name) else {
            continue;
        };
        let local_name = resource
            .local_name
            .as_deref()
            .and_then(normalized_network_local_name);
        let explorer_label = explorer_label_for_remote_name(&resource.remote_name);
        let label = network_drive_label(
            &remote_label,
            local_name.as_deref(),
            explorer_label.as_deref(),
        );
        let key = local_name
            .as_deref()
            .map(|local_name| format!("local:{}", local_name.to_ascii_uppercase()))
            .unwrap_or_else(|| {
                format!(
                    "remote:{}",
                    normalized_network_path_key(&resource.remote_name)
                )
            });
        let path = local_name
            .as_deref()
            .map(|local_name| PathBuf::from(format!("{local_name}\\")))
            .unwrap_or_else(|| PathBuf::from(&resource.remote_name));
        let drive = NetworkDrive {
            label,
            path,
            state: resource.state,
            local_name,
            remote_name: resource.remote_name,
        };

        match drives_by_key.get_mut(&key) {
            Some(existing)
                if existing.state == NetworkDriveState::Disconnected
                    && drive.state == NetworkDriveState::Connected =>
            {
                *existing = drive;
            }
            Some(_) => {}
            None => {
                drives_by_key.insert(key, drive);
            }
        }
    }

    let mut drives = drives_by_key.into_values().collect::<Vec<_>>();
    drives.sort_by(|left, right| {
        network_drive_local_sort_key(left)
            .cmp(&network_drive_local_sort_key(right))
            .then_with(|| {
                left.label
                    .to_ascii_lowercase()
                    .cmp(&right.label.to_ascii_lowercase())
            })
            .then_with(|| {
                left.path
                    .display()
                    .to_string()
                    .to_ascii_lowercase()
                    .cmp(&right.path.display().to_string().to_ascii_lowercase())
            })
    });
    drives
}

fn network_connection_target_for_path_from_resources(
    path: &Path,
    resources: impl IntoIterator<Item = NetworkResource>,
    explorer_label_for_remote_name: impl Fn(&str) -> Option<String>,
) -> Option<NetworkConnectionTarget> {
    let disconnected_targets = network_drives_from_resources_with_explorer_labels(
        resources,
        explorer_label_for_remote_name,
    )
    .into_iter()
    .filter(|drive| drive.state == NetworkDriveState::Disconnected)
    .map(|drive| NetworkConnectionTarget {
        label: drive.label,
        remote_name: drive.remote_name,
        local_name: drive.local_name,
    })
    .collect::<Vec<_>>();

    network_connection_target_for_path_from_targets(path, &disconnected_targets)
}

fn network_connection_target_for_path_from_targets(
    path: &Path,
    targets: &[NetworkConnectionTarget],
) -> Option<NetworkConnectionTarget> {
    let target_key = normalized_network_path_key(&path.display().to_string());

    targets
        .iter()
        .filter_map(|target| {
            let remote_key = normalized_network_path_key(&target.remote_name);
            let local_key = target
                .local_name
                .as_deref()
                .map(normalized_network_path_key);
            let match_len = std::iter::once(remote_key.as_str())
                .chain(local_key.as_deref())
                .filter(|root_key| network_key_is_same_or_descendant(&target_key, root_key))
                .map(str::len)
                .max()?;
            Some((match_len, target))
        })
        .max_by_key(|(match_len, _)| *match_len)
        .map(|(_, target)| target.clone())
}

fn network_key_is_same_or_descendant(path_key: &str, root_key: &str) -> bool {
    path_key == root_key
        || path_key
            .strip_prefix(root_key)
            .is_some_and(|suffix| suffix.starts_with('\\'))
}

fn network_drive_local_sort_key(drive: &NetworkDrive) -> (u8, String) {
    drive
        .local_name
        .as_deref()
        .map(|local_name| (0, local_name.to_ascii_uppercase()))
        .unwrap_or_else(|| (1, String::new()))
}

fn network_drive_explorer_label(remote_name: &str) -> Option<String> {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::System::Registry::HKEY_CURRENT_USER;

        const MOUNT_POINTS2_REGISTRY_PATH: &str =
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\MountPoints2";
        const LABEL_FROM_REG_VALUE: &str = "_LabelFromReg";

        let key_name = network_mount_points2_key(remote_name)?;
        let subkey = format!(r"{MOUNT_POINTS2_REGISTRY_PATH}\{key_name}");
        return windows_registry_string_value(HKEY_CURRENT_USER, &subkey, LABEL_FROM_REG_VALUE);
    }

    #[cfg(not(target_os = "windows"))]
    {
        let _ = remote_name;
        None
    }
}

fn network_drive_label(
    remote_tail: &str,
    local_name: Option<&str>,
    explorer_label: Option<&str>,
) -> String {
    let explorer_label = explorer_label
        .map(str::trim)
        .filter(|label| !label.is_empty());

    match (explorer_label, local_name) {
        (Some(explorer_label), Some(local_name)) => format!("{explorer_label} ({local_name})"),
        (Some(explorer_label), None) => explorer_label.to_owned(),
        (None, Some(local_name)) => format!("{remote_tail} ({local_name})"),
        (None, None) => remote_tail.to_owned(),
    }
}

fn network_mount_points2_key(remote_name: &str) -> Option<String> {
    let components = unc_components(remote_name)?;
    Some(format!("##{}", components.join("#")))
}

fn normalized_network_local_name(local_name: &str) -> Option<String> {
    let trimmed = local_name.trim().trim_end_matches(['\\', '/']);
    (!trimmed.is_empty()).then(|| trimmed.to_ascii_uppercase())
}

fn normalized_network_path_key(path: &str) -> String {
    path.trim()
        .trim_end_matches(['\\', '/'])
        .replace('/', "\\")
        .to_ascii_lowercase()
}

fn unc_components(remote_name: &str) -> Option<Vec<&str>> {
    let remote_name = remote_name.trim();
    if !(remote_name.starts_with(r"\\") || remote_name.starts_with("//")) {
        return None;
    }
    let parts = remote_name
        .trim_start_matches(['\\', '/'])
        .split(['\\', '/'])
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    (parts.len() >= 2).then_some(parts)
}

fn unc_tail(remote_name: &str) -> Option<String> {
    let components = unc_components(remote_name)?;
    Some(components[1..].join("\\"))
}

fn network_remote_label(remote_name: &str) -> Option<String> {
    unc_tail(remote_name).or_else(|| {
        let remote_name = remote_name.trim().trim_end_matches(['\\', '/']);
        (!remote_name.is_empty()).then(|| remote_name.to_owned())
    })
}

#[cfg(target_os = "windows")]
fn path_is_unc(path: &Path) -> bool {
    unc_components(&path.display().to_string()).is_some()
}

#[cfg(target_os = "windows")]
struct NetworkConnectionRequest {
    parent: Option<windows::Win32::Foundation::HWND>,
    _local_name: Option<Vec<u16>>,
    _remote_name: Vec<u16>,
    resource: windows::Win32::NetworkManagement::WNet::NETRESOURCEW,
    flags: windows::Win32::NetworkManagement::WNet::NET_CONNECT_FLAGS,
}

#[cfg(target_os = "windows")]
impl NetworkConnectionRequest {
    #[cfg(test)]
    fn parent(&self) -> Option<windows::Win32::Foundation::HWND> {
        self.parent
    }

    #[cfg(test)]
    fn resource(&self) -> &windows::Win32::NetworkManagement::WNet::NETRESOURCEW {
        &self.resource
    }

    #[cfg(test)]
    fn flags(&self) -> windows::Win32::NetworkManagement::WNet::NET_CONNECT_FLAGS {
        self.flags
    }
}

#[cfg(target_os = "windows")]
fn network_connection_request(
    target: &NetworkConnectionTarget,
    parent: Option<windows::Win32::Foundation::HWND>,
) -> NetworkConnectionRequest {
    use windows::{
        Win32::NetworkManagement::WNet::{
            CONNECT_INTERACTIVE, CONNECT_UPDATE_PROFILE, NETRESOURCEW, RESOURCETYPE_DISK,
        },
        core::PWSTR,
    };

    let local_name = target
        .local_name
        .as_deref()
        .map(Path::new)
        .map(crate::os_paths::native_path_wide);
    let remote_name = crate::os_paths::native_path_wide(Path::new(&target.remote_name));

    let mut resource = NETRESOURCEW {
        dwType: RESOURCETYPE_DISK,
        ..Default::default()
    };
    if let Some(local_name) = local_name.as_ref() {
        resource.lpLocalName = PWSTR(local_name.as_ptr() as *mut _);
    }
    resource.lpRemoteName = PWSTR(remote_name.as_ptr() as *mut _);

    NetworkConnectionRequest {
        parent,
        _local_name: local_name,
        _remote_name: remote_name,
        resource,
        // Let the provider try its saved/default authentication first. Forcing a prompt can make
        // providers with non-interactive credentials (such as key-authenticated WinFsp mounts)
        // report cancellation without attempting the connection. CONNECT_INTERACTIVE still lets
        // providers prompt after an authentication failure.
        flags: CONNECT_INTERACTIVE | CONNECT_UPDATE_PROFILE,
    }
}

#[cfg(target_os = "windows")]
fn execute_network_connection_request(request: &mut NetworkConnectionRequest) -> io::Result<()> {
    use windows::{
        Win32::{Foundation::NO_ERROR, NetworkManagement::WNet::WNetAddConnection3W},
        core::PCWSTR,
    };

    let status = unsafe {
        WNetAddConnection3W(
            request.parent,
            &request.resource,
            PCWSTR::null(),
            PCWSTR::null(),
            request.flags,
        )
    };
    if status == NO_ERROR {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status.0 as i32))
    }
}

#[cfg(target_os = "windows")]
fn windows_network_resources() -> Vec<NetworkResource> {
    use windows::Win32::NetworkManagement::WNet::{RESOURCE_CONNECTED, RESOURCE_REMEMBERED};

    let mut resources = Vec::new();
    resources.extend(
        windows_network_resources_for_scope(RESOURCE_CONNECTED, NetworkDriveState::Connected)
            .unwrap_or_default(),
    );
    resources.extend(
        windows_network_resources_for_scope(RESOURCE_REMEMBERED, NetworkDriveState::Disconnected)
            .unwrap_or_default(),
    );
    resources
}

#[cfg(target_os = "windows")]
fn windows_network_resources_for_scope(
    scope: windows::Win32::NetworkManagement::WNet::NET_RESOURCE_SCOPE,
    state: NetworkDriveState,
) -> Option<Vec<NetworkResource>> {
    use std::{mem::size_of, slice};
    use windows::Win32::{
        Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, HANDLE, NO_ERROR},
        NetworkManagement::WNet::{
            NETRESOURCEW, RESOURCETYPE_DISK, RESOURCEUSAGE_ALL, WNetCloseEnum, WNetEnumResourceW,
            WNetOpenEnumW,
        },
    };

    struct WnetEnumHandle(HANDLE);

    impl Drop for WnetEnumHandle {
        fn drop(&mut self) {
            unsafe {
                let _ = WNetCloseEnum(self.0);
            }
        }
    }

    let mut raw_handle = HANDLE::default();
    let open_status = unsafe {
        WNetOpenEnumW(
            scope,
            RESOURCETYPE_DISK,
            RESOURCEUSAGE_ALL,
            None,
            &mut raw_handle,
        )
    };
    if open_status != NO_ERROR {
        return None;
    }
    let handle = WnetEnumHandle(raw_handle);
    let mut buffer = vec![NETRESOURCEW::default(); 32];
    let mut resources = Vec::new();

    loop {
        let mut count = u32::MAX;
        let mut byte_len = (buffer.len() * size_of::<NETRESOURCEW>()) as u32;
        let status = unsafe {
            WNetEnumResourceW(
                handle.0,
                &mut count,
                buffer.as_mut_ptr().cast(),
                &mut byte_len,
            )
        };

        if status == ERROR_NO_MORE_ITEMS {
            break;
        }
        if status == ERROR_MORE_DATA {
            let required_items = (byte_len as usize).div_ceil(size_of::<NETRESOURCEW>());
            buffer.resize(
                required_items.max(buffer.len() * 2),
                NETRESOURCEW::default(),
            );
            continue;
        }
        if status != NO_ERROR {
            return None;
        }

        let resources_in_buffer = unsafe { slice::from_raw_parts(buffer.as_ptr(), count as usize) };
        for resource in resources_in_buffer {
            let Some(remote_name) = pwstr_to_string(resource.lpRemoteName) else {
                continue;
            };
            resources.push(NetworkResource {
                local_name: pwstr_to_string(resource.lpLocalName),
                remote_name,
                state,
            });
        }
    }

    Some(resources)
}

#[cfg(target_os = "windows")]
fn pwstr_to_string(value: windows::core::PWSTR) -> Option<String> {
    if value.is_null() {
        return None;
    }

    let mut len = 0;
    unsafe {
        while *value.0.add(len) != 0 {
            len += 1;
        }
        String::from_utf16(std::slice::from_raw_parts(value.0, len))
            .ok()
            .filter(|value| !value.is_empty())
    }
}

#[cfg(any(target_os = "windows", test))]
fn wsl_drive_roots_from_distribution_names<I, S>(names: I) -> Vec<PathBuf>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut names = names
        .into_iter()
        .filter_map(|name| {
            let name = name.as_ref().trim();
            (!name.is_empty()).then(|| name.to_owned())
        })
        .collect::<Vec<_>>();

    names.sort_by(|left, right| {
        left.to_ascii_lowercase()
            .cmp(&right.to_ascii_lowercase())
            .then_with(|| left.cmp(right))
    });

    names.into_iter().map(wsl_drive_root).collect()
}

#[cfg(any(target_os = "windows", test))]
fn wsl_drive_root(name: String) -> PathBuf {
    let mut path = String::from(r"\\wsl.localhost\");
    path.push_str(&name);
    path.push('\\');
    PathBuf::from(path)
}

#[cfg(target_os = "windows")]
fn windows_wsl_distribution_names() -> Vec<String> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_READ, RegCloseKey, RegOpenKeyExW,
    };
    use windows::core::PCWSTR;

    const WSL_REGISTRY_PATH: &str = r"Software\Microsoft\Windows\CurrentVersion\Lxss";
    const DISTRIBUTION_NAME_VALUE: &str = "DistributionName";

    let key_path = wide_null(WSL_REGISTRY_PATH);
    let mut root = HKEY::default();
    let status = unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(key_path.as_ptr()),
            None,
            KEY_READ,
            &mut root,
        )
    };
    if status != ERROR_SUCCESS {
        return Vec::new();
    }

    let mut names = Vec::new();
    for subkey in windows_registry_subkey_names(root) {
        if let Some(name) = windows_registry_string_value(root, &subkey, DISTRIBUTION_NAME_VALUE) {
            names.push(name);
        }
    }

    let _ = unsafe { RegCloseKey(root) };
    names
}

#[cfg(target_os = "windows")]
fn windows_registry_subkey_names(root: windows::Win32::System::Registry::HKEY) -> Vec<String> {
    use windows::Win32::Foundation::{ERROR_MORE_DATA, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS};
    use windows::Win32::System::Registry::RegEnumKeyExW;
    use windows::core::PWSTR;

    let mut names = Vec::new();
    let mut index = 0;

    loop {
        let mut capacity = 256usize;
        let mut found = None;

        loop {
            let mut buffer = vec![0u16; capacity];
            let mut len = buffer.len() as u32;
            let status = unsafe {
                RegEnumKeyExW(
                    root,
                    index,
                    Some(PWSTR(buffer.as_mut_ptr())),
                    &mut len,
                    None,
                    None,
                    None,
                    None,
                )
            };

            if status == ERROR_NO_MORE_ITEMS {
                return names;
            }
            if status == ERROR_MORE_DATA {
                capacity *= 2;
                continue;
            }
            if status == ERROR_SUCCESS {
                buffer.truncate(len as usize);
                found = String::from_utf16(&buffer).ok();
            }
            break;
        }

        if let Some(name) = found.filter(|name| !name.is_empty()) {
            names.push(name);
        }
        index += 1;
    }
}

#[cfg(target_os = "windows")]
fn windows_registry_string_value(
    root: windows::Win32::System::Registry::HKEY,
    subkey: &str,
    value_name: &str,
) -> Option<String> {
    use windows::Win32::Foundation::ERROR_SUCCESS;
    use windows::Win32::System::Registry::{REG_VALUE_TYPE, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::PCWSTR;

    let subkey = wide_null(subkey);
    let value_name = wide_null(value_name);
    let mut value_type = REG_VALUE_TYPE(0);
    let mut byte_len = 0u32;

    let status = unsafe {
        RegGetValueW(
            root,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_SZ,
            Some(&mut value_type),
            None,
            Some(&mut byte_len),
        )
    };
    if status != ERROR_SUCCESS || byte_len < 2 {
        return None;
    }

    let mut buffer = vec![0u16; byte_len.div_ceil(2) as usize];
    let status = unsafe {
        RegGetValueW(
            root,
            PCWSTR(subkey.as_ptr()),
            PCWSTR(value_name.as_ptr()),
            RRF_RT_REG_SZ,
            Some(&mut value_type),
            Some(buffer.as_mut_ptr().cast()),
            Some(&mut byte_len),
        )
    };
    if status != ERROR_SUCCESS {
        return None;
    }

    let mut char_len = (byte_len / 2) as usize;
    if char_len > 0 && buffer.get(char_len - 1) == Some(&0) {
        char_len -= 1;
    }
    String::from_utf16(&buffer[..char_len]).ok()
}

#[cfg(target_os = "windows")]
fn wide_null(value: &str) -> Vec<u16> {
    value.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "macos")]
pub(crate) fn local_drive_roots() -> Vec<PathBuf> {
    macos_volume_drive_roots_from_dir(Path::new("/Volumes"))
}

#[cfg(target_os = "macos")]
fn platform_path_is_remote_drive(path: &Path) -> bool {
    use std::{
        ffi::{CStr, CString},
        mem::MaybeUninit,
        os::unix::ffi::OsStrExt,
    };

    let Ok(path) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };

    let mut stat = MaybeUninit::<libc::statfs>::uninit();
    if unsafe { libc::statfs(path.as_ptr(), stat.as_mut_ptr()) } != 0 {
        return false;
    }
    let stat = unsafe { stat.assume_init() };
    let fs_type = unsafe { CStr::from_ptr(stat.f_fstypename.as_ptr()) }
        .to_string_lossy()
        .into_owned();

    macos_filesystem_type_is_remote(&fs_type) || (stat.f_flags & libc::MNT_LOCAL as u32) == 0
}

#[cfg(any(target_os = "macos", test))]
fn macos_filesystem_type_is_remote(fs_type: &str) -> bool {
    matches!(
        fs_type.to_ascii_lowercase().as_str(),
        "afpfs" | "cifs" | "nfs" | "smbfs" | "sshfs" | "webdav" | "webdavfs"
    )
}

#[cfg(target_os = "linux")]
pub(crate) fn local_drive_roots() -> Vec<PathBuf> {
    linux_mountinfo_drive_roots_from_path(Path::new("/proc/self/mountinfo"))
        .unwrap_or_else(|_| vec![PathBuf::from("/")])
}

#[cfg(target_os = "linux")]
fn platform_path_is_remote_drive(path: &Path) -> bool {
    fs::read_to_string("/proc/self/mountinfo")
        .ok()
        .is_some_and(|mountinfo| linux_mountinfo_path_is_remote_drive(&mountinfo, path))
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub(crate) fn local_drive_roots() -> Vec<PathBuf> {
    vec![PathBuf::from("/")]
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn platform_path_is_remote_drive(_: &Path) -> bool {
    false
}

#[cfg(any(target_os = "macos", test))]
fn macos_volume_drive_roots_from_dir(volumes_dir: &Path) -> Vec<PathBuf> {
    let filesystem_root = PathBuf::from("/");
    let filesystem_root_volume_key = path_volume_key(&filesystem_root);
    let mut roots = vec![filesystem_root];
    let Ok(entries) = fs::read_dir(volumes_dir) else {
        return roots;
    };

    let mut volumes = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter(|path| {
            let Some(filesystem_root_volume_key) = filesystem_root_volume_key.as_deref() else {
                return true;
            };
            let Some(volume_key) = path_volume_key(path) else {
                return true;
            };
            volume_key != filesystem_root_volume_key
        })
        .collect::<Vec<_>>();
    volumes.sort();
    volumes.dedup();
    roots.extend(volumes);
    roots
}

#[cfg(target_os = "macos")]
pub(super) fn index_mount_points() -> io::Result<std::collections::HashSet<PathBuf>> {
    use std::{
        ffi::{CStr, OsStr},
        os::unix::ffi::OsStrExt,
    };
    // Compare actual mount points. Device IDs alone also change at APFS
    // firmlinks such as /Users on the startup volume.
    let flags = libc::MNT_NOWAIT as libc::c_int;
    // SAFETY: a null buffer requests just the number of mount records.
    let count = unsafe { libc::getfsstat(std::ptr::null_mut(), 0, flags) };
    if count < 0 {
        return Err(io::Error::last_os_error());
    }
    let mut mounts = Vec::<libc::statfs>::with_capacity(count as usize + 16);
    let bytes = (mounts.capacity() * std::mem::size_of::<libc::statfs>())
        .try_into()
        .map_err(io::Error::other)?;
    // SAFETY: the buffer holds 'bytes' writable bytes. Only records filled by
    // getfsstat, including their terminated mount names, are read below.
    unsafe {
        let filled = libc::getfsstat(mounts.as_mut_ptr(), bytes, flags);
        if filled < 0 {
            return Err(io::Error::last_os_error());
        }
        mounts.set_len((filled as usize).min(mounts.capacity()));
        Ok(mounts
            .iter()
            .map(|m| {
                let name = CStr::from_ptr(m.f_mntonname.as_ptr());
                PathBuf::from(OsStr::from_bytes(name.to_bytes()))
            })
            .collect())
    }
}

#[cfg(target_os = "linux")]
pub(super) fn index_mount_points() -> io::Result<std::collections::HashSet<PathBuf>> {
    Ok(fs::read_to_string("/proc/self/mountinfo")?
        .lines()
        .filter_map(linux_mountinfo_entry)
        .map(|entry| entry.mount_point)
        .collect())
}

#[cfg(any(target_os = "linux", test))]
fn linux_mountinfo_drive_roots_from_path(path: &Path) -> io::Result<Vec<PathBuf>> {
    fs::read_to_string(path).map(|mountinfo| linux_mountinfo_drive_roots(&mountinfo))
}

#[cfg(any(target_os = "linux", test))]
fn linux_mountinfo_drive_roots(mountinfo: &str) -> Vec<PathBuf> {
    let mut roots = vec![PathBuf::from("/")];
    let mut seen = HashSet::from([PathBuf::from("/")]);
    let mut mounted_volumes = mountinfo
        .lines()
        .filter_map(linux_mountinfo_entry)
        .map(|entry| entry.mount_point)
        .filter(|path| linux_mount_point_is_visible_drive(path))
        .filter(|path| seen.insert(path.clone()))
        .collect::<Vec<_>>();

    mounted_volumes.sort();
    roots.extend(mounted_volumes);
    roots
}

#[cfg(any(target_os = "linux", test))]
#[derive(Clone, Debug, Eq, PartialEq)]
struct LinuxMountInfoEntry {
    mount_point: PathBuf,
    fs_type: String,
    source: String,
}

#[cfg(any(target_os = "linux", test))]
fn linux_mountinfo_entry(line: &str) -> Option<LinuxMountInfoEntry> {
    let (mount_fields, filesystem_fields) = line.split_once(" - ")?;
    let mount_point = mount_fields
        .split_whitespace()
        .nth(4)
        .map(linux_mountinfo_unescape)
        .map(PathBuf::from)?;
    let mut filesystem_fields = filesystem_fields.split_whitespace();
    let fs_type = filesystem_fields.next()?.to_owned();
    let source = linux_mountinfo_unescape(filesystem_fields.next()?);

    Some(LinuxMountInfoEntry {
        mount_point,
        fs_type,
        source,
    })
}

#[cfg(any(target_os = "linux", test))]
fn linux_mountinfo_unescape(value: &str) -> String {
    let mut bytes = Vec::with_capacity(value.len());
    let raw = value.as_bytes();
    let mut index = 0;

    while index < raw.len() {
        if raw[index] == b'\\' && index + 3 < raw.len() {
            let digits = &raw[index + 1..index + 4];
            if digits.iter().all(u8::is_ascii_digit)
                && let Ok(octal) = std::str::from_utf8(digits)
                && let Ok(byte) = u8::from_str_radix(octal, 8)
            {
                bytes.push(byte);
                index += 4;
                continue;
            }
        }
        bytes.push(raw[index]);
        index += 1;
    }

    String::from_utf8_lossy(&bytes).into_owned()
}

#[cfg(any(target_os = "linux", test))]
fn linux_mount_point_is_visible_drive(path: &Path) -> bool {
    path_has_components_below(path, Path::new("/media"), 2)
        || path_has_components_below(path, Path::new("/run/media"), 2)
        || path_has_components_below(path, Path::new("/mnt"), 1)
}

#[cfg(any(target_os = "linux", test))]
fn linux_mountinfo_path_is_remote_drive(mountinfo: &str, path: &Path) -> bool {
    linux_mountinfo_deepest_entry_for_path(mountinfo, path)
        .as_ref()
        .is_some_and(linux_mountinfo_entry_is_remote)
}

#[cfg(any(target_os = "linux", test))]
fn linux_mountinfo_deepest_entry_for_path(
    mountinfo: &str,
    path: &Path,
) -> Option<LinuxMountInfoEntry> {
    mountinfo
        .lines()
        .filter_map(linux_mountinfo_entry)
        .filter(|entry| path_is_same_or_descendant(path, &entry.mount_point))
        .max_by_key(|entry| entry.mount_point.components().count())
}

#[cfg(target_os = "linux")]
pub(super) fn folder_view_mount(path: &Path) -> Option<(PathBuf, String, String)> {
    let mountinfo = fs::read_to_string("/proc/self/mountinfo").ok()?;
    let entry = linux_mountinfo_deepest_entry_for_path(&mountinfo, path)?;
    Some((entry.mount_point, entry.source, entry.fs_type))
}

#[cfg(any(target_os = "linux", test))]
fn linux_mountinfo_entry_is_remote(entry: &LinuxMountInfoEntry) -> bool {
    linux_filesystem_type_is_remote(&entry.fs_type)
        || entry.source.starts_with("//")
        || entry.source.contains(':')
}

#[cfg(any(target_os = "linux", test))]
fn linux_filesystem_type_is_remote(fs_type: &str) -> bool {
    let fs_type = fs_type.to_ascii_lowercase();
    matches!(
        fs_type.as_str(),
        "9p" | "afpfs"
            | "cifs"
            | "curlftpfs"
            | "davfs"
            | "davfs2"
            | "fusedav"
            | "nfs"
            | "nfs4"
            | "smb3"
            | "smbfs"
            | "sshfs"
    ) || fs_type.contains("sshfs")
}

#[cfg(any(target_os = "linux", test))]
fn path_has_components_below(path: &Path, root: &Path, min_components: usize) -> bool {
    path.strip_prefix(root)
        .ok()
        .map(|relative| relative.components().count() >= min_components)
        .unwrap_or(false)
}

#[cfg(target_os = "windows")]
pub(crate) fn drive_root_is_ejectable(path: &Path) -> bool {
    windows_drive_type(path).is_some_and(|drive_type| matches!(drive_type, 2 | 5))
}

#[cfg(target_os = "macos")]
pub(crate) fn drive_root_is_ejectable(path: &Path) -> bool {
    path != Path::new("/") && path.starts_with("/Volumes")
}

#[cfg(target_os = "linux")]
pub(crate) fn drive_root_is_ejectable(path: &Path) -> bool {
    linux_mount_point_is_visible_drive(path)
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
pub(crate) fn drive_root_is_ejectable(_: &Path) -> bool {
    false
}

pub(crate) fn drive_root_disc_kind(path: &Path) -> Option<DriveDiscKind> {
    let marker_kind = drive_root_marker_disc_kind(path)?;
    platform_drive_root_is_physical_optical(path).then_some(marker_kind)
}

fn drive_root_marker_disc_kind(path: &Path) -> Option<DriveDiscKind> {
    let entries = fs::read_dir(path).ok()?;
    let mut has_dvd_marker = false;

    for entry in entries.filter_map(Result::ok) {
        if !entry.file_type().is_ok_and(|file_type| file_type.is_dir()) {
            continue;
        }

        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.eq_ignore_ascii_case("BDMV") {
            return Some(DriveDiscKind::BluRay);
        }
        if name.eq_ignore_ascii_case("VIDEO_TS") || name.eq_ignore_ascii_case("AUDIO_TS") {
            has_dvd_marker = true;
        }
    }

    has_dvd_marker.then_some(DriveDiscKind::Dvd)
}

#[cfg(target_os = "windows")]
fn platform_drive_root_is_physical_optical(path: &Path) -> bool {
    if windows_drive_type(path) != Some(5) {
        return false;
    }

    windows_drive_device_descriptor(path).is_some_and(|(device_type, removable_media, bus_type)| {
        windows_storage_descriptor_is_physical_optical(device_type, removable_media, bus_type)
    })
}

#[cfg(target_os = "macos")]
fn platform_drive_root_is_physical_optical(path: &Path) -> bool {
    if path == Path::new("/") {
        return false;
    }

    macos_diskutil_disc_evidence(path)
        .and_then(|evidence| macos_diskutil_disc_evidence_is_physical_optical(&evidence))
        .unwrap_or(false)
}

#[cfg(target_os = "linux")]
fn platform_drive_root_is_physical_optical(path: &Path) -> bool {
    fs::read_to_string("/proc/self/mountinfo")
        .ok()
        .is_some_and(|mountinfo| linux_mountinfo_path_is_physical_optical_drive(&mountinfo, path))
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn platform_drive_root_is_physical_optical(_: &Path) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn windows_drive_type(path: &Path) -> Option<u32> {
    use windows::Win32::Storage::FileSystem::GetDriveTypeW;
    use windows::core::PCWSTR;

    let root = windows_drive_root(path)?;
    let encoded = crate::os_paths::native_path_wide(Path::new(&root));
    Some(unsafe { GetDriveTypeW(PCWSTR(encoded.as_ptr())) })
}

#[cfg(target_os = "windows")]
fn windows_drive_root(path: &Path) -> Option<String> {
    path.components()
        .next()
        .and_then(|component| match component {
            Component::Prefix(prefix) => {
                Some(format!("{}\\", prefix.as_os_str().to_string_lossy()))
            }
            _ => None,
        })
}

#[cfg(target_os = "windows")]
struct WindowsHandle(windows::Win32::Foundation::HANDLE);

#[cfg(target_os = "windows")]
impl Drop for WindowsHandle {
    fn drop(&mut self) {
        let _ = unsafe { windows::Win32::Foundation::CloseHandle(self.0) };
    }
}

#[cfg(target_os = "windows")]
fn windows_drive_device_descriptor(path: &Path) -> Option<(u8, bool, i32)> {
    use std::{ffi::c_void, mem::size_of};
    use windows::Win32::{
        Storage::FileSystem::{
            CreateFileW, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{
                IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR,
                STORAGE_PROPERTY_QUERY, StorageDeviceProperty,
            },
        },
    };
    use windows::core::PCWSTR;

    let root = windows_drive_root(path)?;
    let drive = root.trim_end_matches(['\\', '/']);
    let encoded = crate::os_paths::native_path_wide(Path::new(&format!(r"\\.\{drive}")));
    let handle = WindowsHandle(unsafe {
        CreateFileW(
            PCWSTR(encoded.as_ptr()),
            0,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            None,
            OPEN_EXISTING,
            Default::default(),
            None,
        )
        .ok()?
    });

    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut descriptor = vec![0u8; 1024];
    let mut bytes_returned = 0;

    unsafe {
        DeviceIoControl(
            handle.0,
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(&query as *const STORAGE_PROPERTY_QUERY as *const c_void),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(descriptor.as_mut_ptr().cast::<c_void>()),
            descriptor.len() as u32,
            Some(&mut bytes_returned),
            None,
        )
        .ok()?;
    }

    if bytes_returned < size_of::<STORAGE_DEVICE_DESCRIPTOR>() as u32 {
        return None;
    }
    let descriptor = unsafe {
        descriptor
            .as_ptr()
            .cast::<STORAGE_DEVICE_DESCRIPTOR>()
            .read_unaligned()
    };

    Some((
        descriptor.DeviceType,
        descriptor.RemovableMedia != 0,
        descriptor.BusType.0,
    ))
}

#[cfg(any(target_os = "windows", test))]
fn windows_storage_descriptor_is_physical_optical(
    device_type: u8,
    removable_media: bool,
    bus_type: i32,
) -> bool {
    const SCSI_DEVICE_TYPE_CD_DVD: u8 = 5;
    const BUS_TYPE_SCSI: i32 = 1;
    const BUS_TYPE_ATAPI: i32 = 2;
    const BUS_TYPE_ATA: i32 = 3;
    const BUS_TYPE_1394: i32 = 4;
    const BUS_TYPE_USB: i32 = 7;
    const BUS_TYPE_SATA: i32 = 11;

    device_type == SCSI_DEVICE_TYPE_CD_DVD
        && removable_media
        && matches!(
            bus_type,
            BUS_TYPE_SCSI
                | BUS_TYPE_ATAPI
                | BUS_TYPE_ATA
                | BUS_TYPE_1394
                | BUS_TYPE_USB
                | BUS_TYPE_SATA
        )
}

#[cfg(any(target_os = "macos", test))]
#[derive(Debug, Default, Eq, PartialEq)]
struct MacosDiskutilDiscEvidence {
    optical: Option<bool>,
    virtual_or_physical: Option<String>,
}

#[cfg(target_os = "macos")]
fn macos_diskutil_disc_evidence(path: &Path) -> Option<MacosDiskutilDiscEvidence> {
    use std::{io::Cursor, process::Command};

    let output = Command::new("/usr/sbin/diskutil")
        .args(["info", "-plist"])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }

    let value = plist::Value::from_reader(Cursor::new(output.stdout)).ok()?;
    let dictionary = value.as_dictionary()?;
    Some(MacosDiskutilDiscEvidence {
        optical: dictionary.get("Optical").and_then(plist::Value::as_boolean),
        virtual_or_physical: dictionary
            .get("VirtualOrPhysical")
            .and_then(plist::Value::as_string)
            .map(str::to_owned),
    })
}

#[cfg(any(target_os = "macos", test))]
fn macos_diskutil_disc_evidence_is_physical_optical(
    evidence: &MacosDiskutilDiscEvidence,
) -> Option<bool> {
    Some(
        evidence.optical?
            && evidence
                .virtual_or_physical
                .as_deref()?
                .eq_ignore_ascii_case("Physical"),
    )
}

#[cfg(any(target_os = "linux", test))]
fn linux_mountinfo_path_is_physical_optical_drive(mountinfo: &str, path: &Path) -> bool {
    let entry = mountinfo
        .lines()
        .filter_map(linux_mountinfo_entry)
        .find(|entry| entry.mount_point == path);

    entry.is_some_and(|entry| {
        linux_mount_point_is_visible_drive(&entry.mount_point)
            && linux_disc_filesystem_is_optical(&entry.fs_type)
            && linux_disc_source_is_physical_optical(&entry.source)
    })
}

#[cfg(any(target_os = "linux", test))]
fn linux_disc_filesystem_is_optical(fs_type: &str) -> bool {
    fs_type.eq_ignore_ascii_case("udf")
        || fs_type.eq_ignore_ascii_case("iso9660")
        || fs_type.eq_ignore_ascii_case("cdfs")
}

#[cfg(any(target_os = "linux", test))]
fn linux_disc_source_is_physical_optical(source: &str) -> bool {
    source == "/dev/cdrom"
        || source == "/dev/dvd"
        || source
            .strip_prefix("/dev/sr")
            .is_some_and(|suffix| suffix.chars().all(|character| character.is_ascii_digit()))
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct EntryVisibility {
    pub(super) show_dotfiles: bool,
    pub(super) show_hidden_attributes: bool,
}

impl EntryVisibility {
    pub(super) fn new(show_dotfiles: bool, show_hidden_attributes: bool) -> Self {
        Self {
            show_dotfiles,
            show_hidden_attributes,
        }
    }
}

impl From<bool> for EntryVisibility {
    fn from(show_hidden: bool) -> Self {
        Self::new(show_hidden, show_hidden)
    }
}

#[allow(dead_code)]
pub(super) fn load_entries(
    path: &Path,
    visibility: impl Into<EntryVisibility>,
) -> std::io::Result<Vec<FileEntry>> {
    let visibility = visibility.into();
    if super::trash::is_root(path) {
        return super::trash::list_entries();
    }
    if super::remote_fs::is_remote(path) {
        return super::remote_fs::list_dir(path, visibility);
    }
    if super::media::is_media(path) {
        return super::media::list_dir(path);
    }
    if crate::explorer::portable_devices::is_portable_path(path)
        || crate::explorer::archive_fs::is_archive_path(path)
    {
        return crate::explorer::explorer_fs::ExplorerFs::new().list_dir(path, visibility);
    }
    load_entries_with_options(path, EntryLoadOptions::for_path(path, visibility))
}

#[derive(Clone, Copy)]
struct EntryLoadOptions {
    visibility: EntryVisibility,
    applications_view: bool,
}

#[derive(Default)]
struct EntryLoadTimingStats {
    directory_entries: usize,
    entry_errors: usize,
    hidden_entries: usize,
    skipped_entries: usize,
    materialized_entries: usize,
    filter_elapsed: Duration,
    materialize_elapsed: Duration,
}

impl EntryLoadTimingStats {
    fn add(&mut self, other: Self) {
        self.directory_entries += other.directory_entries;
        self.entry_errors += other.entry_errors;
        self.hidden_entries += other.hidden_entries;
        self.skipped_entries += other.skipped_entries;
        self.materialized_entries += other.materialized_entries;
        self.filter_elapsed += other.filter_elapsed;
        self.materialize_elapsed += other.materialize_elapsed;
    }
}

impl EntryLoadOptions {
    fn for_path(path: &Path, visibility: EntryVisibility) -> Self {
        Self {
            visibility,
            applications_view: should_use_applications_view(path),
        }
    }
}

fn load_entries_with_options(
    path: &Path,
    options: EntryLoadOptions,
) -> std::io::Result<Vec<FileEntry>> {
    if options.applications_view {
        return load_applications_entries(path, options);
    }

    let total_started = Instant::now();
    let read_dir_started = Instant::now();
    let directory_entries = match {
        let _span = crate::startup_trace::Span::new("directory_read_dir");
        fs::read_dir(path)
    } {
        Ok(entries) => {
            crate::debug_options::log_nav_timing(
                read_dir_started.elapsed(),
                format_args!("load_entries.read_dir path={path:?} ok=true"),
            );
            entries
        }
        Err(error) => {
            crate::debug_options::log_nav_timing(
                read_dir_started.elapsed(),
                format_args!("load_entries.read_dir path={path:?} ok=false error={error}"),
            );
            return Err(error);
        }
    };

    let mut entries = Vec::new();
    let scan_started = Instant::now();
    let timings_enabled = crate::debug_options::nav_timings_enabled();
    let stats = {
        let _span = crate::startup_trace::Span::new("directory_scan_entry_metadata");
        collect_visible_entries(
            directory_entries,
            options,
            timings_enabled,
            &mut entries,
            |_| true,
        )
    };
    crate::debug_options::log_nav_timing(
        stats.filter_elapsed,
        format_args!(
            "load_entries.filter path={path:?} scanned={} hidden={} entry_errors={}",
            stats.directory_entries.separate_with_commas(),
            stats.hidden_entries.separate_with_commas(),
            stats.entry_errors.separate_with_commas()
        ),
    );
    crate::debug_options::log_nav_timing(
        stats.materialize_elapsed,
        format_args!(
            "load_entries.materialize path={path:?} entries={} skipped={}",
            stats.materialized_entries.separate_with_commas(),
            stats.skipped_entries.separate_with_commas()
        ),
    );
    crate::debug_options::log_nav_timing(
        scan_started.elapsed(),
        format_args!(
            "load_entries.scan path={path:?} scanned={} entries={}",
            stats.directory_entries.separate_with_commas(),
            entries.len().separate_with_commas()
        ),
    );

    crate::debug_options::log_nav_timing(
        total_started.elapsed(),
        format_args!(
            "load_entries.total path={path:?} entries={} show_dotfiles={} show_hidden={}",
            entries.len().separate_with_commas(),
            options.visibility.show_dotfiles,
            options.visibility.show_hidden_attributes
        ),
    );
    Ok(entries)
}

fn load_applications_entries(
    path: &Path,
    options: EntryLoadOptions,
) -> std::io::Result<Vec<FileEntry>> {
    let total_started = Instant::now();
    let read_dir_started = Instant::now();
    let directory_entries = match fs::read_dir(path) {
        Ok(entries) => {
            crate::debug_options::log_nav_timing(
                read_dir_started.elapsed(),
                format_args!("load_entries.read_dir path={path:?} applications_view=true ok=true"),
            );
            entries
        }
        Err(error) => {
            crate::debug_options::log_nav_timing(
                read_dir_started.elapsed(),
                format_args!(
                    "load_entries.read_dir path={path:?} applications_view=true ok=false error={error}"
                ),
            );
            return Err(error);
        }
    };

    let mut entries = Vec::new();
    let mut stats = EntryLoadTimingStats::default();
    let scan_started = Instant::now();
    let timings_enabled = crate::debug_options::nav_timings_enabled();

    for directory_entry in directory_entries {
        stats.directory_entries += 1;
        let Ok(directory_entry) = directory_entry else {
            stats.entry_errors += 1;
            continue;
        };

        let filter_started = timings_enabled.then(Instant::now);
        let candidate = visible_directory_entry_candidate(&directory_entry, options);
        if let Some(started) = filter_started {
            stats.filter_elapsed += started.elapsed();
        }
        let DirectoryEntryCandidate::Visible {
            path,
            link_metadata,
        } = candidate
        else {
            match candidate {
                DirectoryEntryCandidate::Hidden => stats.hidden_entries += 1,
                DirectoryEntryCandidate::Skipped => stats.skipped_entries += 1,
                DirectoryEntryCandidate::Visible { .. } => unreachable!(),
            }
            continue;
        };

        let materialize_started = timings_enabled.then(Instant::now);
        let Some(entry) = materialize_visible_entry(path, link_metadata) else {
            if let Some(started) = materialize_started {
                stats.materialize_elapsed += started.elapsed();
            }
            stats.skipped_entries += 1;
            continue;
        };
        if let Some(started) = materialize_started {
            stats.materialize_elapsed += started.elapsed();
        }
        stats.materialized_entries += 1;

        if entry.is_app_bundle() {
            entries.push(entry);
        } else if entry.is_directory_like() {
            let nested_stats = collect_nested_applications(
                entry.navigation_path(),
                options,
                timings_enabled,
                &mut entries,
            );
            stats.add(nested_stats);
        }
    }

    crate::debug_options::log_nav_timing(
        stats.filter_elapsed,
        format_args!(
            "load_entries.filter path={path:?} applications_view=true scanned={} hidden={} entry_errors={}",
            stats.directory_entries.separate_with_commas(),
            stats.hidden_entries.separate_with_commas(),
            stats.entry_errors.separate_with_commas()
        ),
    );
    crate::debug_options::log_nav_timing(
        stats.materialize_elapsed,
        format_args!(
            "load_entries.materialize path={path:?} applications_view=true entries={} skipped={}",
            stats.materialized_entries.separate_with_commas(),
            stats.skipped_entries.separate_with_commas()
        ),
    );
    crate::debug_options::log_nav_timing(
        scan_started.elapsed(),
        format_args!(
            "load_entries.scan path={path:?} applications_view=true scanned={} entries={}",
            stats.directory_entries.separate_with_commas(),
            entries.len().separate_with_commas()
        ),
    );

    crate::debug_options::log_nav_timing(
        total_started.elapsed(),
        format_args!(
            "load_entries.total path={path:?} applications_view=true entries={} show_dotfiles={} show_hidden={}",
            entries.len().separate_with_commas(),
            options.visibility.show_dotfiles,
            options.visibility.show_hidden_attributes
        ),
    );
    Ok(entries)
}

fn collect_nested_applications(
    path: &Path,
    options: EntryLoadOptions,
    timings_enabled: bool,
    entries: &mut Vec<FileEntry>,
) -> EntryLoadTimingStats {
    let Ok(nested_entries) = fs::read_dir(path) else {
        return EntryLoadTimingStats::default();
    };

    collect_visible_entries(
        nested_entries,
        options,
        timings_enabled,
        entries,
        FileEntry::is_app_bundle,
    )
}

fn collect_visible_entries(
    directory_entries: fs::ReadDir,
    options: EntryLoadOptions,
    timings_enabled: bool,
    entries: &mut Vec<FileEntry>,
    keep_entry: impl Fn(&FileEntry) -> bool,
) -> EntryLoadTimingStats {
    let mut stats = EntryLoadTimingStats::default();

    for directory_entry in directory_entries {
        stats.directory_entries += 1;
        let Ok(directory_entry) = directory_entry else {
            stats.entry_errors += 1;
            continue;
        };

        let filter_started = timings_enabled.then(Instant::now);
        let candidate = visible_directory_entry_candidate(&directory_entry, options);
        if let Some(started) = filter_started {
            stats.filter_elapsed += started.elapsed();
        }
        let DirectoryEntryCandidate::Visible {
            path,
            link_metadata,
        } = candidate
        else {
            match candidate {
                DirectoryEntryCandidate::Hidden => stats.hidden_entries += 1,
                DirectoryEntryCandidate::Skipped => stats.skipped_entries += 1,
                DirectoryEntryCandidate::Visible { .. } => unreachable!(),
            }
            continue;
        };

        let materialize_started = timings_enabled.then(Instant::now);
        let Some(entry) = materialize_visible_entry(path, link_metadata) else {
            if let Some(started) = materialize_started {
                stats.materialize_elapsed += started.elapsed();
            }
            stats.skipped_entries += 1;
            continue;
        };
        if let Some(started) = materialize_started {
            stats.materialize_elapsed += started.elapsed();
        }
        stats.materialized_entries += 1;

        if keep_entry(&entry) {
            entries.push(entry);
        }
    }

    stats
}

enum DirectoryEntryCandidate {
    Hidden,
    Skipped,
    Visible {
        path: PathBuf,
        link_metadata: Option<fs::Metadata>,
    },
}

fn visible_directory_entry_candidate(
    entry: &fs::DirEntry,
    options: EntryLoadOptions,
) -> DirectoryEntryCandidate {
    let name = entry.file_name();
    let path = entry.path();
    if is_always_hidden_entry(&name, &path) {
        return DirectoryEntryCandidate::Hidden;
    }

    if !options.visibility.show_dotfiles && name.to_string_lossy().starts_with('.') {
        return DirectoryEntryCandidate::Hidden;
    }

    #[cfg(not(target_os = "windows"))]
    if options.visibility.show_hidden_attributes {
        return DirectoryEntryCandidate::Visible {
            path,
            link_metadata: None,
        };
    }

    let Ok(link_metadata) = directory_entry_link_metadata(entry, &path) else {
        return DirectoryEntryCandidate::Skipped;
    };

    if !options.visibility.show_hidden_attributes
        && (has_macos_hidden_flag_with_metadata(&path, &link_metadata)
            || has_windows_hidden_attribute_with_metadata(&path, &link_metadata))
    {
        return DirectoryEntryCandidate::Hidden;
    }

    DirectoryEntryCandidate::Visible {
        path,
        link_metadata: Some(link_metadata),
    }
}

#[cfg(target_os = "windows")]
pub(super) fn directory_entry_link_metadata(
    entry: &fs::DirEntry,
    path: &Path,
) -> io::Result<fs::Metadata> {
    // Windows returns ordinary entry metadata with the directory enumeration.
    // Keep the path-based lookup for reparse points before resolving the target.
    match entry.metadata() {
        Ok(metadata) if !super::entry::is_filesystem_directory_link(&metadata) => Ok(metadata),
        _ => fs::symlink_metadata(path),
    }
}

#[cfg(not(target_os = "windows"))]
fn directory_entry_link_metadata(_: &fs::DirEntry, path: &Path) -> io::Result<fs::Metadata> {
    fs::symlink_metadata(path)
}

fn materialize_visible_entry(
    path: PathBuf,
    link_metadata: Option<fs::Metadata>,
) -> Option<FileEntry> {
    match link_metadata {
        Some(link_metadata) => FileEntry::from_path_with_link_metadata(path, link_metadata),
        None => FileEntry::from_path(path),
    }
}

#[cfg(target_os = "macos")]
fn should_use_applications_view(path: &Path) -> bool {
    path == Path::new("/Applications")
}

#[cfg(not(target_os = "macos"))]
fn should_use_applications_view(_: &Path) -> bool {
    false
}

pub(super) fn should_hide_directory_entry(
    entry: &fs::DirEntry,
    visibility: impl Into<EntryVisibility>,
) -> bool {
    should_hide_entry(&entry.file_name(), &entry.path(), visibility)
}

pub(super) fn should_hide_entry(
    name: &OsStr,
    path: &Path,
    visibility: impl Into<EntryVisibility>,
) -> bool {
    let visibility = visibility.into();
    is_always_hidden_entry(name, path)
        || (!visibility.show_dotfiles && name.to_string_lossy().starts_with('.'))
        || (!visibility.show_hidden_attributes
            && (has_macos_hidden_flag(path) || has_windows_hidden_attribute(path)))
}

pub(super) fn should_hide_entry_with_metadata(
    name: &OsStr,
    path: &Path,
    visibility: impl Into<EntryVisibility>,
    metadata: &fs::Metadata,
) -> bool {
    let visibility = visibility.into();
    is_always_hidden_entry(name, path)
        || (!visibility.show_dotfiles && name.to_string_lossy().starts_with('.'))
        || (!visibility.show_hidden_attributes
            && (has_macos_hidden_flag_with_metadata(path, metadata)
                || has_windows_hidden_attribute_with_metadata(path, metadata)))
}

pub(super) fn is_always_hidden_entry(name: &OsStr, path: &Path) -> bool {
    is_always_hidden_metadata_entry_name(name)
        || is_windows_drive_root_protected_directory(name, path)
}

fn is_always_hidden_metadata_entry_name(name: &OsStr) -> bool {
    name == OsStr::new(".localized")
        || name == OsStr::new(".DS_Store")
        || name == OsStr::new(MACOSX_ARCHIVE_METADATA_DIRECTORY)
}

#[cfg(target_os = "windows")]
fn is_windows_drive_root_protected_directory(name: &OsStr, path: &Path) -> bool {
    is_windows_drive_root_protected_directory_name(name)
        && path_is_direct_child_of_windows_drive_root(path)
}

#[cfg(not(target_os = "windows"))]
fn is_windows_drive_root_protected_directory(_: &OsStr, _: &Path) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn is_windows_drive_root_protected_directory_name(name: &OsStr) -> bool {
    const PROTECTED_NAMES: &[&str] = &[
        "$RECYCLEBIN",
        "$Recycle.Bin",
        "Config.Msi",
        "Recovery",
        "System Volume Information",
        "Documents and Settings",
    ];

    let name = name.to_string_lossy();
    PROTECTED_NAMES
        .iter()
        .any(|protected_name| name.eq_ignore_ascii_case(protected_name))
}

#[cfg(target_os = "windows")]
fn path_is_direct_child_of_windows_drive_root(path: &Path) -> bool {
    let mut components = path.components();
    let Some(Component::Prefix(prefix)) = components.next() else {
        return false;
    };
    match prefix.kind() {
        Prefix::Disk(_) | Prefix::VerbatimDisk(_) => {}
        _ => return false,
    }
    if !matches!(components.next(), Some(Component::RootDir)) {
        return false;
    }

    matches!(components.next(), Some(Component::Normal(_))) && components.next().is_none()
}

#[cfg(target_os = "macos")]
fn has_macos_hidden_flag(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| has_macos_hidden_flag_with_metadata(path, &metadata))
}

#[cfg(not(target_os = "macos"))]
fn has_macos_hidden_flag(_: &Path) -> bool {
    false
}

#[cfg(target_os = "macos")]
fn has_macos_hidden_flag_with_metadata(_: &Path, metadata: &fs::Metadata) -> bool {
    use std::os::macos::fs::MetadataExt;

    const UF_HIDDEN: u32 = 0x0000_8000;

    metadata.st_flags() & UF_HIDDEN != 0
}

#[cfg(not(target_os = "macos"))]
fn has_macos_hidden_flag_with_metadata(_: &Path, _: &fs::Metadata) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn has_windows_hidden_attribute(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .is_ok_and(|metadata| has_windows_hidden_attribute_with_metadata(path, &metadata))
}

#[cfg(not(target_os = "windows"))]
fn has_windows_hidden_attribute(_: &Path) -> bool {
    false
}

#[cfg(target_os = "windows")]
fn has_windows_hidden_attribute_with_metadata(_: &Path, metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_HIDDEN;

    metadata.file_attributes() & FILE_ATTRIBUTE_HIDDEN.0 != 0
}

#[cfg(not(target_os = "windows"))]
fn has_windows_hidden_attribute_with_metadata(_: &Path, _: &fs::Metadata) -> bool {
    false
}

#[cfg(feature = "benchmarks")]
#[doc(hidden)]
pub mod benchmark_support {
    use std::path::{Path, PathBuf};

    use crate::explorer::FileEntry;

    pub struct PreparedArchiveExtraction(super::FileOperationJob);
    pub struct PreparedCopyOperation(super::FileOperationJob);
    pub struct CopyBenchmarkOutcome {
        summary: super::FileOperationSummary,
        pub progress_events: usize,
        pub first_bytes: Option<std::time::Duration>,
    }

    impl Drop for CopyBenchmarkOutcome {
        fn drop(&mut self) {
            super::cleanup_copy_undo_backups(&self.summary.copy_undo);
        }
    }

    pub fn load_entries(path: &Path, show_hidden_files: bool) -> Vec<FileEntry> {
        super::load_entries(path, show_hidden_files).expect("load benchmark entries")
    }

    pub fn extract_archives(archives: &[PathBuf], destination: &Path) {
        let prepared = super::prepare_extract_archives_to_directory(archives, destination)
            .expect("prepare archive benchmark extraction");
        let job = match prepared {
            super::PreparedFileOperation::Ready(job) => job,
            super::PreparedFileOperation::Conflicts(conflicts) => conflicts.into_job(),
        };
        super::execute_file_operation_with_progress(
            job,
            super::ConflictChoice::Replace,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            |_| {},
        )
        .expect("execute archive benchmark extraction");
    }

    pub fn list_archive(archive: &Path) -> usize {
        super::archive_listing(archive)
            .expect("list benchmark archive")
            .entries
            .len()
    }

    pub fn plan_archives(archives: &[PathBuf], destination: &Path) -> usize {
        super::prepare_extract_archive_operation(archives, destination)
            .expect("plan benchmark archive extraction")
            .stats
            .total_files
    }

    pub fn prepare_archive_extraction(
        archives: &[PathBuf],
        destination: &Path,
    ) -> PreparedArchiveExtraction {
        PreparedArchiveExtraction(
            super::prepare_extract_archive_operation(archives, destination)
                .expect("prepare benchmark archive extraction"),
        )
    }

    pub fn execute_prepared_archive_extraction(prepared: PreparedArchiveExtraction) {
        super::execute_file_operation_with_progress(
            prepared.0,
            super::ConflictChoice::Replace,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            |_| {},
        )
        .expect("execute prepared benchmark archive extraction");
    }

    pub fn extract_archives_with_progress(archives: &[PathBuf], destination: &Path) -> usize {
        let prepared = super::prepare_extract_archives_to_directory(archives, destination)
            .expect("prepare archive progress benchmark");
        let job = match prepared {
            super::PreparedFileOperation::Ready(job) => job,
            super::PreparedFileOperation::Conflicts(conflicts) => conflicts.into_job(),
        };
        let mut callbacks = 0;
        super::execute_file_operation_with_progress(
            job,
            super::ConflictChoice::Replace,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            |_| callbacks += 1,
        )
        .expect("execute archive progress benchmark");
        callbacks
    }

    pub fn copy_paths(
        paths: &[PathBuf],
        destination: &Path,
        verify: bool,
    ) -> Result<CopyBenchmarkOutcome, String> {
        execute_prepared_copy(prepare_copy(paths, destination, verify)?)
    }

    pub fn prepare_copy(
        paths: &[PathBuf],
        destination: &Path,
        verify: bool,
    ) -> Result<PreparedCopyOperation, String> {
        let prepared = super::prepare_copy_paths_to_directory_for_paste(paths, destination)?;
        let mut job = match prepared {
            super::PreparedFileOperation::Ready(job) => job,
            super::PreparedFileOperation::Conflicts(conflicts) => conflicts.into_job(),
        };
        job.set_copy_verify(verify);
        Ok(PreparedCopyOperation(job))
    }

    pub fn execute_prepared_copy(
        prepared: PreparedCopyOperation,
    ) -> Result<CopyBenchmarkOutcome, String> {
        let started = std::time::Instant::now();
        let mut first_bytes = None;
        let mut progress_events = 0;
        let summary = super::execute_file_operation_with_progress(
            prepared.0,
            super::ConflictChoice::Replace,
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            |progress| {
                progress_events += 1;
                if first_bytes.is_none() && progress.copied_bytes > 0 {
                    first_bytes = Some(started.elapsed());
                }
            },
        )
        .map_err(|error| format!("{error:?}"))?;
        Ok(CopyBenchmarkOutcome {
            summary,
            progress_events,
            first_bytes,
        })
    }

    pub fn copy_with_cancel_after_progress(
        paths: &[PathBuf],
        destination: &Path,
        verify: bool,
    ) -> bool {
        let job = prepare_copy(paths, destination, verify)
            .expect("prepare cancellable copy benchmark")
            .0;
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut requested_cancel = false;
        let result = super::execute_file_operation_with_progress(
            job,
            super::ConflictChoice::Replace,
            cancel.clone(),
            std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            |progress| {
                if progress.copied_bytes > 0 && !requested_cancel {
                    requested_cancel = true;
                    cancel.store(true, std::sync::atomic::Ordering::Relaxed);
                }
            },
        );
        matches!(result, Err(super::FileOperationError::Cancelled))
    }

    pub fn set_copy_parallelism(parallelism: Option<usize>) {
        super::COPY_PARALLELISM_OVERRIDE.store(
            parallelism.unwrap_or(0),
            std::sync::atomic::Ordering::Relaxed,
        );
    }
}

pub(super) fn format_open_error(path: &Path, error: &std::io::Error) -> String {
    let name = path
        .file_name()
        .and_then(OsStr::to_str)
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned());

    format!("Could not open {name}: {error}")
}

#[cfg(test)]
pub(super) fn move_paths_to_directory(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<FileOperationOutcome, String> {
    prepare_move_paths_to_directory(paths, destination).and_then(run_prepared_file_operation)
}

pub(super) fn prepare_move_paths_to_directory(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<PreparedFileOperation, String> {
    prepare_file_operation(
        paths,
        destination,
        FileOperationKind::Move,
        CopyNamePolicy::Original,
    )
    .map(prepared_or_conflicts)
}

#[cfg(test)]
pub(super) fn copy_paths_to_directory(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<FileOperationOutcome, String> {
    prepare_copy_paths_to_directory(paths, destination).and_then(run_prepared_file_operation)
}

#[cfg(test)]
pub(super) fn prepare_copy_paths_to_directory(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<PreparedFileOperation, String> {
    prepare_file_operation(
        paths,
        destination,
        FileOperationKind::Copy,
        CopyNamePolicy::Original,
    )
    .map(prepared_or_conflicts)
}

#[cfg(test)]
pub(super) fn copy_paths_to_directory_with_copy_names(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<FileOperationOutcome, String> {
    prepare_copy_paths_to_directory_with_copy_names(paths, destination)
        .and_then(run_prepared_file_operation)
}

pub(super) fn prepare_copy_paths_to_directory_with_copy_names(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<PreparedFileOperation, String> {
    prepare_file_operation(
        paths,
        destination,
        FileOperationKind::Copy,
        CopyNamePolicy::UseCopyNamesInSameDirectory,
    )
    .map(prepared_or_conflicts)
}

#[cfg(test)]
pub(super) fn create_links_to_directory(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<FileOperationOutcome, String> {
    prepare_create_links_to_directory(paths, destination).and_then(run_prepared_file_operation)
}

pub(super) fn prepare_create_links_to_directory(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<PreparedFileOperation, String> {
    prepare_link_operation(paths, destination).map(prepared_or_conflicts)
}

#[cfg(test)]
pub(super) fn copy_paths_to_directory_for_paste(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<FileOperationOutcome, String> {
    prepare_copy_paths_to_directory_for_paste(paths, destination)
        .and_then(run_prepared_file_operation)
}

pub(super) fn prepare_copy_paths_to_directory_for_paste(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<PreparedFileOperation, String> {
    prepare_copy_paths_to_directory_with_copy_names(paths, destination)
}

pub(super) fn archive_path_is_supported(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .is_some_and(archive_name_has_supported_extension)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ArchiveListedEntry {
    pub(super) path: PathBuf,
    pub(super) is_directory: bool,
}

pub(super) fn list_archive_entries(archive: &Path) -> Result<Vec<ArchiveListedEntry>, String> {
    if archive_is_7z(archive) {
        let file = File::open(archive)
            .map_err(|error| format!("Could not open {}: {error}", path_display_name(archive)))?;
        let mut reader = sevenz_rust2::ArchiveReader::new(file, sevenz_rust2::Password::empty())
            .map_err(|error| {
                format!(
                    "Could not read 7z archive {}: {error}",
                    path_display_name(archive)
                )
            })?;
        let mut entries = Vec::new();
        let mut by_path = HashMap::new();
        reader
            .for_each_entries(|entry, _| {
                push_archive_listed_entry(
                    &mut entries,
                    &mut by_path,
                    Path::new(entry.name()),
                    entry.is_directory(),
                );
                Ok(true)
            })
            .map_err(|error| {
                format!(
                    "Could not list 7z archive {}: {error}",
                    path_display_name(archive)
                )
            })?;
        return Ok(entries);
    }

    if archive_is_rar(archive) {
        let mut entries = Vec::new();
        let mut by_path = HashMap::new();
        for entry in rar_entries(archive)? {
            let entry = entry?;
            push_archive_listed_entry(
                &mut entries,
                &mut by_path,
                &entry.filename,
                entry.is_directory(),
            );
        }
        return Ok(entries);
    }

    let listing = archive_listing(archive)?;
    let mut entries = Vec::<ArchiveListedEntry>::with_capacity(listing.entries.len());
    let mut by_path = HashMap::<PathBuf, usize>::with_capacity(listing.entries.len());

    for raw_path in listing.entries {
        let raw_text = raw_path.to_string_lossy();
        let is_directory = raw_text.ends_with('/') || raw_text.ends_with('\\');
        push_archive_listed_entry(&mut entries, &mut by_path, &raw_path, is_directory);
    }

    Ok(entries)
}

fn push_archive_listed_entry(
    entries: &mut Vec<ArchiveListedEntry>,
    by_path: &mut HashMap<PathBuf, usize>,
    raw_path: &Path,
    is_directory: bool,
) {
    let path = sanitized_archive_entry_path(raw_path);
    if !archive_sanitized_entry_should_extract(&path) {
        return;
    }

    if let Some(index) = by_path.get(&path).copied() {
        entries[index].is_directory |= is_directory;
        return;
    }
    by_path.insert(path.clone(), entries.len());
    entries.push(ArchiveListedEntry { path, is_directory });
}

pub(super) fn extract_archive_entries_to_directory(
    archive: &Path,
    entries: &[PathBuf],
    destination: &Path,
) -> Result<(), String> {
    let _cache_invalidation =
        crate::explorer::remote_directory_cache::DirectoryMutation::new(
            [destination.to_path_buf()],
        );
    if entries.is_empty() {
        return Ok(());
    }
    fs::create_dir_all(destination)
        .map_err(|error| format_path_error("create", destination, error))?;

    let archive_size = fs::metadata(archive)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    let mut planned = entries
        .iter()
        .map(|relative| ArchiveExtractEntry {
            display_path: relative.clone(),
            destination: destination.join(relative),
            conflict: false,
            byte_weight: 0,
        })
        .collect::<Vec<_>>();
    assign_archive_entry_byte_weights(&mut planned, archive_size);
    let plan = ArchiveExtractPlan::new(planned);
    let cancel = Arc::new(AtomicBool::new(false));
    let mut progress = FileOperationProgress {
        kind: FileOperationKind::Extract,
        phase: FileOperationPhase::Copying,
        total_bytes: archive_size,
        copied_bytes: 0,
        verified_bytes: 0,
        work_total_bytes: archive_size,
        work_completed_bytes: 0,
        mode: FileProgressMode::Bytes,
        total_files: entries.len(),
        completed_files: 0,
        current_item: None,
        cancellable: false,
    };
    extract_archive_with_entry_progress(
        archive,
        destination,
        &plan,
        ConflictChoice::Replace,
        &cancel,
        &mut progress,
        &mut |_| {},
        None,
    )
    .map_err(|error| match error {
        FileOperationError::Failed(message) => message,
        FileOperationError::Cancelled => "Archive extraction was cancelled.".to_owned(),
    })
}

pub(super) fn mountable_image_path_is_supported(path: &Path) -> bool {
    path.extension()
        .and_then(OsStr::to_str)
        .is_some_and(mountable_image_extension_is_supported)
}

pub(super) fn mountable_image_extension_is_supported(extension: &str) -> bool {
    extension.eq_ignore_ascii_case("iso")
        || extension.eq_ignore_ascii_case("img")
        || (cfg!(target_os = "macos") && extension.eq_ignore_ascii_case("dmg"))
        || (cfg!(target_os = "windows")
            && (extension.eq_ignore_ascii_case("vhd") || extension.eq_ignore_ascii_case("vhdx")))
}

pub(super) fn prepare_extract_archives_to_directory(
    archives: &[PathBuf],
    destination: &Path,
) -> Result<PreparedFileOperation, String> {
    prepare_extract_archive_operation(archives, destination).map(prepared_or_conflicts)
}

pub(super) fn prepare_compress_paths(paths: &[PathBuf]) -> Result<PreparedFileOperation, String> {
    prepare_compress_operation(paths).map(prepared_or_conflicts)
}

#[cfg(test)]
pub(super) fn resolve_file_conflicts(
    conflicts: FileConflictBatch,
    choice: ConflictChoice,
) -> Result<FileOperationSummary, String> {
    execute_file_operation(conflicts.job, choice)
}

#[cfg(test)]
fn run_prepared_file_operation(
    prepared: PreparedFileOperation,
) -> Result<FileOperationOutcome, String> {
    match prepared {
        PreparedFileOperation::Ready(job) => {
            execute_file_operation(job, ConflictChoice::Replace).map(FileOperationOutcome::Finished)
        }
        PreparedFileOperation::Conflicts(conflicts) => {
            Ok(FileOperationOutcome::Conflicts(conflicts))
        }
    }
}

fn prepared_or_conflicts(job: FileOperationJob) -> PreparedFileOperation {
    let conflicts = file_conflicts_for_job(&job);
    if conflicts.is_empty() {
        PreparedFileOperation::Ready(job)
    } else {
        PreparedFileOperation::Conflicts(FileConflictBatch { conflicts, job })
    }
}

#[cfg(test)]
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum FileOperationOutcome {
    Finished(FileOperationSummary),
    Conflicts(FileConflictBatch),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum PreparedFileOperation {
    Ready(FileOperationJob),
    Conflicts(FileConflictBatch),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FileOperationSummary {
    pub(super) kind: FileOperationKind,
    pub(super) destination_paths: Vec<PathBuf>,
    pub(super) copy_undo: FileOperationCopyUndo,
    pub(super) moved_source_paths: Vec<PathBuf>,
    pub(super) moved_paths: Vec<FileOperationMove>,
    pub(super) archive_diagnostics: Option<ArchiveDiagnostics>,
}

impl Default for FileOperationSummary {
    fn default() -> Self {
        Self {
            kind: FileOperationKind::Copy,
            destination_paths: Vec::new(),
            copy_undo: FileOperationCopyUndo::default(),
            moved_source_paths: Vec::new(),
            moved_paths: Vec::new(),
            archive_diagnostics: None,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct FileOperationCopyUndo {
    pub(super) created_files: Vec<PathBuf>,
    pub(super) created_directories: Vec<PathBuf>,
    pub(super) replaced_files: Vec<FileOperationReplacedFile>,
}

impl FileOperationCopyUndo {
    pub(super) fn is_empty(&self) -> bool {
        self.created_files.is_empty()
            && self.created_directories.is_empty()
            && self.replaced_files.is_empty()
    }

    fn extend(&mut self, other: Self) {
        self.created_files.extend(other.created_files);
        self.created_directories.extend(other.created_directories);
        self.replaced_files.extend(other.replaced_files);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FileOperationReplacedFile {
    pub(super) destination: PathBuf,
    pub(super) backup: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FileOperationMove {
    pub(super) source: PathBuf,
    pub(super) destination: PathBuf,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FileConflictBatch {
    pub(super) conflicts: Vec<FileConflict>,
    job: FileOperationJob,
}

impl FileConflictBatch {
    pub(super) fn len(&self) -> usize {
        self.conflicts.len()
    }

    pub(super) fn operation_label(&self) -> &'static str {
        self.job.kind.progress_title()
    }

    pub(super) fn into_job(self) -> FileOperationJob {
        self.job
    }

    pub(super) fn archive_diagnostics(&self) -> Option<ArchiveDiagnostics> {
        self.job.archive_diagnostics.clone()
    }

    pub(super) fn item_count_label(&self) -> String {
        let count = self.job.roots.len();
        let count_friendly = count.separate_with_commas();
        if count == 1 {
            "1 item".to_owned()
        } else {
            format!("{count_friendly} items")
        }
    }

    pub(super) fn source_location_name(&self) -> String {
        self.unique_root_parent_name(|root| root.source.parent())
    }

    pub(super) fn destination_location_name(&self) -> String {
        self.unique_root_parent_name(|root| root.destination.parent())
    }

    pub(super) fn first_destination_name(&self) -> String {
        self.conflicts
            .first()
            .map(|conflict| path_display_name(&conflict.destination))
            .unwrap_or_else(|| "this file".to_owned())
    }

    fn unique_root_parent_name<'a>(
        &'a self,
        parent_for_root: impl Fn(&'a FileOperationRoot) -> Option<&'a Path>,
    ) -> String {
        let parents = self
            .job
            .roots
            .iter()
            .filter_map(parent_for_root)
            .collect::<HashSet<_>>();

        if parents.len() == 1 {
            path_display_name(parents.iter().next().expect("one parent"))
        } else {
            "multiple locations".to_owned()
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FileConflict {
    pub(super) source: PathBuf,
    pub(super) destination: PathBuf,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ConflictChoice {
    Replace,
    Skip,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FileOperationKind {
    Move,
    Copy,
    Link,
    Compress,
    Extract,
}

impl FileOperationKind {
    pub(super) fn progress_title(self) -> &'static str {
        match self {
            FileOperationKind::Move => "Moving",
            FileOperationKind::Copy => "Copying",
            FileOperationKind::Link => "Creating links",
            FileOperationKind::Compress => "Compressing",
            FileOperationKind::Extract => "Extracting",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FileOperationPhase {
    Preparing,
    Indexing,
    Resuming,
    Copying,
    Linking,
    Compressing,
    Verifying,
    Extracting,
    Moving,
    Removing,
    Finalizing,
    Finished,
    Cancelled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FileProgressMode {
    Bytes,
    // Native device operations and moves report only completed selections.
    Items,
    // Streamed copies always measure bytes, even when the total is unknown.
    PortableCopy,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FileOperationProgress {
    pub(super) kind: FileOperationKind,
    pub(super) phase: FileOperationPhase,
    pub(super) total_bytes: u64,
    pub(super) copied_bytes: u64,
    pub(super) verified_bytes: u64,
    pub(super) work_total_bytes: u64,
    pub(super) work_completed_bytes: u64,
    pub(super) mode: FileProgressMode,
    pub(super) total_files: usize,
    pub(super) completed_files: usize,
    pub(super) current_item: Option<PathBuf>,
    pub(super) cancellable: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum RemoteDeletePhase {
    Preparing,
    Deleting,
    Finished,
    Cancelled,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RemoteDeleteProgress {
    pub(super) phase: RemoteDeletePhase,
    pub(super) total_items: usize,
    pub(super) completed_items: usize,
    pub(super) current_item: Option<PathBuf>,
}

impl RemoteDeleteProgress {
    pub(super) fn percent(&self) -> f32 {
        if self.total_items == 0 {
            0.0
        } else {
            (self.completed_items as f32 / self.total_items as f32).clamp(0.0, 1.0)
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct RemoteDeleteSummary {
    pub(super) deleted_any: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum RemoteDeleteError {
    Cancelled { deleted_any: bool },
    Failed { message: String, deleted_any: bool },
}

impl RemoteDeleteError {
    pub(super) fn deleted_any(&self) -> bool {
        match self {
            Self::Cancelled { deleted_any } | Self::Failed { deleted_any, .. } => *deleted_any,
        }
    }
}

impl FileOperationProgress {
    pub(super) fn percent(&self) -> Option<f32> {
        if self.phase == FileOperationPhase::Finished {
            return Some(1.0);
        }
        if self.mode == FileProgressMode::Items {
            return (self.total_files > 0)
                .then(|| self.completed_files as f32 / self.total_files as f32);
        }
        let (completed, total) =
            if self.mode == FileProgressMode::PortableCopy && self.work_total_bytes == 0 {
                (self.completed_files as u64, self.total_files as u64)
            } else {
                (self.work_completed_bytes, self.work_total_bytes)
            };
        (total > 0).then(|| (completed as f64 / total as f64).clamp(0.0, 0.99) as f32)
    }

    pub(super) fn begin_finalizing(&mut self, on_progress: &mut impl FnMut(Self)) {
        self.phase = FileOperationPhase::Finalizing;
        on_progress(self.clone());
    }

    pub(super) fn reserve_work_bytes(&mut self, bytes: u64) {
        self.work_total_bytes = self.work_total_bytes.saturating_add(bytes);
    }

    pub(super) fn add_copied_bytes(&mut self, bytes: u64) {
        self.copied_bytes = self.copied_bytes.saturating_add(bytes);
        self.add_completed_work_bytes(bytes);
    }

    pub(super) fn add_verified_bytes(&mut self, bytes: u64) {
        self.verified_bytes = self.verified_bytes.saturating_add(bytes);
        self.add_completed_work_bytes(bytes);
    }

    pub(super) fn add_completed_work_bytes(&mut self, bytes: u64) {
        self.work_completed_bytes = self.work_completed_bytes.saturating_add(bytes);
    }

    pub(super) fn finish_work(&mut self) {
        self.work_completed_bytes = self.work_completed_bytes.max(self.work_total_bytes);
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FileOperationStats {
    pub(super) total_bytes: u64,
    pub(super) total_files: usize,
}

#[derive(Debug, Eq, PartialEq)]
pub(super) enum FileOperationError {
    Cancelled,
    Failed(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CopyNamePolicy {
    Original,
    UseCopyNamesInSameDirectory,
}

#[allow(dead_code)]
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum CopyEngine {
    Standard,
    ResumableDelta,
}

fn copy_options_for_operation(copy_verify: bool) -> CopyOptions {
    let durability = if crate::debug_options::copy_fast_enabled() {
        CopyDurability::Fast
    } else {
        CopyDurability::Safe
    };
    CopyOptions::rsync_update(durability).with_post_write_verification(copy_verify)
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FileOperationJob {
    pub(super) kind: FileOperationKind,
    pub(super) stats: FileOperationStats,
    steps: Vec<FileOperationStep>,
    roots: Vec<FileOperationRoot>,
    archive_diagnostics: Option<ArchiveDiagnostics>,
    copy_verify: bool,
}

impl FileOperationJob {
    pub(super) fn resume_paths(&self) -> Vec<PathBuf> {
        let mut paths = Vec::new();
        for step in &self.steps {
            match step {
                FileOperationStep::CopyFile {
                    source,
                    destination,
                    ..
                }
                | FileOperationStep::MoveFile {
                    source,
                    destination,
                    ..
                }
                | FileOperationStep::CreateLink {
                    source,
                    destination,
                    ..
                } => {
                    paths.push(source.clone());
                    paths.push(destination.clone());
                    if matches!(
                        step,
                        FileOperationStep::CopyFile {
                            engine: CopyEngine::ResumableDelta,
                            ..
                        } | FileOperationStep::MoveFile {
                            copy_engine: CopyEngine::ResumableDelta,
                            ..
                        }
                    ) {
                        paths.push(super::resumable_copy::partial_path_for(destination));
                    }
                }
                FileOperationStep::CompressArchive(plan) => {
                    paths.extend(plan.entries.iter().map(|e| e.source.clone()))
                }
                _ => {}
            }
        }
        paths
    }

    pub(super) fn set_copy_verify(&mut self, copy_verify: bool) {
        self.copy_verify = copy_verify;
    }

    pub(super) fn initial_progress(&self) -> FileOperationProgress {
        FileOperationProgress {
            kind: self.kind,
            phase: FileOperationPhase::Preparing,
            total_bytes: self.stats.total_bytes,
            copied_bytes: 0,
            verified_bytes: 0,
            work_total_bytes: self.stats.total_bytes,
            work_completed_bytes: 0,
            mode: FileProgressMode::Bytes,
            total_files: self.stats.total_files,
            completed_files: 0,
            current_item: None,
            cancellable: self.kind != FileOperationKind::Extract,
        }
    }

    pub(super) fn archive_diagnostics(&self) -> Option<ArchiveDiagnostics> {
        self.archive_diagnostics.clone()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct FileOperationRoot {
    source: PathBuf,
    destination: PathBuf,
    source_is_dir: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ArchiveExtractEntry {
    display_path: PathBuf,
    destination: PathBuf,
    conflict: bool,
    byte_weight: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ArchiveExtractPlan {
    entries: Vec<ArchiveExtractEntry>,
    by_display_path: HashMap<PathBuf, usize>,
    by_destination: HashMap<PathBuf, usize>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum ArchiveCompressionEntryKind {
    File,
    Directory,
    Symlink { target: String },
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ArchiveCompressionEntry {
    source: PathBuf,
    archive_name: String,
    kind: ArchiveCompressionEntryKind,
    size: u64,
    modified: Option<SystemTime>,
    permissions: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct ArchiveCompressionPlan {
    destination_base: PathBuf,
    entries: Vec<ArchiveCompressionEntry>,
}

impl ArchiveExtractPlan {
    fn new(entries: Vec<ArchiveExtractEntry>) -> Self {
        let mut by_display_path = HashMap::with_capacity(entries.len());
        let mut by_destination = HashMap::with_capacity(entries.len());
        for (index, entry) in entries.iter().enumerate() {
            by_display_path.insert(entry.display_path.clone(), index);
            by_destination.insert(entry.destination.clone(), index);
        }
        Self {
            entries,
            by_display_path,
            by_destination,
        }
    }

    fn entry_by_display_path(&self, path: &Path) -> Option<&ArchiveExtractEntry> {
        self.by_display_path
            .get(path)
            .and_then(|index| self.entries.get(*index))
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum FileOperationStep {
    CreateDirectory(PathBuf),
    CopyFile {
        source: PathBuf,
        destination: PathBuf,
        conflict: bool,
        engine: CopyEngine,
    },
    MoveFile {
        source: PathBuf,
        destination: PathBuf,
        conflict: bool,
        copy_engine: CopyEngine,
    },
    CreateLink {
        source: PathBuf,
        destination: PathBuf,
        conflict: bool,
    },
    ExtractArchive {
        archive: PathBuf,
        destination: PathBuf,
        plan: ArchiveExtractPlan,
        diagnostics: Option<ArchiveHandle>,
    },
    CompressArchive(ArchiveCompressionPlan),
    RemoveEmptyDirectory(PathBuf),
}

#[derive(Clone, Debug)]
enum ParallelFileTask {
    Copy {
        source: PathBuf,
        destination: PathBuf,
        engine: CopyEngine,
    },
    Move {
        source: PathBuf,
        destination: PathBuf,
        conflict: bool,
        copy_engine: CopyEngine,
    },
}

#[derive(Debug)]
struct ParallelFileTaskResult {
    destination: PathBuf,
    copy_undo: FileOperationCopyUndo,
    backup_guard: CopyUndoBackupGuard,
}

impl ParallelFileTaskResult {
    fn new(destination: PathBuf) -> Self {
        Self {
            destination,
            copy_undo: FileOperationCopyUndo::default(),
            backup_guard: CopyUndoBackupGuard::default(),
        }
    }

    fn with_copy_undo(
        destination: PathBuf,
        copy_undo: FileOperationCopyUndo,
        backup_guard: CopyUndoBackupGuard,
    ) -> Self {
        Self {
            destination,
            copy_undo,
            backup_guard,
        }
    }

    fn into_copy_undo(mut self) -> FileOperationCopyUndo {
        self.backup_guard.disarm();
        std::mem::take(&mut self.copy_undo)
    }
}

#[derive(Debug, Default)]
struct CopyUndoBackupGuard {
    backups: Vec<PathBuf>,
    armed: bool,
}

impl CopyUndoBackupGuard {
    fn track(&mut self, backup: &Path) {
        self.backups.push(backup.to_path_buf());
        self.armed = true;
    }

    fn disarm(&mut self) {
        self.backups.clear();
        self.armed = false;
    }
}

impl Drop for CopyUndoBackupGuard {
    fn drop(&mut self) {
        if self.armed {
            for backup in &self.backups {
                cleanup_copy_undo_backup_path(backup);
            }
        }
    }
}

#[derive(Clone, Debug)]
enum ParallelFileTaskEvent {
    Phase {
        task_id: usize,
        phase: FileOperationPhase,
        current_item: Option<PathBuf>,
    },
    CopiedBytes(u64),
    VerifiedBytes(u64),
    WorkTotalBytes(u64),
    WorkCompletedBytes(u64),
    Completed(usize),
}

struct ParallelFileTaskProgress {
    total_tasks: usize,
    completed_tasks: usize,
    active: HashMap<usize, (FileOperationPhase, Option<PathBuf>)>,
}

impl ParallelFileTaskProgress {
    fn new(total_tasks: usize) -> Self {
        Self {
            total_tasks,
            completed_tasks: 0,
            active: HashMap::new(),
        }
    }

    fn update_phase(&self, progress: &mut FileOperationProgress) {
        // A worker finishing its flush must not hide another worker's transfer.
        let active_transfer = self
            .active
            .values()
            .filter(|(phase, _)| *phase != FileOperationPhase::Finalizing)
            .max_by_key(|(phase, _)| match phase {
                FileOperationPhase::Copying | FileOperationPhase::Moving => 3,
                FileOperationPhase::Verifying => 2,
                _ => 1,
            });
        if let Some((phase, item)) = active_transfer {
            progress.phase = *phase;
            progress.current_item = item.clone();
        } else if self.completed_tasks + self.active.len() == self.total_tasks {
            progress.phase = FileOperationPhase::Finalizing;
            if let Some(item) = self.active.values().find_map(|(_, item)| item.clone()) {
                progress.current_item = Some(item);
            }
        } else {
            // Queued tasks still have work to do, even if every running task is flushing.
            progress.phase = FileOperationPhase::Preparing;
            progress.current_item = None;
        }
    }
}

fn prepare_file_operation(
    paths: &[PathBuf],
    destination: &Path,
    kind: FileOperationKind,
    copy_name_policy: CopyNamePolicy,
) -> Result<FileOperationJob, String> {
    if paths.is_empty() {
        return Err("No items were selected for drag-and-drop.".to_owned());
    }

    if !destination.is_dir() {
        return Err(format!(
            "{} is not a folder.",
            path_display_name(destination)
        ));
    }

    let destination_canonical = canonicalize_for_operation(destination)?;
    let mut reserved_destinations = HashSet::new();
    let mut steps = Vec::new();
    let mut roots = Vec::new();
    let mut stats = FileOperationStats {
        total_bytes: 0,
        total_files: 0,
    };

    for source in paths {
        if !source.exists() {
            return Err(format!("Could not find {}.", path_display_name(source)));
        }

        let file_name = source
            .file_name()
            .ok_or_else(|| format!("{} cannot be copied.", path_display_name(source)))?;
        let source_parent = source
            .parent()
            .ok_or_else(|| format!("{} cannot be moved or copied.", path_display_name(source)))?;
        let source_parent_canonical = canonicalize_for_operation(source_parent)?;
        let same_directory = source_parent_canonical == destination_canonical;
        if kind == FileOperationKind::Move && same_directory {
            continue;
        }

        let planned_destination = if kind == FileOperationKind::Copy
            && same_directory
            && copy_name_policy == CopyNamePolicy::UseCopyNamesInSameDirectory
        {
            paste_copy_destination(destination, file_name, &mut reserved_destinations)
        } else {
            let planned_destination = destination.join(file_name);
            if !reserved_destinations.insert(planned_destination.clone()) {
                return Err(format!(
                    "Multiple selected items are named {}.",
                    file_name.to_string_lossy()
                ));
            }
            planned_destination
        };

        let metadata =
            fs::metadata(source).map_err(|error| format_path_error("read", source, error))?;
        if metadata.is_dir() {
            let source_canonical = canonicalize_for_operation(source)?;
            let canonical_planned_destination = destination_canonical.join(
                planned_destination
                    .file_name()
                    .unwrap_or_else(|| OsStr::new("")),
            );
            if canonical_planned_destination.starts_with(&source_canonical) {
                let operation = match kind {
                    FileOperationKind::Move => "move",
                    FileOperationKind::Copy => "copy",
                    FileOperationKind::Link => "link",
                    FileOperationKind::Compress => "compress",
                    FileOperationKind::Extract => "extract",
                };
                return Err(format!(
                    "Cannot {operation} {} into itself.",
                    path_display_name(source)
                ));
            }
        }

        plan_path_operation(
            source,
            &metadata,
            &planned_destination,
            true,
            kind,
            &mut steps,
            &mut stats,
        )?;
        roots.push(FileOperationRoot {
            source: source.clone(),
            destination: planned_destination,
            source_is_dir: metadata.is_dir(),
        });
    }

    Ok(FileOperationJob {
        kind,
        stats,
        steps,
        roots,
        archive_diagnostics: None,
        copy_verify: kind != FileOperationKind::Copy,
    })
}

#[cfg(test)]
pub(super) fn trash_paths(paths: &[PathBuf]) -> Result<(), String> {
    let _cache_invalidation =
        crate::explorer::remote_directory_cache::DirectoryMutation::new(paths.iter().cloned());
    if paths.is_empty() {
        return Err("No items were selected to delete.".to_owned());
    }

    super::trash::trash_paths(paths)
        .map(|_| ())
        .map_err(|error| {
            format!(
                "Could not move selected items to {}: {error}",
                super::trash::label()
            )
        })
}

pub(super) fn remove_paths_permanently(paths: &[PathBuf]) -> Result<(), String> {
    let _cache_invalidation =
        crate::explorer::remote_directory_cache::DirectoryMutation::new(paths.iter().cloned());
    if paths.is_empty() {
        return Err("No items were selected to delete.".to_owned());
    }

    for path in paths {
        let exists = if super::remote_fs::is_remote(path) {
            super::remote_fs::exists(path)?
        } else if crate::explorer::portable_devices::is_portable_path(path) {
            crate::explorer::portable_devices::exists(path)
        } else {
            path.exists()
        };
        if !exists {
            return Err(format!("Could not find {}.", path_display_name(path)));
        }
    }

    for path in paths {
        if super::remote_fs::is_remote(path) {
            super::remote_fs::delete(path)?;
        } else if crate::explorer::portable_devices::is_portable_path(path) {
            crate::explorer::portable_devices::delete(path)?;
        } else {
            remove_source(path).map_err(|error| format_path_error("delete", path, error))?;
        }
    }

    Ok(())
}

pub(super) fn remove_remote_paths_permanently_with_progress(
    paths: &[PathBuf],
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(RemoteDeleteProgress),
) -> Result<RemoteDeleteSummary, RemoteDeleteError> {
    let _cache_invalidation =
        crate::explorer::remote_directory_cache::DirectoryMutation::new(paths.iter().cloned());
    if paths.is_empty() {
        return Err(RemoteDeleteError::Failed {
            message: "No items were selected to delete.".to_owned(),
            deleted_any: false,
        });
    }
    if paths.iter().any(|path| !super::remote_fs::is_remote(path)) {
        return Err(RemoteDeleteError::Failed {
            message: "SFTP deletion requires remote items.".to_owned(),
            deleted_any: false,
        });
    }

    let mut progress = RemoteDeleteProgress {
        phase: RemoteDeletePhase::Preparing,
        total_items: paths.len(),
        completed_items: 0,
        current_item: None,
    };
    on_progress(progress.clone());

    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            progress.phase = RemoteDeletePhase::Cancelled;
            on_progress(progress);
            return Err(RemoteDeleteError::Cancelled { deleted_any: false });
        }
        progress.current_item = Some(path.clone());
        on_progress(progress.clone());
        let exists =
            super::remote_fs::exists(path).map_err(|message| RemoteDeleteError::Failed {
                message,
                deleted_any: false,
            })?;
        if !exists {
            return Err(RemoteDeleteError::Failed {
                message: format!("Could not find {}.", path_display_name(path)),
                deleted_any: false,
            });
        }
    }

    progress.phase = RemoteDeletePhase::Deleting;
    progress.current_item = paths.first().cloned();
    on_progress(progress.clone());
    let mut deleted_any = false;

    for path in paths {
        if cancel.load(Ordering::Relaxed) {
            progress.phase = RemoteDeletePhase::Cancelled;
            on_progress(progress);
            return Err(RemoteDeleteError::Cancelled { deleted_any });
        }
        progress.current_item = Some(path.clone());
        on_progress(progress.clone());

        match super::remote_fs::delete_with_progress(path, cancel, |current_item| {
            progress.current_item = Some(current_item);
            on_progress(progress.clone());
        }) {
            super::remote_fs::RemoteDeleteOutcome::Complete {
                deleted_any: root_deleted_any,
            } => {
                deleted_any |= root_deleted_any;
                progress.completed_items = progress.completed_items.saturating_add(1);
                on_progress(progress.clone());
            }
            super::remote_fs::RemoteDeleteOutcome::Cancelled {
                deleted_any: root_deleted_any,
            } => {
                deleted_any |= root_deleted_any;
                progress.phase = RemoteDeletePhase::Cancelled;
                on_progress(progress);
                return Err(RemoteDeleteError::Cancelled { deleted_any });
            }
            super::remote_fs::RemoteDeleteOutcome::Failed {
                error,
                deleted_any: root_deleted_any,
            } => {
                deleted_any |= root_deleted_any;
                return Err(RemoteDeleteError::Failed {
                    message: error,
                    deleted_any,
                });
            }
        }
    }

    progress.phase = RemoteDeletePhase::Finished;
    progress.current_item = None;
    progress.completed_items = progress.total_items;
    on_progress(progress);
    Ok(RemoteDeleteSummary { deleted_any })
}

pub(super) fn remove_existing_paths_permanently(paths: &[PathBuf]) -> Result<bool, String> {
    let _cache_invalidation =
        crate::explorer::remote_directory_cache::DirectoryMutation::new(paths.iter().cloned());
    let mut removed_any = false;

    for path in paths {
        if super::remote_fs::is_remote(path) {
            if super::remote_fs::exists(path)? {
                super::remote_fs::delete(path)?;
                removed_any = true;
            }
            continue;
        }
        if crate::explorer::portable_devices::is_portable_path(path) {
            if crate::explorer::portable_devices::exists(path) {
                crate::explorer::portable_devices::delete(path)?;
                removed_any = true;
            }
            continue;
        }
        match path.try_exists() {
            Ok(true) => {
                remove_source(path).map_err(|error| format_path_error("delete", path, error))?;
                removed_any = true;
            }
            Ok(false) => {}
            Err(error) => return Err(format_path_error("delete", path, error)),
        }
    }

    Ok(removed_any)
}

fn plan_path_operation(
    source: &Path,
    metadata: &fs::Metadata,
    destination: &Path,
    parent_exists: bool,
    kind: FileOperationKind,
    steps: &mut Vec<FileOperationStep>,
    stats: &mut FileOperationStats,
) -> Result<(), String> {
    // A whole new subtree needs no destination lookups. For a merge, use
    // one lookup for both the item type and the conflict decision.
    let target = if parent_exists {
        match fs::metadata(destination) {
            Ok(info) => Some(info),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(format_path_error("read", destination, error)),
        }
    } else {
        None
    };

    if metadata.is_dir() {
        if let Some(info) = &target {
            if !info.is_dir() {
                return Err(format!(
                    "{} already exists and is not a folder.",
                    path_display_name(destination)
                ));
            }
        } else {
            steps.push(FileOperationStep::CreateDirectory(
                destination.to_path_buf(),
            ));
        }

        for entry in
            fs::read_dir(source).map_err(|error| format_path_error("read", source, error))?
        {
            let entry = entry.map_err(|error| format_path_error("read", source, error))?;
            let path = entry.path();
            let metadata = child_metadata(&entry, &path)
                .map_err(|error| format_path_error("read", &path, error))?;
            plan_path_operation(
                &path,
                &metadata,
                &destination.join(entry.file_name()),
                target.is_some(),
                kind,
                steps,
                stats,
            )?;
        }

        if kind == FileOperationKind::Move {
            steps.push(FileOperationStep::RemoveEmptyDirectory(
                source.to_path_buf(),
            ));
        }
    } else if target.as_ref().is_some_and(fs::Metadata::is_dir) {
        return Err(format!(
            "{} already exists and is a folder.",
            path_display_name(destination)
        ));
    } else {
        let conflict = target.is_some();
        stats.total_files += 1;
        stats.total_bytes = stats.total_bytes.saturating_add(metadata.len());
        let copy_engine = copy_engine_for_paths(source, destination, conflict);
        match kind {
            FileOperationKind::Copy => steps.push(FileOperationStep::CopyFile {
                source: source.to_path_buf(),
                destination: destination.to_path_buf(),
                conflict,
                engine: copy_engine,
            }),
            FileOperationKind::Move => steps.push(FileOperationStep::MoveFile {
                source: source.to_path_buf(),
                destination: destination.to_path_buf(),
                conflict,
                copy_engine,
            }),
            FileOperationKind::Link | FileOperationKind::Compress | FileOperationKind::Extract => {}
        }
    }

    Ok(())
}

fn child_metadata(_entry: &fs::DirEntry, path: &Path) -> std::io::Result<fs::Metadata> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        // Windows supplies this metadata with the directory listing. Follow
        // junctions and symlinks through the same path lookup as before.
        let info = _entry.metadata()?;
        if info.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
            return Ok(info);
        }
    }
    fs::metadata(path)
}

fn prepare_link_operation(
    paths: &[PathBuf],
    destination: &Path,
) -> Result<FileOperationJob, String> {
    if paths.is_empty() {
        return Err("No items were selected for drag-and-drop.".to_owned());
    }

    if !destination.is_dir() {
        return Err(format!(
            "{} is not a folder.",
            path_display_name(destination)
        ));
    }

    let destination_canonical = canonicalize_for_operation(destination)?;
    let mut reserved_destinations = HashSet::new();
    let mut steps = Vec::new();
    let mut roots = Vec::new();
    let mut stats = FileOperationStats {
        total_bytes: 0,
        total_files: 0,
    };

    for source in paths {
        if !source.exists() {
            return Err(format!("Could not find {}.", path_display_name(source)));
        }

        let file_name = source
            .file_name()
            .ok_or_else(|| format!("{} cannot be linked.", path_display_name(source)))?;
        let planned_destination =
            link_destination(destination, file_name, &mut reserved_destinations);

        if source.is_dir() {
            let source_canonical = canonicalize_for_operation(source)?;
            let canonical_planned_destination = destination_canonical.join(
                planned_destination
                    .file_name()
                    .unwrap_or_else(|| OsStr::new("")),
            );
            if canonical_planned_destination.starts_with(&source_canonical) {
                return Err(format!(
                    "Cannot link {} into itself.",
                    path_display_name(source)
                ));
            }
        }

        steps.push(FileOperationStep::CreateLink {
            source: source.clone(),
            destination: planned_destination.clone(),
            conflict: planned_destination.exists(),
        });
        roots.push(FileOperationRoot {
            source: source.clone(),
            destination: planned_destination,
            source_is_dir: source.is_dir(),
        });
        stats.total_files = stats.total_files.saturating_add(1);
    }

    Ok(FileOperationJob {
        kind: FileOperationKind::Link,
        stats,
        steps,
        roots,
        archive_diagnostics: None,
        copy_verify: true,
    })
}

fn prepare_compress_operation(paths: &[PathBuf]) -> Result<FileOperationJob, String> {
    let Some(parent) = paths.first().and_then(|path| path.parent()) else {
        return Err("No items were selected to compress.".to_owned());
    };
    if paths
        .iter()
        .any(|path| path.parent().is_none_or(|candidate| candidate != parent))
    {
        return Err("Selected items must be in the same folder to be compressed.".to_owned());
    }

    let archive_name = if paths.len() == 1 {
        let name = compression_path_component(paths[0].file_name(), &paths[0])?;
        format!("{name}.zip")
    } else {
        "Archive.zip".to_owned()
    };
    let mut entries = Vec::new();
    for path in paths {
        let top_level_name = compression_path_component(path.file_name(), path)?;
        collect_compression_entries(path, top_level_name, &mut entries)?;
    }

    let stats = FileOperationStats {
        total_bytes: entries.iter().map(|entry| entry.size).sum(),
        total_files: entries.len(),
    };
    Ok(FileOperationJob {
        kind: FileOperationKind::Compress,
        stats,
        steps: vec![FileOperationStep::CompressArchive(ArchiveCompressionPlan {
            destination_base: parent.join(archive_name),
            entries,
        })],
        roots: Vec::new(),
        archive_diagnostics: None,
        copy_verify: true,
    })
}

fn compression_path_component(component: Option<&OsStr>, path: &Path) -> Result<String, String> {
    let component = component
        .and_then(OsStr::to_str)
        .filter(|component| !component.is_empty() && !component.contains('\\'))
        .ok_or_else(|| {
            format!(
                "{} has a name that cannot be stored in a portable ZIP archive.",
                path_display_name(path)
            )
        })?;
    Ok(component.to_owned())
}

fn compression_operation_error(action: &str, path: &Path, error: io::Error) -> String {
    format!("Could not {action} {}: {error}", path_display_name(path))
}

fn collect_compression_entries(
    root: &Path,
    archive_root: String,
    entries: &mut Vec<ArchiveCompressionEntry>,
) -> Result<(), String> {
    let mut pending = vec![(root.to_path_buf(), archive_root)];
    while let Some((source, archive_name)) = pending.pop() {
        let metadata = fs::symlink_metadata(&source)
            .map_err(|error| compression_operation_error("read", &source, error))?;
        let file_type = metadata.file_type();
        let modified = metadata.modified().ok();
        let permissions = compression_permissions(&metadata);
        if file_type.is_symlink() {
            let target = fs::read_link(&source)
                .map_err(|error| compression_operation_error("read link", &source, error))?;
            let target = target.to_str().ok_or_else(|| {
                format!(
                    "{} points to a name that cannot be stored in a portable ZIP archive.",
                    path_display_name(&source)
                )
            })?;
            entries.push(ArchiveCompressionEntry {
                source,
                archive_name,
                kind: ArchiveCompressionEntryKind::Symlink {
                    target: target.to_owned(),
                },
                size: 0,
                modified,
                permissions,
            });
        } else if file_type.is_file() {
            entries.push(ArchiveCompressionEntry {
                source,
                archive_name,
                kind: ArchiveCompressionEntryKind::File,
                size: metadata.len(),
                modified,
                permissions,
            });
        } else if file_type.is_dir() {
            entries.push(ArchiveCompressionEntry {
                source: source.clone(),
                archive_name: format!("{archive_name}/"),
                kind: ArchiveCompressionEntryKind::Directory,
                size: 0,
                modified,
                permissions,
            });
            let mut children = fs::read_dir(&source)
                .map_err(|error| compression_operation_error("read", &source, error))?
                .collect::<Result<Vec<_>, _>>()
                .map_err(|error| compression_operation_error("read", &source, error))?;
            children.sort_by_key(|entry| entry.file_name());
            for child in children.into_iter().rev() {
                let child_path = child.path();
                let child_name = compression_path_component(Some(&child.file_name()), &child_path)?;
                pending.push((child_path, format!("{archive_name}/{child_name}")));
            }
        } else {
            return Err(format!(
                "{} is not a regular file, folder, or symbolic link and cannot be compressed.",
                path_display_name(&source)
            ));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn compression_permissions(metadata: &fs::Metadata) -> u32 {
    metadata.mode() & 0o777
}

#[cfg(not(unix))]
fn compression_permissions(metadata: &fs::Metadata) -> u32 {
    let read_only = metadata.permissions().readonly();
    if metadata.is_dir() {
        if read_only { 0o555 } else { 0o755 }
    } else if read_only {
        0o444
    } else {
        0o644
    }
}

fn prepare_extract_archive_operation(
    archives: &[PathBuf],
    destination: &Path,
) -> Result<FileOperationJob, String> {
    let archive_diagnostics = ArchiveDiagnostics::start();
    let mut total_timing = crate::debug_options::ArchiveTiming::start(
        "prepare.total",
        format_args!("archives={}", archives.len()),
    );

    if archives.is_empty() {
        return Err("No archive files were selected.".to_owned());
    }

    if !destination.is_dir() {
        return Err(format!(
            "{} is not a folder.",
            path_display_name(destination)
        ));
    }

    let mut steps = Vec::new();
    let mut roots = Vec::new();
    let mut reserved_destinations = HashSet::new();
    let mut stats = FileOperationStats {
        total_bytes: 0,
        total_files: 0,
    };

    for archive in archives {
        if !archive.exists() {
            return Err(format!("Could not find {}.", path_display_name(archive)));
        }

        if !archive.is_file() || !archive_path_is_supported(archive) {
            return Err(format!(
                "{} is not a supported archive.",
                path_display_name(archive)
            ));
        }

        let mut listing_timing = crate::debug_options::ArchiveTiming::start(
            "prepare.list",
            format_args!("archive={archive:?}"),
        );
        let listing_started = Instant::now();
        let listing = archive_listing(archive);
        let listing_elapsed = listing_started.elapsed();
        if listing.is_ok() {
            listing_timing.ok();
        }
        drop(listing_timing);
        let listing = listing?;

        let mut plan_timing = crate::debug_options::ArchiveTiming::start(
            "prepare.plan",
            format_args!("archive={archive:?}"),
        );
        let plan_started = Instant::now();
        let archive_size = fs::metadata(archive)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        let sanitized_entries = sanitized_entries_from_listing(&listing.entries);
        let top_level_entries = top_level_entries_from_sanitized(&sanitized_entries);
        if top_level_entries.is_empty() {
            return Err(format!(
                "{} does not contain any files.",
                path_display_name(archive)
            ));
        }

        let extract_to = archive_extract_destination(archive, destination, &top_level_entries)?;
        let output_roots = archive_output_roots(&extract_to, &top_level_entries);
        let mut entries = planned_extract_entries_from_sanitized(&sanitized_entries, &extract_to);
        assign_archive_entry_byte_weights(&mut entries, archive_size);

        for entry in &mut entries {
            if !reserved_destinations.insert(entry.destination.clone()) {
                return Err(format!(
                    "Multiple selected archives contain {}.",
                    path_display_name(&entry.destination)
                ));
            }
            entry.conflict = entry.destination.exists();
        }

        let diagnostics = archive_diagnostics.as_ref().map(|operation| {
            let handle = operation.add_archive(
                listing.id,
                archive_extract_backend(archive),
                archive_size,
                listing.entries.len(),
                entries.len(),
            );
            handle.phase("listing", listing_elapsed);
            handle.phase("planning", plan_started.elapsed());
            handle
        });
        let entry_count = entries.len();
        steps.push(FileOperationStep::ExtractArchive {
            archive: archive.clone(),
            destination: extract_to,
            plan: ArchiveExtractPlan::new(entries),
            diagnostics,
        });

        stats.total_files = stats.total_files.saturating_add(entry_count.max(1));
        stats.total_bytes = stats.total_bytes.saturating_add(archive_size);

        for output in output_roots {
            roots.push(FileOperationRoot {
                source: archive.clone(),
                destination: output,
                source_is_dir: false,
            });
        }
        plan_timing.ok();
    }

    let job = FileOperationJob {
        kind: FileOperationKind::Extract,
        stats,
        steps,
        roots,
        archive_diagnostics,
        copy_verify: true,
    };
    total_timing.ok();
    Ok(job)
}

fn file_conflicts_for_job(job: &FileOperationJob) -> Vec<FileConflict> {
    let mut file_conflicts = Vec::new();
    for step in &job.steps {
        match step {
            FileOperationStep::CopyFile {
                source,
                destination,
                conflict: true,
                ..
            }
            | FileOperationStep::MoveFile {
                source,
                destination,
                conflict: true,
                ..
            }
            | FileOperationStep::CreateLink {
                source,
                destination,
                conflict: true,
            } => file_conflicts.push(FileConflict {
                source: source.clone(),
                destination: destination.clone(),
            }),
            FileOperationStep::ExtractArchive { archive, plan, .. } => {
                file_conflicts.extend(plan.entries.iter().filter_map(|entry| {
                    entry.conflict.then(|| FileConflict {
                        source: archive.clone(),
                        destination: entry.destination.clone(),
                    })
                }));
            }
            _ => {}
        }
    }
    file_conflicts
}

pub(super) fn execute_file_operation(
    job: FileOperationJob,
    conflict_choice: ConflictChoice,
) -> Result<FileOperationSummary, String> {
    execute_file_operation_with_progress(
        job,
        conflict_choice,
        Arc::new(AtomicBool::new(false)),
        Arc::new(AtomicBool::new(false)),
        |_| {},
    )
    .map_err(|error| match error {
        FileOperationError::Cancelled => "The file operation was cancelled.".to_owned(),
        FileOperationError::Failed(error) => error,
    })
}

fn execute_copy_move_operation_with_progress(
    worker: &super::transfers::Worker,
    job: FileOperationJob,
    conflict_choice: ConflictChoice,
    cancel: Arc<AtomicBool>,
    terminate: Arc<AtomicBool>,
    on_progress: impl FnMut(FileOperationProgress),
) -> Result<FileOperationSummary, FileOperationError> {
    let cleanup_targets = resumable_copy_cleanup_targets(&job, conflict_choice);
    let result = execute_copy_move_operation_with_progress_impl(
        worker,
        job,
        conflict_choice,
        cancel,
        on_progress,
    );
    if matches!(result, Err(FileOperationError::Cancelled)) && terminate.load(Ordering::Relaxed) {
        cleanup_resumable_copy_targets(&cleanup_targets);
    }
    result
}

fn execute_copy_move_operation_with_progress_impl(
    worker: &super::transfers::Worker,
    job: FileOperationJob,
    conflict_choice: ConflictChoice,
    cancel: Arc<AtomicBool>,
    mut on_progress: impl FnMut(FileOperationProgress),
) -> Result<FileOperationSummary, FileOperationError> {
    let copy_options = copy_options_for_operation(job.copy_verify);
    let mut operated_destinations = HashSet::new();
    let mut copy_undo = FileOperationCopyUndo::default();
    let mut progress = job.initial_progress();
    on_progress(progress.clone());

    let mut create_directories = job
        .steps
        .iter()
        .filter_map(|step| match step {
            FileOperationStep::CreateDirectory(path) => Some(path),
            _ => None,
        })
        .peekable();
    if create_directories.peek().is_some() {
        progress.phase = FileOperationPhase::Preparing;
        on_progress(progress.clone());
        for path in create_directories {
            if cancel.load(Ordering::Relaxed) {
                return Err(FileOperationError::Cancelled);
            }
            match time_copy_stage("create_directory", path, || fs::create_dir(path)) {
                Ok(()) => {
                    if job.kind == FileOperationKind::Copy {
                        copy_undo.created_directories.push(path.clone());
                    }
                }
                Err(error)
                    if error.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => {}
                Err(error) => return Err(operation_error("create", path, error)),
            }
        }
    }

    let file_tasks = job
        .steps
        .iter()
        .filter_map(|step| match step {
            FileOperationStep::CopyFile {
                source,
                destination,
                conflict,
                engine,
            } => {
                if *conflict && conflict_choice == ConflictChoice::Skip {
                    None
                } else {
                    Some(ParallelFileTask::Copy {
                        source: source.clone(),
                        destination: destination.clone(),
                        engine: *engine,
                    })
                }
            }
            FileOperationStep::MoveFile {
                source,
                destination,
                conflict,
                copy_engine,
            } => {
                if *conflict && conflict_choice == ConflictChoice::Skip {
                    None
                } else {
                    Some(ParallelFileTask::Move {
                        source: source.clone(),
                        destination: destination.clone(),
                        conflict: *conflict,
                        copy_engine: *copy_engine,
                    })
                }
            }
            _ => None,
        })
        .collect::<Vec<_>>();

    let task_results = run_parallel_file_tasks(
        worker,
        &file_tasks,
        job.kind,
        copy_options,
        cancel.clone(),
        &mut progress,
        &mut on_progress,
    )?;
    for result in task_results {
        operated_destinations.insert(result.destination.clone());
        if job.kind == FileOperationKind::Copy {
            copy_undo.extend(result.into_copy_undo());
        }
    }

    for step in &job.steps {
        if cancel.load(Ordering::Relaxed) {
            progress.phase = FileOperationPhase::Cancelled;
            progress.cancellable = false;
            on_progress(progress);
            return Err(FileOperationError::Cancelled);
        }

        if let FileOperationStep::CreateLink {
            source,
            destination,
            conflict,
        } = step
        {
            if *conflict && conflict_choice == ConflictChoice::Skip {
                continue;
            }

            progress.phase = FileOperationPhase::Linking;
            progress.current_item = Some(source.clone());
            on_progress(progress.clone());
            if cancel.load(Ordering::Acquire) {
                return Err(FileOperationError::Cancelled);
            }
            create_link(source, destination)
                .map_err(|error| operation_error("link", source, error))?;
            sync_parent_directory_best_effort(destination);
            operated_destinations.insert(destination.clone());
            copy_undo.created_files.push(destination.clone());
            progress.completed_files = progress.completed_files.saturating_add(1);
            on_progress(progress.clone());
        }
    }

    for step in &job.steps {
        if cancel.load(Ordering::Relaxed) {
            progress.phase = FileOperationPhase::Cancelled;
            progress.cancellable = false;
            on_progress(progress);
            return Err(FileOperationError::Cancelled);
        }

        if let FileOperationStep::RemoveEmptyDirectory(path) = step {
            progress.phase = FileOperationPhase::Removing;
            progress.current_item = Some(path.clone());
            on_progress(progress.clone());
            if cancel.load(Ordering::Acquire) {
                return Err(FileOperationError::Cancelled);
            }
            remove_empty_directory(path).map_err(|error| operation_error("remove", path, error))?;
        }
    }

    finish_file_operation_summary(job, operated_destinations, copy_undo, progress, on_progress)
}

fn run_parallel_file_tasks(
    worker: &super::transfers::Worker,
    tasks: &[ParallelFileTask],
    kind: FileOperationKind,
    copy_options: CopyOptions,
    cancel: Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
) -> Result<Vec<ParallelFileTaskResult>, FileOperationError> {
    if tasks.is_empty() {
        return Ok(Vec::new());
    }
    if let [task] = tasks {
        return run_single_file_task(task, kind, copy_options, cancel, progress, on_progress)
            .map(|result| vec![result]);
    }

    let parallelism = file_operation_parallelism(tasks.len());
    let pool = rayon::ThreadPoolBuilder::new()
        .num_threads(parallelism)
        .thread_name(|index| format!("explorer-copy-{index}"))
        .build()
        .map_err(|error| FileOperationError::Failed(error.to_string()))?;
    let (event_tx, event_rx) = mpsc::channel::<ParallelFileTaskEvent>();
    let (result_tx, result_rx) =
        mpsc::channel::<Result<Vec<ParallelFileTaskResult>, FileOperationError>>();
    let mut worker_progress = ParallelFileTaskProgress::new(tasks.len());

    std::thread::scope(|scope| {
        let cancel_for_workers = cancel.clone();
        scope.spawn(move || {
            let result = pool.install(|| {
                tasks
                    .par_iter()
                    .enumerate()
                    .map(|(task_id, task)| {
                        let lease = worker.sibling();
                        let result = run_parallel_file_task(
                            &lease,
                            task_id,
                            task,
                            kind,
                            copy_options,
                            cancel_for_workers.clone(),
                            event_tx.clone(),
                        );
                        if result.is_err() {
                            cancel_for_workers.store(true, Ordering::Relaxed);
                        }
                        result
                    })
                    .collect::<Result<Vec<_>, _>>()
            });
            let _ = result_tx.send(result);
        });

        loop {
            worker.checkpoint();
            match result_rx.recv_timeout(Duration::from_millis(25)) {
                Ok(result) => {
                    drain_parallel_file_task_events(
                        &event_rx,
                        &mut worker_progress,
                        progress,
                        on_progress,
                    );
                    return result;
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    drain_parallel_file_task_events(
                        &event_rx,
                        &mut worker_progress,
                        progress,
                        on_progress,
                    );
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(FileOperationError::Failed(
                        "File operation worker disconnected".to_owned(),
                    ));
                }
            }
        }
    })
}

fn resumable_copy_cleanup_targets(
    job: &FileOperationJob,
    conflict_choice: ConflictChoice,
) -> Vec<(PathBuf, PathBuf)> {
    job.steps
        .iter()
        .filter_map(|step| match step {
            FileOperationStep::CopyFile {
                source,
                destination,
                conflict,
                engine: CopyEngine::ResumableDelta,
            } if !*conflict || conflict_choice == ConflictChoice::Replace => {
                Some((source.clone(), destination.clone()))
            }
            FileOperationStep::MoveFile {
                source,
                destination,
                conflict,
                copy_engine: CopyEngine::ResumableDelta,
            } if !*conflict || conflict_choice == ConflictChoice::Replace => {
                Some((source.clone(), destination.clone()))
            }
            _ => None,
        })
        .collect()
}

fn cleanup_resumable_copy_targets(targets: &[(PathBuf, PathBuf)]) {
    for (source, destination) in targets {
        cleanup_resumable_copy_progress(source, destination);
    }
}

fn run_single_file_task(
    task: &ParallelFileTask,
    kind: FileOperationKind,
    copy_options: CopyOptions,
    cancel: Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
) -> Result<ParallelFileTaskResult, FileOperationError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FileOperationError::Cancelled);
    }

    match task {
        ParallelFileTask::Copy {
            source,
            destination,
            engine,
        } => {
            progress.phase = FileOperationPhase::Copying;
            progress.current_item = Some(source.clone());
            on_progress(progress.clone());
            let (copy_undo, backup_guard) = copy_source_file_with_progress_and_undo(
                source,
                destination,
                &cancel,
                progress,
                on_progress,
                *engine,
                copy_options,
            )
            .map_err(|error| operation_error("copy", source, error))?;
            Ok(ParallelFileTaskResult::with_copy_undo(
                destination.clone(),
                copy_undo,
                backup_guard,
            ))
        }
        ParallelFileTask::Move {
            source,
            destination,
            conflict,
            copy_engine,
        } => {
            if *conflict {
                progress.phase = FileOperationPhase::Copying;
                progress.current_item = Some(source.clone());
                on_progress(progress.clone());
                copy_source_file_with_progress(
                    source,
                    destination,
                    &cancel,
                    progress,
                    on_progress,
                    *copy_engine,
                    copy_options,
                )
                .map_err(|error| operation_error("move", source, error))?;
                if cancel.load(Ordering::Acquire) {
                    return Err(FileOperationError::Cancelled);
                }
                remove_source(source).map_err(|error| operation_error("remove", source, error))?;
            } else {
                progress.phase = if kind == FileOperationKind::Move {
                    FileOperationPhase::Moving
                } else {
                    FileOperationPhase::Copying
                };
                progress.current_item = Some(source.clone());
                on_progress(progress.clone());
                move_source_file_with_progress(
                    source,
                    destination,
                    &cancel,
                    progress,
                    on_progress,
                    *copy_engine,
                    copy_options,
                )
                .map_err(|error| operation_error("move", source, error))?;
            }
            Ok(ParallelFileTaskResult::new(destination.clone()))
        }
    }
}

fn run_parallel_file_task(
    worker: &super::transfers::Worker,
    task_id: usize,
    task: &ParallelFileTask,
    kind: FileOperationKind,
    copy_options: CopyOptions,
    cancel: Arc<AtomicBool>,
    event_tx: mpsc::Sender<ParallelFileTaskEvent>,
) -> Result<ParallelFileTaskResult, FileOperationError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(FileOperationError::Cancelled);
    }

    let (source, destination, phase) = match task {
        ParallelFileTask::Copy {
            source,
            destination,
            ..
        } => (source, destination, FileOperationPhase::Copying),
        ParallelFileTask::Move {
            source,
            destination,
            conflict,
            ..
        } => (
            source,
            destination,
            if *conflict {
                FileOperationPhase::Copying
            } else {
                FileOperationPhase::Moving
            },
        ),
    };
    let _ = event_tx.send(ParallelFileTaskEvent::Phase {
        task_id,
        phase,
        current_item: Some(source.clone()),
    });

    let mut task_progress = FileOperationProgress {
        kind,
        phase,
        total_bytes: 0,
        copied_bytes: 0,
        verified_bytes: 0,
        work_total_bytes: 0,
        work_completed_bytes: 0,
        mode: FileProgressMode::Bytes,
        total_files: 0,
        completed_files: 0,
        current_item: Some(source.clone()),
        cancellable: true,
    };
    let mut last_copied_bytes = 0u64;
    let mut last_verified_bytes = 0u64;
    let mut last_work_total_bytes = 0u64;
    let mut last_work_completed_bytes = 0u64;
    let mut last_phase = phase;
    let mut last_item = Some(source.clone());
    let mut publish_worker_progress = |progress: FileOperationProgress| {
        if progress.phase != FileOperationPhase::Finalizing {
            worker.checkpoint();
        }
        if progress.phase != last_phase || progress.current_item != last_item {
            last_phase = progress.phase;
            last_item = progress.current_item.clone();
            let _ = event_tx.send(ParallelFileTaskEvent::Phase {
                task_id,
                phase: progress.phase,
                current_item: progress.current_item,
            });
        }
        if progress.work_total_bytes > last_work_total_bytes {
            let delta = progress.work_total_bytes - last_work_total_bytes;
            last_work_total_bytes = progress.work_total_bytes;
            let _ = event_tx.send(ParallelFileTaskEvent::WorkTotalBytes(delta));
        }
        if progress.copied_bytes > last_copied_bytes {
            let delta = progress.copied_bytes - last_copied_bytes;
            last_copied_bytes = progress.copied_bytes;
            let _ = event_tx.send(ParallelFileTaskEvent::CopiedBytes(delta));
        }
        if progress.verified_bytes > last_verified_bytes {
            let delta = progress.verified_bytes - last_verified_bytes;
            last_verified_bytes = progress.verified_bytes;
            let _ = event_tx.send(ParallelFileTaskEvent::VerifiedBytes(delta));
        }
        if progress.work_completed_bytes > last_work_completed_bytes {
            let delta = progress.work_completed_bytes - last_work_completed_bytes;
            last_work_completed_bytes = progress.work_completed_bytes;
            let _ = event_tx.send(ParallelFileTaskEvent::WorkCompletedBytes(delta));
        }
    };

    let mut task_copy_undo = FileOperationCopyUndo::default();
    let mut task_backup_guard = CopyUndoBackupGuard::default();

    match task {
        ParallelFileTask::Copy {
            source,
            destination,
            engine,
        } => {
            let (copy_undo, backup_guard) = copy_source_file_with_progress_and_undo(
                source,
                destination,
                &cancel,
                &mut task_progress,
                &mut publish_worker_progress,
                *engine,
                copy_options,
            )
            .map_err(|error| operation_error("copy", source, error))?;
            task_copy_undo = copy_undo;
            task_backup_guard = backup_guard;
        }
        ParallelFileTask::Move {
            source,
            destination,
            conflict,
            copy_engine,
        } => {
            if *conflict {
                copy_source_file_with_progress(
                    source,
                    destination,
                    &cancel,
                    &mut task_progress,
                    &mut publish_worker_progress,
                    *copy_engine,
                    copy_options,
                )
                .map_err(|error| operation_error("move", source, error))?;
                if cancel.load(Ordering::Acquire) {
                    return Err(FileOperationError::Cancelled);
                }
                remove_source(source).map_err(|error| operation_error("remove", source, error))?;
            } else {
                move_source_file_with_progress(
                    source,
                    destination,
                    &cancel,
                    &mut task_progress,
                    &mut publish_worker_progress,
                    *copy_engine,
                    copy_options,
                )
                .map_err(|error| operation_error("move", source, error))?;
            }
        }
    }

    let _ = event_tx.send(ParallelFileTaskEvent::Completed(task_id));
    Ok(ParallelFileTaskResult::with_copy_undo(
        destination.clone(),
        task_copy_undo,
        task_backup_guard,
    ))
}

fn drain_parallel_file_task_events(
    event_rx: &mpsc::Receiver<ParallelFileTaskEvent>,
    worker_progress: &mut ParallelFileTaskProgress,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
) {
    while let Ok(event) = event_rx.try_recv() {
        match event {
            ParallelFileTaskEvent::Phase {
                task_id,
                phase,
                current_item,
            } => {
                worker_progress
                    .active
                    .insert(task_id, (phase, current_item));
                worker_progress.update_phase(progress);
            }
            ParallelFileTaskEvent::CopiedBytes(bytes) => {
                progress.copied_bytes = progress.copied_bytes.saturating_add(bytes);
            }
            ParallelFileTaskEvent::VerifiedBytes(bytes) => {
                progress.verified_bytes = progress.verified_bytes.saturating_add(bytes);
            }
            ParallelFileTaskEvent::WorkTotalBytes(bytes) => {
                progress.work_total_bytes = progress.work_total_bytes.saturating_add(bytes);
            }
            ParallelFileTaskEvent::WorkCompletedBytes(bytes) => {
                progress.add_completed_work_bytes(bytes);
            }
            ParallelFileTaskEvent::Completed(task_id) => {
                worker_progress.active.remove(&task_id);
                worker_progress.completed_tasks += 1;
                worker_progress.update_phase(progress);
                progress.completed_files = progress.completed_files.saturating_add(1);
            }
        }
        on_progress(progress.clone());
    }
}

fn file_operation_parallelism(task_count: usize) -> usize {
    let override_parallelism = COPY_PARALLELISM_OVERRIDE.load(Ordering::Relaxed);
    if override_parallelism > 0 {
        return task_count.max(1).min(override_parallelism.max(1));
    }

    let available = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4);
    task_count.max(1).min(available.max(1)).min(16)
}

fn finish_file_operation_summary(
    job: FileOperationJob,
    operated_destinations: HashSet<PathBuf>,
    copy_undo: FileOperationCopyUndo,
    mut progress: FileOperationProgress,
    mut on_progress: impl FnMut(FileOperationProgress),
) -> Result<FileOperationSummary, FileOperationError> {
    let mut summary = FileOperationSummary::default();
    summary.kind = job.kind;
    summary.copy_undo = copy_undo;
    summary.archive_diagnostics = job.archive_diagnostics.clone();
    for root in &job.roots {
        let destination_operated = operated_destinations.contains(&root.destination);
        if root.source_is_dir {
            if destination_operated || root.destination.exists() {
                summary.destination_paths.push(root.destination.clone());
            }
        } else if destination_operated {
            summary.destination_paths.push(root.destination.clone());
        }

        if job.kind == FileOperationKind::Move && destination_operated {
            summary.moved_source_paths.push(root.source.clone());
            summary.moved_paths.push(FileOperationMove {
                source: root.source.clone(),
                destination: root.destination.clone(),
            });
        } else if job.kind == FileOperationKind::Move && !root.source.exists() {
            summary.moved_source_paths.push(root.source.clone());
            if root.destination.exists() {
                summary.moved_paths.push(FileOperationMove {
                    source: root.source.clone(),
                    destination: root.destination.clone(),
                });
            }
        }
    }

    progress.phase = FileOperationPhase::Finished;
    progress.current_item = None;
    progress.finish_work();
    progress.completed_files = progress.completed_files.max(progress.total_files);
    progress.cancellable = false;
    on_progress(progress);
    Ok(summary)
}

fn execute_compress_operation_with_progress(
    job: FileOperationJob,
    cancel: Arc<AtomicBool>,
    mut on_progress: impl FnMut(FileOperationProgress),
) -> Result<FileOperationSummary, FileOperationError> {
    let plan = job
        .steps
        .iter()
        .find_map(|step| match step {
            FileOperationStep::CompressArchive(plan) => Some(plan.clone()),
            _ => None,
        })
        .ok_or_else(|| FileOperationError::Failed("The compression plan is empty.".to_owned()))?;
    let mut progress = job.initial_progress();
    progress.phase = FileOperationPhase::Compressing;
    on_progress(progress.clone());

    let destination = create_zip_archive(&plan, &cancel, &mut progress, &mut on_progress)?;
    progress.phase = FileOperationPhase::Finished;
    progress.current_item = None;
    progress.finish_work();
    progress.completed_files = progress.completed_files.max(progress.total_files);
    progress.cancellable = false;
    on_progress(progress);

    Ok(FileOperationSummary {
        kind: FileOperationKind::Compress,
        destination_paths: vec![destination.clone()],
        copy_undo: FileOperationCopyUndo {
            created_files: vec![destination],
            ..FileOperationCopyUndo::default()
        },
        moved_source_paths: Vec::new(),
        moved_paths: Vec::new(),
        archive_diagnostics: None,
    })
}

fn create_zip_archive(
    plan: &ArchiveCompressionPlan,
    cancel: &AtomicBool,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
) -> Result<PathBuf, FileOperationError> {
    let (destination, file) = create_unique_zip_file(&plan.destination_base)?;
    let mut writer = zip::ZipWriter::new(file);
    let write_result = write_zip_entries(
        &mut writer,
        &plan.entries,
        &destination,
        cancel,
        progress,
        on_progress,
    );
    let result = match write_result {
        Ok(()) => writer
            .finish()
            .map_err(|error| compression_zip_error("finish", &destination, error))
            .and_then(|file| {
                file.sync_all().map_err(|error| {
                    FileOperationError::Failed(compression_operation_error(
                        "finish",
                        &destination,
                        error,
                    ))
                })
            }),
        Err(error) => {
            drop(writer);
            Err(error)
        }
    };
    if let Err(error) = result {
        if let Err(cleanup_error) = fs::remove_file(&destination)
            && cleanup_error.kind() != io::ErrorKind::NotFound
        {
            let message = match error {
                FileOperationError::Cancelled => "The compression was cancelled.".to_owned(),
                FileOperationError::Failed(message) => message,
            };
            return Err(FileOperationError::Failed(format!(
                "{message} Could not remove incomplete archive {}: {cleanup_error}",
                path_display_name(&destination),
            )));
        }
        return Err(error);
    }
    Ok(destination)
}

fn create_unique_zip_file(base: &Path) -> Result<(PathBuf, File), FileOperationError> {
    let file_name = base.file_name().and_then(OsStr::to_str).ok_or_else(|| {
        FileOperationError::Failed("The archive name is not valid Unicode.".to_owned())
    })?;
    let stem = file_name.strip_suffix(".zip").unwrap_or(file_name);
    for number in 1u64.. {
        let destination = if number == 1 {
            base.to_path_buf()
        } else {
            base.with_file_name(format!("{stem} {number}.zip"))
        };
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&destination)
        {
            Ok(file) => return Ok((destination, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => {
                return Err(FileOperationError::Failed(compression_operation_error(
                    "create",
                    &destination,
                    error,
                )));
            }
        }
    }
    unreachable!("the archive suffix counter cannot be exhausted")
}

fn write_zip_entries(
    writer: &mut zip::ZipWriter<File>,
    entries: &[ArchiveCompressionEntry],
    destination: &Path,
    cancel: &AtomicBool,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
) -> Result<(), FileOperationError> {
    let mut buffer = vec![0; COPY_BUFFER_SIZE];
    for entry in entries {
        if cancel.load(Ordering::Relaxed) {
            progress.phase = FileOperationPhase::Cancelled;
            progress.cancellable = false;
            on_progress(progress.clone());
            return Err(FileOperationError::Cancelled);
        }
        progress.current_item = Some(entry.source.clone());
        on_progress(progress.clone());
        let options = compression_zip_options(entry);
        match &entry.kind {
            ArchiveCompressionEntryKind::Directory => writer
                .add_directory(&entry.archive_name, options)
                .map_err(|error| compression_zip_error("compress", &entry.source, error))?,
            ArchiveCompressionEntryKind::Symlink { target } => writer
                .add_symlink(&entry.archive_name, target, options)
                .map_err(|error| compression_zip_error("compress", &entry.source, error))?,
            ArchiveCompressionEntryKind::File => {
                writer
                    .start_file(&entry.archive_name, options)
                    .map_err(|error| compression_zip_error("compress", &entry.source, error))?;
                let mut source = File::open(&entry.source).map_err(|error| {
                    FileOperationError::Failed(compression_operation_error(
                        "read",
                        &entry.source,
                        error,
                    ))
                })?;
                loop {
                    if cancel.load(Ordering::Relaxed) {
                        progress.phase = FileOperationPhase::Cancelled;
                        progress.cancellable = false;
                        on_progress(progress.clone());
                        return Err(FileOperationError::Cancelled);
                    }
                    let read = source.read(&mut buffer).map_err(|error| {
                        FileOperationError::Failed(compression_operation_error(
                            "read",
                            &entry.source,
                            error,
                        ))
                    })?;
                    if read == 0 {
                        break;
                    }
                    writer.write_all(&buffer[..read]).map_err(|error| {
                        FileOperationError::Failed(compression_operation_error(
                            "write",
                            destination,
                            error,
                        ))
                    })?;
                    progress.add_copied_bytes(read as u64);
                    on_progress(progress.clone());
                }
            }
        }
        progress.completed_files = progress.completed_files.saturating_add(1);
        on_progress(progress.clone());
    }
    Ok(())
}

fn compression_zip_options(entry: &ArchiveCompressionEntry) -> zip::write::SimpleFileOptions {
    let mut options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated)
        .large_file(entry.size >= u32::MAX as u64)
        .unix_permissions(entry.permissions);
    if let Some(modified) = entry.modified {
        let modified = time::OffsetDateTime::from(modified);
        if let Ok(modified) = zip::DateTime::try_from(time::PrimitiveDateTime::new(
            modified.date(),
            modified.time(),
        )) {
            options = options.last_modified_time(modified);
        }
    }
    options
}

fn compression_zip_error(
    action: &str,
    path: &Path,
    error: zip::result::ZipError,
) -> FileOperationError {
    FileOperationError::Failed(format!(
        "Could not {action} {}: {error}",
        path_display_name(path)
    ))
}

pub(super) fn execute_file_operation_with_progress(
    job: FileOperationJob,
    conflict_choice: ConflictChoice,
    cancel: Arc<AtomicBool>,
    terminate: Arc<AtomicBool>,
    on_progress: impl FnMut(FileOperationProgress),
) -> Result<FileOperationSummary, FileOperationError> {
    execute_scheduled_operation(
        job,
        conflict_choice,
        cancel,
        terminate,
        &super::transfers::Pause::default(),
        on_progress,
    )
}

pub(super) fn execute_scheduled_operation(
    job: FileOperationJob,
    conflict_choice: ConflictChoice,
    cancel: Arc<AtomicBool>,
    terminate: Arc<AtomicBool>,
    pause: &super::transfers::Pause,
    mut publish: impl FnMut(FileOperationProgress),
) -> Result<FileOperationSummary, FileOperationError> {
    let worker = pause.enter();
    let mut on_progress = |progress: FileOperationProgress| {
        if progress.cancellable && progress.phase != FileOperationPhase::Finalizing {
            worker.checkpoint();
        }
        publish(progress);
    };
    let mut changed_paths = Vec::new();
    for root in &job.roots {
        changed_paths.push(root.destination.clone());
        if job.kind == FileOperationKind::Move {
            changed_paths.push(root.source.clone());
        }
    }
    for step in &job.steps {
        if let FileOperationStep::CompressArchive(plan) = step {
            changed_paths.push(plan.destination_base.clone());
        }
    }
    let _cache_invalidation =
        crate::explorer::remote_directory_cache::DirectoryMutation::new(changed_paths);
    if job.kind == FileOperationKind::Compress {
        return execute_compress_operation_with_progress(job, cancel, on_progress);
    }
    if job.kind != FileOperationKind::Extract {
        return execute_copy_move_operation_with_progress(
            &worker,
            job,
            conflict_choice,
            cancel,
            terminate,
            on_progress,
        );
    }

    let operation_diagnostics = job.archive_diagnostics.clone();
    let archive_timings_enabled = crate::debug_options::archive_timings_enabled();
    let archive_count = if job.kind == FileOperationKind::Extract && archive_timings_enabled {
        job.steps
            .iter()
            .filter(|step| matches!(step, FileOperationStep::ExtractArchive { .. }))
            .count()
    } else {
        0
    };
    let mut total_timing = (job.kind == FileOperationKind::Extract).then(|| {
        crate::debug_options::ArchiveTiming::start(
            "execute.total",
            format_args!("archives={archive_count}"),
        )
    });
    let mut operated_destinations = HashSet::new();
    let copy_options = copy_options_for_operation(job.copy_verify);
    let mut progress = job.initial_progress();
    on_progress(progress.clone());

    for step in &job.steps {
        if cancel.load(Ordering::Relaxed) {
            progress.phase = FileOperationPhase::Cancelled;
            progress.cancellable = false;
            on_progress(progress);
            if let Some(timing) = total_timing.as_mut() {
                timing.cancelled();
            }
            if let Some(diagnostics) = &operation_diagnostics {
                diagnostics.finish("cancelled");
            }
            return Err(FileOperationError::Cancelled);
        }

        match step {
            FileOperationStep::CreateDirectory(path) => {
                progress.phase = FileOperationPhase::Preparing;
                progress.current_item = Some(path.clone());
                on_progress(progress.clone());
                fs::create_dir(path).map_err(|error| operation_error("create", path, error))?;
            }
            FileOperationStep::CopyFile {
                source,
                destination,
                conflict,
                engine,
            } => {
                if *conflict && conflict_choice == ConflictChoice::Skip {
                    continue;
                }
                progress.phase = FileOperationPhase::Copying;
                progress.current_item = Some(source.clone());
                on_progress(progress.clone());
                copy_source_file_with_progress(
                    source,
                    destination,
                    &cancel,
                    &mut progress,
                    &mut on_progress,
                    *engine,
                    copy_options,
                )
                .map_err(|error| operation_error("copy", source, error))?;
                operated_destinations.insert(destination.clone());
            }
            FileOperationStep::MoveFile {
                source,
                destination,
                conflict,
                copy_engine,
            } => {
                if *conflict && conflict_choice == ConflictChoice::Skip {
                    continue;
                }
                if *conflict {
                    progress.phase = FileOperationPhase::Copying;
                    progress.current_item = Some(source.clone());
                    on_progress(progress.clone());
                    copy_source_file_with_progress(
                        source,
                        destination,
                        &cancel,
                        &mut progress,
                        &mut on_progress,
                        *copy_engine,
                        copy_options,
                    )
                    .map_err(|error| operation_error("move", source, error))?;
                    remove_source(source)
                        .map_err(|error| operation_error("remove", source, error))?;
                } else {
                    progress.phase = FileOperationPhase::Moving;
                    progress.current_item = Some(source.clone());
                    on_progress(progress.clone());
                    move_source_file_with_progress(
                        source,
                        destination,
                        &cancel,
                        &mut progress,
                        &mut on_progress,
                        *copy_engine,
                        copy_options,
                    )
                    .map_err(|error| operation_error("move", source, error))?;
                }
                operated_destinations.insert(destination.clone());
            }
            FileOperationStep::CreateLink { .. } => {}
            FileOperationStep::ExtractArchive {
                archive,
                destination,
                plan,
                diagnostics,
            } => {
                progress.phase = FileOperationPhase::Extracting;
                on_progress(progress.clone());
                let backend = archive_timings_enabled
                    .then(|| archive_extract_backend(archive))
                    .unwrap_or_default();
                let mut extract_timing = crate::debug_options::ArchiveTiming::start(
                    "execute.extract",
                    format_args!("archive={archive:?} backend={backend}"),
                );
                let sampler = diagnostics.as_ref().map(ArchiveHandle::sampler);
                if let Some(diagnostics) = diagnostics {
                    let conflicts =
                        plan.entries.iter().filter(|entry| entry.conflict).count() as u64;
                    match conflict_choice {
                        ConflictChoice::Replace => {
                            diagnostics
                                .metrics()
                                .entries_replaced
                                .fetch_add(conflicts, Ordering::Relaxed);
                        }
                        ConflictChoice::Skip => {
                            diagnostics
                                .metrics()
                                .entries_skipped
                                .fetch_add(conflicts, Ordering::Relaxed);
                        }
                    }
                }
                let diagnostic_metrics =
                    diagnostics.as_ref().map(|handle| handle.metrics().clone());
                let mut last_progress_publish = Instant::now();
                let mut last_published_completed = progress.completed_files;
                let mut last_published_bytes = progress.copied_bytes;
                let mut diagnostic_progress = |progress: FileOperationProgress| {
                    let skipped_item_completed = progress.completed_files
                        > last_published_completed
                        && progress.copied_bytes == last_published_bytes;
                    if !skipped_item_completed
                        && last_progress_publish.elapsed() < ARCHIVE_PROGRESS_PUBLISH_INTERVAL
                    {
                        return;
                    }
                    let publish_started = Instant::now();
                    last_published_completed = progress.completed_files;
                    last_published_bytes = progress.copied_bytes;
                    on_progress(progress);
                    last_progress_publish = Instant::now();
                    if let Some(metrics) = &diagnostic_metrics {
                        metrics.progress_callbacks.fetch_add(1, Ordering::Relaxed);
                    }
                    if let Some(diagnostics) = diagnostics {
                        diagnostics.phase("progress_publication", publish_started.elapsed());
                    }
                };
                let result = extract_archive_with_entry_progress(
                    archive,
                    destination,
                    plan,
                    conflict_choice,
                    &cancel,
                    &mut progress,
                    &mut diagnostic_progress,
                    diagnostics.as_ref(),
                );
                on_progress(progress.clone());
                if let Some(metrics) = &diagnostic_metrics {
                    metrics.progress_callbacks.fetch_add(1, Ordering::Relaxed);
                }
                let outcome = match &result {
                    Ok(()) => "ok",
                    Err(FileOperationError::Cancelled) => "cancelled",
                    Err(FileOperationError::Failed(_)) => "error",
                };
                if let (Some(diagnostics), Some(sampler)) = (diagnostics, sampler) {
                    diagnostics.finish(outcome, sampler.finish());
                }
                match &result {
                    Ok(()) => extract_timing.ok(),
                    Err(FileOperationError::Cancelled) => {
                        extract_timing.cancelled();
                        if let Some(timing) = total_timing.as_mut() {
                            timing.cancelled();
                        }
                    }
                    Err(FileOperationError::Failed(_)) => {}
                }
                drop(extract_timing);
                if result.is_err() {
                    if let Some(diagnostics) = &operation_diagnostics {
                        diagnostics.finish(outcome);
                    }
                }
                result?;
                operated_destinations.insert(destination.clone());
            }
            FileOperationStep::CompressArchive(_) => {}
            FileOperationStep::RemoveEmptyDirectory(path) => {
                progress.phase = FileOperationPhase::Removing;
                progress.current_item = Some(path.clone());
                on_progress(progress.clone());
                remove_empty_directory(path)
                    .map_err(|error| operation_error("remove", path, error))?;
            }
        }
    }

    let mut finalize_timing = (job.kind == FileOperationKind::Extract).then(|| {
        crate::debug_options::ArchiveTiming::start(
            "execute.finalize",
            format_args!("archives={archive_count}"),
        )
    });
    let mut summary = FileOperationSummary::default();
    summary.kind = job.kind;
    summary.archive_diagnostics = operation_diagnostics;
    for root in &job.roots {
        let destination_operated = operated_destinations.contains(&root.destination);
        if job.kind == FileOperationKind::Extract {
            if root.destination.exists() {
                summary.destination_paths.push(root.destination.clone());
            }
        } else if root.source_is_dir {
            if destination_operated || root.destination.exists() {
                summary.destination_paths.push(root.destination.clone());
            }
        } else if destination_operated {
            summary.destination_paths.push(root.destination.clone());
        }

        if job.kind == FileOperationKind::Move && destination_operated {
            summary.moved_source_paths.push(root.source.clone());
            summary.moved_paths.push(FileOperationMove {
                source: root.source.clone(),
                destination: root.destination.clone(),
            });
        } else if job.kind == FileOperationKind::Move && !root.source.exists() {
            summary.moved_source_paths.push(root.source.clone());
            if root.destination.exists() {
                summary.moved_paths.push(FileOperationMove {
                    source: root.source.clone(),
                    destination: root.destination.clone(),
                });
            }
        }
    }

    progress.phase = FileOperationPhase::Finished;
    progress.current_item = None;
    progress.finish_work();
    progress.completed_files = progress.completed_files.max(progress.total_files);
    progress.cancellable = false;
    on_progress(progress);

    if let Some(timing) = finalize_timing.as_mut() {
        timing.ok();
    }
    if let Some(timing) = total_timing.as_mut() {
        timing.ok();
    }
    Ok(summary)
}

fn archive_extract_backend(archive: &Path) -> &'static str {
    if archive_is_rar(archive) {
        "rar"
    } else if archive_is_7z(archive) {
        "7z"
    } else if archive_is_ar(archive) {
        "ar"
    } else if archive_supports_filtered_extract(archive)
        || archive_is_single_file_compression(archive)
    {
        "decompress-filtered"
    } else {
        "decompress"
    }
}

struct DecompressDiagnosticsObserver {
    diagnostics: ArchiveHandle,
    entry_started: std::sync::Mutex<HashMap<PathBuf, Instant>>,
}

impl DecompressDiagnosticsObserver {
    fn new(diagnostics: ArchiveHandle) -> Self {
        Self {
            diagnostics,
            entry_started: std::sync::Mutex::new(HashMap::new()),
        }
    }
}

impl decompress::Observer for DecompressDiagnosticsObserver {
    fn observe(&self, event: decompress::ObserveEvent<'_>) {
        let diagnostics_started = Instant::now();
        let metrics = self.diagnostics.metrics();
        metrics.observer_callbacks.fetch_add(1, Ordering::Relaxed);
        match event {
            decompress::ObserveEvent::BackendInit => {}
            decompress::ObserveEvent::EntryStart { path, is_directory } => {
                self.entry_started
                    .lock()
                    .expect("archive entry diagnostics")
                    .insert(path.to_path_buf(), Instant::now());
                if is_directory {
                    metrics.directories.fetch_add(1, Ordering::Relaxed);
                } else {
                    metrics.files.fetch_add(1, Ordering::Relaxed);
                }
            }
            decompress::ObserveEvent::EntryComplete {
                path,
                bytes,
                is_directory,
            } => {
                let elapsed = self
                    .entry_started
                    .lock()
                    .expect("archive entry diagnostics")
                    .remove(path)
                    .map_or(Duration::ZERO, |started| started.elapsed());
                metrics.entries_completed.fetch_add(1, Ordering::Relaxed);
                if !is_directory {
                    metrics
                        .logical_output_bytes
                        .fetch_add(bytes, Ordering::Relaxed);
                    metrics.decoded_bytes.fetch_add(bytes, Ordering::Relaxed);
                    if bytes == 0 {
                        metrics.zero_byte_files.fetch_add(1, Ordering::Relaxed);
                    }
                }
                self.diagnostics.record_entry(path, bytes, elapsed, "ok");
            }
            decompress::ObserveEvent::DirectoryCreate => {
                metrics.directory_creates.fetch_add(1, Ordering::Relaxed);
            }
            decompress::ObserveEvent::FileCreate => {
                metrics.file_creates.fetch_add(1, Ordering::Relaxed);
            }
            decompress::ObserveEvent::MetadataOperation => {
                metrics.metadata_operations.fetch_add(1, Ordering::Relaxed);
            }
            decompress::ObserveEvent::OutputWrite { bytes, elapsed } => {
                metrics
                    .output_bytes_written
                    .fetch_add(bytes, Ordering::Relaxed);
                self.diagnostics.phase("entry_copy", elapsed);
            }
            decompress::ObserveEvent::Flush => {
                metrics.flushes.fetch_add(1, Ordering::Relaxed);
            }
        }
        metrics.diagnostics_nanos.fetch_add(
            diagnostics_started
                .elapsed()
                .as_nanos()
                .min(u64::MAX as u128) as u64,
            Ordering::Relaxed,
        );
    }
}

fn record_completed_entry(
    diagnostics: &ArchiveHandle,
    entry: &ArchiveExtractEntry,
    bytes: u64,
    elapsed: Duration,
    outcome: &'static str,
) {
    let diagnostics_started = Instant::now();
    let metrics = diagnostics.metrics();
    metrics.entries_completed.fetch_add(1, Ordering::Relaxed);
    metrics.files.fetch_add(1, Ordering::Relaxed);
    metrics
        .logical_output_bytes
        .fetch_add(bytes, Ordering::Relaxed);
    metrics.decoded_bytes.fetch_add(bytes, Ordering::Relaxed);
    metrics
        .output_bytes_written
        .fetch_add(bytes, Ordering::Relaxed);
    if bytes == 0 {
        metrics.zero_byte_files.fetch_add(1, Ordering::Relaxed);
    }
    diagnostics.record_entry_with_phase("entry_copy", &entry.display_path, bytes, elapsed, outcome);
    metrics.diagnostics_nanos.fetch_add(
        diagnostics_started
            .elapsed()
            .as_nanos()
            .min(u64::MAX as u128) as u64,
        Ordering::Relaxed,
    );
}

fn extract_archive_with_entry_progress(
    archive: &Path,
    destination: &Path,
    plan: &ArchiveExtractPlan,
    conflict_choice: ConflictChoice,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    diagnostics: Option<&ArchiveHandle>,
) -> Result<(), FileOperationError> {
    if archive_is_rar(archive) {
        extract_rar_archive_with_entry_progress(
            archive,
            destination,
            plan,
            conflict_choice,
            cancel,
            progress,
            on_progress,
            diagnostics,
        )?;
    } else if archive_is_7z(archive) {
        extract_7z_archive_with_entry_progress(
            archive,
            destination,
            plan,
            conflict_choice,
            cancel,
            progress,
            on_progress,
            diagnostics,
        )?;
    } else if archive_is_ar(archive) {
        extract_ar_archive_with_entry_progress(
            archive,
            destination,
            plan,
            conflict_choice,
            cancel,
            progress,
            on_progress,
            diagnostics,
        )?;
    } else if archive_supports_filtered_extract(archive)
        || archive_is_single_file_compression(archive)
    {
        let entry_details = plan
            .by_destination
            .iter()
            .map(|(destination, index)| {
                let entry = &plan.entries[*index];
                (
                    destination.clone(),
                    (*index, entry.byte_weight, entry.conflict),
                )
            })
            .collect::<HashMap<_, _>>();

        let cancel_filter = cancel.clone();
        let (tx, rx) = std::sync::mpsc::channel();

        if let Some(entry) = plan.entries.first() {
            progress.current_item = Some(entry.display_path.clone());
            on_progress(progress.clone());
        }

        let archive_buf = archive.to_path_buf();
        let destination_buf = destination.to_path_buf();

        let diagnostics = diagnostics.cloned();
        let handle = std::thread::spawn(move || {
            let observer = diagnostics.map(|handle| {
                Arc::new(DecompressDiagnosticsObserver::new(handle))
                    as Arc<dyn decompress::Observer>
            });
            let mut builder = decompress::ExtractOptsBuilder::default().filter(move |path| {
                if cancel_filter.load(Ordering::Relaxed) {
                    return false;
                }

                let Some((index, _weight, conflict)) = entry_details.get(path) else {
                    return false;
                };
                let allowed = !conflict || conflict_choice == ConflictChoice::Replace;
                if allowed {
                    let _ = tx.send(*index);
                }
                allowed
            });
            if let Some(observer) = observer {
                builder = builder.observer(observer);
            }
            builder = builder.collect_output_paths(false);
            let opts = builder.build().map_err(|error| {
                FileOperationError::Failed(format!("Could not prepare extraction: {error}"))
            })?;

            decompress::decompress(&archive_buf, &destination_buf, &opts).map_err(|error| {
                FileOperationError::Failed(format_path_error(
                    "extract",
                    &archive_buf,
                    io::Error::other(error.to_string()),
                ))
            })?;

            Ok::<(), FileOperationError>(())
        });

        while let Ok(index) = rx.recv() {
            let entry = &plan.entries[index];
            progress.current_item = Some(entry.display_path.clone());
            progress.add_copied_bytes(entry.byte_weight);
            progress.completed_files = progress.completed_files.saturating_add(1);
            on_progress(progress.clone());
        }

        handle
            .join()
            .map_err(|_| FileOperationError::Failed("Extraction thread panicked".to_owned()))??;
    } else {
        if let Some(entry) = plan.entries.first() {
            progress.current_item = Some(entry.display_path.clone());
            on_progress(progress.clone());
        }

        let entry_details = plan
            .by_destination
            .iter()
            .map(|(destination, index)| (destination.clone(), plan.entries[*index].conflict))
            .collect::<HashMap<_, _>>();
        let cancel_filter = cancel.clone();
        let mut builder = decompress::ExtractOptsBuilder::default().filter(move |path| {
            if cancel_filter.load(Ordering::Relaxed) {
                return false;
            }
            entry_details
                .get(path)
                .is_some_and(|conflict| conflict_choice == ConflictChoice::Replace || !conflict)
        });
        if let Some(diagnostics) = diagnostics {
            builder = builder.observer(Arc::new(DecompressDiagnosticsObserver::new(
                diagnostics.clone(),
            )));
        }
        builder = builder.collect_output_paths(false);
        let opts = builder.build().map_err(|error| {
            FileOperationError::Failed(format!("Could not prepare extraction: {error}"))
        })?;

        decompress::decompress(archive, destination, &opts).map_err(|error| {
            FileOperationError::Failed(format_path_error(
                "extract",
                archive,
                io::Error::other(error.to_string()),
            ))
        })?;

        progress.completed_files = progress
            .completed_files
            .saturating_add(plan.entries.len().max(1));
        progress.add_copied_bytes(archive_entry_byte_total(&plan.entries));
        on_progress(progress.clone());
    }

    Ok(())
}

fn extract_7z_archive_with_entry_progress(
    archive: &Path,
    _destination: &Path,
    plan: &ArchiveExtractPlan,
    conflict_choice: ConflictChoice,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    diagnostics: Option<&ArchiveHandle>,
) -> Result<(), FileOperationError> {
    let file = File::open(archive).map_err(|error| operation_error("open", archive, error))?;
    if let Some(diagnostics) = diagnostics {
        extract_7z_archive_from_reader(
            archive,
            CountingReader::new(file, Some(diagnostics)),
            plan,
            conflict_choice,
            cancel,
            progress,
            on_progress,
            Some(diagnostics),
        )
    } else {
        extract_7z_archive_from_reader(
            archive,
            file,
            plan,
            conflict_choice,
            cancel,
            progress,
            on_progress,
            None,
        )
    }
}

fn extract_7z_archive_from_reader(
    archive: &Path,
    file: impl Read + std::io::Seek,
    plan: &ArchiveExtractPlan,
    conflict_choice: ConflictChoice,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    diagnostics: Option<&ArchiveHandle>,
) -> Result<(), FileOperationError> {
    let mut reader = sevenz_rust2::ArchiveReader::new(file, sevenz_rust2::Password::empty())
        .map_err(|error| {
            operation_error("extract", archive, io::Error::other(error.to_string()))
        })?;

    let mut prepared_parents = HashSet::new();
    reader
        .for_each_entries(|entry, reader| {
            if cancel.load(Ordering::Relaxed) {
                return Ok(false);
            }

            let display_path = sanitized_archive_entry_path(Path::new(entry.name()));
            let lookup_started = Instant::now();
            let Some(planned_entry) = plan.entry_by_display_path(&display_path) else {
                return Ok(true);
            };
            if let Some(diagnostics) = diagnostics {
                diagnostics.phase("lookup", lookup_started.elapsed());
            }

            progress.current_item = Some(planned_entry.display_path.clone());
            on_progress(progress.clone());

            if planned_entry.conflict && conflict_choice == ConflictChoice::Skip {
                progress.completed_files = progress.completed_files.saturating_add(1);
                on_progress(progress.clone());
                return Ok(true);
            }

            if let Some(parent) = planned_entry.destination.parent() {
                if prepared_parents.insert(parent.to_path_buf()) {
                    let directory_started = Instant::now();
                    fs::create_dir_all(parent).map_err(|error| {
                        sevenz_rust2::Error::Io(error, "Could not create directory".into())
                    })?;
                    if let Some(diagnostics) = diagnostics {
                        diagnostics
                            .metrics()
                            .directory_creates
                            .fetch_add(1, Ordering::Relaxed);
                        diagnostics.phase("directory_create", directory_started.elapsed());
                    }
                }
            }

            if !entry.is_directory() {
                let entry_started = Instant::now();
                let file_create_started = Instant::now();
                let mut output = File::create(&planned_entry.destination).map_err(|error| {
                    sevenz_rust2::Error::Io(error, "Could not create file".into())
                })?;
                if let Some(diagnostics) = diagnostics {
                    diagnostics
                        .metrics()
                        .file_creates
                        .fetch_add(1, Ordering::Relaxed);
                    diagnostics.phase("file_create", file_create_started.elapsed());
                }
                let bytes = io::copy(reader, &mut output).map_err(|error| {
                    sevenz_rust2::Error::Io(error, "Could not extract file".into())
                })?;
                if let Some(diagnostics) = diagnostics {
                    record_completed_entry(
                        diagnostics,
                        planned_entry,
                        bytes,
                        entry_started.elapsed(),
                        "ok",
                    );
                }
                progress.add_copied_bytes(planned_entry.byte_weight);
            }

            progress.completed_files = progress.completed_files.saturating_add(1);
            on_progress(progress.clone());

            Ok(true)
        })
        .map_err(|error| {
            operation_error("extract", archive, io::Error::other(error.to_string()))
        })?;

    if cancel.load(Ordering::Relaxed) {
        return Err(FileOperationError::Cancelled);
    }

    Ok(())
}

fn extract_ar_archive_with_entry_progress(
    archive: &Path,
    _destination: &Path,
    plan: &ArchiveExtractPlan,
    conflict_choice: ConflictChoice,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    diagnostics: Option<&ArchiveHandle>,
) -> Result<(), FileOperationError> {
    let file = File::open(archive).map_err(|error| operation_error("read", archive, error))?;
    if let Some(diagnostics) = diagnostics {
        extract_ar_archive_from_reader(
            archive,
            CountingReader::new(file, Some(diagnostics)),
            plan,
            conflict_choice,
            cancel,
            progress,
            on_progress,
            Some(diagnostics),
        )
    } else {
        extract_ar_archive_from_reader(
            archive,
            file,
            plan,
            conflict_choice,
            cancel,
            progress,
            on_progress,
            None,
        )
    }
}

fn extract_ar_archive_from_reader(
    archive: &Path,
    file: impl Read,
    plan: &ArchiveExtractPlan,
    conflict_choice: ConflictChoice,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    diagnostics: Option<&ArchiveHandle>,
) -> Result<(), FileOperationError> {
    let mut reader = ar::Archive::new(file);
    let mut prepared_parents = HashSet::new();

    while let Some(entry) = reader.next_entry() {
        if cancel.load(Ordering::Relaxed) {
            return Err(FileOperationError::Cancelled);
        }
        let mut archive_entry =
            entry.map_err(|error| operation_error("extract", archive, error))?;
        let entry_name = String::from_utf8_lossy(archive_entry.header().identifier());
        let display_path = sanitized_archive_entry_path(Path::new(entry_name.as_ref()));
        let lookup_started = Instant::now();
        let Some(planned_entry) = plan.entry_by_display_path(&display_path) else {
            continue;
        };
        if let Some(diagnostics) = diagnostics {
            diagnostics.phase("lookup", lookup_started.elapsed());
        }

        progress.current_item = Some(planned_entry.display_path.clone());
        on_progress(progress.clone());

        if planned_entry.conflict && conflict_choice == ConflictChoice::Skip {
            progress.completed_files = progress.completed_files.saturating_add(1);
            on_progress(progress.clone());
            continue;
        }

        if let Some(parent) = planned_entry.destination.parent() {
            if prepared_parents.insert(parent.to_path_buf()) {
                let directory_started = Instant::now();
                fs::create_dir_all(parent)
                    .map_err(|error| operation_error("create", parent, error))?;
                if let Some(diagnostics) = diagnostics {
                    diagnostics
                        .metrics()
                        .directory_creates
                        .fetch_add(1, Ordering::Relaxed);
                    diagnostics.phase("directory_create", directory_started.elapsed());
                }
            }
        }
        let file_create_started = Instant::now();
        let mut output = File::create(&planned_entry.destination)
            .map_err(|error| operation_error("extract", &planned_entry.destination, error))?;
        if let Some(diagnostics) = diagnostics {
            diagnostics
                .metrics()
                .file_creates
                .fetch_add(1, Ordering::Relaxed);
            diagnostics.phase("file_create", file_create_started.elapsed());
        }
        let entry_started = Instant::now();
        let bytes = io::copy(&mut archive_entry, &mut output)
            .map_err(|error| operation_error("extract", &planned_entry.destination, error))?;
        if let Some(diagnostics) = diagnostics {
            record_completed_entry(
                diagnostics,
                planned_entry,
                bytes,
                entry_started.elapsed(),
                "ok",
            );
        }
        progress.add_copied_bytes(planned_entry.byte_weight);
        progress.completed_files = progress.completed_files.saturating_add(1);
        on_progress(progress.clone());
    }

    Ok(())
}

fn extract_rar_archive_with_entry_progress(
    archive: &Path,
    destination: &Path,
    plan: &ArchiveExtractPlan,
    conflict_choice: ConflictChoice,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    diagnostics: Option<&ArchiveHandle>,
) -> Result<(), FileOperationError> {
    let temp_directory = temp_extract_directory_for(destination)
        .map_err(|error| operation_error("create", destination, error))?;
    fs::create_dir_all(&temp_directory)
        .map_err(|error| operation_error("create", &temp_directory, error))?;

    let result = extract_rar_archive_to_temp(
        archive,
        &temp_directory,
        plan,
        conflict_choice,
        cancel,
        progress,
        on_progress,
        diagnostics,
    );

    let cleanup_started = Instant::now();
    let cleanup = fs::remove_dir_all(&temp_directory);
    if let Some(diagnostics) = diagnostics {
        diagnostics.phase("rar_cleanup", cleanup_started.elapsed());
    }
    match (result, cleanup) {
        (Ok(()), Ok(())) => Ok(()),
        (Ok(()), Err(error)) => Err(operation_error("remove", &temp_directory, error)),
        (Err(error), _) => Err(error),
    }
}

fn extract_rar_archive_to_temp(
    archive: &Path,
    temp_directory: &Path,
    plan: &ArchiveExtractPlan,
    conflict_choice: ConflictChoice,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    diagnostics: Option<&ArchiveHandle>,
) -> Result<(), FileOperationError> {
    let extract_error = |error: unrar::error::UnrarError| {
        FileOperationError::Failed(format!(
            "Could not extract {}: {error}",
            path_display_name(archive)
        ))
    };
    let mut reader = unrar::Archive::new(archive)
        .open_for_processing()
        .map_err(extract_error)?;
    // Each file is merged before reading the next header. Never use a raw
    // member name as an extraction destination.
    let staging_path = temp_directory.join("entry");
    while let Some(member) = reader.read_header().map_err(extract_error)? {
        let entry_started = Instant::now();
        if cancel.load(Ordering::Relaxed) {
            return Err(FileOperationError::Cancelled);
        }
        let display_path = sanitized_archive_entry_path(&member.entry().filename);
        let Some(planned_entry) = plan.entry_by_display_path(&display_path) else {
            reader = member.skip().map_err(extract_error)?;
            continue;
        };
        progress.current_item = Some(planned_entry.display_path.clone());
        on_progress(progress.clone());
        if planned_entry.conflict && conflict_choice == ConflictChoice::Skip {
            reader = member.skip().map_err(extract_error)?;
            progress.completed_files = progress.completed_files.saturating_add(1);
            on_progress(progress.clone());
            continue;
        }
        let is_directory = member.entry().is_directory();
        reader = if is_directory {
            member.skip()
        } else {
            member.extract_to(&staging_path)
        }
        .map_err(extract_error)?;
        if let Some(diagnostics) = diagnostics {
            diagnostics.phase("rar_temp_extract", entry_started.elapsed());
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(FileOperationError::Cancelled);
        }
        let merge_started = Instant::now();
        merge_temp_extract_output(&staging_path, &planned_entry.destination, is_directory)?;
        if let Some(diagnostics) = diagnostics {
            let size = fs::metadata(&planned_entry.destination)
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            record_completed_entry(
                diagnostics,
                planned_entry,
                size,
                entry_started.elapsed(),
                "ok",
            );
            diagnostics.phase("rar_merge", merge_started.elapsed());
        }
        progress.add_copied_bytes(planned_entry.byte_weight);
        progress.completed_files = progress.completed_files.saturating_add(1);
        on_progress(progress.clone());
    }

    Ok(())
}

fn rar_entries(
    archive: &Path,
) -> Result<impl Iterator<Item = Result<unrar::FileHeader, String>> + '_, String> {
    let list_error = move |error: unrar::error::UnrarError| {
        format!(
            "Could not list RAR archive {}: {error}",
            path_display_name(archive)
        )
    };
    let reader = unrar::Archive::new(archive)
        .open_for_listing()
        .map_err(list_error)?;
    Ok(reader.map(move |entry| entry.map_err(list_error)))
}

fn archive_listing(archive: &Path) -> Result<decompress::Listing, String> {
    if archive_is_rar(archive) {
        let entries = rar_entries(archive)?
            .map(|entry| entry.map(|header| header.filename))
            .collect::<Result<_, _>>()?;
        Ok(decompress::Listing { id: "rar", entries })
    } else if archive_is_7z(archive) {
        let file = File::open(archive)
            .map_err(|error| format!("Could not open {}: {error}", path_display_name(archive)))?;
        let mut reader = sevenz_rust2::ArchiveReader::new(file, sevenz_rust2::Password::empty())
            .map_err(|error| {
                format!(
                    "Could not read 7z archive {}: {error}",
                    path_display_name(archive)
                )
            })?;
        let mut entries = Vec::new();
        reader
            .for_each_entries(|entry, _| {
                entries.push(PathBuf::from(entry.name()));
                Ok(true)
            })
            .map_err(|error| {
                format!(
                    "Could not list 7z archive {}: {error}",
                    path_display_name(archive)
                )
            })?;
        Ok(decompress::Listing { id: "7z", entries })
    } else {
        let opts = default_extract_opts()?;
        decompress::list(archive, &opts)
            .map_err(|error| format!("Could not list {}: {error}", path_display_name(archive)))
    }
}

fn archive_is_7z(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .map(|name| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".7z") && name.len() > ".7z".len()
        })
        .unwrap_or(false)
}

fn default_extract_opts() -> Result<decompress::ExtractOpts, String> {
    decompress::ExtractOptsBuilder::default()
        .build()
        .map_err(|error| format!("Could not prepare extraction: {error}"))
}

fn sanitized_entries_from_listing(entries: &[PathBuf]) -> Vec<PathBuf> {
    let mut sanitized_entries = Vec::with_capacity(entries.len());
    let mut seen = HashSet::with_capacity(entries.len());
    for entry in entries {
        let relative = sanitized_archive_entry_path(entry);
        if archive_sanitized_entry_should_extract(&relative) && seen.insert(relative.clone()) {
            sanitized_entries.push(relative);
        }
    }
    sanitized_entries
}

fn top_level_entries_from_sanitized(entries: &[PathBuf]) -> Vec<PathBuf> {
    let mut top_level_entries = Vec::with_capacity(entries.len().min(16));
    let mut seen = HashSet::new();
    for entry in entries {
        let Some(top_level) = top_level_archive_component_from_sanitized(entry) else {
            continue;
        };
        if seen.insert(top_level.clone()) {
            top_level_entries.push(top_level);
        }
    }

    top_level_entries
}

#[cfg(test)]
fn planned_output_paths_from_listing(entries: &[String], destination: &Path) -> Vec<PathBuf> {
    let entries = entries.iter().map(PathBuf::from).collect::<Vec<_>>();
    planned_extract_entries_from_sanitized(&sanitized_entries_from_listing(&entries), destination)
        .into_iter()
        .map(|entry| entry.destination)
        .collect()
}

#[cfg(test)]
fn top_level_entries_from_listing(entries: &[String]) -> Vec<PathBuf> {
    let entries = entries.iter().map(PathBuf::from).collect::<Vec<_>>();
    top_level_entries_from_sanitized(&sanitized_entries_from_listing(&entries))
}

fn planned_extract_entries_from_sanitized(
    entries: &[PathBuf],
    destination: &Path,
) -> Vec<ArchiveExtractEntry> {
    entries
        .iter()
        .map(|relative| ArchiveExtractEntry {
            display_path: relative.clone(),
            destination: destination.join(relative),
            conflict: false,
            byte_weight: 0,
        })
        .collect()
}

fn assign_archive_entry_byte_weights(entries: &mut [ArchiveExtractEntry], archive_size: u64) {
    let entry_count = entries.len() as u64;
    if entry_count == 0 {
        return;
    }

    let base_weight = archive_size / entry_count;
    let mut remainder = archive_size % entry_count;
    for entry in entries {
        entry.byte_weight = base_weight + u64::from(remainder > 0);
        remainder = remainder.saturating_sub(1);
    }
}

fn archive_entry_byte_total(entries: &[ArchiveExtractEntry]) -> u64 {
    entries
        .iter()
        .map(|entry| entry.byte_weight)
        .fold(0_u64, u64::saturating_add)
}

fn archive_extract_destination(
    archive: &Path,
    destination: &Path,
    top_level_entries: &[PathBuf],
) -> Result<PathBuf, String> {
    if top_level_entries.len() == 1 {
        return Ok(destination.to_path_buf());
    }

    let name = archive_extract_root_name(archive)?;
    Ok(destination.join(name))
}

fn archive_output_roots(destination: &Path, top_level_entries: &[PathBuf]) -> Vec<PathBuf> {
    if top_level_entries.len() > 1 {
        return vec![destination.to_path_buf()];
    }

    top_level_entries
        .iter()
        .map(|entry| destination.join(entry))
        .collect()
}

fn archive_extract_root_name(archive: &Path) -> Result<OsString, String> {
    let file_name = archive
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or_else(|| format!("{} cannot be extracted.", path_display_name(archive)))?;
    let lower = file_name.to_ascii_lowercase();

    for extension in COMPOUND_ARCHIVE_EXTENSIONS {
        let suffix = format!(".{extension}");
        if lower.ends_with(&suffix) && file_name.len() > suffix.len() {
            return Ok(OsString::from(&file_name[..file_name.len() - suffix.len()]));
        }
    }

    for extension in SIMPLE_ARCHIVE_EXTENSIONS {
        let suffix = format!(".{extension}");
        if lower.ends_with(&suffix) && file_name.len() > suffix.len() {
            return Ok(OsString::from(&file_name[..file_name.len() - suffix.len()]));
        }
    }

    archive
        .file_stem()
        .map(OsStr::to_os_string)
        .ok_or_else(|| format!("{} cannot be extracted.", path_display_name(archive)))
}

fn archive_name_has_supported_extension(file_name: &str) -> bool {
    let lower = file_name.to_ascii_lowercase();
    COMPOUND_ARCHIVE_EXTENSIONS
        .iter()
        .chain(SIMPLE_ARCHIVE_EXTENSIONS.iter())
        .any(|extension| {
            let suffix = format!(".{extension}");
            lower.ends_with(&suffix) && file_name.len() > suffix.len()
        })
}

fn archive_is_single_file_compression(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .map(|name| {
            let lower = name.to_ascii_lowercase();
            ["gz", "bz", "bz2", "xz", "zst"].iter().any(|extension| {
                lower.ends_with(&format!(".{extension}"))
                    && !COMPOUND_ARCHIVE_EXTENSIONS
                        .iter()
                        .any(|compound| lower.ends_with(&format!(".{compound}")))
            })
        })
        .unwrap_or(false)
}

fn archive_supports_filtered_extract(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .map(|name| {
            let lower = name.to_ascii_lowercase();
            [
                "zip", "tar", "tar.gz", "tgz", "tar.bz2", "tbz", "tar.xz", "txz", "tar.zst", "tzst",
            ]
            .iter()
            .any(|extension| lower.ends_with(&format!(".{extension}")))
        })
        .unwrap_or(false)
}

fn archive_is_ar(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .map(|name| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".ar") && name.len() > ".ar".len()
        })
        .unwrap_or(false)
}

fn archive_is_rar(path: &Path) -> bool {
    path.file_name()
        .and_then(OsStr::to_str)
        .map(|name| {
            let lower = name.to_ascii_lowercase();
            lower.ends_with(".rar") && name.len() > ".rar".len()
        })
        .unwrap_or(false)
}

fn top_level_archive_component_from_sanitized(path: &Path) -> Option<PathBuf> {
    path.components()
        .next()
        .and_then(|component| match component {
            Component::Normal(name) => Some(PathBuf::from(name)),
            _ => None,
        })
}

fn archive_sanitized_entry_should_extract(path: &Path) -> bool {
    path.components().next().is_some_and(|component| {
        !matches!(
            component,
            Component::Normal(name) if name == OsStr::new(MACOSX_ARCHIVE_METADATA_DIRECTORY)
        )
    })
}

fn sanitized_archive_entry_path(path: &Path) -> PathBuf {
    // Archive formats conventionally use `/`, but archives produced on Windows
    // sometimes contain `\` separators. Normalize both so the virtual hierarchy
    // and the selective-extraction plan agree on every host platform.
    let normalized = path.to_string_lossy().replace('\\', "/");
    let mut sanitized = PathBuf::new();
    for component in Path::new(&normalized).components() {
        if let Component::Normal(name) = component {
            sanitized.push(name);
        }
    }
    sanitized
}

fn move_source_file_with_progress(
    source: &Path,
    destination: &Path,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    copy_engine: CopyEngine,
    copy_options: CopyOptions,
) -> std::io::Result<()> {
    if cancel.load(Ordering::Acquire) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "file operation cancelled",
        ));
    }
    match fs::rename(source, destination) {
        Ok(()) => {
            let file_size = fs::metadata(destination)
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            progress.add_copied_bytes(file_size);
            progress.completed_files += 1;
            on_progress(progress.clone());
            Ok(())
        }
        Err(error) if is_cross_device_error(&error) => {
            progress.phase = FileOperationPhase::Copying;
            on_progress(progress.clone());
            copy_source_file_with_progress(
                source,
                destination,
                cancel,
                progress,
                on_progress,
                copy_engine,
                copy_options,
            )?;
            if cancel.load(Ordering::Acquire) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "file operation cancelled",
                ));
            }
            remove_source(source)
        }
        Err(error) => Err(error),
    }
}

fn copy_source_file_with_progress(
    source: &Path,
    destination: &Path,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    engine: CopyEngine,
    options: CopyOptions,
) -> std::io::Result<()> {
    time_copy_stage("total", destination, || {
        match engine {
            CopyEngine::Standard => {
                copy_source_file_standard_with_progress(
                    source,
                    destination,
                    cancel,
                    progress,
                    on_progress,
                    options,
                )?;
            }
            CopyEngine::ResumableDelta => {
                copy_with_delta_progress_with_options(
                    source,
                    destination,
                    cancel,
                    progress,
                    on_progress,
                    options,
                )?;
            }
        }

        progress.completed_files += 1;
        on_progress(progress.clone());
        Ok(())
    })
}

fn copy_source_file_with_progress_and_undo(
    source: &Path,
    destination: &Path,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    engine: CopyEngine,
    options: CopyOptions,
) -> std::io::Result<(FileOperationCopyUndo, CopyUndoBackupGuard)> {
    if cancel.load(Ordering::Acquire) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "file operation cancelled",
        ));
    }
    let destination_existed = destination.try_exists()?;
    let mut copy_undo = FileOperationCopyUndo::default();
    let mut backup_guard = CopyUndoBackupGuard::default();

    if destination_existed {
        let replaced = time_copy_stage("undo_backup", destination, || {
            backup_file_for_copy_undo(destination)
        })?;
        backup_guard.track(&replaced.backup);
        copy_undo.replaced_files.push(replaced);
    }

    copy_source_file_with_progress(
        source,
        destination,
        cancel,
        progress,
        on_progress,
        engine,
        options,
    )?;

    if !destination_existed {
        copy_undo.created_files.push(destination.to_path_buf());
    }

    Ok((copy_undo, backup_guard))
}

fn copy_source_file_standard_with_progress(
    source: &Path,
    destination: &Path,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    options: CopyOptions,
) -> std::io::Result<()> {
    let metadata = fs::metadata(source)?;
    let verified_before_existing_check = progress.verified_bytes;
    if destination.is_file()
        && destination_quick_matches_source(&metadata, destination).unwrap_or(false)
        && destination_content_matches_source_with_progress(
            source,
            destination,
            metadata.len(),
            COPY_BUFFER_SIZE,
            cancel,
            progress,
            on_progress,
        )?
    {
        progress.begin_finalizing(on_progress);
        time_copy_stage("metadata", destination, || {
            preserve_file_metadata(&metadata, destination)
        })?;
        if options.should_sync() {
            sync_file_best_effort(destination);
            sync_parent_directory_best_effort(destination);
        }
        return Ok(());
    }
    let existing_check_verified = progress
        .verified_bytes
        .saturating_sub(verified_before_existing_check);
    if existing_check_verified > 0 {
        progress.reserve_work_bytes(existing_check_verified);
    }

    progress.phase = FileOperationPhase::Copying;
    progress.current_item = Some(source.to_path_buf());
    on_progress(progress.clone());

    let temp_destination = temp_destination_for(destination)?;
    let copy_result = copy_source_file_to_temp(
        source,
        &temp_destination,
        metadata.len(),
        cancel,
        progress,
        on_progress,
        options,
    );

    match copy_result {
        Ok(()) => {
            progress.begin_finalizing(on_progress);
            time_copy_stage("metadata", &temp_destination, || {
                preserve_file_metadata(&metadata, &temp_destination)
            })?;
            finalize_copied_file(
                source,
                &temp_destination,
                destination,
                &metadata,
                cancel,
                progress,
                on_progress,
                options,
            )?;
            if options.should_sync() {
                progress.begin_finalizing(on_progress);
                sync_parent_directory_best_effort(destination);
            }
            Ok(())
        }
        Err(error) => {
            progress.begin_finalizing(on_progress);
            let _ = time_copy_stage("cleanup", &temp_destination, || {
                fs::remove_file(&temp_destination)
            });
            Err(error)
        }
    }
}

fn copy_source_file_to_temp(
    source: &Path,
    temp_destination: &Path,
    source_len: u64,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    options: CopyOptions,
) -> std::io::Result<()> {
    let mut source_file = File::open(source)?;
    let destination_file = File::create(temp_destination)?;
    if source_len >= COPY_BUFFER_SIZE as u64 * 8 {
        time_copy_stage("writing", temp_destination, || {
            copy_file_contents_parallel_with_progress(
                source,
                &destination_file,
                source_len,
                cancel,
                |bytes| {
                    progress.add_copied_bytes(bytes);
                    on_progress(progress.clone());
                },
            )
        })?;
        if options.should_sync() {
            progress.begin_finalizing(on_progress);
            time_copy_stage("flush", temp_destination, || destination_file.sync_all())?;
        }
        return Ok(());
    }

    let mut destination_file = destination_file;
    let mut buffer = vec![0; COPY_BUFFER_SIZE];

    time_copy_stage("writing", temp_destination, || {
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "file operation cancelled",
                ));
            }

            let read = source_file.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            destination_file.write_all(&buffer[..read])?;
            progress.add_copied_bytes(read as u64);
            on_progress(progress.clone());
        }
        Ok(())
    })?;

    if options.should_sync() {
        progress.begin_finalizing(on_progress);
        time_copy_stage("flush", temp_destination, || destination_file.sync_all())?;
    }
    Ok(())
}

fn backup_file_for_copy_undo(destination: &Path) -> std::io::Result<FileOperationReplacedFile> {
    let metadata = fs::metadata(destination)?;
    if !metadata.is_file() {
        return Err(std::io::Error::other(format!(
            "{} already exists and is not a file.",
            path_display_name(destination)
        )));
    }

    let backup = copy_undo_backup_path()?;
    let result =
        fs::copy(destination, &backup).and_then(|_| preserve_file_metadata(&metadata, &backup));
    if let Err(error) = result {
        cleanup_copy_undo_backup_path(&backup);
        return Err(error);
    }

    Ok(FileOperationReplacedFile {
        destination: destination.to_path_buf(),
        backup,
    })
}

fn copy_undo_backup_path() -> std::io::Result<PathBuf> {
    let process_id = std::process::id();
    loop {
        let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let directory =
            std::env::temp_dir().join(format!(".explorer-copy-undo-{process_id}-{counter}"));
        match fs::create_dir(&directory) {
            Ok(()) => return Ok(directory.join("backup")),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
}

pub(super) fn restore_replaced_file_from_copy_undo(
    replaced: &FileOperationReplacedFile,
) -> Result<(), String> {
    let metadata = fs::metadata(&replaced.backup)
        .map_err(|error| format_path_error("restore", &replaced.destination, error))?;
    if !metadata.is_file() {
        return Err(format!(
            "Could not restore {}: undo backup is not a file.",
            path_display_name(&replaced.destination)
        ));
    }

    let temp_destination = temp_destination_for(&replaced.destination)
        .map_err(|error| format_path_error("restore", &replaced.destination, error))?;
    let result = fs::copy(&replaced.backup, &temp_destination)
        .and_then(|_| preserve_file_metadata(&metadata, &temp_destination))
        .and_then(|_| replace_destination_with_temp(&temp_destination, &replaced.destination));

    if let Err(error) = result {
        let _ = fs::remove_file(&temp_destination);
        return Err(format_path_error("restore", &replaced.destination, error));
    }

    sync_parent_directory_best_effort(&replaced.destination);
    Ok(())
}

pub(super) fn cleanup_copy_undo_backups(copy_undo: &FileOperationCopyUndo) {
    for replaced in &copy_undo.replaced_files {
        cleanup_copy_undo_backup_path(&replaced.backup);
    }
}

fn cleanup_copy_undo_backup_path(backup: &Path) {
    let _ = fs::remove_file(backup);
    if let Some(parent) = backup.parent() {
        let _ = fs::remove_dir(parent);
    }
}

pub(super) fn preserve_file_metadata(
    metadata: &fs::Metadata,
    destination: &Path,
) -> std::io::Result<()> {
    fs::set_permissions(destination, metadata.permissions())?;
    let accessed = FileTime::from_last_access_time(metadata);
    let modified = FileTime::from_last_modification_time(metadata);
    filetime::set_file_times(destination, accessed, modified)
}

fn sync_file_best_effort(path: &Path) {
    if let Ok(file) = File::open(path) {
        let _ = time_copy_stage("flush", path, || file.sync_all());
    }
}

#[cfg(unix)]
fn sync_parent_directory_best_effort(path: &Path) {
    if let Some(parent) = path.parent()
        && let Ok(directory) = File::open(parent)
    {
        let _ = time_copy_stage("directory_flush", parent, || directory.sync_all());
    }
}

#[cfg(not(unix))]
fn sync_parent_directory_best_effort(_: &Path) {}

fn temp_destination_for(destination: &Path) -> std::io::Result<PathBuf> {
    let parent = destination.parent().unwrap_or_else(|| Path::new("."));
    let file_name = destination
        .file_name()
        .unwrap_or_else(|| OsStr::new("file"))
        .to_string_lossy();
    let process_id = std::process::id();

    loop {
        let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(
            ".explorer-copy-{process_id}-{counter}-{file_name}.tmp"
        ));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
}

fn temp_extract_directory_for(destination: &Path) -> std::io::Result<PathBuf> {
    let parent = if destination.is_dir() {
        destination
    } else {
        destination.parent().unwrap_or_else(|| Path::new("."))
    };
    let process_id = std::process::id();

    loop {
        let counter = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".explorer-extract-{process_id}-{counter}.tmp"));
        if !candidate.exists() {
            return Ok(candidate);
        }
    }
}

pub(super) fn finalize_copied_file(
    source: &Path,
    temp: &Path,
    destination: &Path,
    source_metadata: &fs::Metadata,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    options: CopyOptions,
) -> std::io::Result<()> {
    progress.begin_finalizing(on_progress);
    if cancel.load(Ordering::Acquire) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "file operation cancelled",
        ));
    }
    match time_copy_stage("destination_replace", destination, || {
        replace_destination_with_temp(temp, destination)
    }) {
        Ok(()) => return Ok(()),
        Err(rename_error) => copy_verified_temp_to_destination(
            source,
            temp,
            destination,
            source_metadata,
            cancel,
            progress,
            on_progress,
            options,
        )
        .map_err(|fallback_error| {
            std::io::Error::new(
                fallback_error.kind(),
                format!("rename failed ({rename_error}); fallback copy failed ({fallback_error})"),
            )
        }),
    }
}

fn copy_verified_temp_to_destination(
    source: &Path,
    temp: &Path,
    destination: &Path,
    source_metadata: &fs::Metadata,
    cancel: &Arc<AtomicBool>,
    progress: &mut FileOperationProgress,
    on_progress: &mut impl FnMut(FileOperationProgress),
    options: CopyOptions,
) -> std::io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Interrupted,
            "file operation cancelled",
        ));
    }

    let destination_existed = destination.exists();
    time_copy_stage("fallback_copy", destination, || fs::copy(temp, destination))?;
    time_copy_stage("metadata", destination, || {
        preserve_file_metadata(source_metadata, destination)
    })?;

    if options.should_sync() {
        sync_file_best_effort(destination);
    }

    if !destination_content_matches_source_with_progress(
        source,
        destination,
        source_metadata.len(),
        COPY_BUFFER_SIZE,
        cancel,
        progress,
        on_progress,
    )? {
        if !destination_existed {
            progress.begin_finalizing(on_progress);
            let _ = time_copy_stage("cleanup", destination, || fs::remove_file(destination));
        }
        return Err(std::io::Error::other(
            "copied file verification failed after rename fallback",
        ));
    }

    progress.begin_finalizing(on_progress);
    time_copy_stage("cleanup", temp, || fs::remove_file(temp))?;
    Ok(())
}

fn merge_temp_extract_output(
    source: &Path,
    destination: &Path,
    is_directory: bool,
) -> Result<(), FileOperationError> {
    if is_directory || source.is_dir() {
        fs::create_dir_all(destination)
            .map_err(|error| operation_error("create", destination, error))?;
        remove_temp_extract_output(source)
            .map_err(|error| operation_error("remove", source, error))?;
        return Ok(());
    }

    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|error| operation_error("create", parent, error))?;
    }

    if destination.is_dir() {
        return Err(FileOperationError::Failed(format!(
            "{} already exists and is a folder.",
            path_display_name(destination)
        )));
    }

    replace_destination_with_temp(source, destination)
        .map_err(|error| operation_error("extract", destination, error))
}

fn remove_temp_extract_output(path: &Path) -> std::io::Result<()> {
    if path.is_dir() {
        fs::remove_dir_all(path)
    } else if path.exists() {
        fs::remove_file(path)
    } else {
        Ok(())
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) fn replace_destination_with_temp(
    temp: &Path,
    destination: &Path,
) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(error) = test_replace_destination_error(destination) {
        return Err(error);
    }

    fs::rename(temp, destination)
}

#[cfg(target_os = "windows")]
pub(super) fn replace_destination_with_temp(
    temp: &Path,
    destination: &Path,
) -> std::io::Result<()> {
    #[cfg(test)]
    if let Some(error) = test_replace_destination_error(destination) {
        return Err(error);
    }

    use windows::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    use windows::core::PCWSTR;

    fn wide(path: &Path) -> Vec<u16> {
        crate::os_paths::native_path_wide(path)
    }

    let temp = wide(temp);
    let destination = wide(destination);
    unsafe {
        MoveFileExW(
            PCWSTR(temp.as_ptr()),
            PCWSTR(destination.as_ptr()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
        .map_err(|error| std::io::Error::other(error.to_string()))
    }
}

fn remove_empty_directory(path: &Path) -> std::io::Result<()> {
    match fs::remove_dir(path) {
        Ok(()) => Ok(()),
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
            ) =>
        {
            Ok(())
        }
        Err(error) => Err(error),
    }
}

fn remove_source(source: &Path) -> std::io::Result<()> {
    if source.is_dir() {
        fs::remove_dir_all(source)
    } else {
        fs::remove_file(source)
    }
}

#[cfg(target_os = "windows")]
pub(super) fn create_link(source: &Path, destination: &Path) -> std::io::Result<()> {
    crate::explorer::windows_shell::create_shell_shortcut(destination, source)
}

#[cfg(unix)]
pub(super) fn create_link(source: &Path, destination: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(source, destination)
}

fn paste_copy_destination(
    destination: &Path,
    file_name: &OsStr,
    reserved_destinations: &mut HashSet<PathBuf>,
) -> PathBuf {
    let mut copy_number = 1;

    loop {
        let candidate = destination.join(copy_file_name(file_name, copy_number));
        if !candidate.exists() && reserved_destinations.insert(candidate.clone()) {
            return candidate;
        }
        copy_number += 1;
    }
}

fn link_destination(
    destination: &Path,
    file_name: &OsStr,
    reserved_destinations: &mut HashSet<PathBuf>,
) -> PathBuf {
    let mut copy_number = 1;

    loop {
        let candidate = destination.join(link_file_name(file_name, copy_number));
        if path_available_for_new_entry(&candidate)
            && reserved_destinations.insert(candidate.clone())
        {
            return candidate;
        }
        copy_number += 1;
    }
}

fn link_file_name(file_name: &OsStr, copy_number: usize) -> OsString {
    let file_name = file_name.to_string_lossy();
    let suffix = if copy_number == 1 {
        " - Shortcut".to_owned()
    } else {
        format!(" - Shortcut ({copy_number})")
    };

    #[cfg(target_os = "windows")]
    {
        OsString::from(format!("{file_name}{suffix}.lnk"))
    }

    #[cfg(not(target_os = "windows"))]
    {
        OsString::from(format!("{file_name}{suffix}"))
    }
}

fn path_available_for_new_entry(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(_) => false,
        Err(error) => error.kind() == std::io::ErrorKind::NotFound,
    }
}

fn copy_file_name(file_name: &OsStr, copy_number: usize) -> OsString {
    let file_name = file_name.to_string_lossy();
    let path = Path::new(file_name.as_ref());
    let stem = path
        .file_stem()
        .and_then(OsStr::to_str)
        .unwrap_or(file_name.as_ref());
    let extension = path.extension().and_then(OsStr::to_str);
    let suffix = if copy_number == 1 {
        " - Copy".to_owned()
    } else {
        format!(" - Copy ({copy_number})")
    };

    match extension {
        Some(extension) => OsString::from(format!("{stem}{suffix}.{extension}")),
        None => OsString::from(format!("{stem}{suffix}")),
    }
}

fn copy_engine_for_paths(_source: &Path, _destination: &Path, _conflict: bool) -> CopyEngine {
    CopyEngine::ResumableDelta
}

pub(super) fn paths_are_on_same_volume(source: &Path, destination: &Path) -> bool {
    match path_volume_relation(source, destination) {
        Some(same_volume) => same_volume,
        None => true,
    }
}

fn path_volume_relation(source: &Path, destination: &Path) -> Option<bool> {
    Some(path_volume_key(source)? == path_volume_key(destination)?)
}

#[cfg(test)]
static TEST_VOLUME_KEYS: std::sync::Mutex<Vec<(PathBuf, Option<String>)>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
static TEST_REPLACE_DESTINATION_FAILURES: std::sync::Mutex<Vec<PathBuf>> =
    std::sync::Mutex::new(Vec::new());

#[cfg(test)]
pub(super) struct TestVolumeKeyGuard {
    path: PathBuf,
}

#[cfg(test)]
pub(super) struct TestReplaceDestinationFailureGuard {
    path: PathBuf,
}

#[cfg(test)]
impl Drop for TestVolumeKeyGuard {
    fn drop(&mut self) {
        TEST_VOLUME_KEYS
            .lock()
            .expect("test volume keys")
            .retain(|(path, _)| path != &self.path);
    }
}

#[cfg(test)]
impl Drop for TestReplaceDestinationFailureGuard {
    fn drop(&mut self) {
        TEST_REPLACE_DESTINATION_FAILURES
            .lock()
            .expect("test replace destination failures")
            .retain(|path| path != &self.path);
    }
}

#[cfg(test)]
pub(super) fn set_test_path_volume_key(path: &Path, key: Option<&str>) -> TestVolumeKeyGuard {
    let path = path.to_path_buf();
    TEST_VOLUME_KEYS
        .lock()
        .expect("test volume keys")
        .push((path.clone(), key.map(str::to_owned)));
    TestVolumeKeyGuard { path }
}

#[cfg(test)]
pub(super) fn set_test_replace_destination_failure(
    path: &Path,
) -> TestReplaceDestinationFailureGuard {
    let path = path.to_path_buf();
    TEST_REPLACE_DESTINATION_FAILURES
        .lock()
        .expect("test replace destination failures")
        .push(path.clone());
    TestReplaceDestinationFailureGuard { path }
}

#[cfg(test)]
fn test_path_volume_key(path: &Path) -> Option<Option<String>> {
    TEST_VOLUME_KEYS
        .lock()
        .expect("test volume keys")
        .iter()
        .rev()
        .find(|(prefix, _)| path.starts_with(prefix))
        .map(|(_, key)| key.clone())
}

#[cfg(test)]
fn test_replace_destination_error(destination: &Path) -> Option<std::io::Error> {
    TEST_REPLACE_DESTINATION_FAILURES
        .lock()
        .expect("test replace destination failures")
        .iter()
        .rev()
        .any(|path| path == destination)
        .then(|| std::io::Error::other("test replace destination failure"))
}

pub(super) fn path_volume_key(path: &Path) -> Option<String> {
    if super::portable_devices::is_portable_path(path) {
        return super::portable_devices::volume_key(path);
    }
    native_volume_key(path)
}

#[cfg(windows)]
fn native_volume_key(path: &Path) -> Option<String> {
    #[cfg(test)]
    if let Some(key) = test_path_volume_key(path) {
        return key;
    }

    let path = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    windows_prefix_key(&path)
}

// Use the volume GUID or the backing UNC share for reservations. Drive letters
// alone cannot distinguish nested mount points or recognize aliases.
#[cfg(windows)]
pub(super) fn transfer_volume_key(path: &Path) -> Option<String> {
    #[cfg(test)]
    if let Some(key) = test_path_volume_key(path) {
        return key;
    }
    if super::portable_devices::is_portable_path(path) {
        return super::portable_devices::volume_key(path);
    }
    let mut probe = path;
    while matches!(probe.try_exists(), Ok(false)) {
        probe = probe.parent()?;
    }
    let source = super::folder_views::volume::backing_path(probe)?;
    windows_prefix_key(&source)
}

#[cfg(windows)]
fn windows_prefix_key(path: &Path) -> Option<String> {
    let Component::Prefix(prefix) = path.components().next()? else {
        return None;
    };

    Some(match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => {
            char::from(letter).to_ascii_uppercase().to_string()
        }
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => {
            format!(
                r"\\{}\{}",
                server.to_string_lossy().to_ascii_lowercase(),
                share.to_string_lossy().to_ascii_lowercase()
            )
        }
        _ => prefix.as_os_str().to_string_lossy().to_ascii_lowercase(),
    })
}

#[cfg(unix)]
fn native_volume_key(path: &Path) -> Option<String> {
    #[cfg(test)]
    if let Some(key) = test_path_volume_key(path) {
        return key;
    }

    let path = existing_volume_probe_path(path)?;
    let metadata = fs::metadata(path).ok()?;
    Some(metadata.dev().to_string())
}

#[cfg(not(any(windows, unix)))]
fn native_volume_key(path: &Path) -> Option<String> {
    #[cfg(test)]
    if let Some(key) = test_path_volume_key(path) {
        return key;
    }
    None
}

#[cfg(unix)]
fn existing_volume_probe_path(path: &Path) -> Option<PathBuf> {
    if let Ok(canonical) = fs::canonicalize(path) {
        return Some(canonical);
    }

    let mut current = Some(path);
    while let Some(path) = current {
        if path.exists() {
            return Some(path.to_path_buf());
        }
        current = path.parent();
    }

    None
}

fn canonicalize_for_operation(path: &Path) -> Result<PathBuf, String> {
    fs::canonicalize(path).map_err(|error| format_path_error("read", path, error))
}

fn is_cross_device_error(error: &std::io::Error) -> bool {
    matches!(error.kind(), std::io::ErrorKind::CrossesDevices)
}

fn operation_error(operation: &str, path: &Path, error: std::io::Error) -> FileOperationError {
    if error.kind() == std::io::ErrorKind::Interrupted && error.to_string().contains("cancelled") {
        FileOperationError::Cancelled
    } else {
        FileOperationError::Failed(format_path_error(operation, path, error))
    }
}

fn format_path_error(operation: &str, path: &Path, error: std::io::Error) -> String {
    format!("Could not {operation} {}: {error}", path_display_name(path))
}

fn path_display_name(path: &Path) -> String {
    if let Some(name) =
        super::media::display_name(path).or_else(|| super::remote_fs::display_name(path))
    {
        return name;
    }
    path.file_name()
        .and_then(OsStr::to_str)
        .map(str::to_owned)
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::test_support::TempDir;
    #[cfg(target_os = "windows")]
    use windows::{
        Win32::Storage::FileSystem::{
            FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES,
            SetFileAttributesW,
        },
        core::PCWSTR,
    };

    #[cfg(target_os = "windows")]
    fn set_windows_file_attributes(path: &Path, attributes: FILE_FLAGS_AND_ATTRIBUTES) {
        let wide_path = crate::os_paths::native_path_wide(path);
        unsafe {
            SetFileAttributesW(PCWSTR(wide_path.as_ptr()), attributes)
                .expect("set windows file attributes");
        }
    }

    fn create_ar_archive(path: &Path, entries: &[(&str, &[u8])]) {
        let file = File::create(path).expect("create ar archive");
        let mut builder = ar::Builder::new(file);
        for (name, data) in entries {
            let header = ar::Header::new(name.as_bytes().to_vec(), data.len() as u64);
            let mut reader = *data;
            builder
                .append(&header, &mut reader)
                .expect("append ar entry");
        }
        builder.into_inner().expect("finish ar archive");
    }

    fn sorted_entry_names(entries: &[FileEntry]) -> Vec<&str> {
        let mut names = entries
            .iter()
            .map(|entry| entry.name.as_str())
            .collect::<Vec<_>>();
        names.sort_unstable();
        names
    }

    fn test_shortcut_path(directory: &Path, source_name: &str, copy_number: usize) -> PathBuf {
        directory.join(link_file_name(OsStr::new(source_name), copy_number))
    }

    #[test]
    fn mountable_image_extensions_match_platform_support() {
        assert!(mountable_image_extension_is_supported("iso"));
        assert!(mountable_image_extension_is_supported("ISO"));
        assert!(mountable_image_extension_is_supported("img"));
        assert!(mountable_image_extension_is_supported("IMG"));
        assert_eq!(
            mountable_image_extension_is_supported("dmg"),
            cfg!(target_os = "macos")
        );
        assert_eq!(
            mountable_image_extension_is_supported("vhd"),
            cfg!(target_os = "windows")
        );
        assert_eq!(
            mountable_image_extension_is_supported("vhdx"),
            cfg!(target_os = "windows")
        );
        assert!(!mountable_image_extension_is_supported("zip"));
    }

    #[test]
    fn compress_single_file_uses_full_name_selects_result_and_increments_collisions() {
        let temp = TempDir::new();
        let source = temp.path().join("report.txt");
        fs::write(&source, b"hello zip").expect("create source");
        fs::write(temp.path().join("report.txt.zip"), b"existing").expect("create collision");
        fs::write(temp.path().join("report.txt 3.zip"), b"existing").expect("create gap");

        let job = ready_job(prepare_compress_paths(std::slice::from_ref(&source)));
        let summary = execute_file_operation(job, ConflictChoice::Replace).expect("compress file");

        assert_eq!(summary.kind, FileOperationKind::Compress);
        assert_eq!(summary.destination_paths.len(), 1);
        let destination = &summary.destination_paths[0];
        assert_eq!(destination.file_name().unwrap(), "report.txt 2.zip");
        assert_eq!(fs::read(&source).unwrap(), b"hello zip");
        assert_eq!(summary.copy_undo.created_files, vec![destination.clone()]);
        let mut archive = zip::ZipArchive::new(File::open(destination).unwrap()).unwrap();
        let mut compressed = archive.by_name("report.txt").unwrap();
        let mut contents = Vec::new();
        compressed.read_to_end(&mut contents).unwrap();
        assert_eq!(contents, b"hello zip");
    }

    #[test]
    fn compress_multiple_items_preserves_top_level_names_and_empty_directories() {
        let temp = TempDir::new();
        let file = temp.path().join("readme.md");
        let folder = temp.path().join("src");
        let empty = folder.join("empty");
        fs::create_dir_all(&empty).expect("create folders");
        fs::write(&file, b"readme").expect("create file");
        fs::write(folder.join("main.rs"), b"fn main() {}").expect("create nested file");

        let job = ready_job(prepare_compress_paths(&[file.clone(), folder.clone()]));
        let summary = execute_file_operation(job, ConflictChoice::Replace).expect("compress items");
        let destination = &summary.destination_paths[0];
        assert_eq!(destination.file_name().unwrap(), "Archive.zip");
        let mut archive = zip::ZipArchive::new(File::open(destination).unwrap()).unwrap();
        let mut names = (0..archive.len())
            .map(|index| {
                archive
                    .by_index(index)
                    .unwrap()
                    .name()
                    .unwrap()
                    .into_owned()
            })
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(
            names,
            vec!["readme.md", "src/", "src/empty/", "src/main.rs"]
        );
    }

    #[test]
    fn compress_rejects_different_parents() {
        let temp = TempDir::new();
        let first_parent = temp.path().join("one");
        let second_parent = temp.path().join("two");
        fs::create_dir_all(&first_parent).unwrap();
        fs::create_dir_all(&second_parent).unwrap();
        let first = first_parent.join("a.txt");
        let second = second_parent.join("b.txt");
        fs::write(&first, b"a").unwrap();
        fs::write(&second, b"b").unwrap();

        assert!(
            prepare_compress_paths(&[first, second])
                .unwrap_err()
                .contains("same folder")
        );
    }

    #[test]
    fn compress_cancellation_removes_incomplete_archive() {
        let temp = TempDir::new();
        let source = temp.path().join("large.bin");
        fs::write(&source, vec![7; COPY_BUFFER_SIZE * 2]).expect("create source");
        let job = ready_job(prepare_compress_paths(std::slice::from_ref(&source)));
        let cancel = Arc::new(AtomicBool::new(false));
        let request_cancel = cancel.clone();

        let result = execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            cancel,
            Arc::new(AtomicBool::new(false)),
            move |progress| {
                if progress.phase == FileOperationPhase::Compressing && progress.copied_bytes > 0 {
                    request_cancel.store(true, Ordering::Relaxed);
                }
            },
        );

        assert_eq!(result, Err(FileOperationError::Cancelled));
        assert!(source.exists());
        assert!(!temp.path().join("large.bin.zip").exists());
    }

    #[cfg(unix)]
    #[test]
    fn compress_preserves_symlinks_without_following_them() {
        use std::os::unix::fs::symlink;

        let temp = TempDir::new();
        let target = temp.path().join("target.txt");
        let link = temp.path().join("link.txt");
        fs::write(&target, b"target contents").unwrap();
        symlink("target.txt", &link).unwrap();

        let job = ready_job(prepare_compress_paths(std::slice::from_ref(&link)));
        let summary = execute_file_operation(job, ConflictChoice::Replace).unwrap();
        let mut archive =
            zip::ZipArchive::new(File::open(&summary.destination_paths[0]).unwrap()).unwrap();
        let mut entry = archive.by_name("link.txt").unwrap();
        assert_eq!(entry.unix_mode().unwrap() & 0o170000, 0o120000);
        let mut target_name = String::new();
        entry.read_to_string(&mut target_name).unwrap();
        assert_eq!(target_name, "target.txt");
    }

    #[cfg(target_os = "macos")]
    fn sorted_entry_paths(entries: &[FileEntry]) -> Vec<PathBuf> {
        let mut paths = entries
            .iter()
            .map(|entry| entry.path.clone())
            .collect::<Vec<_>>();
        paths.sort();
        paths
    }

    #[test]
    fn path_same_or_descendant_uses_component_boundaries() {
        let root = temp_like_absolute_path("drive");
        let child = root.join("folder");
        let sibling_prefix = temp_like_absolute_path("drive-other");

        assert!(path_is_same_or_descendant(&root, &root));
        assert!(path_is_same_or_descendant(&child, &root));
        assert!(!path_is_same_or_descendant(&sibling_prefix, &root));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn path_same_or_descendant_is_case_insensitive_on_windows() {
        assert!(path_is_same_or_descendant(
            Path::new(r"D:\Folder\Child"),
            Path::new(r"d:\folder")
        ));
    }

    fn temp_like_absolute_path(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        path.push(name);
        path
    }

    #[test]
    fn archive_extract_root_name_strips_simple_and_compound_extensions() {
        assert_eq!(
            archive_extract_root_name(Path::new("package.zip")).unwrap(),
            OsString::from("package")
        );
        assert_eq!(
            archive_extract_root_name(Path::new("package.tar.gz")).unwrap(),
            OsString::from("package")
        );
        assert_eq!(
            archive_extract_root_name(Path::new("package.tar.zst")).unwrap(),
            OsString::from("package")
        );
        assert_eq!(
            archive_extract_root_name(Path::new("package.rar")).unwrap(),
            OsString::from("package")
        );
    }

    #[test]
    fn archive_extract_backend_labels_pipeline_implementations() {
        assert_eq!(archive_extract_backend(Path::new("archive.rar")), "rar");
        assert_eq!(archive_extract_backend(Path::new("archive.7z")), "7z");
        assert_eq!(archive_extract_backend(Path::new("archive.ar")), "ar");
        assert_eq!(
            archive_extract_backend(Path::new("archive.zip")),
            "decompress-filtered"
        );
        assert_eq!(
            archive_extract_backend(Path::new("archive.bz")),
            "decompress-filtered"
        );
        assert_eq!(
            archive_extract_backend(Path::new("archive.unknown")),
            "decompress"
        );
    }

    #[test]
    fn top_level_entries_from_listing_counts_unique_roots() {
        let entries = vec![
            "file.txt".to_owned(),
            "folder/a.txt".to_owned(),
            "folder/nested/b.txt".to_owned(),
            "__MACOSX/._file.txt".to_owned(),
            "../ignored.txt".to_owned(),
            "/rooted.txt".to_owned(),
        ];

        assert_eq!(
            top_level_entries_from_listing(&entries),
            vec![
                PathBuf::from("file.txt"),
                PathBuf::from("folder"),
                PathBuf::from("ignored.txt"),
                PathBuf::from("rooted.txt"),
            ]
        );
    }

    #[test]
    fn archive_destination_uses_current_directory_for_single_root() {
        let destination = Path::new("downloads");
        let top_level_entries = vec![PathBuf::from("folder")];

        assert_eq!(
            archive_extract_destination(
                Path::new("downloads/archive.zip"),
                destination,
                &top_level_entries,
            )
            .unwrap(),
            PathBuf::from("downloads")
        );
        assert_eq!(
            archive_output_roots(destination, &top_level_entries),
            vec![PathBuf::from("downloads/folder")]
        );
    }

    #[test]
    fn archive_destination_uses_archive_named_folder_for_multiple_roots() {
        let destination = Path::new("downloads");
        let top_level_entries = vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")];

        let extract_to = archive_extract_destination(
            Path::new("downloads/archive.tar.gz"),
            destination,
            &top_level_entries,
        )
        .unwrap();

        assert_eq!(extract_to, PathBuf::from("downloads/archive"));
        assert_eq!(
            archive_output_roots(&extract_to, &top_level_entries),
            vec![PathBuf::from("downloads/archive")]
        );
    }

    #[test]
    fn planned_output_paths_sanitize_and_dedupe_listing_entries() {
        let entries = vec![
            "folder/a.txt".to_owned(),
            "folder/a.txt".to_owned(),
            "./folder/b.txt".to_owned(),
            "__MACOSX/._a.txt".to_owned(),
            "../outside.txt".to_owned(),
        ];

        assert_eq!(
            planned_output_paths_from_listing(&entries, Path::new("dest")),
            vec![
                PathBuf::from("dest/folder/a.txt"),
                PathBuf::from("dest/folder/b.txt"),
                PathBuf::from("dest/outside.txt"),
            ]
        );
    }

    #[test]
    fn archive_planning_skips_top_level_macosx_metadata_directory() {
        let entries = vec![
            "__MACOSX/._a.txt".to_owned(),
            "__MACOSX/nested/._b.txt".to_owned(),
            "folder/__MACOSX/kept.txt".to_owned(),
            "folder/file.txt".to_owned(),
        ];

        assert_eq!(
            top_level_entries_from_listing(&entries),
            vec![PathBuf::from("folder")]
        );
        assert_eq!(
            planned_output_paths_from_listing(&entries, Path::new("dest")),
            vec![
                PathBuf::from("dest/folder/__MACOSX/kept.txt"),
                PathBuf::from("dest/folder/file.txt"),
            ]
        );
    }

    #[test]
    fn archive_planning_treats_macosx_metadata_only_listing_as_empty() {
        let entries = vec![
            "__MACOSX".to_owned(),
            "__MACOSX/".to_owned(),
            "__MACOSX/._file.txt".to_owned(),
        ];

        assert!(top_level_entries_from_listing(&entries).is_empty());
        assert!(planned_output_paths_from_listing(&entries, Path::new("dest")).is_empty());
    }

    #[test]
    fn archive_extract_plan_indexes_entries_by_sanitized_display_path() {
        let entry = ArchiveExtractEntry {
            display_path: PathBuf::from("folder/file.txt"),
            destination: PathBuf::from("dest/folder/file.txt"),
            conflict: false,
            byte_weight: 10,
        };
        let plan = ArchiveExtractPlan::new(vec![entry.clone()]);
        assert_eq!(
            plan.entry_by_display_path(Path::new("folder/file.txt")),
            Some(&entry)
        );
        assert_eq!(
            plan.by_destination.get(Path::new("dest/folder/file.txt")),
            Some(&0)
        );
    }

    #[test]
    fn archive_planning_deduplicates_sanitized_paths() {
        let entries = vec![
            PathBuf::from("folder/file.txt"),
            PathBuf::from("./folder/file.txt"),
            PathBuf::from("../folder/file.txt"),
        ];
        let sanitized = sanitized_entries_from_listing(&entries);
        assert_eq!(sanitized, vec![PathBuf::from("folder/file.txt")]);
    }

    #[test]
    fn archive_paths_normalize_windows_separators_on_every_platform() {
        assert_eq!(
            sanitized_archive_entry_path(Path::new(r"folder\nested\file.txt")),
            PathBuf::from("folder").join("nested").join("file.txt")
        );
        assert_eq!(
            sanitized_archive_entry_path(Path::new(r"..\outside.txt")),
            PathBuf::from("outside.txt")
        );
    }

    #[test]
    fn rar_listing_and_extraction_preserve_member_paths_and_selection() {
        // Stored RAR 4 entries, including an empty directory and a Windows path.
        let archive = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/selection.rar");
        let entries = list_archive_entries(&archive).unwrap();
        let second = PathBuf::from("folder").join("second.txt");
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == second && !entry.is_directory)
        );
        assert!(
            entries
                .iter()
                .any(|entry| entry.path == Path::new("empty") && entry.is_directory)
        );

        let temp = TempDir::new();
        let selected = temp.path().join("selected");
        extract_archive_entries_to_directory(&archive, std::slice::from_ref(&second), &selected)
            .unwrap();
        assert_eq!(fs::read(selected.join(&second)).unwrap(), b"second\n");
        assert!(!selected.join("first.txt").exists());
        assert!(!selected.join("empty").exists());

        let job = ready_job(prepare_extract_archives_to_directory(
            &[archive],
            temp.path(),
        ));
        execute_file_operation(job, ConflictChoice::Replace).unwrap();
        let root = temp.path().join("selection");
        assert_eq!(fs::read(root.join("first.txt")).unwrap(), b"first\n");
        assert!(root.join("empty").is_dir());
        assert_eq!(fs::read(root.join(second)).unwrap(), b"second\n");
    }

    #[test]
    fn extract_progress_reports_archive_bytes_per_entry() {
        let temp = TempDir::new();
        let archive = temp.path().join("archive.ar");
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        create_ar_archive(&archive, &[("a.txt", b"one"), ("b.txt", b"two")]);
        let archive_size = fs::metadata(&archive).expect("archive metadata").len();
        let job = ready_job(prepare_extract_archives_to_directory(
            std::slice::from_ref(&archive),
            &destination,
        ));
        let mut progress_events = Vec::new();

        let summary = execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |progress| progress_events.push(progress),
        )
        .expect("extract with progress");

        let extracted_root = destination.join("archive");
        assert_eq!(fs::read(extracted_root.join("a.txt")).unwrap(), b"one");
        assert_eq!(fs::read(extracted_root.join("b.txt")).unwrap(), b"two");
        assert_eq!(summary.destination_paths, vec![extracted_root]);
        assert!(progress_events.iter().any(|progress| {
            progress.phase == FileOperationPhase::Extracting && progress.copied_bytes > 0
        }));
        assert_eq!(
            progress_events.last().map(|progress| progress.copied_bytes),
            Some(archive_size)
        );
    }

    #[test]
    fn archive_extract_progress_publication_is_throttled_and_forces_completion() {
        let temp = TempDir::new();
        let archive = temp.path().join("archive.ar");
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        let entries = (0..100)
            .map(|index| (format!("f{index:03}.txt"), vec![b'x'; 16]))
            .collect::<Vec<_>>();
        let refs = entries
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
            .collect::<Vec<_>>();
        create_ar_archive(&archive, &refs);
        let job = ready_job(prepare_extract_archives_to_directory(
            std::slice::from_ref(&archive),
            &destination,
        ));
        let mut updates = Vec::new();
        execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |progress| updates.push(progress),
        )
        .expect("extract with progress");

        assert!(updates.len() < 20);
        let final_progress = updates.last().expect("final progress");
        assert_eq!(final_progress.completed_files, 100);
        assert_eq!(final_progress.phase, FileOperationPhase::Finished);
    }

    #[test]
    fn extract_progress_skip_conflict_advances_items_without_skipped_bytes() {
        let temp = TempDir::new();
        let archive = temp.path().join("archive.ar");
        let destination = temp.path().join("destination");
        let extracted_root = destination.join("archive");
        fs::create_dir(&destination).expect("create destination");
        fs::create_dir(&extracted_root).expect("create extracted root");
        fs::write(extracted_root.join("a.txt"), b"existing").expect("create conflict");
        create_ar_archive(&archive, &[("a.txt", b"one"), ("b.txt", b"two")]);
        let conflicts = prepared_conflict_batch(prepare_extract_archives_to_directory(
            std::slice::from_ref(&archive),
            &destination,
        ));
        let mut progress_events = Vec::new();

        execute_file_operation_with_progress(
            conflicts.into_job(),
            ConflictChoice::Skip,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |progress| progress_events.push(progress),
        )
        .expect("extract with skipped conflict");

        assert_eq!(fs::read(extracted_root.join("a.txt")).unwrap(), b"existing");
        assert_eq!(fs::read(extracted_root.join("b.txt")).unwrap(), b"two");
        assert!(progress_events.iter().any(|progress| {
            progress.phase == FileOperationPhase::Extracting
                && progress.completed_files == 1
                && progress.copied_bytes == 0
        }));
        assert!(progress_events.iter().any(|progress| {
            progress.phase == FileOperationPhase::Extracting && progress.copied_bytes > 0
        }));
    }

    #[test]
    fn default_start_path_prefers_existing_downloads_directory() {
        let temp = TempDir::new();
        let home = temp.path().join("home");
        let downloads = home.join("Downloads");
        let current = temp.path().join("current");
        fs::create_dir_all(&downloads).expect("create downloads");
        fs::create_dir(&current).expect("create current directory");

        let start_path = preferred_start_path(
            Some(downloads.clone()),
            Some(home.clone()),
            Some(current.clone()),
        );

        assert_eq!(start_path, downloads);
    }

    #[test]
    fn default_start_path_falls_back_to_home_when_downloads_is_missing() {
        let temp = TempDir::new();
        let home = temp.path().join("home");
        let downloads = home.join("Downloads");
        let current = temp.path().join("current");
        fs::create_dir(&home).expect("create home");
        fs::create_dir(&current).expect("create current directory");

        let start_path =
            preferred_start_path(Some(downloads), Some(home.clone()), Some(current.clone()));

        assert_eq!(start_path, home);
    }

    #[test]
    fn default_start_path_falls_back_to_current_directory_or_dot_without_home() {
        let temp = TempDir::new();
        let current = temp.path().join("current");
        fs::create_dir(&current).expect("create current directory");

        assert_eq!(
            preferred_start_path(None, None, Some(current.clone())),
            current
        );
        assert_eq!(preferred_start_path(None, None, None), PathBuf::from("."));
    }

    #[test]
    fn macos_volume_drive_roots_include_volumes_after_filesystem_root() {
        let temp = TempDir::new();
        let volumes = temp.path().join("Volumes");
        let archive = volumes.join("Archive Disk");
        let backup = volumes.join("Backup");
        let startup = volumes.join("Macintosh HD");
        fs::create_dir_all(&archive).expect("create archive volume");
        fs::create_dir_all(&backup).expect("create backup volume");
        fs::create_dir_all(&startup).expect("create startup volume alias");
        fs::write(volumes.join("not-a-volume"), "").expect("create file");
        let _filesystem_root_volume = set_test_path_volume_key(Path::new("/"), Some("root-volume"));
        let _archive_volume = set_test_path_volume_key(&archive, Some("archive-volume"));
        let _backup_volume = set_test_path_volume_key(&backup, Some("backup-volume"));
        let _startup_volume = set_test_path_volume_key(&startup, Some("root-volume"));

        assert_eq!(
            macos_volume_drive_roots_from_dir(&volumes),
            vec![PathBuf::from("/"), archive, backup]
        );
    }

    #[test]
    fn linux_mountinfo_drive_roots_include_visible_user_mounts() {
        let mountinfo = "\
36 25 8:1 / / rw,relatime - ext4 /dev/sda1 rw
40 25 8:17 / /media/alex/USB\\040Disk rw,relatime - vfat /dev/sdb1 rw
41 25 8:33 / /run/media/alex/Camera rw,relatime - vfat /dev/sdc1 rw
42 25 8:49 / /mnt/projects rw,relatime - ext4 /dev/sdd1 rw
43 25 0:4 / /proc rw,nosuid,nodev,noexec,relatime - proc proc rw
44 25 8:17 / /media/alex/USB\\040Disk rw,relatime - vfat /dev/sdb1 rw
";

        assert_eq!(
            linux_mountinfo_drive_roots(mountinfo),
            vec![
                PathBuf::from("/"),
                PathBuf::from("/media/alex/USB Disk"),
                PathBuf::from("/mnt/projects"),
                PathBuf::from("/run/media/alex/Camera"),
            ]
        );
    }

    #[test]
    fn linux_mountinfo_drive_roots_can_read_mountinfo_file() {
        let temp = TempDir::new();
        let mountinfo = temp.path().join("mountinfo");
        fs::write(
            &mountinfo,
            "36 25 8:1 / / rw,relatime - ext4 /dev/sda1 rw\n\
             40 25 8:17 / /media/alex/USB rw,relatime - vfat /dev/sdb1 rw\n",
        )
        .expect("write mountinfo");

        assert_eq!(
            linux_mountinfo_drive_roots_from_path(&mountinfo).expect("parse mountinfo"),
            vec![PathBuf::from("/"), PathBuf::from("/media/alex/USB")]
        );
    }

    #[test]
    fn linux_mountinfo_remote_detection_uses_deepest_mount() {
        let mountinfo = "\
36 25 8:1 / / rw,relatime - ext4 /dev/sda1 rw
40 25 0:45 / /mnt/media rw,relatime - nfs nas:/media rw
41 40 8:17 / /mnt/media/local rw,relatime - ext4 /dev/sdb1 rw
43 25 0:47 / /mnt/smb rw,relatime - cifs //nas/share rw
";

        assert!(linux_mountinfo_path_is_remote_drive(
            mountinfo,
            Path::new("/mnt/media/photos")
        ));
        assert!(!linux_mountinfo_path_is_remote_drive(
            mountinfo,
            Path::new("/mnt/media/local/photos")
        ));
        assert!(linux_mountinfo_path_is_remote_drive(
            mountinfo,
            Path::new("/mnt/smb/photos")
        ));
        assert!(!linux_mountinfo_path_is_remote_drive(
            mountinfo,
            Path::new("/home/alex")
        ));
    }

    #[test]
    fn macos_remote_filesystem_type_detection_covers_common_network_mounts() {
        for fs_type in ["smbfs", "nfs", "webdav", "sshfs"] {
            assert!(
                macos_filesystem_type_is_remote(fs_type),
                "{fs_type} should be remote"
            );
        }

        assert!(!macos_filesystem_type_is_remote("apfs"));
        assert!(!macos_filesystem_type_is_remote("hfs"));
    }

    #[test]
    fn windows_drive_type_remote_detection_matches_network_drives() {
        assert!(windows_drive_type_is_remote(4));
        assert!(!windows_drive_type_is_remote(3));
        assert!(!windows_drive_type_is_remote(2));
    }

    #[test]
    fn unc_tail_accepts_network_providers() {
        assert_eq!(
            unc_tail(r"\\sshfs\ada@example.com"),
            Some("ada@example.com".to_owned())
        );
        assert_eq!(
            unc_tail("//sshfs/ada@example.com/photos"),
            Some(r"ada@example.com\photos".to_owned())
        );
        assert_eq!(unc_tail(r"\\server\share"), Some("share".to_owned()));
        assert_eq!(
            unc_tail(r"\\server\share\team"),
            Some(r"share\team".to_owned())
        );
        assert_eq!(unc_tail(r"\\server\"), None);
        assert_eq!(unc_tail(r"server\share"), None);
    }

    #[test]
    fn network_mount_points2_key_matches_explorer_unc_keys() {
        assert_eq!(
            network_mount_points2_key(r"\\sshfs\ada@example.com"),
            Some("##sshfs#ada@example.com".to_owned())
        );
        assert_eq!(
            network_mount_points2_key("//sshfs/ada@example.com/photos"),
            Some("##sshfs#ada@example.com#photos".to_owned())
        );
        assert_eq!(
            network_mount_points2_key(r"\\server\share\"),
            Some("##server#share".to_owned())
        );
        assert_eq!(network_mount_points2_key(r"server\share"), None);
    }

    #[test]
    fn network_drive_label_prefers_explorer_label_when_available() {
        let drives = network_drives_from_resources_with_explorer_labels(
            [NetworkResource {
                local_name: Some("s:\\".to_owned()),
                remote_name: r"\\server\team".to_owned(),
                state: NetworkDriveState::Connected,
            }],
            |remote_name| (remote_name == r"\\server\team").then(|| "Team Share".to_owned()),
        );

        assert_eq!(drives.len(), 1);
        assert_eq!(drives[0].label, "Team Share (S:)");
        assert_eq!(drives[0].path, PathBuf::from(r"S:\"));
    }

    #[test]
    fn network_drive_label_falls_back_to_remote_tail_without_explorer_label() {
        let drives = network_drives_from_resources_with_explorer_labels(
            [
                NetworkResource {
                    local_name: Some("T:".to_owned()),
                    remote_name: r"\\server\photos".to_owned(),
                    state: NetworkDriveState::Disconnected,
                },
                NetworkResource {
                    local_name: Some("U:".to_owned()),
                    remote_name: r"\\sshfs\blank@example.com".to_owned(),
                    state: NetworkDriveState::Disconnected,
                },
            ],
            |remote_name| (remote_name.contains("blank")).then(|| "   ".to_owned()),
        );

        assert_eq!(drives.len(), 2);
        assert_eq!(drives[0].label, "photos (T:)");
        assert_eq!(drives[1].label, "blank@example.com (U:)");
    }

    #[test]
    fn network_drives_do_not_filter_non_unc_provider_paths() {
        let drives = network_drives_from_resources_with_explorer_labels(
            [NetworkResource {
                local_name: Some("V:".to_owned()),
                remote_name: "provider://account/share".to_owned(),
                state: NetworkDriveState::Connected,
            }],
            |_| None,
        );

        assert_eq!(drives.len(), 1);
        assert_eq!(drives[0].label, "provider://account/share (V:)");
        assert_eq!(drives[0].path, PathBuf::from(r"V:\"));
    }

    #[test]
    fn network_drives_merge_duplicates_and_connected_wins() {
        let drives = network_drives_from_resources_with_explorer_labels(
            [
                NetworkResource {
                    local_name: Some("S:".to_owned()),
                    remote_name: r"\\old-server\share".to_owned(),
                    state: NetworkDriveState::Disconnected,
                },
                NetworkResource {
                    local_name: Some("s:\\".to_owned()),
                    remote_name: r"\\new-server\share".to_owned(),
                    state: NetworkDriveState::Connected,
                },
                NetworkResource {
                    local_name: None,
                    remote_name: r"\\server\orphan".to_owned(),
                    state: NetworkDriveState::Disconnected,
                },
                NetworkResource {
                    local_name: None,
                    remote_name: r"\\server\orphan\".to_owned(),
                    state: NetworkDriveState::Connected,
                },
            ],
            |_| None,
        );

        assert_eq!(drives.len(), 2);
        assert_eq!(drives[0].label, "share (S:)");
        assert_eq!(drives[0].path, PathBuf::from(r"S:\"));
        assert_eq!(drives[0].remote_name, r"\\new-server\share");
        assert_eq!(drives[0].state, NetworkDriveState::Connected);
        assert_eq!(drives[1].label, "orphan");
        assert_eq!(drives[1].state, NetworkDriveState::Connected);
    }

    #[test]
    fn network_drives_sort_by_drive_letter_then_label_and_path() {
        let drives = network_drives_from_resources_with_explorer_labels(
            [
                NetworkResource {
                    local_name: None,
                    remote_name: r"\\sshfs\zulu@example.com".to_owned(),
                    state: NetworkDriveState::Connected,
                },
                NetworkResource {
                    local_name: Some("B:".to_owned()),
                    remote_name: r"\\server\bravo".to_owned(),
                    state: NetworkDriveState::Connected,
                },
                NetworkResource {
                    local_name: Some("A:".to_owned()),
                    remote_name: r"\\server\alpha".to_owned(),
                    state: NetworkDriveState::Disconnected,
                },
            ],
            |_| None,
        );

        assert_eq!(
            drives
                .iter()
                .map(|drive| drive.label.as_str())
                .collect::<Vec<_>>(),
            vec!["alpha (A:)", "bravo (B:)", "zulu@example.com"]
        );
    }

    #[test]
    fn network_connection_target_matches_remote_and_mapped_paths() {
        let resources = [NetworkResource {
            local_name: Some("S:\\".to_owned()),
            remote_name: r"\\server\share".to_owned(),
            state: NetworkDriveState::Disconnected,
        }];
        let remote_target = network_connection_target_for_path_from_resources(
            Path::new(r"\\server\share\photos\2026"),
            resources.clone(),
            |_| None,
        )
        .expect("remembered remote target");
        let mapped_target = network_connection_target_for_path_from_resources(
            Path::new(r"S:\photos\2026"),
            resources,
            |_| None,
        )
        .expect("remembered mapped target");

        assert_eq!(remote_target, mapped_target);
        assert_eq!(remote_target.label, "share (S:)");
        assert_eq!(remote_target.remote_name, r"\\server\share");
        assert_eq!(remote_target.local_name.as_deref(), Some("S:"));
    }

    #[test]
    fn network_connection_target_prefers_most_specific_remembered_prefix() {
        let target = network_connection_target_for_path_from_resources(
            Path::new(r"\\server\share\project\src"),
            [
                NetworkResource {
                    local_name: Some("S:".to_owned()),
                    remote_name: r"\\server\share".to_owned(),
                    state: NetworkDriveState::Disconnected,
                },
                NetworkResource {
                    local_name: Some("P:".to_owned()),
                    remote_name: r"\\server\share\project".to_owned(),
                    state: NetworkDriveState::Disconnected,
                },
            ],
            |remote_name| {
                (remote_name == r"\\server\share\project").then(|| "Project Share".to_owned())
            },
        )
        .expect("most specific network target");

        assert_eq!(target.label, "Project Share (P:)");
        assert_eq!(target.remote_name, r"\\server\share\project");
        assert_eq!(target.local_name.as_deref(), Some("P:"));
    }

    #[test]
    fn network_connection_target_ignores_connected_resources() {
        let resources = [
            NetworkResource {
                local_name: Some("S:".to_owned()),
                remote_name: r"\\sshfs\ada@example.com".to_owned(),
                state: NetworkDriveState::Connected,
            },
            NetworkResource {
                local_name: Some("T:".to_owned()),
                remote_name: r"\\server\share".to_owned(),
                state: NetworkDriveState::Disconnected,
            },
        ];

        assert_eq!(
            network_connection_target_for_path_from_resources(
                Path::new(r"\\sshfs\ada@example.com"),
                resources,
                |_| None,
            ),
            None
        );
    }

    #[test]
    fn network_connection_target_treats_connected_duplicate_as_noop() {
        let target = network_connection_target_for_path_from_resources(
            Path::new(r"S:\"),
            [
                NetworkResource {
                    local_name: Some("S:".to_owned()),
                    remote_name: r"\\server\share".to_owned(),
                    state: NetworkDriveState::Disconnected,
                },
                NetworkResource {
                    local_name: Some("s:\\".to_owned()),
                    remote_name: r"\\server\share".to_owned(),
                    state: NetworkDriveState::Connected,
                },
            ],
            |_| None,
        );

        assert_eq!(target, None);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn network_connection_request_uses_interactive_fallback_without_forced_prompt() {
        use windows::{
            Win32::{
                Foundation::HWND,
                NetworkManagement::WNet::{
                    CONNECT_INTERACTIVE, CONNECT_PROMPT, CONNECT_UPDATE_PROFILE, RESOURCETYPE_DISK,
                },
            },
            core::PWSTR,
        };

        let parent = Some(HWND(0x1234usize as *mut _));
        let target = NetworkConnectionTarget {
            label: "Team Share".to_owned(),
            remote_name: r"\\server\share".to_owned(),
            local_name: Some("S:".to_owned()),
        };
        let request = network_connection_request(&target, parent);

        assert_eq!(request.parent(), parent);
        assert_eq!(request.resource().dwType, RESOURCETYPE_DISK);
        assert_eq!(
            pwstr_to_string(PWSTR(request.resource().lpRemoteName.0)),
            Some(r"\\server\share".to_owned())
        );
        assert_eq!(
            pwstr_to_string(PWSTR(request.resource().lpLocalName.0)),
            Some("S:".to_owned())
        );
        assert_eq!(
            request.flags(),
            CONNECT_INTERACTIVE | CONNECT_UPDATE_PROFILE
        );
        assert_eq!(request.flags().0 & CONNECT_PROMPT.0, 0);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn generic_unc_paths_are_remote_drives_on_windows() {
        assert!(path_is_remote_drive(Path::new(r"\\sshfs\ada@example.com")));
        assert!(path_is_remote_drive(Path::new(r"\\server\share")));
    }

    #[test]
    fn drive_root_disc_marker_prefers_blu_ray_over_dvd() {
        let temp = TempDir::new();
        fs::create_dir(temp.path().join("VIDEO_TS")).expect("create dvd marker");
        fs::create_dir(temp.path().join("bdmv")).expect("create blu-ray marker");

        assert_eq!(
            drive_root_marker_disc_kind(temp.path()),
            Some(DriveDiscKind::BluRay)
        );
    }

    #[test]
    fn drive_root_disc_marker_detects_dvd_audio_or_video_folders() {
        let temp = TempDir::new();
        fs::create_dir(temp.path().join("audio_ts")).expect("create dvd marker");

        assert_eq!(
            drive_root_marker_disc_kind(temp.path()),
            Some(DriveDiscKind::Dvd)
        );
    }

    #[test]
    fn drive_root_disc_marker_returns_none_without_markers() {
        let temp = TempDir::new();

        assert_eq!(drive_root_marker_disc_kind(temp.path()), None);
    }

    #[test]
    fn drive_root_disc_kind_does_not_classify_regular_directories_with_markers() {
        let temp = TempDir::new();
        fs::create_dir(temp.path().join("BDMV")).expect("create blu-ray marker");

        assert_eq!(drive_root_disc_kind(temp.path()), None);
    }

    #[test]
    fn linux_mountinfo_physical_optical_detection_rejects_disk_images() {
        let mountinfo = "\
36 25 8:1 / / rw,relatime - ext4 /dev/sda1 rw
40 25 11:0 / /media/alex/Movie rw,relatime - udf /dev/sr0 ro
41 25 7:0 / /media/alex/Image rw,relatime - iso9660 /dev/loop0 ro
42 25 8:17 / /media/alex/USB rw,relatime - udf /dev/sdb1 rw
43 25 11:1 / /home/alex/Disc rw,relatime - udf /dev/sr1 ro
";

        assert!(linux_mountinfo_path_is_physical_optical_drive(
            mountinfo,
            Path::new("/media/alex/Movie"),
        ));
        assert!(!linux_mountinfo_path_is_physical_optical_drive(
            mountinfo,
            Path::new("/media/alex/Image"),
        ));
        assert!(!linux_mountinfo_path_is_physical_optical_drive(
            mountinfo,
            Path::new("/media/alex/USB"),
        ));
        assert!(!linux_mountinfo_path_is_physical_optical_drive(
            mountinfo,
            Path::new("/home/alex/Disc"),
        ));
    }

    #[test]
    fn linux_physical_optical_source_detection_rejects_loop_devices() {
        assert!(linux_disc_source_is_physical_optical("/dev/sr0"));
        assert!(linux_disc_source_is_physical_optical("/dev/sr12"));
        assert!(linux_disc_source_is_physical_optical("/dev/cdrom"));
        assert!(linux_disc_source_is_physical_optical("/dev/dvd"));
        assert!(!linux_disc_source_is_physical_optical("/dev/loop0"));
        assert!(!linux_disc_source_is_physical_optical("/dev/sdb1"));
    }

    #[test]
    fn macos_diskutil_evidence_requires_optical_and_physical_metadata() {
        assert_eq!(
            macos_diskutil_disc_evidence_is_physical_optical(&MacosDiskutilDiscEvidence {
                optical: Some(true),
                virtual_or_physical: Some("Physical".to_owned()),
            }),
            Some(true)
        );
        assert_eq!(
            macos_diskutil_disc_evidence_is_physical_optical(&MacosDiskutilDiscEvidence {
                optical: Some(true),
                virtual_or_physical: Some("Virtual".to_owned()),
            }),
            Some(false)
        );
        assert_eq!(
            macos_diskutil_disc_evidence_is_physical_optical(&MacosDiskutilDiscEvidence {
                optical: Some(false),
                virtual_or_physical: Some("Physical".to_owned()),
            }),
            Some(false)
        );
        assert_eq!(
            macos_diskutil_disc_evidence_is_physical_optical(&MacosDiskutilDiscEvidence {
                optical: Some(true),
                virtual_or_physical: None,
            }),
            None
        );
    }

    #[test]
    fn windows_storage_descriptor_evidence_rejects_virtual_or_unknown_devices() {
        const SCSI_DEVICE_TYPE_CD_DVD: u8 = 5;
        const BUS_TYPE_SCSI: i32 = 1;
        const BUS_TYPE_UNKNOWN: i32 = 0;
        const BUS_TYPE_VIRTUAL: i32 = 14;
        const BUS_TYPE_FILE_BACKED_VIRTUAL: i32 = 15;

        assert!(windows_storage_descriptor_is_physical_optical(
            SCSI_DEVICE_TYPE_CD_DVD,
            true,
            BUS_TYPE_SCSI,
        ));
        assert!(!windows_storage_descriptor_is_physical_optical(
            SCSI_DEVICE_TYPE_CD_DVD,
            true,
            BUS_TYPE_UNKNOWN,
        ));
        assert!(!windows_storage_descriptor_is_physical_optical(
            SCSI_DEVICE_TYPE_CD_DVD,
            true,
            BUS_TYPE_VIRTUAL,
        ));
        assert!(!windows_storage_descriptor_is_physical_optical(
            SCSI_DEVICE_TYPE_CD_DVD,
            true,
            BUS_TYPE_FILE_BACKED_VIRTUAL,
        ));
        assert!(!windows_storage_descriptor_is_physical_optical(
            SCSI_DEVICE_TYPE_CD_DVD,
            false,
            BUS_TYPE_SCSI,
        ));
    }

    #[test]
    fn wsl_drive_roots_from_distribution_names_builds_sorted_unc_roots() {
        let roots =
            wsl_drive_roots_from_distribution_names(["Ubuntu-24.04", "docker-desktop", "Alpine"]);

        assert_eq!(
            roots,
            vec![
                PathBuf::from("\\\\wsl.localhost\\Alpine\\"),
                PathBuf::from("\\\\wsl.localhost\\docker-desktop\\"),
                PathBuf::from("\\\\wsl.localhost\\Ubuntu-24.04\\"),
            ]
        );
    }

    #[test]
    fn wsl_drive_roots_from_distribution_names_omits_blank_names() {
        let roots = wsl_drive_roots_from_distribution_names(["", "  ", "Ubuntu"]);

        assert_eq!(roots, vec![PathBuf::from("\\\\wsl.localhost\\Ubuntu\\")]);
    }

    #[test]
    fn wsl_distro_kind_matches_partial_distribution_names() {
        let cases = [
            ("Alpine", WslDistroKind::Alpine),
            ("Debian GNU/Linux", WslDistroKind::Debian),
            ("kali-linux", WslDistroKind::Kali),
            ("openSUSE-Leap", WslDistroKind::OpenSuse),
            ("Ubuntu-24.04", WslDistroKind::Ubuntu),
            ("docker-desktop", WslDistroKind::Generic),
        ];

        for (name, expected) in cases {
            assert_eq!(wsl_distro_kind_from_name(name), expected, "{name}");
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn wsl_distro_kind_for_path_detects_exact_unc_roots() {
        assert_eq!(
            wsl_distro_kind_for_path(Path::new(r"\\wsl.localhost\Ubuntu-24.04\")),
            Some(WslDistroKind::Ubuntu)
        );
        assert_eq!(
            wsl_distro_kind_for_path(Path::new(r"\\wsl$\openSUSE-Leap\")),
            Some(WslDistroKind::OpenSuse)
        );
        assert_eq!(
            wsl_distro_kind_for_path(Path::new(r"\\wsl.localhost\Ubuntu-24.04\home")),
            None
        );
    }

    #[test]
    fn filesystem_root_detection_requires_absolute_root() {
        let root = if cfg!(target_os = "windows") {
            PathBuf::from("C:\\")
        } else {
            PathBuf::from("/")
        };

        assert!(path_is_filesystem_root(&root));
        assert!(!path_is_filesystem_root(Path::new("relative")));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn wsl_unc_detection_distinguishes_root_from_subdirectories() {
        let root = PathBuf::from(r"\\wsl.localhost\Ubuntu-24.04\");
        let legacy_root = PathBuf::from(r"\\wsl$\Ubuntu\");
        let home = PathBuf::from(r"\\wsl.localhost\Ubuntu-24.04\home");
        let normal_unc = PathBuf::from(r"\\server\share\");

        assert!(path_is_wsl_unc(&root));
        assert!(path_is_wsl_unc_root(&root));
        assert!(path_is_wsl_unc(&legacy_root));
        assert!(path_is_wsl_unc_root(&legacy_root));
        assert!(path_is_wsl_unc(&home));
        assert!(!path_is_wsl_unc_root(&home));
        assert!(!path_is_wsl_unc(&normal_unc));
        assert!(!path_is_wsl_unc_root(&normal_unc));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_drive_root_protected_directories_are_always_hidden() {
        let protected_entries = [
            ("$RECYCLEBIN", r"C:\$RECYCLEBIN"),
            ("$Recycle.Bin", r"C:\$Recycle.Bin"),
            ("Config.Msi", r"C:\Config.Msi"),
            ("Recovery", r"C:\Recovery"),
            ("System Volume Information", r"C:\System Volume Information"),
            ("Documents and Settings", r"C:\Documents and Settings"),
        ];

        for (name, path) in protected_entries {
            assert!(
                should_hide_entry(std::ffi::OsStr::new(name), Path::new(path), true),
                "{name} should stay hidden when Hidden Items is enabled"
            );
            assert!(
                should_hide_entry(std::ffi::OsStr::new(name), Path::new(path), false),
                "{name} should be hidden when Hidden Items is disabled"
            );
        }
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_drive_root_protected_directory_filter_is_case_insensitive() {
        assert!(should_hide_entry(
            std::ffi::OsStr::new("sYsTeM VoLuMe InFoRmAtIoN"),
            Path::new(r"C:\sYsTeM VoLuMe InFoRmAtIoN"),
            true,
        ));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_drive_root_protected_directory_filter_only_applies_to_drive_root_children() {
        assert!(!should_hide_entry(
            std::ffi::OsStr::new("Recovery"),
            Path::new(r"C:\Users\Recovery"),
            true,
        ));
        assert!(!should_hide_entry(
            std::ffi::OsStr::new("Recovery"),
            Path::new(r"\\server\share\Recovery"),
            true,
        ));
        assert!(!should_hide_entry(
            std::ffi::OsStr::new("Recovery"),
            Path::new(r"\\wsl.localhost\Ubuntu\Recovery"),
            true,
        ));
        assert!(!should_hide_entry(
            std::ffi::OsStr::new("Recovery-old"),
            Path::new(r"C:\Recovery-old"),
            true,
        ));
    }

    #[test]
    fn hidden_entry_filter_omits_dot_prefixed_entries_when_enabled() {
        let temp = TempDir::new();
        fs::write(temp.path().join(".hidden"), b"hidden").expect("create hidden file");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible file");

        let entries = load_entries_with_options(
            temp.path(),
            EntryLoadOptions {
                visibility: EntryVisibility::new(false, false),
                applications_view: false,
            },
        )
        .expect("load entries");

        assert_eq!(sorted_entry_names(&entries), vec!["visible.txt"]);
    }

    #[test]
    fn hidden_entry_filter_keeps_dot_prefixed_entries_when_disabled() {
        let temp = TempDir::new();
        fs::write(temp.path().join(".hidden"), b"hidden").expect("create hidden file");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible file");

        let entries = load_entries_with_options(
            temp.path(),
            EntryLoadOptions {
                visibility: EntryVisibility::new(true, true),
                applications_view: false,
            },
        )
        .expect("load entries");

        assert_eq!(sorted_entry_names(&entries), vec![".hidden", "visible.txt"]);
    }

    #[test]
    fn load_entries_omits_hidden_entries_when_show_hidden_files_is_false() {
        let temp = TempDir::new();
        fs::write(temp.path().join(".hidden"), b"hidden").expect("create hidden file");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible file");

        let entries = load_entries(temp.path(), false).expect("load entries");

        assert_eq!(sorted_entry_names(&entries), vec!["visible.txt"]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn load_entries_omits_windows_hidden_attribute_entries_when_show_hidden_files_is_false() {
        let temp = TempDir::new();
        let hidden = temp.path().join("hidden.txt");
        fs::write(&hidden, b"hidden").expect("create hidden file");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible file");
        set_windows_file_attributes(&hidden, FILE_ATTRIBUTE_HIDDEN);

        let hidden_off = load_entries(temp.path(), false).expect("load entries");
        let hidden_on = load_entries(temp.path(), true).expect("load entries");

        assert_eq!(sorted_entry_names(&hidden_off), vec!["visible.txt"]);
        assert_eq!(
            sorted_entry_names(&hidden_on),
            vec!["hidden.txt", "visible.txt"]
        );

        set_windows_file_attributes(&hidden, FILE_ATTRIBUTE_NORMAL);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn local_listing_preserves_file_size_and_modification_time() {
        let temp = TempDir::new();
        let file = temp.path().join("video.vob");
        fs::write(&file, b"video fixture").unwrap();
        let timestamp = filetime::FileTime::from_unix_time(1_700_000_000, 0);
        filetime::set_file_mtime(&file, timestamp).unwrap();
        for show_hidden in [false, true] {
            let entries = load_entries(temp.path(), show_hidden).unwrap();
            assert_eq!(entries, [FileEntry::from_path(file.clone()).unwrap()]);
            assert_eq!(entries[0].size, Some(13));
            assert_eq!(
                entries[0].modified,
                Some(std::time::UNIX_EPOCH + Duration::from_secs(1_700_000_000))
            );
        }
    }

    #[test]
    fn load_entries_keeps_hidden_entries_when_show_hidden_files_is_true() {
        let temp = TempDir::new();
        fs::write(temp.path().join(".hidden"), b"hidden").expect("create hidden file");
        fs::write(temp.path().join(".DS_Store"), b"metadata").expect("create metadata file");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible file");

        let entries = load_entries(temp.path(), true).expect("load entries");

        assert_eq!(sorted_entry_names(&entries), vec![".hidden", "visible.txt"]);
    }

    #[test]
    fn dot_and_hidden_attribute_visibility_are_independent() {
        let temp = TempDir::new();
        fs::write(temp.path().join(".dot"), b"dot").expect("create dot file");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible file");

        let neither = load_entries(temp.path(), EntryVisibility::new(false, false))
            .expect("load entries with both disabled");
        let dots = load_entries(temp.path(), EntryVisibility::new(true, false))
            .expect("load entries with dots enabled");
        let hidden = load_entries(temp.path(), EntryVisibility::new(false, true))
            .expect("load entries with hidden attributes enabled");
        let both = load_entries(temp.path(), EntryVisibility::new(true, true))
            .expect("load entries with both enabled");

        assert_eq!(sorted_entry_names(&neither), vec!["visible.txt"]);
        assert_eq!(sorted_entry_names(&dots), vec![".dot", "visible.txt"]);
        assert_eq!(sorted_entry_names(&hidden), vec!["visible.txt"]);
        assert_eq!(sorted_entry_names(&both), vec![".dot", "visible.txt"]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn dotfile_with_hidden_attribute_requires_both_visibility_options() {
        let temp = TempDir::new();
        let hidden_dot = temp.path().join(".hidden-dot");
        fs::write(&hidden_dot, b"hidden").expect("create hidden dot file");
        set_windows_file_attributes(&hidden_dot, FILE_ATTRIBUTE_HIDDEN);

        for visibility in [
            EntryVisibility::new(false, false),
            EntryVisibility::new(true, false),
            EntryVisibility::new(false, true),
        ] {
            assert!(
                load_entries(temp.path(), visibility)
                    .expect("load entries")
                    .is_empty()
            );
        }
        assert_eq!(
            sorted_entry_names(
                &load_entries(temp.path(), EntryVisibility::new(true, true)).expect("load entries")
            ),
            vec![".hidden-dot"]
        );

        set_windows_file_attributes(&hidden_dot, FILE_ATTRIBUTE_NORMAL);
    }

    #[test]
    fn metadata_entry_filter_omits_macos_metadata_names_even_when_hidden_filter_is_disabled() {
        let temp = TempDir::new();
        fs::write(temp.path().join(".DS_Store"), b"metadata").expect("create ds store file");
        fs::write(temp.path().join(".hidden"), b"hidden").expect("create hidden file");
        fs::write(temp.path().join(".localized"), b"metadata").expect("create localized file");
        fs::create_dir(temp.path().join("__MACOSX")).expect("create macos archive metadata dir");
        fs::write(temp.path().join("visible.txt"), b"visible").expect("create visible file");

        let entries = load_entries_with_options(
            temp.path(),
            EntryLoadOptions {
                visibility: EntryVisibility::new(true, true),
                applications_view: false,
            },
        )
        .expect("load entries");

        assert_eq!(sorted_entry_names(&entries), vec![".hidden", "visible.txt"]);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn applications_view_includes_direct_and_one_level_nested_app_bundles() {
        let temp = TempDir::new();
        let preview = temp.path().join("Preview.app");
        let utilities = temp.path().join("Utilities");
        let terminal = utilities.join("Terminal.app");
        let macports = temp.path().join("MacPorts");
        fs::create_dir(&preview).expect("create direct app");
        fs::create_dir(&utilities).expect("create utilities");
        fs::create_dir(&terminal).expect("create nested app");
        fs::create_dir(&macports).expect("create non-app folder");
        fs::write(temp.path().join("readme.txt"), b"not an app").expect("create file");

        let entries = load_entries_with_options(
            temp.path(),
            EntryLoadOptions {
                visibility: EntryVisibility::new(false, false),
                applications_view: true,
            },
        )
        .expect("load applications view");

        assert_eq!(sorted_entry_paths(&entries), vec![preview, terminal]);
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn applications_view_omits_hidden_direct_and_nested_app_bundles() {
        let temp = TempDir::new();
        let visible = temp.path().join("Visible.app");
        let hidden_direct = temp.path().join(".Hidden.app");
        let utilities = temp.path().join("Utilities");
        let hidden_nested = utilities.join(".Nested.app");
        fs::create_dir(&visible).expect("create visible app");
        fs::create_dir(&hidden_direct).expect("create hidden direct app");
        fs::create_dir(&utilities).expect("create utilities");
        fs::create_dir(&hidden_nested).expect("create hidden nested app");

        let entries = load_entries_with_options(
            temp.path(),
            EntryLoadOptions {
                visibility: EntryVisibility::new(false, false),
                applications_view: true,
            },
        )
        .expect("load applications view");

        assert_eq!(sorted_entry_paths(&entries), vec![visible]);
    }

    #[test]
    fn normal_entries_view_keeps_non_app_folders() {
        let temp = TempDir::new();
        let utilities = temp.path().join("Utilities");
        let terminal = utilities.join("Terminal.app");
        fs::create_dir(&utilities).expect("create utilities");
        fs::create_dir(&terminal).expect("create nested app");

        let entries = load_entries_with_options(
            temp.path(),
            EntryLoadOptions {
                visibility: EntryVisibility::new(true, true),
                applications_view: false,
            },
        )
        .expect("load normal view");

        assert_eq!(sorted_entry_names(&entries), vec!["Utilities"]);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_drive_filter_includes_this_pc_local_drive_types() {
        assert!(windows_drive_type_is_explorer_local(3));
        assert!(windows_drive_type_is_explorer_local(2));
        assert!(windows_drive_type_is_explorer_local(5));
        assert!(windows_drive_type_is_explorer_local(6));
        assert!(!windows_drive_type_is_explorer_local(4));
        assert!(!windows_drive_type_is_explorer_local(1));
        assert!(!windows_drive_type_is_explorer_local(0));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_drive_label_uses_custom_volume_name() {
        assert_eq!(
            windows_drive_display_label(r"C:\", Some("Work")),
            "Work (C:)"
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn windows_drive_label_falls_back_for_empty_volume_name() {
        assert_eq!(
            windows_drive_display_label(r"C:\", Some("")),
            "Local Disk (C:)"
        );
        assert_eq!(windows_drive_display_label(r"C:\", None), "Local Disk (C:)");
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn drive_display_label_uses_path_label_on_non_windows() {
        assert_eq!(drive_display_label(Path::new("/")), "/");
    }

    #[test]
    fn copy_engine_selection_defaults_to_delta_for_all_file_copies() {
        let temp = TempDir::new();
        let source_root = temp.path().join("source");
        let destination_root = temp.path().join("destination");
        fs::create_dir_all(&source_root).expect("create source root");
        fs::create_dir_all(&destination_root).expect("create destination root");
        let source = source_root.join("file.txt");
        let destination = destination_root.join("file.txt");

        let _source_volume = set_test_path_volume_key(&source_root, Some("source-volume"));
        let destination_volume =
            set_test_path_volume_key(&destination_root, Some("destination-volume"));
        assert_eq!(
            copy_engine_for_paths(&source, &destination, false),
            CopyEngine::ResumableDelta
        );
        assert!(!paths_are_on_same_volume(&source, &destination));

        drop(destination_volume);
        let destination_volume = set_test_path_volume_key(&destination_root, Some("source-volume"));
        assert_eq!(
            copy_engine_for_paths(&source, &destination, false),
            CopyEngine::ResumableDelta
        );
        assert!(paths_are_on_same_volume(&source, &destination));
        assert_eq!(
            copy_engine_for_paths(&source, &destination, true),
            CopyEngine::ResumableDelta
        );

        drop(destination_volume);
        let _destination_volume = set_test_path_volume_key(&destination_root, None);
        assert_eq!(
            copy_engine_for_paths(&source, &destination, false),
            CopyEngine::ResumableDelta
        );
        assert!(paths_are_on_same_volume(&source, &destination));
        assert_eq!(
            copy_engine_for_paths(&source, &destination, true),
            CopyEngine::ResumableDelta
        );
    }

    fn finished_summary(result: Result<FileOperationOutcome, String>) -> FileOperationSummary {
        match result.expect("file operation") {
            FileOperationOutcome::Finished(summary) => summary,
            FileOperationOutcome::Conflicts(conflicts) => {
                panic!(
                    "expected operation to finish, found {} conflicts",
                    conflicts.len()
                )
            }
        }
    }

    fn conflict_batch(result: Result<FileOperationOutcome, String>) -> FileConflictBatch {
        match result.expect("file operation") {
            FileOperationOutcome::Conflicts(conflicts) => conflicts,
            FileOperationOutcome::Finished(_) => panic!("expected file conflicts"),
        }
    }

    fn ready_job(result: Result<PreparedFileOperation, String>) -> FileOperationJob {
        match result.expect("prepared operation") {
            PreparedFileOperation::Ready(job) => job,
            PreparedFileOperation::Conflicts(conflicts) => {
                panic!(
                    "expected ready operation, found {} conflicts",
                    conflicts.len()
                )
            }
        }
    }

    fn prepared_conflict_batch(result: Result<PreparedFileOperation, String>) -> FileConflictBatch {
        match result.expect("prepared operation") {
            PreparedFileOperation::Conflicts(conflicts) => conflicts,
            PreparedFileOperation::Ready(_) => panic!("expected file conflicts"),
        }
    }

    fn temp_copy_files(path: &Path) -> Vec<PathBuf> {
        fs::read_dir(path)
            .expect("read temp files")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .filter(|path| {
                path.file_name()
                    .and_then(OsStr::to_str)
                    .is_some_and(|name| name.starts_with(".explorer-copy-"))
            })
            .collect()
    }

    fn assert_replaced_backup(
        copy_undo: &FileOperationCopyUndo,
        destination: &Path,
        expected_contents: &[u8],
    ) {
        assert_eq!(copy_undo.replaced_files.len(), 1);
        let replaced = &copy_undo.replaced_files[0];
        assert_eq!(replaced.destination, destination);
        assert_eq!(fs::read(&replaced.backup).unwrap(), expected_contents);
    }

    #[test]
    fn prepared_operation_counts_nested_file_totals() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let destination = temp.path().join("destination");
        fs::create_dir_all(source.join("nested")).expect("create nested source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(source.join("a.txt"), b"abc").expect("create first file");
        fs::write(source.join("nested").join("b.txt"), b"defg").expect("create second file");

        let job = ready_job(prepare_copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));

        assert_eq!(job.stats.total_files, 2);
        assert_eq!(job.stats.total_bytes, 7);
    }

    #[test]
    fn folder_copy_checks_existing_branches_before_creating_new_ones() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let destination = temp.path().join("destination");
        let target = destination.join("folder");
        fs::create_dir_all(source.join("new/empty")).unwrap();
        fs::create_dir_all(source.join("merge")).unwrap();
        fs::create_dir_all(target.join("merge")).unwrap();
        fs::write(source.join("new/a"), b"new").unwrap();
        fs::write(source.join("merge/b"), b"replacement").unwrap();
        fs::create_dir(target.join("merge/b")).unwrap();
        let prepare =
            || prepare_copy_paths_to_directory(std::slice::from_ref(&source), &destination);
        assert!(prepare().is_err());
        assert!(!target.join("new").exists());

        fs::remove_dir(target.join("merge/b")).unwrap();
        fs::write(target.join("merge/b"), b"keep").unwrap();
        let batch = prepared_conflict_batch(prepare());
        assert_eq!(batch.conflicts.len(), 1);
        assert_eq!(batch.conflicts[0].destination, target.join("merge/b"));
        assert!(!target.join("new").exists());
        execute_file_operation(batch.into_job(), ConflictChoice::Skip).unwrap();
        assert!(target.join("new/empty").is_dir());
        assert_eq!(fs::read(target.join("new/a")).unwrap(), b"new");
        assert_eq!(fs::read(target.join("merge/b")).unwrap(), b"keep");
    }

    #[test]
    fn copy_progress_reserves_full_completion_for_finished_operations() {
        let temp = TempDir::new();
        let source = temp.path().join("empty");
        let destination = temp.path().join("destination");
        fs::write(&source, []).unwrap();
        fs::create_dir(&destination).unwrap();
        let job = ready_job(prepare_copy_paths_to_directory(&[source], &destination));
        let mut progress = job.initial_progress();

        for total in [0, 100, u64::MAX] {
            progress.work_total_bytes = total;
            progress.work_completed_bytes = total;
            for phase in [
                FileOperationPhase::Copying,
                FileOperationPhase::Verifying,
                FileOperationPhase::Finalizing,
                FileOperationPhase::Cancelled,
            ] {
                progress.phase = phase;
                assert_eq!(progress.percent(), (total > 0).then_some(0.99));
            }
            progress.phase = FileOperationPhase::Finished;
            assert_eq!(progress.percent(), Some(1.0));
        }
    }

    #[test]
    fn parallel_copy_progress_tracks_transferring_finishing_and_queued_tasks() {
        let temp = TempDir::new();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::write(&source, b"data").unwrap();
        fs::create_dir(&destination).unwrap();
        let job = ready_job(prepare_copy_paths_to_directory(&[source], &destination));
        let mut progress = job.initial_progress();
        let mut workers = ParallelFileTaskProgress::new(3);
        let (tx, rx) = mpsc::channel();
        let mut publish = |event| {
            tx.send(event).unwrap();
            drain_parallel_file_task_events(&rx, &mut workers, &mut progress, &mut |_| {});
            (progress.phase, progress.current_item.clone())
        };
        let phase = |task_id, phase| ParallelFileTaskEvent::Phase {
            task_id,
            phase,
            current_item: Some(PathBuf::from(format!("item-{task_id}"))),
        };

        assert_eq!(
            publish(phase(0, FileOperationPhase::Copying)).0,
            FileOperationPhase::Copying
        );
        assert_eq!(
            publish(phase(1, FileOperationPhase::Finalizing)).0,
            FileOperationPhase::Copying
        );
        assert_eq!(
            publish(phase(0, FileOperationPhase::Verifying)),
            (FileOperationPhase::Verifying, Some(PathBuf::from("item-0")))
        );
        // A queued third task prevents the operation from claiming it is finishing.
        assert_eq!(
            publish(phase(0, FileOperationPhase::Finalizing)).0,
            FileOperationPhase::Preparing
        );
        assert_eq!(
            publish(phase(2, FileOperationPhase::Copying)).0,
            FileOperationPhase::Copying
        );
        assert_eq!(
            publish(phase(2, FileOperationPhase::Finalizing)).0,
            FileOperationPhase::Finalizing
        );
        for task_id in 0..3 {
            assert_eq!(
                publish(ParallelFileTaskEvent::Completed(task_id)).0,
                FileOperationPhase::Finalizing
            );
        }
        assert_eq!(progress.completed_files, 3);
        assert!(progress.percent().is_none_or(|percent| percent < 1.0));
    }

    #[test]
    fn copy_finishing_progress_covers_new_replaced_resumed_fallback_and_empty_files() {
        for verify in [false, true] {
            for scenario in ["new", "replace", "resume", "fallback", "empty"] {
                let temp = TempDir::new();
                let source = temp.path().join("file.bin");
                let directory = temp.path().join("destination");
                fs::create_dir(&directory).unwrap();
                let destination = directory.join("file.bin");
                let partial = directory.join("file.bin.partial");
                let data: &[u8] = if scenario == "empty" {
                    b""
                } else {
                    b"copied file contents"
                };
                fs::write(&source, data).unwrap();
                if scenario == "replace" {
                    fs::write(&destination, b"old contents").unwrap();
                }
                if scenario == "resume" {
                    fs::write(&partial, &data[..5]).unwrap();
                }
                let _rename_failure = (scenario == "fallback")
                    .then(|| set_test_replace_destination_failure(&destination));
                let mut job = match prepare_copy_paths_to_directory(&[source], &directory).unwrap()
                {
                    PreparedFileOperation::Ready(job) => job,
                    PreparedFileOperation::Conflicts(conflicts) => conflicts.into_job(),
                };
                job.set_copy_verify(verify);
                let mut events = Vec::new();
                let mut finishing_before_destination = false;
                let summary = execute_file_operation_with_progress(
                    job,
                    ConflictChoice::Replace,
                    Arc::new(AtomicBool::new(false)),
                    Arc::new(AtomicBool::new(false)),
                    |progress| {
                        if progress.phase == FileOperationPhase::Finalizing && !destination.exists()
                        {
                            finishing_before_destination = true;
                        }
                        events.push(progress);
                    },
                )
                .unwrap();

                assert_eq!(fs::read(&destination).unwrap(), data);
                assert!(!partial.exists());
                if scenario != "replace" {
                    assert!(finishing_before_destination, "{scenario}, verify={verify}");
                }
                assert!(
                    events
                        .iter()
                        .any(|progress| progress.phase == FileOperationPhase::Finalizing)
                );
                for progress in &events {
                    assert_eq!(
                        progress.percent() == Some(1.0),
                        progress.phase == FileOperationPhase::Finished
                    );
                }
                assert_eq!(events.last().unwrap().phase, FileOperationPhase::Finished);
                cleanup_copy_undo_backups(&summary.copy_undo);
            }
        }
    }

    #[test]
    fn parallel_folder_copy_reaches_full_progress_only_after_finishing() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let destination = temp.path().join("destination");
        fs::create_dir(&source).unwrap();
        fs::create_dir(&destination).unwrap();
        for index in 0..4 {
            fs::write(source.join(format!("file-{index}")), vec![index; 64 * 1024]).unwrap();
        }
        let mut job = ready_job(prepare_copy_paths_to_directory(&[source], &destination));
        job.set_copy_verify(false);
        let mut events = Vec::new();
        execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |progress| events.push(progress),
        )
        .unwrap();
        assert!(
            events
                .iter()
                .any(|progress| progress.phase == FileOperationPhase::Finalizing)
        );
        assert_eq!(events.last().unwrap().completed_files, 4);
        for progress in &events {
            assert_eq!(
                progress.percent() == Some(1.0),
                progress.phase == FileOperationPhase::Finished
            );
        }
        for index in 0..4 {
            assert_eq!(
                fs::read(destination.join("folder").join(format!("file-{index}"))).unwrap(),
                vec![index; 64 * 1024]
            );
        }
    }

    #[test]
    fn progress_copy_uses_temp_file_and_reports_bytes() {
        let temp = TempDir::new();
        let source = temp.path().join("large.bin");
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        let data = vec![7; COPY_BUFFER_SIZE + 128];
        fs::write(&source, &data).expect("create source");
        let job = ready_job(prepare_copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let mut progress_events = Vec::new();

        let summary = execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |progress| progress_events.push(progress),
        )
        .expect("copy with progress");

        let copied = destination.join("large.bin");
        assert_eq!(fs::read(&copied).unwrap(), data);
        assert_eq!(summary.destination_paths, vec![copied]);
        assert!(temp_copy_files(&destination).is_empty());
        assert!(
            progress_events
                .iter()
                .any(|progress| progress.copied_bytes > 0)
        );
        assert_eq!(
            progress_events.last().map(|progress| progress.phase),
            Some(FileOperationPhase::Finished)
        );
    }

    #[test]
    fn fresh_copy_defaults_to_no_readback_and_honors_opt_in() {
        let temp = TempDir::new();
        let source = temp.path().join("file.bin");
        let data = vec![19; COPY_BUFFER_SIZE + 128];
        fs::write(&source, &data).expect("create source");
        for verify in [None, Some(false), Some(true)] {
            let destination = temp.path().join(format!("destination-{verify:?}"));
            fs::create_dir(&destination).expect("create destination");
            let mut job = ready_job(prepare_copy_paths_to_directory_for_paste(
                std::slice::from_ref(&source),
                &destination,
            ));
            assert!(!job.copy_verify);
            let move_job = ready_job(prepare_move_paths_to_directory(
                std::slice::from_ref(&source),
                &destination,
            ));
            assert!(move_job.copy_verify);
            if let Some(verify) = verify {
                job.set_copy_verify(verify);
            }
            let mut progress_events = Vec::new();

            let copied = destination.join("file.bin");
            execute_file_operation_with_progress(
                job,
                ConflictChoice::Replace,
                Arc::new(AtomicBool::new(false)),
                Arc::new(AtomicBool::new(false)),
                |progress| {
                    if progress.percent() == Some(1.0) {
                        assert_eq!(progress.phase, FileOperationPhase::Finished);
                        assert!(copied.is_file());
                    }
                    progress_events.push(progress);
                },
            )
            .expect("fresh copy");

            assert_eq!(fs::read(&copied).unwrap(), data);
            let verified = verify == Some(true);
            assert_eq!(
                progress_events
                    .iter()
                    .any(|progress| progress.phase == FileOperationPhase::Verifying),
                verified,
            );
            let finished = progress_events.last().expect("finished progress");
            assert_eq!(
                finished.verified_bytes,
                data.len() as u64 * u64::from(verified)
            );
            assert_eq!(
                finished.work_total_bytes,
                data.len() as u64 + finished.verified_bytes
            );
        }
    }

    #[test]
    fn resumed_parallel_copy_reports_intermediate_bytes_for_large_file() {
        let temp = TempDir::new();
        let source = temp.path().join("large.bin");
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        let data = vec![5; COPY_BUFFER_SIZE * 9 + 128];
        fs::write(&source, &data).expect("create source");
        // A fresh APFS or reflink copy may be atomic. A saved prefix forces
        // a streamed transfer on every filesystem.
        let prefix = 1024;
        let partial =
            crate::explorer::resumable_copy::partial_path_for(&destination.join("large.bin"));
        fs::write(partial, &data[..prefix]).unwrap();
        let total_bytes = data.len() as u64;
        let job = ready_job(prepare_copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let mut progress_events = Vec::new();

        let summary = execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |progress| progress_events.push(progress),
        )
        .expect("copy with live progress");

        let copied = destination.join("large.bin");
        assert_eq!(fs::read(&copied).unwrap(), data);
        assert_eq!(summary.destination_paths, vec![copied]);
        assert!(progress_events.iter().any(|progress| {
            progress.phase == FileOperationPhase::Copying
                && progress.copied_bytes > prefix as u64
                && progress.copied_bytes < total_bytes
        }));
        assert_eq!(
            progress_events.last().map(|progress| progress.phase),
            Some(FileOperationPhase::Finished)
        );
    }

    #[test]
    fn finalize_copied_file_falls_back_to_verified_copy_when_rename_fails() {
        let temp = TempDir::new();
        let source = temp.path().join("source.txt");
        let partial = temp.path().join(".explorer-copy-partial");
        let destination = temp.path().join("destination.txt");
        fs::write(&source, b"finished data").expect("write source");
        fs::write(&partial, b"finished data").expect("write partial");
        let metadata = fs::metadata(&source).expect("source metadata");
        let _replace_failure = set_test_replace_destination_failure(&destination);
        let mut progress = FileOperationProgress {
            kind: FileOperationKind::Copy,
            phase: FileOperationPhase::Copying,
            total_bytes: metadata.len(),
            copied_bytes: metadata.len(),
            verified_bytes: 0,
            work_total_bytes: metadata.len(),
            work_completed_bytes: metadata.len(),
            mode: FileProgressMode::Bytes,
            total_files: 1,
            completed_files: 0,
            current_item: Some(source.clone()),
            cancellable: true,
        };

        finalize_copied_file(
            &source,
            &partial,
            &destination,
            &metadata,
            &Arc::new(AtomicBool::new(false)),
            &mut progress,
            &mut |_| {},
            CopyOptions::explorer_safe().with_post_write_verification(false),
        )
        .expect("fallback finalization");

        assert_eq!(fs::read(&destination).unwrap(), b"finished data");
        assert_eq!(progress.verified_bytes, metadata.len());
        assert!(!partial.exists());
    }

    #[test]
    fn finalize_copied_file_keeps_partial_when_fallback_verification_fails() {
        let temp = TempDir::new();
        let source = temp.path().join("source.txt");
        let partial = temp.path().join(".explorer-copy-partial");
        let destination = temp.path().join("destination.txt");
        fs::write(&source, b"source data").expect("write source");
        fs::write(&partial, b"wrong data").expect("write partial");
        let metadata = fs::metadata(&source).expect("source metadata");
        let _replace_failure = set_test_replace_destination_failure(&destination);
        let mut progress = FileOperationProgress {
            kind: FileOperationKind::Copy,
            phase: FileOperationPhase::Copying,
            total_bytes: metadata.len(),
            copied_bytes: metadata.len(),
            verified_bytes: 0,
            work_total_bytes: metadata.len(),
            work_completed_bytes: metadata.len(),
            mode: FileProgressMode::Bytes,
            total_files: 1,
            completed_files: 0,
            current_item: Some(source.clone()),
            cancellable: true,
        };

        let error = finalize_copied_file(
            &source,
            &partial,
            &destination,
            &metadata,
            &Arc::new(AtomicBool::new(false)),
            &mut progress,
            &mut |_| {},
            CopyOptions::explorer_safe(),
        )
        .expect_err("verification should fail");

        assert!(
            error.to_string().contains("fallback copy failed"),
            "{error}"
        );
        assert_eq!(fs::read(&partial).unwrap(), b"wrong data");
        assert!(!destination.exists());
        assert_ne!(progress.percent(), Some(1.0));
    }

    #[test]
    fn cancelling_delta_copy_preserves_partial_and_keeps_source() {
        let temp = TempDir::new();
        let source = temp.path().join("large.bin");
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        fs::write(&source, vec![9; COPY_BUFFER_SIZE + 128]).expect("create source");
        let job = ready_job(prepare_copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut requested_cancel = false;

        let result = execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            cancel.clone(),
            Arc::new(AtomicBool::new(false)),
            |progress| {
                assert_ne!(progress.percent(), Some(1.0));
                if progress.copied_bytes > 0 && !requested_cancel {
                    requested_cancel = true;
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );

        assert_eq!(result, Err(FileOperationError::Cancelled));
        assert!(source.exists());
        assert!(!destination.join("large.bin").exists());
        assert!(destination.join("large.bin.partial").exists());
        assert!(temp_copy_files(&destination).is_empty());
    }

    #[test]
    fn terminating_delta_copy_removes_partial_and_keeps_source() {
        let temp = TempDir::new();
        let source = temp.path().join("large.bin");
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        fs::write(&source, vec![11; COPY_BUFFER_SIZE + 128]).expect("create source");
        let job = ready_job(prepare_copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let cancel = Arc::new(AtomicBool::new(false));
        let terminate = Arc::new(AtomicBool::new(false));
        let mut requested_terminate = false;

        let result = execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            cancel.clone(),
            terminate.clone(),
            |progress| {
                if progress.copied_bytes > 0 && !requested_terminate {
                    requested_terminate = true;
                    terminate.store(true, Ordering::Relaxed);
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );

        assert_eq!(result, Err(FileOperationError::Cancelled));
        assert!(source.exists());
        assert!(!destination.join("large.bin").exists());
        assert!(temp_copy_files(&destination).is_empty());
    }

    #[test]
    fn terminating_before_resume_starts_removes_existing_partial() {
        let temp = TempDir::new();
        let source = temp.path().join("large.bin");
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        fs::write(&source, vec![13; COPY_BUFFER_SIZE + 128]).expect("create source");

        let job = ready_job(prepare_copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut requested_cancel = false;
        let result = execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            cancel.clone(),
            Arc::new(AtomicBool::new(false)),
            |progress| {
                if progress.copied_bytes > 0 && !requested_cancel {
                    requested_cancel = true;
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );
        assert_eq!(result, Err(FileOperationError::Cancelled));
        assert!(destination.join("large.bin.partial").exists());
        assert!(temp_copy_files(&destination).is_empty());

        let job = ready_job(prepare_copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let cancel = Arc::new(AtomicBool::new(false));
        let terminate = Arc::new(AtomicBool::new(false));
        let mut requested_terminate = false;
        let result = execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            cancel.clone(),
            terminate.clone(),
            |_| {
                if !requested_terminate {
                    requested_terminate = true;
                    terminate.store(true, Ordering::Relaxed);
                    cancel.store(true, Ordering::Relaxed);
                }
            },
        );

        assert_eq!(result, Err(FileOperationError::Cancelled));
        assert!(source.exists());
        assert!(!destination.join("large.bin").exists());
        assert!(!destination.join("large.bin.partial").exists());
        assert!(temp_copy_files(&destination).is_empty());
    }

    #[test]
    fn chunked_copy_preserves_modified_time() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        fs::write(&source, b"data").expect("create source");
        let modified = FileTime::from_unix_time(1_700_000_000, 0);
        filetime::set_file_mtime(&source, modified).expect("set modified time");
        let job = ready_job(prepare_copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));

        execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .expect("copy with metadata");

        let copied_metadata = fs::metadata(destination.join("file.txt")).unwrap();
        assert_eq!(
            FileTime::from_last_modification_time(&copied_metadata),
            modified
        );
    }

    #[test]
    fn move_file_to_directory() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"data").expect("create file");
        fs::create_dir(&destination).expect("create destination");

        let moved = move_paths_to_directory(std::slice::from_ref(&source), &destination)
            .expect("move file");
        let moved = finished_summary(Ok(moved));

        assert!(!source.exists());
        assert_eq!(fs::read(destination.join("file.txt")).unwrap(), b"data");
        assert_eq!(moved.destination_paths, vec![destination.join("file.txt")]);
        assert_eq!(moved.moved_source_paths, vec![source]);
    }

    #[test]
    fn move_directory_recursively_to_directory() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let nested = source.join("nested");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&nested).expect("create nested source");
        fs::write(nested.join("file.txt"), b"data").expect("create nested file");
        fs::create_dir(&destination).expect("create destination");

        let moved = move_paths_to_directory(std::slice::from_ref(&source), &destination)
            .expect("move directory");
        let moved = finished_summary(Ok(moved));

        assert!(!source.exists());
        assert_eq!(
            fs::read(destination.join("folder").join("nested").join("file.txt")).unwrap(),
            b"data"
        );
        assert_eq!(moved.destination_paths, vec![destination.join("folder")]);
        assert_eq!(moved.moved_source_paths, vec![source]);
    }

    #[test]
    fn copy_file_to_directory() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"data").expect("create file");
        fs::create_dir(&destination).expect("create destination");

        let copied = copy_paths_to_directory(std::slice::from_ref(&source), &destination)
            .expect("copy file");
        let copied = finished_summary(Ok(copied));

        assert_eq!(fs::read(&source).unwrap(), b"data");
        assert_eq!(fs::read(destination.join("file.txt")).unwrap(), b"data");
        assert_eq!(copied.destination_paths, vec![destination.join("file.txt")]);
        assert!(copied.moved_source_paths.is_empty());
    }

    #[test]
    fn copy_directory_recursively_to_directory() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let nested = source.join("nested");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&nested).expect("create nested source");
        fs::write(nested.join("file.txt"), b"data").expect("create nested file");
        fs::create_dir(&destination).expect("create destination");

        let copied = copy_paths_to_directory(std::slice::from_ref(&source), &destination)
            .expect("copy directory");
        let copied = finished_summary(Ok(copied));

        assert!(source.exists());
        assert_eq!(
            fs::read(destination.join("folder").join("nested").join("file.txt")).unwrap(),
            b"data"
        );
        assert_eq!(copied.destination_paths, vec![destination.join("folder")]);
    }

    #[test]
    fn copy_directory_update_leaves_destination_only_files() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let destination = temp.path().join("destination");
        fs::create_dir_all(source.join("nested")).expect("create source");
        fs::create_dir_all(destination.join("folder").join("nested")).expect("create destination");
        fs::write(source.join("nested").join("file.txt"), b"source").expect("write source");
        fs::write(
            destination.join("folder").join("nested").join("extra.txt"),
            b"extra",
        )
        .expect("write extra");

        let copied = copy_paths_to_directory(std::slice::from_ref(&source), &destination)
            .expect("copy directory");
        let copied = finished_summary(Ok(copied));

        assert_eq!(
            fs::read(destination.join("folder").join("nested").join("file.txt")).unwrap(),
            b"source"
        );
        assert_eq!(
            fs::read(destination.join("folder").join("nested").join("extra.txt")).unwrap(),
            b"extra"
        );
        assert_eq!(copied.destination_paths, vec![destination.join("folder")]);
    }

    #[test]
    fn parallel_copy_multiple_files_preserves_root_summary_order() {
        let temp = TempDir::new();
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        let sources = (0..8)
            .map(|index| {
                let source = temp.path().join(format!("file-{index}.txt"));
                fs::write(&source, format!("content-{index}")).expect("write source");
                source
            })
            .collect::<Vec<_>>();
        let mut progress_events = Vec::new();
        let job = ready_job(prepare_copy_paths_to_directory(&sources, &destination));

        let summary = execute_file_operation_with_progress(
            job,
            ConflictChoice::Replace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |progress| progress_events.push(progress),
        )
        .expect("copy files");

        for (index, source) in sources.iter().enumerate() {
            assert_eq!(
                fs::read(destination.join(source.file_name().unwrap())).unwrap(),
                format!("content-{index}").as_bytes()
            );
        }
        assert_eq!(
            summary.destination_paths,
            sources
                .iter()
                .map(|source| destination.join(source.file_name().unwrap()))
                .collect::<Vec<_>>()
        );
        assert_eq!(
            progress_events
                .last()
                .map(|progress| progress.completed_files),
            Some(8)
        );
    }

    #[test]
    fn copy_conflict_replace_overwrites_destination() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"source").expect("create source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(destination.join("file.txt"), b"existing").expect("create existing");

        let conflicts = conflict_batch(copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let summary =
            resolve_file_conflicts(conflicts, ConflictChoice::Replace).expect("replace conflict");

        assert_eq!(fs::read(&source).unwrap(), b"source");
        assert_eq!(fs::read(destination.join("file.txt")).unwrap(), b"source");
        assert_eq!(
            summary.destination_paths,
            vec![destination.join("file.txt")]
        );
        assert!(summary.copy_undo.created_files.is_empty());
        assert!(summary.copy_undo.created_directories.is_empty());
        assert_replaced_backup(
            &summary.copy_undo,
            &destination.join("file.txt"),
            b"existing",
        );
        cleanup_copy_undo_backups(&summary.copy_undo);
    }

    #[test]
    fn copy_conflict_replace_on_same_volume_uses_resumable_copy() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"aaaabbbbccccdddd").expect("create source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(destination.join("file.txt"), b"aaaaXXXXccccdddd").expect("create existing");
        let conflicts = prepared_conflict_batch(prepare_copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let mut progress_events = Vec::new();

        let summary = execute_file_operation_with_progress(
            conflicts.into_job(),
            ConflictChoice::Replace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |progress| progress_events.push(progress),
        )
        .expect("replace with resumable copy");

        assert_eq!(
            fs::read(destination.join("file.txt")).unwrap(),
            b"aaaabbbbccccdddd"
        );
        assert_eq!(
            summary.destination_paths,
            vec![destination.join("file.txt")]
        );
        assert_replaced_backup(
            &summary.copy_undo,
            &destination.join("file.txt"),
            b"aaaaXXXXccccdddd",
        );
        assert!(
            progress_events
                .iter()
                .any(|progress| progress.phase == FileOperationPhase::Verifying)
        );
        cleanup_copy_undo_backups(&summary.copy_undo);
    }

    #[test]
    fn copy_conflict_skip_leaves_files_unchanged() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"source").expect("create source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(destination.join("file.txt"), b"existing").expect("create existing");

        let conflicts = conflict_batch(copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let summary =
            resolve_file_conflicts(conflicts, ConflictChoice::Skip).expect("skip conflict");

        assert_eq!(fs::read(&source).unwrap(), b"source");
        assert_eq!(fs::read(destination.join("file.txt")).unwrap(), b"existing");
        assert!(summary.destination_paths.is_empty());
        assert!(summary.copy_undo.is_empty());
    }

    #[test]
    fn move_conflict_replace_overwrites_destination_and_removes_source() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"source").expect("create source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(destination.join("file.txt"), b"existing").expect("create existing");

        let conflicts = conflict_batch(move_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let summary =
            resolve_file_conflicts(conflicts, ConflictChoice::Replace).expect("replace conflict");

        assert!(!source.exists());
        assert_eq!(fs::read(destination.join("file.txt")).unwrap(), b"source");
        assert_eq!(
            summary.destination_paths,
            vec![destination.join("file.txt")]
        );
        assert_eq!(summary.moved_source_paths, vec![source]);
    }

    #[test]
    fn move_conflict_replace_across_known_volumes_uses_resumable_copy_before_removing_source() {
        let temp = TempDir::new();
        let source_root = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&source_root).expect("create source root");
        fs::create_dir(&destination).expect("create destination");
        let source = source_root.join("file.txt");
        fs::write(&source, b"aaaabbbbccccdddd").expect("create source");
        fs::write(destination.join("file.txt"), b"aaaaXXXXccccdddd").expect("create existing");
        let _source_volume = set_test_path_volume_key(&source_root, Some("source-volume"));
        let _destination_volume =
            set_test_path_volume_key(&destination, Some("destination-volume"));
        let conflicts = prepared_conflict_batch(prepare_move_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let mut progress_events = Vec::new();

        let summary = execute_file_operation_with_progress(
            conflicts.into_job(),
            ConflictChoice::Replace,
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            |progress| progress_events.push(progress),
        )
        .expect("replace with resumable copy");

        assert!(!source.exists());
        assert_eq!(
            fs::read(destination.join("file.txt")).unwrap(),
            b"aaaabbbbccccdddd"
        );
        assert_eq!(
            summary.destination_paths,
            vec![destination.join("file.txt")]
        );
        assert_eq!(summary.moved_source_paths, vec![source]);
        assert!(
            progress_events
                .iter()
                .any(|progress| progress.phase == FileOperationPhase::Indexing)
        );
        assert!(
            progress_events
                .iter()
                .any(|progress| progress.phase == FileOperationPhase::Verifying)
        );
    }

    #[test]
    fn move_conflict_skip_leaves_files_unchanged() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        let destination = temp.path().join("destination");
        fs::write(&source, b"source").expect("create source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(destination.join("file.txt"), b"existing").expect("create existing");

        let conflicts = conflict_batch(move_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let summary =
            resolve_file_conflicts(conflicts, ConflictChoice::Skip).expect("skip conflict");

        assert_eq!(fs::read(&source).unwrap(), b"source");
        assert_eq!(fs::read(destination.join("file.txt")).unwrap(), b"existing");
        assert!(summary.destination_paths.is_empty());
        assert!(summary.moved_source_paths.is_empty());
    }

    #[test]
    fn multiple_conflicts_replace_applies_to_all_conflicts() {
        let temp = TempDir::new();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir(&source).expect("create source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(source.join("a.txt"), b"new a").expect("create source a");
        fs::write(source.join("b.txt"), b"new b").expect("create source b");
        fs::write(destination.join("a.txt"), b"old a").expect("create destination a");
        fs::write(destination.join("b.txt"), b"old b").expect("create destination b");

        let conflicts = conflict_batch(copy_paths_to_directory(
            &[source.join("a.txt"), source.join("b.txt")],
            &destination,
        ));
        assert_eq!(conflicts.len(), 2);

        let summary =
            resolve_file_conflicts(conflicts, ConflictChoice::Replace).expect("replace conflicts");

        assert_eq!(fs::read(destination.join("a.txt")).unwrap(), b"new a");
        assert_eq!(fs::read(destination.join("b.txt")).unwrap(), b"new b");
        assert_eq!(summary.copy_undo.replaced_files.len(), 2);
        cleanup_copy_undo_backups(&summary.copy_undo);
    }

    #[test]
    fn multiple_conflicts_skip_applies_to_all_conflicts() {
        let temp = TempDir::new();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir(&source).expect("create source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(source.join("a.txt"), b"new a").expect("create source a");
        fs::write(source.join("b.txt"), b"new b").expect("create source b");
        fs::write(destination.join("a.txt"), b"old a").expect("create destination a");
        fs::write(destination.join("b.txt"), b"old b").expect("create destination b");

        let conflicts = conflict_batch(copy_paths_to_directory(
            &[source.join("a.txt"), source.join("b.txt")],
            &destination,
        ));
        assert_eq!(conflicts.len(), 2);

        let summary =
            resolve_file_conflicts(conflicts, ConflictChoice::Skip).expect("skip conflicts");

        assert_eq!(fs::read(destination.join("a.txt")).unwrap(), b"old a");
        assert_eq!(fs::read(destination.join("b.txt")).unwrap(), b"old b");
        assert!(summary.destination_paths.is_empty());
    }

    #[test]
    fn mixed_conflicting_and_non_conflicting_files_continue_after_skip() {
        let temp = TempDir::new();
        let source = temp.path().join("source");
        let destination = temp.path().join("destination");
        fs::create_dir(&source).expect("create source");
        fs::create_dir(&destination).expect("create destination");
        fs::write(source.join("conflict.txt"), b"new").expect("create conflict source");
        fs::write(source.join("new.txt"), b"new file").expect("create non-conflict source");
        fs::write(destination.join("conflict.txt"), b"old").expect("create conflict destination");

        let conflicts = conflict_batch(copy_paths_to_directory(
            &[source.join("conflict.txt"), source.join("new.txt")],
            &destination,
        ));
        let summary =
            resolve_file_conflicts(conflicts, ConflictChoice::Skip).expect("skip conflicts");

        assert_eq!(fs::read(destination.join("conflict.txt")).unwrap(), b"old");
        assert_eq!(fs::read(destination.join("new.txt")).unwrap(), b"new file");
        assert_eq!(summary.destination_paths, vec![destination.join("new.txt")]);
    }

    #[test]
    fn duplicate_destination_names_fail_before_copying() {
        let temp = TempDir::new();
        let first = temp.path().join("first");
        let second = temp.path().join("second");
        let destination = temp.path().join("destination");
        fs::create_dir_all(&first).expect("create first");
        fs::create_dir_all(&second).expect("create second");
        fs::create_dir(&destination).expect("create destination");
        let first_file = first.join("file.txt");
        let second_file = second.join("file.txt");
        fs::write(&first_file, b"first").expect("create first file");
        fs::write(&second_file, b"second").expect("create second file");

        let error = copy_paths_to_directory(&[first_file, second_file], &destination)
            .expect_err("duplicate names should fail");

        assert!(error.contains("Multiple selected items are named file.txt"));
        assert!(!destination.join("file.txt").exists());
    }

    #[test]
    fn same_directory_move_is_no_op() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");

        let moved =
            move_paths_to_directory(std::slice::from_ref(&source), temp.path()).expect("move noop");
        let moved = finished_summary(Ok(moved));

        assert!(moved.destination_paths.is_empty());
        assert_eq!(fs::read(&source).unwrap(), b"data");
    }

    #[test]
    fn moving_directory_into_descendant_fails() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let descendant = source.join("child");
        fs::create_dir_all(&descendant).expect("create descendant");

        let error = move_paths_to_directory(std::slice::from_ref(&source), &descendant)
            .expect_err("descendant move should fail");

        assert!(error.contains("Cannot move folder into itself"));
        assert!(source.exists());
        assert!(descendant.exists());
    }

    #[test]
    fn paste_copy_in_same_directory_uses_windows_copy_names() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");
        fs::write(temp.path().join("file - Copy.txt"), b"existing").expect("create first copy");

        let copied = copy_paths_to_directory_for_paste(std::slice::from_ref(&source), temp.path())
            .expect("paste copy");
        let copied = finished_summary(Ok(copied));

        assert_eq!(
            copied.destination_paths,
            vec![temp.path().join("file - Copy (2).txt")]
        );
        assert_eq!(fs::read(&source).unwrap(), b"data");
        assert_eq!(
            fs::read(temp.path().join("file - Copy (2).txt")).unwrap(),
            b"data"
        );
    }

    #[test]
    fn paste_copy_directory_in_same_directory_uses_copy_name() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        fs::create_dir(&source).expect("create source directory");
        fs::write(source.join("nested.txt"), b"data").expect("create nested file");

        let copied = copy_paths_to_directory_for_paste(std::slice::from_ref(&source), temp.path())
            .expect("paste copy");
        let copied = finished_summary(Ok(copied));

        let copied_folder = temp.path().join("folder - Copy");
        assert_eq!(copied.destination_paths, vec![copied_folder.clone()]);
        assert_eq!(fs::read(copied_folder.join("nested.txt")).unwrap(), b"data");
    }

    #[test]
    fn link_file_uses_shortcut_name_and_preserves_source() {
        let temp = TempDir::new();
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");

        let linked = finished_summary(create_links_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let shortcut = test_shortcut_path(&destination, "file.txt", 1);

        assert_eq!(linked.kind, FileOperationKind::Link);
        assert_eq!(linked.destination_paths, vec![shortcut.clone()]);
        assert_eq!(linked.copy_undo.created_files, vec![shortcut.clone()]);
        assert!(source.exists());
        assert!(fs::symlink_metadata(&shortcut).is_ok());

        #[cfg(unix)]
        assert_eq!(fs::read_link(&shortcut).unwrap(), source);

        #[cfg(target_os = "windows")]
        {
            let entry = FileEntry::from_path(shortcut).expect("shortcut entry");
            let (_, target) = entry
                .pending_shell_shortcut_target()
                .expect("shortcut target");
            assert_eq!(
                fs::canonicalize(target).unwrap(),
                fs::canonicalize(source).unwrap()
            );
        }
    }

    #[test]
    fn link_directory_uses_shortcut_name_and_preserves_source() {
        let temp = TempDir::new();
        let destination = temp.path().join("destination");
        fs::create_dir(&destination).expect("create destination");
        let source = temp.path().join("folder");
        fs::create_dir(&source).expect("create source directory");

        let linked = finished_summary(create_links_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        let shortcut = test_shortcut_path(&destination, "folder", 1);

        assert_eq!(linked.destination_paths, vec![shortcut.clone()]);
        assert_eq!(linked.copy_undo.created_files, vec![shortcut.clone()]);
        assert!(source.is_dir());
        assert!(fs::symlink_metadata(&shortcut).is_ok());

        #[cfg(unix)]
        assert_eq!(fs::read_link(&shortcut).unwrap(), source);
    }

    #[test]
    fn link_in_same_directory_increments_shortcut_names() {
        let temp = TempDir::new();
        let source = temp.path().join("file.txt");
        fs::write(&source, b"data").expect("create source");
        fs::write(test_shortcut_path(temp.path(), "file.txt", 1), b"existing")
            .expect("create existing shortcut name");

        let linked = finished_summary(create_links_to_directory(
            std::slice::from_ref(&source),
            temp.path(),
        ));
        let shortcut = test_shortcut_path(temp.path(), "file.txt", 2);

        assert_eq!(linked.destination_paths, vec![shortcut.clone()]);
        assert!(fs::symlink_metadata(shortcut).is_ok());
    }

    #[test]
    fn folder_merge_copies_non_conflicting_nested_files() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let destination = temp.path().join("destination");
        fs::create_dir_all(source.join("nested")).expect("create source nested");
        fs::create_dir_all(destination.join("folder")).expect("create destination folder");
        fs::write(source.join("nested").join("file.txt"), b"data").expect("create source file");

        let summary = finished_summary(copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));

        assert_eq!(
            fs::read(destination.join("folder").join("nested").join("file.txt")).unwrap(),
            b"data"
        );
        assert_eq!(summary.destination_paths, vec![destination.join("folder")]);
        assert_eq!(
            summary.copy_undo.created_files,
            vec![destination.join("folder").join("nested").join("file.txt")]
        );
        assert_eq!(
            summary.copy_undo.created_directories,
            vec![destination.join("folder").join("nested")]
        );
        assert!(summary.copy_undo.replaced_files.is_empty());
    }

    #[test]
    fn folder_merge_includes_nested_file_conflicts_in_global_choice() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let destination = temp.path().join("destination");
        let destination_folder = destination.join("folder");
        fs::create_dir_all(source.join("nested")).expect("create source nested");
        fs::create_dir_all(destination_folder.join("nested")).expect("create destination nested");
        fs::write(source.join("nested").join("file.txt"), b"new").expect("create source file");
        fs::write(destination_folder.join("nested").join("file.txt"), b"old")
            .expect("create destination file");

        let conflicts = conflict_batch(copy_paths_to_directory(
            std::slice::from_ref(&source),
            &destination,
        ));
        assert_eq!(conflicts.len(), 1);

        let summary =
            resolve_file_conflicts(conflicts, ConflictChoice::Replace).expect("replace nested");

        assert_eq!(
            fs::read(destination_folder.join("nested").join("file.txt")).unwrap(),
            b"new"
        );
        assert_replaced_backup(
            &summary.copy_undo,
            &destination_folder.join("nested").join("file.txt"),
            b"old",
        );
        cleanup_copy_undo_backups(&summary.copy_undo);
    }

    #[test]
    fn paste_copy_directory_into_descendant_fails() {
        let temp = TempDir::new();
        let source = temp.path().join("folder");
        let descendant = source.join("child");
        fs::create_dir_all(&descendant).expect("create descendant directory");

        let error = copy_paths_to_directory_for_paste(std::slice::from_ref(&source), &descendant)
            .expect_err("descendant copy should fail");

        assert!(error.contains("Cannot copy folder into itself"));
    }

    #[test]
    fn permanent_delete_removes_files_and_directories() {
        let temp = TempDir::new();
        let file = temp.path().join("file.txt");
        let folder = temp.path().join("folder");
        fs::write(&file, b"data").expect("create file");
        fs::create_dir(&folder).expect("create folder");
        fs::write(folder.join("nested.txt"), b"data").expect("create nested file");

        remove_paths_permanently(&[file.clone(), folder.clone()]).expect("delete paths");

        assert!(!file.exists());
        assert!(!folder.exists());
    }

    #[test]
    fn permanent_delete_existing_paths_ignores_already_missing_paths() {
        let temp = TempDir::new();
        let file = temp.path().join("file.txt");
        let missing = temp.path().join("missing.txt");
        fs::write(&file, b"data").expect("create file");

        let removed_any = remove_existing_paths_permanently(&[file.clone(), missing.clone()])
            .expect("delete existing paths");

        assert!(removed_any);
        assert!(!file.exists());
        assert!(!missing.exists());
        assert!(
            !remove_existing_paths_permanently(std::slice::from_ref(&missing))
                .expect("ignore missing path")
        );
    }

    #[test]
    fn remote_delete_cancellation_stops_before_sftp_preflight() {
        let cancel = AtomicBool::new(true);
        let remote_path = super::super::remote_fs::RemoteLocation::parse(
            "sftp://example.invalid/folder/item.txt",
        )
        .unwrap()
        .provider_path();
        let mut snapshots = Vec::new();

        let result =
            remove_remote_paths_permanently_with_progress(&[remote_path], &cancel, |progress| {
                snapshots.push(progress)
            });

        assert_eq!(
            result,
            Err(RemoteDeleteError::Cancelled { deleted_any: false })
        );
        assert_eq!(
            snapshots.first().unwrap().phase,
            RemoteDeletePhase::Preparing
        );
        assert_eq!(
            snapshots.last().unwrap().phase,
            RemoteDeletePhase::Cancelled
        );
        assert_eq!(snapshots.last().unwrap().completed_items, 0);
    }

    #[test]
    fn remote_delete_progress_is_based_on_selected_roots() {
        let progress = RemoteDeleteProgress {
            phase: RemoteDeletePhase::Deleting,
            total_items: 5,
            completed_items: 2,
            current_item: Some(PathBuf::from("nested/descendant.txt")),
        };

        assert_eq!(progress.percent(), 0.4);
        assert_eq!(
            progress.current_item,
            Some(PathBuf::from("nested/descendant.txt"))
        );
    }

    #[test]
    fn trash_delete_missing_selection_errors() {
        assert!(trash_paths(&[]).is_err());
    }
}
