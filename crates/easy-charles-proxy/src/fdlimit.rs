//! Try to make sure the proxy starts with a sensible file descriptor limit.
//!
//! macOS (and some Linux distros) ship with `RLIMIT_NOFILE = 256` for child
//! processes — which a busy MITM proxy will eat through immediately the
//! moment a browser starts opening parallel CONNECT tunnels.
//!
//! The strategy is conservative: bump the soft limit up to whatever the
//! hard limit allows, capped at `DESIRED`, and otherwise stay quiet.

use std::io;

/// Try to raise the soft FD limit to this value. We aim well above
/// `kern.maxfilesperproc` so the actual ceiling becomes the kernel's
/// hard limit, which is the largest value the OS will let us have.
#[cfg(unix)]
const DESIRED: u64 = 65_536;

/// Returns the soft fd limit after the call, or an error string. The error
/// is informational only — failing to bump the limit must never prevent the
/// proxy from running.
#[cfg(unix)]
pub fn ensure_min_open_files() -> io::Result<u64> {
    use std::mem::MaybeUninit;

    // SAFETY: `getrlimit` only writes into the buffer we hand it.
    let current = unsafe {
        let mut buf = MaybeUninit::<libc::rlimit>::uninit();
        if libc::getrlimit(libc::RLIMIT_NOFILE, buf.as_mut_ptr()) != 0 {
            return Err(io::Error::last_os_error());
        }
        buf.assume_init()
    };

    let hard = current.rlim_max as u64;
    let target = DESIRED.min(hard);
    if (current.rlim_cur as u64) >= target {
        return Ok(current.rlim_cur as u64);
    }

    let new = libc::rlimit {
        rlim_cur: target as libc::rlim_t,
        rlim_max: current.rlim_max,
    };

    // SAFETY: `setrlimit` reads the struct we just initialised.
    let rc = unsafe { libc::setrlimit(libc::RLIMIT_NOFILE, &new) };
    if rc != 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(target)
}

#[cfg(not(unix))]
pub fn ensure_min_open_files() -> io::Result<u64> {
    Ok(0)
}
