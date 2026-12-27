// SPDX-License-Identifier: MPL-2.0
//! The Windows half.
//!
//! Nothing here opens a console window. Hidden windows ([`window`]) are only for news Windows gives to windows alone.

use std::ffi::OsStr;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

pub mod clock;
pub mod dirs;
pub mod drives;
pub mod files;
pub mod instance;
pub mod prefs;
pub mod process;
pub mod session;
pub mod thread;
pub mod window;

#[cfg(feature = "desktop")]
pub mod awake;
#[cfg(feature = "desktop")]
pub mod choose;
#[cfg(feature = "desktop")]
mod com;
#[cfg(feature = "desktop")]
pub mod eject;
#[cfg(feature = "desktop")]
pub mod media;
#[cfg(feature = "desktop")]
pub mod open;
#[cfg(feature = "desktop")]
pub mod theme;

/// Text as the system takes it: UTF-16, closed by a NUL.
fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}

/// The text before the first NUL.
fn text(b: &[u16]) -> String {
    String::from_utf16_lossy(&b[..b.iter().position(|&c| c == 0).unwrap_or(b.len())])
}

/// A path for a system call, in its long form when it is longer than the short one allows (std does so for its own).
fn wide_path(p: &Path) -> io::Result<Vec<u16>> {
    if p.as_os_str().as_encoded_bytes().contains(&0) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let short = wide(p);
    // (a folder's path must leave room for a file's short name in it)
    if short.len() < 248 || p.as_os_str().as_encoded_bytes().starts_with(br"\\?\") {
        return Ok(short);
    }
    let full = wide(std::path::absolute(p)?);
    let share = full.starts_with(&[b'\\' as u16; 2]);
    let (prefix, rest) = if share { (r"\\?\UNC", &full[1..]) } else { (r"\\?\", &full[..]) };
    Ok(prefix.encode_utf16().chain(rest.iter().copied()).collect())
}

/// The system's error with the number and kind std knows it by.
fn io_error(e: windows::core::Error) -> io::Error {
    let code = e.code().0 as u32;
    // (0x8007....: one of Windows' own numbers in COM's form)
    if code >> 16 == 0x8007 {
        return io::Error::from_raw_os_error((code & 0xffff) as i32);
    }
    let words = e.message();
    io::Error::other(if words.is_empty() { format!("Windows error {code:#010x}") } else { words })
}

impl From<windows::core::Error> for crate::Error {
    fn from(e: windows::core::Error) -> crate::Error {
        io_error(e).into()
    }
}
