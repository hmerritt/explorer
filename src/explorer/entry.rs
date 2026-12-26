use std::{
    ffi::OsStr,
    fs::{self, Metadata},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FileEntry {
    pub(super) path: PathBuf,
    pub(super) name: String,
    pub(super) kind: EntryKind,
    pub(super) modified: Option<SystemTime>,
    pub(super) size: Option<u64>,
    pub(super) regular_file: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum EntryKind {
    Directory,
    File,
    DirectoryLink(DirectoryLinkKind),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum DirectoryLinkKind {
    FilesystemLink,
    ShellShortcut {
        target: PathBuf,
        target_kind: ShellShortcutTargetKind,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ShellShortcutTargetKind {
    Pending,
    Directory,
    NonDirectory,
}

impl FileEntry {
    pub(super) fn from_provider(
        path: PathBuf,
        name: String,
        is_directory: bool,
        size: Option<u64>,
        modified: Option<SystemTime>,
    ) -> Self {
        Self {
            path,
            name,
            kind: if is_directory {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            modified,
            size: (!is_directory).then_some(size).flatten(),
            regular_file: false,
        }
    }

    pub(super) fn from_path(path: PathBuf) -> Option<Self> {
        if super::portable_devices::is_portable_path(&path) {
            let item = super::portable_devices::metadata(&path)?;
            return Some(Self::from_provider(
                path,
                item.name,
                item.is_directory,
                item.size,
                item.modified,
            ));
        }
        let link_metadata = fs::symlink_metadata(&path).ok()?;
        Self::from_path_with_link_metadata(path, link_metadata)
    }

    pub(super) fn from_path_with_link_metadata(
        path: PathBuf,
        link_metadata: Metadata,
    ) -> Option<Self> {
        let target_metadata = if is_filesystem_directory_link(&link_metadata) {
            Some(fs::metadata(&path).ok()?)
        } else {
            None
        };
        let metadata = target_metadata.as_ref().unwrap_or(&link_metadata);
        let name = path.file_name()?.to_string_lossy().into_owned();
        let kind = entry_kind(&path, &link_metadata, metadata);

        Some(Self {
            path,
            name,
            size: display_size(&kind, &link_metadata),
            regular_file: metadata.is_file(),
            modified: link_metadata.modified().ok(),
            kind,
        })
    }

    #[cfg(test)]
    pub(super) fn test(
        name: &str,
        is_dir: bool,
        size: Option<u64>,
        modified: Option<SystemTime>,
    ) -> Self {
        Self {
            path: PathBuf::from(name),
            name: name.to_owned(),
            kind: if is_dir {
                EntryKind::Directory
            } else {
                EntryKind::File
            },
            modified,
            size,
            regular_file: !is_dir,
        }
    }

    #[cfg(test)]
    pub(super) fn test_directory_link(name: &str, link_kind: DirectoryLinkKind) -> Self {
        Self {
            path: PathBuf::from(name),
            name: name.to_owned(),
            kind: EntryKind::DirectoryLink(link_kind),
            regular_file: false,
            modified: None,
            size: None,
        }
    }

    pub(super) fn is_directory_like(&self) -> bool {
        matches!(
            self.kind,
            EntryKind::Directory
                | EntryKind::DirectoryLink(DirectoryLinkKind::FilesystemLink)
                | EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
                    target_kind: ShellShortcutTargetKind::Directory,
                    ..
                })
        )
    }

    pub(super) fn sorts_as_directory(&self) -> bool {
        matches!(
            self.kind,
            EntryKind::Directory | EntryKind::DirectoryLink(DirectoryLinkKind::FilesystemLink)
        )
    }

    pub(super) fn is_real_directory(&self) -> bool {
        matches!(self.kind, EntryKind::Directory)
    }

    pub(super) fn is_open_with_target(&self) -> bool {
        matches!(self.kind, EntryKind::File)
    }

    pub(super) fn set_folder_size(&mut self, size: Option<u64>) -> bool {
        if !self.is_real_directory() || self.size == size {
            return false;
        }

        self.size = size;
        true
    }

    pub(super) fn uses_directory_shortcut_icon(&self) -> bool {
        matches!(
            self.kind,
            EntryKind::DirectoryLink(DirectoryLinkKind::FilesystemLink)
                | EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
                    target_kind: ShellShortcutTargetKind::Directory,
                    ..
                })
        )
    }

    pub(super) fn is_app_bundle(&self) -> bool {
        #[cfg(target_os = "macos")]
        {
            self.is_directory_like()
                && self
                    .path
                    .extension()
                    .and_then(OsStr::to_str)
                    .is_some_and(|extension| extension.eq_ignore_ascii_case("app"))
        }

        #[cfg(not(target_os = "macos"))]
        {
            false
        }
    }

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn uses_app_bundle_icon(&self) -> bool {
        self.is_app_bundle()
    }

    pub(super) fn display_name(&self) -> &str {
        let suffix_start = self.name.len().saturating_sub(4);

        if self.is_app_bundle()
            && self
                .name
                .get(suffix_start..)
                .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".app"))
        {
            &self.name[..suffix_start]
        } else if self
            .name
            .get(suffix_start..)
            .is_some_and(|suffix| suffix.eq_ignore_ascii_case(".lnk"))
        {
            &self.name[..suffix_start]
        } else {
            &self.name
        }
    }

    pub(super) fn display_name_with_extensions(&self, show_file_name_extensions: bool) -> &str {
        let display_name = self.display_name();

        if show_file_name_extensions || self.is_directory_like() {
            return display_name;
        }

        match display_name.rfind('.') {
            Some(0) | None => display_name,
            Some(dot) => &display_name[..dot],
        }
    }

    pub(super) fn navigation_path(&self) -> &Path {
        match &self.kind {
            EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
                target,
                target_kind: ShellShortcutTargetKind::Directory,
            }) => target,
            EntryKind::Directory | EntryKind::DirectoryLink(_) | EntryKind::File => &self.path,
        }
    }

    pub(super) fn drop_target_path(&self) -> &Path {
        self.navigation_path()
    }

    pub(super) fn type_label(&self) -> String {
        if self.is_app_bundle() {
            return "Application".to_owned();
        }

        match self.kind {
            EntryKind::Directory | EntryKind::DirectoryLink(DirectoryLinkKind::FilesystemLink) => {
                return "File folder".to_owned();
            }
            EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
                target_kind: ShellShortcutTargetKind::Directory,
                ..
            }) => {
                return "Shortcut".to_owned();
            }
            EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut { .. }) | EntryKind::File => {
            }
        }

        let type_path = if super::trash::is_item(&self.path)
            || super::media::is_media(&self.path)
            || super::remote_fs::is_remote(&self.path)
        {
            Path::new(&self.name)
        } else {
            &self.path
        };
        let Some(extension) = type_path.extension().and_then(OsStr::to_str) else {
            return "File".to_owned();
        };

        format!("{} File", extension.to_uppercase())
    }

    pub(super) fn pending_shell_shortcut_target(&self) -> Option<(PathBuf, PathBuf)> {
        match &self.kind {
            EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
                target,
                target_kind: ShellShortcutTargetKind::Pending,
            }) => Some((self.path.clone(), target.clone())),
            _ => None,
        }
    }

    pub(super) fn resolve_shell_shortcut_target_kind(
        &mut self,
        target_kind: ShellShortcutTargetKind,
    ) {
        if let EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
            target_kind: current,
            ..
        }) = &mut self.kind
        {
            *current = target_kind;
            if target_kind == ShellShortcutTargetKind::Directory {
                self.size = None;
            }
        }
    }
}

fn entry_kind(path: &Path, link_metadata: &Metadata, metadata: &Metadata) -> EntryKind {
    if metadata.is_dir() {
        if is_filesystem_directory_link(link_metadata) {
            EntryKind::DirectoryLink(DirectoryLinkKind::FilesystemLink)
        } else {
            EntryKind::Directory
        }
    } else if let Some(target) = shell_shortcut_target(path) {
        EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
            target,
            target_kind: ShellShortcutTargetKind::Pending,
        })
    } else {
        EntryKind::File
    }
}

fn display_size(kind: &EntryKind, link_metadata: &Metadata) -> Option<u64> {
    match kind {
        EntryKind::Directory | EntryKind::DirectoryLink(DirectoryLinkKind::FilesystemLink) => None,
        EntryKind::File | EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut { .. }) => {
            Some(link_metadata.len())
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub(super) fn is_filesystem_directory_link(link_metadata: &Metadata) -> bool {
    link_metadata.file_type().is_symlink()
}

#[cfg(target_os = "windows")]
pub(super) fn is_filesystem_directory_link(link_metadata: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

    link_metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0
}

#[cfg(not(target_os = "windows"))]
pub(super) fn shell_shortcut_target(_: &Path) -> Option<PathBuf> {
    None
}

#[cfg(target_os = "windows")]
pub(super) fn shell_shortcut_target(path: &Path) -> Option<PathBuf> {
    use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize};

    if !path
        .extension()
        .and_then(OsStr::to_str)
        .is_some_and(|extension| extension.eq_ignore_ascii_case("lnk"))
    {
        return None;
    }

    unsafe {
        let initialized_com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
        let target = resolve_shell_shortcut_target(path);
        if initialized_com {
            CoUninitialize();
        }
        target
    }
}

pub(super) fn resolve_shell_shortcut_target_kind(target: &Path) -> ShellShortcutTargetKind {
    if target.is_dir() {
        ShellShortcutTargetKind::Directory
    } else {
        ShellShortcutTargetKind::NonDirectory
    }
}

#[cfg(target_os = "windows")]
unsafe fn resolve_shell_shortcut_target(path: &Path) -> Option<PathBuf> {
    use windows::{
        Win32::{
            Storage::FileSystem::WIN32_FIND_DATAW,
            System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ},
            UI::Shell::{IShellLinkW, SLGP_RAWPATH, ShellLink},
        },
        core::{Interface, PCWSTR},
    };

    let shell_link: IShellLinkW =
        unsafe { CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER) }.ok()?;
    let persist_file: IPersistFile = shell_link.cast().ok()?;
    let wide_path = crate::os_paths::native_path_wide(path);

    unsafe {
        persist_file
            .Load(PCWSTR::from_raw(wide_path.as_ptr()), STGM_READ)
            .ok()?;
    }

    let mut target_buffer = vec![0u16; 32_768];
    let mut find_data = WIN32_FIND_DATAW::default();
    unsafe {
        shell_link
            .GetPath(&mut target_buffer, &mut find_data, SLGP_RAWPATH.0 as u32)
            .ok()?;
    }

    let end = target_buffer.iter().position(|ch| *ch == 0)?;
    (end > 0).then(|| PathBuf::from(String::from_utf16_lossy(&target_buffer[..end])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::explorer::test_support::TempDir;
    use std::fs;

    #[test]
    fn directory_links_get_folder_type_labels() {
        let entry = FileEntry::test_directory_link("linked", DirectoryLinkKind::FilesystemLink);

        assert_eq!(entry.type_label(), "File folder");
        assert!(entry.is_directory_like());
        assert!(entry.sorts_as_directory());
        assert!(entry.uses_directory_shortcut_icon());
    }

    #[test]
    fn shell_directory_shortcuts_get_shortcut_type_labels() {
        let target = PathBuf::from("target");
        let entry = FileEntry::test_directory_link(
            "target.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: target.clone(),
                target_kind: ShellShortcutTargetKind::Directory,
            },
        );

        assert_eq!(entry.type_label(), "Shortcut");
        assert!(entry.is_directory_like());
        assert!(!entry.sorts_as_directory());
        assert_eq!(entry.navigation_path(), target.as_path());
        assert!(entry.uses_directory_shortcut_icon());
    }

    #[test]
    fn file_entries_keep_extension_type_labels() {
        let entry = FileEntry::test("readme.md", false, Some(10), None);

        assert_eq!(entry.type_label(), "MD File");
        assert!(!entry.is_directory_like());
        assert!(!entry.sorts_as_directory());
        assert!(!entry.uses_directory_shortcut_icon());
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn app_bundle_icon_detection_matches_app_directories_only() {
        let entry = FileEntry::test("Preview.app", true, None, None);
        assert!(entry.is_app_bundle());
        assert!(entry.uses_app_bundle_icon());
        assert_eq!(entry.type_label(), "Application");

        assert!(FileEntry::test("preview.APP", true, None, None).is_app_bundle());
        assert!(!FileEntry::test("Preview.app", false, Some(1), None).is_app_bundle());
        assert!(!FileEntry::test("folder", true, None, None).is_app_bundle());
    }

    #[test]
    fn display_name_hides_shortcut_extension_case_insensitively() {
        assert_eq!(
            FileEntry::test("target.lnk", false, Some(1), None).display_name(),
            "target"
        );
        assert_eq!(
            FileEntry::test("target.LNK", false, Some(1), None).display_name(),
            "target"
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn display_name_hides_app_bundle_extension_case_insensitively() {
        assert_eq!(
            FileEntry::test("Preview.app", true, None, None).display_name(),
            "Preview"
        );
        assert_eq!(
            FileEntry::test("Terminal.APP", true, None, None).display_name(),
            "Terminal"
        );
    }

    #[test]
    #[cfg(not(target_os = "macos"))]
    fn display_name_keeps_app_bundle_extension_on_non_macos() {
        assert_eq!(
            FileEntry::test("Preview.app", true, None, None).display_name(),
            "Preview.app"
        );
    }

    #[test]
    fn display_name_keeps_app_extension_for_non_bundle_files() {
        assert_eq!(
            FileEntry::test("Something.app", false, Some(1), None).display_name(),
            "Something.app"
        );
    }

    #[test]
    fn display_name_keeps_non_shortcut_names() {
        assert_eq!(
            FileEntry::test("archive.lnk.backup", false, Some(1), None).display_name(),
            "archive.lnk.backup"
        );
        assert_eq!(
            FileEntry::test("readme.md", false, Some(1), None).display_name(),
            "readme.md"
        );
    }

    #[test]
    fn display_name_with_extensions_keeps_current_special_suffix_hiding_when_enabled() {
        assert_eq!(
            FileEntry::test("target.lnk", false, Some(1), None).display_name_with_extensions(true),
            "target"
        );

        #[cfg(target_os = "macos")]
        assert_eq!(
            FileEntry::test("Preview.app", true, None, None).display_name_with_extensions(true),
            "Preview"
        );

        assert_eq!(
            FileEntry::test("readme.md", false, Some(1), None).display_name_with_extensions(true),
            "readme.md"
        );
    }

    #[test]
    fn display_name_with_extensions_hides_normal_file_extensions_when_disabled() {
        assert_eq!(
            FileEntry::test("readme.md", false, Some(1), None).display_name_with_extensions(false),
            "readme"
        );
        assert_eq!(
            FileEntry::test("archive.tar.gz", false, Some(1), None)
                .display_name_with_extensions(false),
            "archive.tar"
        );
        assert_eq!(
            FileEntry::test("README", false, Some(1), None).display_name_with_extensions(false),
            "README"
        );
        assert_eq!(
            FileEntry::test(".env", false, Some(1), None).display_name_with_extensions(false),
            ".env"
        );
    }

    #[test]
    fn display_name_with_extensions_keeps_directory_names_when_disabled() {
        assert_eq!(
            FileEntry::test("folder.with.dots", true, None, None)
                .display_name_with_extensions(false),
            "folder.with.dots"
        );

        #[cfg(target_os = "macos")]
        assert_eq!(
            FileEntry::test("Terminal.app", true, None, None).display_name_with_extensions(false),
            "Terminal"
        );

        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            FileEntry::test("Terminal.app", true, None, None).display_name_with_extensions(false),
            "Terminal.app"
        );
    }

    #[test]
    fn directory_symlink_is_classified_as_filesystem_directory_link() {
        let temp = TempDir::new();
        let target = temp.path().join("target");
        let link = temp.path().join("linked");
        fs::create_dir(&target).expect("create target");

        if create_directory_symlink(&target, &link).is_err() {
            return;
        }

        let entry = super::super::filesystem::load_entries(temp.path(), false)
            .expect("list directory")
            .into_iter()
            .find(|entry| entry.path == link)
            .expect("entry");

        assert!(matches!(
            entry.kind,
            EntryKind::DirectoryLink(DirectoryLinkKind::FilesystemLink)
        ));
        assert_eq!(entry.type_label(), "File folder");
        assert_eq!(entry.size, None);
        assert_eq!(entry.navigation_path(), entry.path.as_path());
    }

    #[cfg(unix)]
    fn create_directory_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
        std::os::unix::fs::symlink(target, link)
    }

    #[cfg(windows)]
    fn create_directory_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
        std::os::windows::fs::symlink_dir(target, link)
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn directory_shortcut_materializes_as_pending_shell_shortcut() {
        let temp = TempDir::new();
        let target = temp.path().join("target");
        let shortcut = temp.path().join("target.lnk");
        fs::create_dir(&target).expect("create target");
        create_shell_shortcut(&shortcut, &target).expect("create shortcut");

        let entry = FileEntry::from_path(shortcut.clone()).expect("entry");
        assert!(
            super::super::filesystem::load_entries(temp.path(), false)
                .expect("list directory")
                .contains(&entry)
        );

        assert!(matches!(
            entry.kind,
            EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
                target: ref actual_target,
                target_kind: ShellShortcutTargetKind::Pending
            })
                if actual_target == &target
        ));
        assert_eq!(entry.type_label(), "LNK File");
        assert!(!entry.is_directory_like());
        assert!(!entry.uses_directory_shortcut_icon());
        assert_eq!(entry.navigation_path(), shortcut.as_path());
        assert_eq!(
            entry.size,
            fs::metadata(shortcut).ok().map(|metadata| metadata.len())
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn shell_shortcut_target_resolution_updates_directory_state() {
        let target = PathBuf::from("target");
        let mut entry = FileEntry::test_directory_link(
            "target.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: target.clone(),
                target_kind: ShellShortcutTargetKind::Pending,
            },
        );

        entry.resolve_shell_shortcut_target_kind(ShellShortcutTargetKind::Directory);

        assert_eq!(entry.type_label(), "Shortcut");
        assert!(entry.is_directory_like());
        assert_eq!(entry.navigation_path(), target.as_path());
        assert!(entry.uses_directory_shortcut_icon());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn shell_shortcut_non_directory_resolution_remains_file_like() {
        let mut entry = FileEntry::test_directory_link(
            "target.lnk",
            DirectoryLinkKind::ShellShortcut {
                target: PathBuf::from("target.txt"),
                target_kind: ShellShortcutTargetKind::Pending,
            },
        );

        entry.size = Some(128);
        entry.resolve_shell_shortcut_target_kind(ShellShortcutTargetKind::NonDirectory);

        assert_eq!(entry.type_label(), "LNK File");
        assert!(!entry.is_directory_like());
        assert_eq!(entry.navigation_path(), Path::new("target.lnk"));
        assert!(!entry.uses_directory_shortcut_icon());
        assert_eq!(entry.size, Some(128));
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn non_directory_shortcuts_materialize_as_pending_shell_shortcuts() {
        let temp = TempDir::new();
        let target_file = temp.path().join("target.txt");
        let file_shortcut = temp.path().join("target-file.lnk");
        let broken_shortcut = temp.path().join("broken.lnk");
        fs::write(&target_file, b"data").expect("create target");
        create_shell_shortcut(&file_shortcut, &target_file).expect("create file shortcut");
        create_shell_shortcut(&broken_shortcut, &temp.path().join("missing"))
            .expect("create broken shortcut");

        let file_entry = FileEntry::from_path(file_shortcut).expect("file shortcut");
        let broken_entry = FileEntry::from_path(broken_shortcut).expect("broken shortcut");

        assert!(matches!(
            file_entry.kind,
            EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
                target_kind: ShellShortcutTargetKind::Pending,
                ..
            })
        ));
        assert!(matches!(
            broken_entry.kind,
            EntryKind::DirectoryLink(DirectoryLinkKind::ShellShortcut {
                target_kind: ShellShortcutTargetKind::Pending,
                ..
            })
        ));
        assert_eq!(file_entry.type_label(), "LNK File");
        assert_eq!(broken_entry.type_label(), "LNK File");
    }

    #[cfg(target_os = "windows")]
    fn create_shell_shortcut(shortcut: &Path, target: &Path) -> windows::core::Result<()> {
        use windows::{
            Win32::{
                System::Com::{
                    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance,
                    CoInitializeEx, CoUninitialize, IPersistFile,
                },
                UI::Shell::{IShellLinkW, ShellLink},
            },
            core::{Interface, PCWSTR},
        };

        unsafe {
            let initialized_com = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let result = (|| {
                let shell_link: IShellLinkW =
                    CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                let target_path = crate::os_paths::native_path_wide(target);
                shell_link.SetPath(PCWSTR::from_raw(target_path.as_ptr()))?;

                let persist_file: IPersistFile = shell_link.cast()?;
                let shortcut_path = crate::os_paths::native_path_wide(shortcut);
                persist_file.Save(PCWSTR::from_raw(shortcut_path.as_ptr()), true)
            })();
            if initialized_com {
                CoUninitialize();
            }
            result
        }
    }
}
