// SPDX-License-Identifier: MPL-2.0
//! What Linux and macOS share because both are Unix: each half takes its parts from here. Tested on Linux.

pub mod clock;
pub mod files;
pub mod process;
pub mod session;

/// Where the C library keeps the calling thread's last error.
pub fn errno() -> *mut libc::c_int {
    // SAFETY: a plain question with no arguments.
    unsafe {
        #[cfg(target_os = "macos")]
        return libc::__error();
        #[cfg(not(target_os = "macos"))]
        return libc::__errno_location();
    }
}
