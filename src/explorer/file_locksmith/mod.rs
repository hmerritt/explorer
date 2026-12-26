mod handles;
mod scan;
#[cfg(test)]
mod tests;
mod window;

use super::dialog_placement::DialogPlacement;
use gpui::{App, Application, Window};
use std::{
    ffi::OsString,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Component, Path, PathBuf, Prefix},
};

const MODE: &str = "--file-locksmith";

pub(super) fn eligible<'a>(paths: impl IntoIterator<Item = &'a Path>) -> bool {
    // A disk prefix excludes UNC, WSL, archive and device namespaces. Query
    // each drive only once, even when the user selects thousands of files.
    let mut drives = [false; 256];
    let mut any = false;
    for path in paths {
        let Some(Component::Prefix(prefix)) = path.components().next() else {
            return false;
        };
        let (Prefix::Disk(letter) | Prefix::VerbatimDisk(letter)) = prefix.kind() else {
            return false;
        };
        if !path.has_root() {
            return false;
        }
        if !drives[letter as usize] {
            let root = format!("{}:\\", char::from(letter));
            if super::filesystem::path_is_remote_drive(Path::new(&root)) {
                return false;
            }
            drives[letter as usize] = true;
            any = true;
        }
    }
    any
}

pub(super) fn open(paths: Vec<PathBuf>, parent: &Window, cx: &mut App) {
    window::open(paths, DialogPlacement::from_window(parent, cx), cx);
}

// ShellExecute takes one command line. Windows paths cannot contain a quote,
// but trailing backslashes must be doubled before the closing quote.
fn parameters(paths: &[PathBuf]) -> OsString {
    let mut args: Vec<u16> = MODE.encode_utf16().collect();
    for path in paths {
        args.extend([b' ' as u16, b'"' as u16]);
        args.extend(crate::os_paths::native_path(path).encode_wide());
        let trailing = args
            .iter()
            .rev()
            .take_while(|&&c| c == b'\\' as u16)
            .count();
        args.extend(std::iter::repeat_n(b'\\' as u16, trailing));
        args.push(b'"' as u16);
    }
    OsString::from_wide(&args)
}

/// The elevated instance must never forward its launch to the main Explorer,
/// initialize the tray or execute an action supplied on the command line.
pub(crate) fn handle_startup(args: &[OsString]) -> bool {
    if args.get(1).is_none_or(|arg| arg != MODE) {
        return false;
    }
    let paths: Vec<_> = args[2..].iter().map(PathBuf::from).collect();
    if eligible(paths.iter().map(PathBuf::as_path)) {
        Application::new().run(move |cx| {
            cx.on_window_closed(|cx| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            if !window::open(paths, DialogPlacement::default(), cx) {
                cx.quit();
            }
        });
    }
    true
}
