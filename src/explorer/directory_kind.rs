use crate::explorer::filesystem::{
    macos_applications_dir, macos_bin_dir, user_home_dir, windows_local_os_drive_root,
};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DirectoryKind {
    Home,
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Music,
    Videos,
    Applications,
    Bin,
    Drive,
    DriveWindows,
    DriveWsl,
}

#[derive(Default)]
pub(super) struct DirectoryKinds {
    known_folders: OnceLock<Vec<(PathBuf, DirectoryKind)>>,
    drives: OnceLock<Vec<(PathBuf, DirectoryKind)>>,
}

pub(super) static DIRECTORY_KINDS: DirectoryKinds = DirectoryKinds {
    known_folders: OnceLock::new(),
    drives: OnceLock::new(),
};

impl DirectoryKinds {
    pub(super) fn preload_known_folders(
        &self,
        discover: impl FnOnce() -> Vec<(PathBuf, DirectoryKind)>,
    ) {
        self.known_folders.get_or_init(discover);
    }

    pub(super) fn preload_drives(&self, roots: &[PathBuf], wsl_roots: &[PathBuf]) {
        self.drives.get_or_init(|| {
            let mut drives = Vec::new();
            if let Some(root) = windows_local_os_drive_root() {
                drives.push((root, DirectoryKind::DriveWindows));
            }
            drives.extend(
                roots
                    .iter()
                    .map(|root| (root.clone(), DirectoryKind::Drive)),
            );
            drives.extend(
                wsl_roots
                    .iter()
                    .map(|root| (root.clone(), DirectoryKind::DriveWsl)),
            );
            drives
        });
    }

    // Renderers must never wait for either background scan.
    pub(super) fn resolve(&self, path: &Path) -> Option<DirectoryKind> {
        self.drives
            .get()
            .into_iter()
            .chain(self.known_folders.get())
            .flatten()
            .find(|(p, _)| p == path)
            .map(|(_, kind)| *kind)
    }
}

pub(super) fn discover_known_folders() -> Vec<(PathBuf, DirectoryKind)> {
    let home = user_home_dir();
    let mut folders = Vec::new();
    if let Some(path) = &home {
        folders.push((path.clone(), DirectoryKind::Home));
    }

    #[cfg(target_os = "windows")]
    let user_folders = {
        use crate::explorer::filesystem::known_folder_path_with_flags;
        use windows::Win32::UI::Shell::{
            FOLDERID_Desktop, FOLDERID_Documents, FOLDERID_Downloads, FOLDERID_Music,
            FOLDERID_Pictures, FOLDERID_Videos, KF_FLAG_DONT_VERIFY,
        };

        // Resolve redirected paths without probing each target. Pins check existence separately.
        [
            (FOLDERID_Desktop, DirectoryKind::Desktop),
            (FOLDERID_Documents, DirectoryKind::Documents),
            (FOLDERID_Downloads, DirectoryKind::Downloads),
            (FOLDERID_Pictures, DirectoryKind::Pictures),
            (FOLDERID_Videos, DirectoryKind::Videos),
            (FOLDERID_Music, DirectoryKind::Music),
        ]
        .map(|(id, kind)| (known_folder_path_with_flags(&id, KF_FLAG_DONT_VERIFY), kind))
    };

    #[cfg(not(target_os = "windows"))]
    let user_folders = {
        use crate::explorer::filesystem::{
            user_desktop_dir, user_documents_dir, user_downloads_dir, user_music_dir,
            user_pictures_dir, user_videos_dir,
        };

        let home = home.as_deref();
        [
            (user_desktop_dir(home), DirectoryKind::Desktop),
            (user_documents_dir(home), DirectoryKind::Documents),
            (user_downloads_dir(home), DirectoryKind::Downloads),
            (user_pictures_dir(home), DirectoryKind::Pictures),
            (user_videos_dir(home), DirectoryKind::Videos),
            (user_music_dir(home), DirectoryKind::Music),
        ]
    };
    for (path, kind) in user_folders.into_iter().chain([
        (macos_applications_dir(), DirectoryKind::Applications),
        (macos_bin_dir(home.as_deref()), DirectoryKind::Bin),
    ]) {
        if let Some(path) = path {
            folders.push((path, kind));
        }
    }
    folders
}

pub fn resolve_directory_kind(path: &Path) -> Option<DirectoryKind> {
    DIRECTORY_KINDS.resolve(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_and_drive_scans_publish_independently() {
        let kinds = DirectoryKinds::default();
        let drive = PathBuf::from("drive");
        let wsl = PathBuf::from("wsl");
        kinds.preload_drives(std::slice::from_ref(&drive), std::slice::from_ref(&wsl));
        assert_eq!(kinds.resolve(&drive), Some(DirectoryKind::Drive));
        assert_eq!(kinds.resolve(&wsl), Some(DirectoryKind::DriveWsl));
        assert!(kinds.known_folders.get().is_none());

        kinds.preload_known_folders(|| vec![(drive.clone(), DirectoryKind::Documents)]);
        kinds.preload_known_folders(|| panic!("known folders should only be scanned once"));
        assert_eq!(kinds.resolve(&drive), Some(DirectoryKind::Drive));
        assert_eq!(kinds.resolve(&drive.join("Documents")), None);
    }

    #[test]
    fn known_folders_match_platform_paths() {
        use crate::explorer::filesystem::{
            user_desktop_dir, user_documents_dir, user_downloads_dir, user_music_dir,
            user_pictures_dir, user_videos_dir,
        };

        let folders = discover_known_folders();
        let home = user_home_dir();
        let home = home.as_deref();
        for (path, kind) in [
            (user_desktop_dir(home), DirectoryKind::Desktop),
            (user_documents_dir(home), DirectoryKind::Documents),
            (user_downloads_dir(home), DirectoryKind::Downloads),
            (user_pictures_dir(home), DirectoryKind::Pictures),
            (user_videos_dir(home), DirectoryKind::Videos),
            (user_music_dir(home), DirectoryKind::Music),
            (macos_applications_dir(), DirectoryKind::Applications),
            (macos_bin_dir(home), DirectoryKind::Bin),
        ] {
            if let Some(path) = path {
                assert!(folders.contains(&(path, kind)), "missing {kind:?}");
            }
        }
    }
}
