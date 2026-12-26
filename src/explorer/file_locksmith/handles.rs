//! Windows doesn't publish the layout of SystemExtendedHandleInformation in
//! the SDK. Keep this one native query isolated and validate the returned
//! table against a known file before interpreting other processes' handles.
use super::super::windows_shell::OwnedHandle;
use std::{collections::HashMap, fs::File, io, mem::size_of, os::windows::io::AsRawHandle};
use windows::{
    Wdk::System::SystemInformation::{NtQuerySystemInformation, SYSTEM_INFORMATION_CLASS},
    Win32::{
        Foundation::{
            DUPLICATE_SAME_ACCESS, DuplicateHandle, HANDLE, STATUS_INFO_LENGTH_MISMATCH,
            WAIT_TIMEOUT,
        },
        Storage::FileSystem::{
            FILE_NAME_OPENED, FILE_TYPE_DISK, GetFileType, GetFinalPathNameByHandleW,
        },
        System::Threading::{GetCurrentProcess, WaitForSingleObject},
    },
};

#[repr(C)]
struct Entry {
    object: usize,
    pid: usize,
    handle: usize,
    access: u32,
    trace_index: u16,
    type_index: u16,
    attributes: u32,
    reserved: u32,
}

fn snapshot() -> io::Result<Vec<usize>> {
    const EXTENDED_HANDLES: SYSTEM_INFORMATION_CLASS = SYSTEM_INFORMATION_CLASS(64);
    let mut bytes = 1024 * 1024;
    while bytes <= 256 * 1024 * 1024 {
        let mut buffer = vec![0usize; bytes / size_of::<usize>()];
        let mut written = 0;
        let status = unsafe {
            NtQuerySystemInformation(
                EXTENDED_HANDLES,
                buffer.as_mut_ptr().cast(),
                bytes as u32,
                &mut written,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH {
            bytes = (bytes * 2).max((written as usize).saturating_add(65536) & !7);
            continue;
        }
        status.ok().map_err(io::Error::other)?;
        if written as usize <= bytes {
            buffer.truncate(written as usize / size_of::<usize>());
            return Ok(buffer);
        }
        break;
    }
    Err(io::Error::other(
        "Windows returned an oversized handle table.",
    ))
}

fn entries(buffer: &[usize]) -> io::Result<&[Entry]> {
    // The header consists of a pointer-sized count and a reserved word.
    if let [count, _, data @ ..] = buffer
        && *count <= size_of_val(data) / size_of::<Entry>()
    {
        // SAFETY: the start and stride are usize-aligned, the range was
        // checked above, and all bit patterns are valid in this integer ABI.
        return Ok(unsafe { std::slice::from_raw_parts(data.as_ptr().cast(), *count) });
    }
    Err(io::Error::other(
        "Windows returned an invalid handle table.",
    ))
}

pub(super) fn files(only: Option<u32>) -> io::Result<HashMap<u32, Vec<usize>>> {
    let marker = File::open(std::env::current_exe()?)?;
    let buffer = snapshot()?;
    let entries = entries(&buffer)?;
    let file_type = entries
        .iter()
        .find(|e| {
            e.pid == std::process::id() as usize && e.handle == marker.as_raw_handle() as usize
        })
        .map(|e| e.type_index)
        .filter(|&index| index != 0)
        .ok_or_else(|| io::Error::other("Could not identify Windows file handles."))?;
    let mut result = HashMap::<u32, Vec<usize>>::new();
    for entry in entries {
        let pid = entry.pid as u32;
        if pid <= 4 || only.is_some_and(|id| id != pid) {
            continue;
        }
        // A process may have a loaded library but no open file handles.
        let files = result.entry(pid).or_default();
        if entry.type_index == file_type
            && !(pid == std::process::id() && entry.handle == marker.as_raw_handle() as usize)
        {
            files.push(entry.handle);
        }
    }
    Ok(result)
}

/// Duplicate only for inspection. Never close the source process's handle.
/// Handles can disappear or change type between the snapshot and this call.
pub(super) fn path(
    process: HANDLE,
    value: usize,
    buffer: &mut [u16],
) -> io::Result<Option<&[u16]>> {
    let mut copy = HANDLE::default();
    unsafe {
        DuplicateHandle(
            process,
            HANDLE(value as *mut _),
            GetCurrentProcess(),
            &mut copy,
            0,
            false,
            DUPLICATE_SAME_ACCESS,
        )
        .map_err(io::Error::other)?;
    }
    let file = OwnedHandle(copy);
    if unsafe { GetFileType(file.0) } != FILE_TYPE_DISK {
        return Ok(None);
    }
    // A synchronous read (notably a directory change watch) can hold the
    // file object indefinitely. Querying its name would queue behind it.
    // Do not wait for, or cancel, the owner's I/O.
    if unsafe { WaitForSingleObject(file.0, 0) } == WAIT_TIMEOUT {
        return Err(io::ErrorKind::WouldBlock.into());
    }
    let len = unsafe { GetFinalPathNameByHandleW(file.0, buffer, FILE_NAME_OPENED) } as usize;
    if len == 0 || len >= buffer.len() {
        return Err(io::Error::last_os_error());
    }
    Ok(Some(&buffer[..len]))
}

#[test]
fn rejects_truncated_and_oversized_tables() {
    assert!(entries(&[1]).is_err());
    assert!(entries(&[1, 0, 0]).is_err());
    assert!(entries(&[usize::MAX, 0]).is_err());
    assert!(entries(&[0, 0]).unwrap().is_empty());
}
