use super::{callbacks::Reporter, *};
use std::{
    ffi::{CString, c_char, c_void},
    os::{fd::AsRawFd, unix::ffi::OsStrExt},
};

fn unsupported(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EXDEV | libc::ENOTSUP | libc::EOPNOTSUPP | libc::ENOSYS)
    )
}

extern "C" fn on_copy(
    what: i32,
    stage: i32,
    state: libc::copyfile_state_t,
    _: *const c_char,
    _: *const c_char,
    ctx: *mut c_void,
) -> i32 {
    if stage == libc::COPYFILE_ERR {
        return libc::COPYFILE_QUIT;
    }
    if what == libc::COPYFILE_COPY_DATA && stage == libc::COPYFILE_PROGRESS {
        let mut copied: libc::off_t = 0;
        // SAFETY: the callback runs during fcopyfile, with the state and
        // context installed below. COPYFILE_STATE_COPIED returns an off_t.
        let status = unsafe {
            libc::copyfile_state_get(
                state,
                libc::COPYFILE_STATE_COPIED as u32,
                std::ptr::from_mut(&mut copied).cast(),
            )
        };
        if status != 0 || !unsafe { &*ctx.cast::<Reporter>() }.report(copied as u64) {
            return libc::COPYFILE_QUIT;
        }
    }
    libc::COPYFILE_CONTINUE
}

fn copy_data(input: &File, output: &File, reporter: &Reporter) -> io::Result<()> {
    // SAFETY: the state owns neither handle nor the reporter. All three live
    // through fcopyfile and we release the state on both success and error.
    unsafe {
        let state = libc::copyfile_state_alloc();
        if state.is_null() {
            return Err(io::Error::last_os_error());
        }
        let result = if libc::copyfile_state_set(
            state,
            libc::COPYFILE_STATE_STATUS_CTX as u32,
            std::ptr::from_ref(reporter).cast_mut().cast(),
        ) != 0
            || libc::copyfile_state_set(
                state,
                libc::COPYFILE_STATE_STATUS_CB as u32,
                on_copy as *mut c_void,
            ) != 0
            || libc::fcopyfile(
                input.as_raw_fd(),
                output.as_raw_fd(),
                state,
                libc::COPYFILE_DATA,
            ) != 0
        {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        libc::copyfile_state_free(state);
        result
    }
}

impl Transfer<'_> {
    pub(super) fn copy(&mut self, source: &Path, partial: &Path) -> io::Result<File> {
        let mut input = File::open(source)?;
        let path = CString::new(partial.as_os_str().as_bytes())?;
        // From sys/clonefile.h. Let the destination inherit normal ownership.
        const CLONE_NOOWNERCOPY: u32 = 0x0002;
        // SAFETY: path is terminated and the source descriptor is live.
        if unsafe {
            libc::fclonefileat(
                input.as_raw_fd(),
                libc::AT_FDCWD,
                path.as_ptr(),
                CLONE_NOOWNERCOPY,
            )
        } == 0
        {
            log_copy_method("fclonefileat", partial, self.len);
            let output = File::open(partial)?;
            self.advance_to(self.len)?;
            return Ok(output);
        }
        let error = io::Error::last_os_error();
        if !unsupported(&error) {
            return Err(error);
        }
        let mut output = File::create_new(partial)?;
        if self.len >= 8 * 1024 * 1024 {
            log_copy_method("fcopyfile", partial, self.len);
            match self.native(|reporter| copy_data(&input, &output, reporter)) {
                Ok(()) => {
                    self.advance_to(output.metadata()?.len())?;
                    return Ok(output);
                }
                Err(error) if self.written == 0 && unsupported(&error) => {
                    output.set_len(0)?;
                    input.rewind()?;
                    output.rewind()?;
                }
                Err(error) => return Err(error),
            }
        }
        log_copy_method("buffered", partial, self.len);
        self.buffered(&mut input, &mut output)?;
        Ok(output)
    }
}
