use std::{
    collections::BTreeSet,
    ffi::OsString,
    io,
    os::windows::ffi::{OsStrExt, OsStringExt},
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
};
use windows::{
    Win32::{
        Foundation::{FILETIME, HANDLE, HMODULE, WAIT_TIMEOUT},
        Globalization::{CSTR_EQUAL, CSTR_LESS_THAN, CompareStringOrdinal},
        Security::{
            GetTokenInformation, LookupAccountSidW, SID_NAME_USE, TOKEN_QUERY, TOKEN_USER,
            TokenUser,
        },
        System::{
            ProcessStatus::{EnumProcessModulesEx, GetModuleFileNameExW, LIST_MODULES_ALL},
            Threading::{
                GetProcessTimes, IsProcessCritical, OpenProcess, OpenProcessToken,
                PROCESS_ACCESS_RIGHTS, PROCESS_DUP_HANDLE, PROCESS_NAME_WIN32,
                PROCESS_QUERY_INFORMATION, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
                PROCESS_TERMINATE, PROCESS_VM_READ, QueryFullProcessImageNameW, TerminateProcess,
                WaitForSingleObject,
            },
        },
        UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId},
    },
    core::{BOOL, PCWSTR, PWSTR},
};

use super::{super::windows_shell::OwnedHandle, handles};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) struct Identity {
    pub pid: u32,
    pub created: u64,
}

#[derive(Debug)]
pub(super) struct Row {
    pub id: Identity,
    pub name: String,
    pub user: Option<String>,
    pub files: BTreeSet<PathBuf>,
    pub can_end: bool,
}

#[derive(Default)]
pub(super) struct Results {
    pub rows: Vec<Row>,
    pub partial: bool,
}

const SLASH: u16 = b'\\' as u16;

fn dos_path(path: &[u16]) -> &[u16] {
    path.strip_prefix(&[SLASH, SLASH, b'?' as u16, SLASH])
        .unwrap_or(path)
}

fn compare(left: &[u16], right: &[u16]) -> std::cmp::Ordering {
    match unsafe { CompareStringOrdinal(left, right, true) } {
        CSTR_EQUAL => std::cmp::Ordering::Equal,
        CSTR_LESS_THAN => std::cmp::Ordering::Less,
        _ => std::cmp::Ordering::Greater,
    }
}

fn wide(path: &Path) -> Vec<u16> {
    let units: Vec<_> = crate::os_paths::native_path(path).encode_wide().collect();
    dos_path(&units).to_vec()
}

struct Selection(Vec<Vec<u16>>);

impl Selection {
    fn new(paths: &[PathBuf]) -> Self {
        let mut roots = Vec::new();
        for path in paths {
            // Canonicalization may fail for an exclusively opened file. Keep
            // the original name as well as any resolved junction target.
            roots.push(wide(path));
            if let Ok(target) = path.canonicalize() {
                roots.push(wide(&target));
            }
        }
        for root in &mut roots {
            while root.last() == Some(&SLASH) {
                root.pop();
            }
        }
        roots.sort_unstable_by(|a, b| compare(a, b));
        roots.dedup_by(|a, b| compare(a, b).is_eq());
        Self(roots)
    }

    fn record(&self, path: &[u16], matches: &mut BTreeSet<PathBuf>) {
        let path = dos_path(path);
        // Search only at component boundaries. This keeps Reports-old out of
        // Reports, and avoids testing every selected item against every handle.
        let mut prefix = path;
        while !prefix.is_empty() {
            if self
                .0
                .binary_search_by(|root| compare(root, prefix))
                .is_ok()
            {
                matches.insert(PathBuf::from(OsString::from_wide(path)));
                return;
            }
            let Some(end) = prefix.iter().rposition(|&c| c == SLASH) else {
                break;
            };
            prefix = &prefix[..end];
        }
    }
}

fn open(pid: u32, access: PROCESS_ACCESS_RIGHTS) -> windows::core::Result<OwnedHandle> {
    unsafe { OpenProcess(access, false, pid) }.map(OwnedHandle)
}

fn creation_time(process: HANDLE) -> windows::core::Result<u64> {
    let mut time = FILETIME::default();
    unsafe {
        GetProcessTimes(
            process,
            &mut time,
            &mut FILETIME::default(),
            &mut FILETIME::default(),
            &mut FILETIME::default(),
        )?;
    }
    Ok((u64::from(time.dwHighDateTime) << 32) | u64::from(time.dwLowDateTime))
}

pub(super) fn running(id: Identity) -> bool {
    let Ok(process) = open(
        id.pid,
        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
    ) else {
        return false;
    };
    creation_time(process.0).ok() == Some(id.created)
        && unsafe { WaitForSingleObject(process.0, 0) == WAIT_TIMEOUT }
}

fn user_name(process: HANDLE) -> Option<String> {
    let mut token = HANDLE::default();
    unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token).ok()? };
    let token = OwnedHandle(token);
    // TOKEN_USER is followed by the variable-sized SID, aligned to a pointer.
    let mut data = [0usize; 64];
    let mut size = 0;
    let mut name = [0u16; 257];
    let mut domain = [0u16; 257];
    let mut n = name.len() as u32;
    let mut d = domain.len() as u32;
    unsafe {
        GetTokenInformation(
            token.0,
            TokenUser,
            Some(data.as_mut_ptr().cast()),
            size_of_val(&data) as u32,
            &mut size,
        )
        .ok()?;
        let user = &*data.as_ptr().cast::<TOKEN_USER>();
        LookupAccountSidW(
            PCWSTR::null(),
            user.User.Sid,
            Some(PWSTR(name.as_mut_ptr())),
            &mut n,
            Some(PWSTR(domain.as_mut_ptr())),
            &mut d,
            &mut SID_NAME_USE::default(),
        )
        .ok()?;
    }
    Some(String::from_utf16_lossy(&name[..n as usize]))
}

fn image(process: HANDLE, buffer: &mut [u16]) -> Option<PathBuf> {
    let mut len = buffer.len() as u32;
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut len,
        )
        .ok()?;
    }
    Some(OsString::from_wide(&buffer[..len as usize]).into())
}

fn can_end(pid: u32, process: HANDLE, image: &Path) -> bool {
    if pid <= 4 || pid == std::process::id() {
        return false;
    }
    let mut shell = 0;
    let mut critical = BOOL::default();
    unsafe {
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut shell));
        if shell == pid || IsProcessCritical(process, &mut critical).is_err() || critical.as_bool()
        {
            return false;
        }
    }
    // Also protect the unelevated Explorer when running as administrator.
    std::env::current_exe().is_ok_and(|own| !compare(&wide(&own), &wide(image)).is_eq())
}

fn modules(process: HANDLE) -> windows::core::Result<Vec<HMODULE>> {
    let mut items = vec![HMODULE::default(); 256];
    loop {
        let mut bytes = 0;
        unsafe {
            EnumProcessModulesEx(
                process,
                items.as_mut_ptr(),
                size_of_val(items.as_slice()) as u32,
                &mut bytes,
                LIST_MODULES_ALL,
            )?;
        }
        let count = bytes as usize / size_of::<HMODULE>();
        if count <= items.len() {
            items.truncate(count);
            return Ok(items);
        }
        items.resize(count, HMODULE::default());
    }
}

const INSPECT: PROCESS_ACCESS_RIGHTS =
    PROCESS_ACCESS_RIGHTS(PROCESS_QUERY_INFORMATION.0 | PROCESS_DUP_HANDLE.0 | PROCESS_VM_READ.0);

struct Scan<'a> {
    selection: Selection,
    buffer: Vec<u16>,
    cancel: &'a AtomicBool,
    partial: bool,
}

impl<'a> Scan<'a> {
    fn new(paths: &[PathBuf], cancel: &'a AtomicBool) -> Self {
        Self {
            selection: Selection::new(paths),
            buffer: vec![0; 32768],
            cancel,
            partial: false,
        }
    }

    fn matches(&mut self, process: HANDLE, files: &[usize]) -> BTreeSet<PathBuf> {
        let mut found = BTreeSet::new();
        for &value in files {
            if self.cancel.load(Ordering::Relaxed) {
                return found;
            }
            match handles::path(process, value, &mut self.buffer) {
                Ok(Some(path)) => self.selection.record(path, &mut found),
                Ok(None) => {}
                Err(_) => self.partial = true,
            }
        }
        // Executables and loaded DLLs can remain mapped after their original
        // file handles have been closed.
        if let Ok(modules) = modules(process) {
            for module in modules {
                if self.cancel.load(Ordering::Relaxed) {
                    break;
                }
                let len =
                    unsafe { GetModuleFileNameExW(Some(process), Some(module), &mut self.buffer) }
                        as usize;
                if len > 0 && len < self.buffer.len() {
                    self.selection.record(&self.buffer[..len], &mut found);
                }
            }
        } else {
            self.partial = true;
            if let Some(path) = image(process, &mut self.buffer) {
                self.selection.record(&wide(&path), &mut found);
            }
        }
        found
    }
}

pub(super) fn scan(paths: &[PathBuf], cancel: &AtomicBool) -> io::Result<Results> {
    let mut scan = Scan::new(paths, cancel);
    let mut rows = Vec::new();
    for (pid, files) in handles::files(None)? {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(process) = open(pid, INSPECT)
            .or_else(|_| open(pid, PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_DUP_HANDLE))
        else {
            scan.partial = true;
            continue;
        };
        let matches = scan.matches(process.0, &files);
        if matches.is_empty() {
            continue;
        }
        let Ok(created) = creation_time(process.0) else {
            scan.partial = true;
            continue;
        };
        let executable = image(process.0, &mut scan.buffer);
        let name = executable
            .as_deref()
            .and_then(Path::file_name)
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("Process {pid}"));
        rows.push(Row {
            id: Identity { pid, created },
            name,
            files: matches,
            user: user_name(process.0),
            can_end: executable
                .as_deref()
                .is_some_and(|path| can_end(pid, process.0, path)),
        });
    }
    rows.sort_by_cached_key(|row| (row.name.to_lowercase(), row.id.pid));
    Ok(Results {
        rows,
        partial: scan.partial,
    })
}

pub(super) fn end_task(id: Identity, paths: &[PathBuf], cancel: &AtomicBool) -> Result<(), String> {
    let process = open(id.pid, INSPECT | PROCESS_TERMINATE).map_err(|e| e.to_string())?;
    let mut scan = Scan::new(paths, cancel);
    if creation_time(process.0).ok() != Some(id.created)
        || !image(process.0, &mut scan.buffer).is_some_and(|path| can_end(id.pid, process.0, &path))
    {
        return Err("The process has changed or is protected.".into());
    }
    let table = handles::files(Some(id.pid)).map_err(|e| e.to_string())?;
    let files = table.get(&id.pid).map(Vec::as_slice).unwrap_or_default();
    if scan.matches(process.0, files).is_empty() || cancel.load(Ordering::Relaxed) {
        return Err("The process is no longer using the selection. Reload to check again.".into());
    }
    // Keep the checked process handle through termination, even if the PID
    // has since been recycled.
    unsafe { TerminateProcess(process.0, 1) }.map_err(|e| e.to_string())
}

#[test]
fn path_matching_handles_unicode_boundaries_and_verbatim_paths() {
    let paths = [PathBuf::from(r"C:\RÉSUMÉS\"), PathBuf::from(r"D:\")];
    let selection = Selection::new(&paths);
    let mut found = BTreeSet::new();
    for path in [
        r"\\?\C:\résumés",
        r"C:\RÉSUMÉS\Q4\a.txt",
        r"D:\a.txt",
        r"C:\résumés-old\a.txt",
        r"C:\résumé",
    ] {
        selection.record(&path.encode_utf16().collect::<Vec<_>>(), &mut found);
    }
    assert_eq!(
        found,
        BTreeSet::from([
            PathBuf::from(r"C:\résumés"),
            PathBuf::from(r"C:\RÉSUMÉS\Q4\a.txt"),
            PathBuf::from(r"D:\a.txt")
        ])
    );
}
