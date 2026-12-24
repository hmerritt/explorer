use super::*;
use std::os::fd::AsRawFd;

fn unsupported(error: &io::Error) -> bool {
    matches!(
        error.raw_os_error(),
        Some(libc::EXDEV | libc::EOPNOTSUPP | libc::ENOTTY | libc::EINVAL | libc::ENOSYS)
    )
}

#[test]
fn only_capability_errors_allow_retrying_a_native_copy() {
    for code in [libc::EACCES, libc::EIO, libc::ENOSPC] {
        assert!(!unsupported(&io::Error::from_raw_os_error(code)));
    }
    for code in [libc::EXDEV, libc::ENOTTY, libc::EOPNOTSUPP, libc::ENOSYS] {
        assert!(unsupported(&io::Error::from_raw_os_error(code)));
    }
}

impl Transfer<'_> {
    pub(super) fn copy(&mut self, source: &Path, partial: &Path) -> io::Result<File> {
        let mut input = File::open(source)?;
        let mut output = File::create_new(partial)?;
        let src = input.as_raw_fd();
        let dst = output.as_raw_fd();
        // SAFETY: both descriptors remain live, and FICLONE takes the source
        // descriptor by value. The filesystem decides whether sharing is safe.
        if unsafe { libc::ioctl(dst, libc::FICLONE, src) } == 0 {
            log_copy_method("ficlone", partial, self.len);
            self.advance_to(self.len)?;
            return Ok(output);
        }
        let error = io::Error::last_os_error();
        if !unsupported(&error) {
            return Err(error);
        }
        // A failed clone must not leave an untrusted suffix in the partial.
        if output.metadata()?.len() != 0 {
            output.set_len(0)?;
        }
        log_copy_method("copy_file_range", partial, self.len);
        while self.written < self.len {
            self.check_cancel()?;
            let count = (self.len - self.written).min(4 * 1024 * 1024) as usize;
            // SAFETY: null offset pointers advance the two live file handles,
            // including on a short transfer. A fallback continues at that offset.
            let n = unsafe {
                libc::copy_file_range(
                    src,
                    std::ptr::null_mut(),
                    dst,
                    std::ptr::null_mut(),
                    count,
                    0,
                )
            };
            if n > 0 {
                self.advance_to(self.written + n as u64)?;
                continue;
            }
            if n < 0 {
                let error = io::Error::last_os_error();
                if error.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                if !unsupported(&error) {
                    return Err(error);
                }
            }
            // Some filesystems return zero without reaching EOF. An exact
            // buffered read also distinguishes that case from a truncated source.
            log_copy_method("buffered", partial, self.len - self.written);
            self.buffered(&mut input, &mut output)?;
            break;
        }
        Ok(output)
    }
}
