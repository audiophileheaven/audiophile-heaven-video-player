// SPDX-License-Identifier: MPL-2.0
use std::ffi::CString;
use std::fs::File;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crate::files::DiskId;

pub fn c_path(p: &Path) -> io::Result<CString> {
    Ok(CString::new(p.as_os_str().as_encoded_bytes())?)
}

pub fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    std::fs::rename(from, to)
}

/// A rename is safe from a power cut once its folder is written; not every file system lets it be asked.
pub fn flush_name(path: &Path) {
    let folder = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let _ = File::open(folder).and_then(|f| f.sync_all());
}

pub fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
    let (a, b) = (std::fs::metadata(a)?, std::fs::metadata(b)?);
    Ok((a.dev(), a.ino()) == (b.dev(), b.ino()))
}

pub fn disk_of(path: &Path) -> io::Result<DiskId> {
    Ok(DiskId(std::fs::metadata(path)?.dev()))
}

pub fn can_write(folder: &Path) -> bool {
    // SAFETY: a plain question about a valid C path.
    c_path(folder).is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0)
}

pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(path)
}
