// SPDX-License-Identifier: MPL-2.0
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, HANDLE};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, FILE_ADD_FILE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_RANDOM_ACCESS, FILE_ID_INFO, FileIdInfo, GetDiskFreeSpaceExW, GetFileInformationByHandle,
    GetFileInformationByHandleEx, MOVE_FILE_FLAGS, MoveFileExW,
};
use windows::core::PCWSTR;

use super::{io_error, wide, wide_path};
use crate::files::{DiskId, Space, taken};
use crate::names::{NameRules, Problem};

/// A file someone has open at this instant (a virus scanner reads every new file) is free a moment later: half a second
/// of patience, then the system's error.
fn patiently<T>(what: impl Fn() -> io::Result<T>) -> io::Result<T> {
    let mut left = 10;
    loop {
        match what() {
            Err(e) if left > 0 && e.raw_os_error().is_some_and(|n| [ERROR_ACCESS_DENIED.0, ERROR_SHARING_VIOLATION.0, ERROR_LOCK_VIOLATION.0].contains(&(n as u32))) => {
                left -= 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            r => return r,
        }
    }
}

pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (a, b) = (wide_path(from)?, wide_path(to)?);
    if another_link(from, to) {
        return Err(taken());
    }
    // (no flags: it neither replaces nor copies to another disk; other capitals of the same name are fine)
    // SAFETY: two NUL-ended texts.
    let r = patiently(|| unsafe { MoveFileExW(PCWSTR(a.as_ptr()), PCWSTR(b.as_ptr()), MOVE_FILE_FLAGS(0)) }.map_err(io_error));
    r.map_err(|e| if e.kind() == io::ErrorKind::AlreadyExists { taken() } else { e })
}

/// `to` is there already as a second name of the file itself (a hard link). Windows takes that rename for a change of
/// capitals: it says yes, and one of the two names is gone (seen on Windows Server 2025, 22 Dec 2026).
fn another_link(from: &Path, to: &Path) -> bool {
    if !same_file(from, to).unwrap_or(false) {
        return false;
    }
    let folder = |p: &Path| p.parent().filter(|f| !f.as_os_str().is_empty()).unwrap_or(Path::new(".")).to_path_buf();
    // letter by letter, as NTFS compares: "ß" is not "ss"
    let one = |c: char| {
        let mut u = c.to_uppercase();
        u.next().filter(|_| u.next().is_none()).unwrap_or(c)
    };
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().chars().map(one).collect::<String>());
    name(from) != name(to) || !same_file(&folder(from), &folder(to)).unwrap_or(false)
}

pub fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    if to.is_dir() {
        return Err(io::ErrorKind::IsADirectory.into());
    }
    patiently(|| std::fs::rename(from, to))
}

/// The file itself written through takes its name with it.
pub fn flush_name(path: &Path) {
    let _ = OpenOptions::new().write(true).open(path).and_then(|f| f.sync_all());
}

/// A file or folder opened only to ask about it.
fn look_at(p: &Path) -> io::Result<File> {
    OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(p)
}

fn handle(f: &File) -> HANDLE {
    HANDLE(f.as_raw_handle())
}

fn about(f: &File) -> io::Result<BY_HANDLE_FILE_INFORMATION> {
    let mut i = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: an open handle and a struct the call fills.
    unsafe { GetFileInformationByHandle(handle(f), &mut i) }.map_err(io_error)?;
    Ok(i)
}

pub fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
    // both stay open while they are compared: a number can be given to another file once its own is closed
    let (a, b) = (look_at(a)?, look_at(b)?);
    let long = |f: &File| {
        let mut i = FILE_ID_INFO::default();
        // SAFETY: an open handle, and a struct of the size given.
        unsafe { GetFileInformationByHandleEx(handle(f), FileIdInfo, (&raw mut i).cast(), size_of::<FILE_ID_INFO>() as u32) }.ok()?;
        Some((i.VolumeSerialNumber, i.FileId.Identifier))
    };
    if let (Some(a), Some(b)) = (long(&a), long(&b)) {
        return Ok(a == b);
    }
    let short = |i: BY_HANDLE_FILE_INFORMATION| (i.dwVolumeSerialNumber, i.nFileIndexHigh, i.nFileIndexLow);
    Ok(short(about(&a)?) == short(about(&b)?))
}

pub fn disk_of(path: &Path) -> io::Result<DiskId> {
    Ok(DiskId(about(&look_at(path)?)?.dwVolumeSerialNumber.into()))
}

pub fn space(path: &Path) -> io::Result<Space> {
    // (it wants a folder)
    let folder = if std::fs::metadata(path)?.is_dir() { path } else { path.parent().unwrap_or(path) };
    let w = wide_path(folder)?;
    let (mut free, mut total) = (0, 0);
    // SAFETY: a NUL-ended text and two numbers the call fills.
    unsafe { GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut free), Some(&mut total), None) }.map_err(io_error)?;
    Ok(if total == 0 { Space::default() } else { Space { total, free: Some(free) } })
}

pub fn can_write(folder: &Path) -> bool {
    // the right to make a file there, asked for without making one
    let may = OpenOptions::new().access_mode(FILE_ADD_FILE.0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0).open(folder).is_ok();
    may && folder.is_dir() && !super::drives::locked(folder)
}

pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    std::fs::canonicalize(path).map(plain)
}

/// Without the `\\?\` other programs stumble over, where the short form still means the same file.
fn plain(p: PathBuf) -> PathBuf {
    let Some(s) = p.to_str() else { return p };
    let short = match (s.strip_prefix(r"\\?\UNC\"), s.strip_prefix(r"\\?\")) {
        (Some(share), _) => format!(r"\\{share}"),
        (None, Some(rest)) if rest.as_bytes().get(1) == Some(&b':') => rest.to_string(),
        _ => return p,
    };
    let means_the_same = |c: std::path::Component| match c {
        std::path::Component::Normal(n) => !matches!(NameRules::WINDOWS.problem(&n.to_string_lossy()), Some(Problem::EndDot | Problem::Device)),
        _ => true,
    };
    if wide(&short).len() <= 260 && Path::new(&short).components().all(means_the_same) { short.into() } else { p }
}

pub fn open_for_pieces(path: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).custom_flags(FILE_FLAG_RANDOM_ACCESS.0).open(path)
}

#[cfg(test)]
mod tests {
    use super::plain;
    use crate::files::*;
    use crate::testing::Folder;
    use std::path::PathBuf;

    #[test]
    fn paths_other_programs_can_read() {
        let p = |s: &str| plain(PathBuf::from(s)).to_str().unwrap().to_string();
        assert_eq!(p(r"\\?\C:\Music\a.flac"), r"C:\Music\a.flac");
        assert_eq!(p(r"\\?\UNC\nas\music\a"), r"\\nas\music\a");
        // the short form would be another file, or none
        for s in [r"\\?\C:\Music\x.", r"\\?\C:\NUL\x", r"\\?\C:\con.flac", r"\\?\Volume{1234}\x", r"D:\x"] {
            assert_eq!(p(s), s);
        }
        let long = format!(r"\\?\C:\{}", "x\\".repeat(200));
        assert_eq!(p(&long), long);
    }

    #[test]
    fn a_long_path_is_no_obstacle() {
        let d = Folder::new();
        let deep = d.path().join("a".repeat(120)).join("b".repeat(120)).join("音".repeat(80));
        std::fs::create_dir_all(&deep).unwrap();
        let (a, b) = (deep.join("a.flac"), deep.join("b.flac"));
        replace(&a, b"x").unwrap();
        rename_no_replace(&a, &b).unwrap();
        assert!(same_file(&b, &deep.join("B.flac")).unwrap() && space(&deep).unwrap().total > 0 && can_write(&deep));
        assert_eq!(std::fs::read(&b).unwrap(), b"x");
    }

    #[test]
    fn a_second_name_of_the_file_is_never_lost() {
        let d = Folder::new();
        let a = d.file("abba", "x");
        std::fs::create_dir(d.path().join("other")).unwrap();
        let same_name_elsewhere = d.path().join("other/ABBA");
        std::fs::hard_link(&a, d.path().join("Straße")).unwrap();
        std::fs::hard_link(&a, &same_name_elsewhere).unwrap();
        for to in [d.path().join("STRAßE"), same_name_elsewhere.clone()] {
            assert_eq!(rename_no_replace(&a, &to).unwrap_err().kind(), std::io::ErrorKind::AlreadyExists, "{}", to.display());
        }
        assert_eq!(d.names(), ["Straße", "abba", "other"]);
        assert!(same_name_elsewhere.exists());
        // a free name, and the file's own name, are what they were
        rename_no_replace(&a, &a).unwrap();
        rename_no_replace(&a, &d.path().join("abba 2")).unwrap();
        assert_eq!(d.names(), ["Straße", "abba 2", "other"]);
    }

    #[test]
    fn a_file_in_use_is_waited_for() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = Folder::new();
        let p = d.file("settings.json", "one");
        // no one else may touch it while this is open, as some programs have it
        let hold = std::fs::OpenOptions::new().read(true).share_mode(0).open(&p).unwrap();
        assert!(replace(&p, b"two").is_err());
        assert_eq!(d.names(), ["settings.json"]);
        let t = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(150));
            drop(hold);
        });
        replace(&p, b"three").unwrap();
        t.join().unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"three");
    }
}
