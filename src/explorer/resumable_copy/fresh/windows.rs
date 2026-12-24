use super::{callbacks::Reporter, *};
use ::windows::{
    Win32::{
        Foundation::{
            ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER, ERROR_NOT_SAME_DEVICE,
            ERROR_NOT_SUPPORTED, HANDLE,
        },
        Storage::FileSystem::{
            COPY_FILE_FAIL_IF_EXISTS, COPY_FILE_NO_BUFFERING, COPYFILE2_CALLBACK_CHUNK_FINISHED,
            COPYFILE2_CALLBACK_POLL_CONTINUE, COPYFILE2_EXTENDED_PARAMETERS, COPYFILE2_MESSAGE,
            COPYFILE2_MESSAGE_ACTION, COPYFILE2_PROGRESS_CONTINUE, COPYFILE2_PROGRESS_PAUSE,
            CopyFile2, GetVolumeInformationByHandleW, GetVolumeNameForVolumeMountPointW,
            GetVolumePathNameW,
        },
        System::{
            IO::DeviceIoControl,
            Ioctl::{
                DEVICE_SEEK_PENALTY_DESCRIPTOR, DUPLICATE_EXTENTS_DATA,
                FSCTL_DUPLICATE_EXTENTS_TO_FILE, IOCTL_STORAGE_QUERY_PROPERTY,
                PropertyStandardQuery, STORAGE_PROPERTY_QUERY, StorageDeviceSeekPenaltyProperty,
            },
            SystemServices::FILE_SUPPORTS_BLOCK_REFCOUNTING,
        },
    },
    core::{Error, PCWSTR},
};
use std::{
    ffi::c_void,
    os::windows::{ffi::OsStringExt, fs::OpenOptionsExt, io::AsRawHandle},
};

fn unsupported(error: &Error) -> bool {
    [
        ERROR_INVALID_FUNCTION,
        ERROR_NOT_SUPPORTED,
        ERROR_NOT_SAME_DEVICE,
        ERROR_INVALID_PARAMETER,
    ]
    .iter()
    .any(|code| error.code() == code.to_hresult())
}

fn io_error(error: Error) -> io::Error {
    if error.code().0 as u32 >> 16 == 0x8007 {
        io::Error::from_raw_os_error(error.code().0 & 0xffff)
    } else {
        io::Error::other(error)
    }
}

#[test]
fn only_capability_errors_allow_retrying_a_native_copy() {
    use ::windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_DISK_FULL};
    for code in [ERROR_ACCESS_DENIED, ERROR_DISK_FULL] {
        let error = Error::from_hresult(code.to_hresult());
        assert!(!unsupported(&error));
        assert_eq!(io_error(error).raw_os_error(), Some(code.0 as i32));
    }
    for code in [
        ERROR_INVALID_FUNCTION,
        ERROR_NOT_SAME_DEVICE,
        ERROR_NOT_SUPPORTED,
    ] {
        assert!(unsupported(&Error::from_hresult(code.to_hresult())));
    }
}

unsafe extern "system" fn on_chunk(
    msg: *const COPYFILE2_MESSAGE,
    ctx: *const c_void,
) -> COPYFILE2_MESSAGE_ACTION {
    // SAFETY: CopyFile2 invokes this callback synchronously within its call.
    // Only the ChunkFinished variant has the fields used below.
    let message = unsafe { &*msg };
    let bytes = match message.Type {
        COPYFILE2_CALLBACK_CHUNK_FINISHED => unsafe {
            message.Info.ChunkFinished.uliTotalBytesTransferred
        },
        COPYFILE2_CALLBACK_POLL_CONTINUE => 0,
        _ => return COPYFILE2_PROGRESS_CONTINUE,
    };
    let reporter = unsafe { &*ctx.cast::<Reporter>() };
    if !reporter.report(bytes) {
        // STOP can delete the partial on Windows 11. PAUSE retains it, but
        // writes a Windows restart header which we remove after the call.
        return COPYFILE2_PROGRESS_PAUSE;
    }
    COPYFILE2_PROGRESS_CONTINUE
}

fn direct_copy(source: &Path, partial: &Path, reporter: &Reporter) -> ::windows::core::Result<()> {
    let from = crate::os_paths::native_path_wide(source);
    let to = crate::os_paths::native_path_wide(partial);
    let params = COPYFILE2_EXTENDED_PARAMETERS {
        dwSize: size_of::<COPYFILE2_EXTENDED_PARAMETERS>() as u32,
        dwCopyFlags: COPY_FILE_FAIL_IF_EXISTS | COPY_FILE_NO_BUFFERING,
        pProgressRoutine: Some(on_chunk),
        pvCallbackContext: std::ptr::from_ref(reporter).cast_mut().cast(),
        ..Default::default()
    };
    // SAFETY: both names are terminated and all pointers live through CopyFile2.
    unsafe { CopyFile2(PCWSTR(from.as_ptr()), PCWSTR(to.as_ptr()), Some(&params)) }
}

fn supports_cloning(file: &File) -> bool {
    let mut flags = 0;
    // SAFETY: the input handle is borrowed and the only output points to flags.
    let success = unsafe {
        GetVolumeInformationByHandleW(
            HANDLE(file.as_raw_handle()),
            None,
            None,
            None,
            Some(&mut flags),
            None,
        )
        .is_ok()
    };
    success && flags & FILE_SUPPORTS_BLOCK_REFCOUNTING != 0
}

// Query the mount's device, including volumes mounted under directories.
// A missing hint cannot establish either rotational or solid-state storage.
fn seek_penalty(path: &Path) -> Option<bool> {
    let path = crate::os_paths::native_path_wide(path);
    let mut root = vec![0; 32768];
    let mut name = [0; 64];
    // SAFETY: the input and returned mount path are nul-terminated and the
    // Windows bindings pass each output slice's actual length.
    unsafe {
        GetVolumePathNameW(PCWSTR(path.as_ptr()), &mut root).ok()?;
        GetVolumeNameForVolumeMountPointW(PCWSTR(root.as_ptr()), &mut name).ok()?;
    }
    let end = name.iter().position(|&c| c == 0)?;
    let volume = name[..end].strip_suffix(&[u16::from(b'\\')])?;
    let handle = File::options()
        .access_mode(0)
        .open(std::ffi::OsString::from_wide(volume))
        .ok()?;
    let query = STORAGE_PROPERTY_QUERY {
        PropertyId: StorageDeviceSeekPenaltyProperty,
        QueryType: PropertyStandardQuery,
        AdditionalParameters: [0],
    };
    let mut info = DEVICE_SEEK_PENALTY_DESCRIPTOR::default();
    let mut returned = 0;
    // SAFETY: this synchronous property query has the matching descriptor
    // and a live volume handle opened with no read or write access.
    unsafe {
        DeviceIoControl(
            HANDLE(handle.as_raw_handle()),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some(std::ptr::from_ref(&query).cast()),
            size_of::<STORAGE_PROPERTY_QUERY>() as u32,
            Some(std::ptr::from_mut(&mut info).cast()),
            size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>() as u32,
            Some(&mut returned),
            None,
        )
        .ok()?;
    }
    (returned as usize >= size_of::<DEVICE_SEEK_PENALTY_DESCRIPTOR>())
        .then_some(info.IncursSeekPenalty != 0)
}

impl Transfer<'_> {
    pub(super) fn copy(&mut self, source: &Path, partial: &Path) -> io::Result<File> {
        let mut input = File::open(source)?;
        if self.len >= 4096 && supports_cloning(&input) {
            let mut output = File::create_new(partial)?;
            self.clone_extents(&mut input, &mut output)?;
            if self.written > 0 {
                log_copy_method("duplicate_extents", partial, self.written);
            }
            // Cross-volume requests and unaligned tails need actual writes.
            if self.written < self.len {
                input.seek(SeekFrom::Start(self.written))?;
                output.seek(SeekFrom::Start(self.written))?;
                log_copy_method("buffered", partial, self.len - self.written);
                self.buffered(&mut input, &mut output)?;
            }
            return Ok(output);
        }

        // Concurrent direct I/O more than doubled the mixed-tree copy time
        // on a rotating disk. Keep cached 32 KiB writes on those routes.
        if self.len >= 1024 * 1024
            && (seek_penalty(source) == Some(true)
                || partial.parent().and_then(seek_penalty) == Some(true))
        {
            log_copy_method("buffered_seek_penalty", partial, self.len);
            let mut output = File::create_new(partial)?;
            self.buffered_with_size(&mut input, &mut output, RSYNC_IO_BUFFER_SIZE)?;
            return Ok(output);
        }

        // Keep small files on the folder worker. Direct I/O pays off on large
        // files and avoids a long queue of cached writes at the final flush.
        if self.len >= 8 * 1024 * 1024 && !input.metadata()?.permissions().readonly() {
            log_copy_method("copyfile2", partial, self.len);
            let result = self.native(|reporter| Ok(direct_copy(source, partial, reporter)));
            match result {
                Ok(Ok(())) => {
                    let output = File::options().write(true).open(partial)?;
                    self.advance_to(output.metadata()?.len())?;
                    return Ok(output);
                }
                Ok(Err(error))
                    if unsupported(&error) && self.written == 0 && !partial.try_exists()? => {}
                Ok(Err(error)) => return Err(io_error(error)),
                Err(error) => {
                    if error.kind() == io::ErrorKind::Interrupted && self.written > 0 {
                        // Discard speculative writes. Restore the start from our
                        // original source handle without parsing a private OS
                        // header. Resume still validates the entire saved prefix.
                        let mut output = File::options().write(true).open(partial)?;
                        output.set_len(self.written)?;
                        let mut first = vec![0; self.written.min(1024 * 1024) as usize];
                        input.read_exact(&mut first)?;
                        output.write_all(&first)?;
                        output.sync_all()?;
                    }
                    return Err(error);
                }
            }
        }
        let mut output = File::create_new(partial)?;
        log_copy_method("buffered", partial, self.len);
        self.buffered(&mut input, &mut output)?;
        Ok(output)
    }

    fn clone_extents(&mut self, input: &mut File, output: &mut File) -> io::Result<()> {
        // ReFS uses 4 or 64 KiB clusters. Each ioctl must span less than 4 GiB.
        let mut alignment = 4096;
        while self.len - self.written >= alignment {
            self.check_cancel()?;
            let count = (self.len - self.written).min(256 * 1024 * 1024) / alignment * alignment;
            let region = DUPLICATE_EXTENTS_DATA {
                FileHandle: HANDLE(input.as_raw_handle()),
                SourceFileOffset: self.written as i64,
                TargetFileOffset: self.written as i64,
                ByteCount: count as i64,
            };
            output.set_len(self.written + count)?;
            let mut returned = 0;
            // SAFETY: the synchronous ioctl borrows two live handles, a matching
            // extent descriptor, and a valid byte count for the duration of the call.
            let result = unsafe {
                DeviceIoControl(
                    HANDLE(output.as_raw_handle()),
                    FSCTL_DUPLICATE_EXTENTS_TO_FILE,
                    Some(std::ptr::from_ref(&region).cast()),
                    size_of::<DUPLICATE_EXTENTS_DATA>() as u32,
                    None,
                    0,
                    Some(&mut returned),
                    None,
                )
            };
            if let Err(error) = result {
                output.set_len(self.written)?;
                if alignment == 4096 && error.code() == ERROR_INVALID_PARAMETER.to_hresult() {
                    alignment = 65536;
                    continue;
                }
                if unsupported(&error) {
                    break;
                }
                return Err(io_error(error));
            }
            self.advance_to(self.written + count)?;
        }
        Ok(())
    }
}
