// SPDX-License-Identifier: MPL-2.0
use std::ffi::CStr;
use std::fs::File;
use std::io;
use std::os::fd::AsRawFd;
use std::path::Path;

use crate::files::{Space, taken};
use crate::unix::files::c_path;
pub use crate::unix::files::{can_write, disk_of, flush_name, real_path, rename_replacing, same_file};

pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    let (a, b) = (c_path(from)?, c_path(to)?);
    // SAFETY: two valid C paths; RENAME_NOREPLACE fails rather than replace.
    if unsafe { libc::renameat2(libc::AT_FDCWD, a.as_ptr(), libc::AT_FDCWD, b.as_ptr(), libc::RENAME_NOREPLACE) } == 0 {
        return Ok(());
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::EEXIST) if only_the_capitals(from, to) => through_another_name(from, to),
        Some(libc::EEXIST) => Err(taken()),
        // a place that doesn't know the flag (a phone's sshfs over KDE Connect answers EINVAL)
        Some(libc::EINVAL | libc::EOPNOTSUPP | libc::ENOSYS) => looked_up_first(from, to),
        _ => Err(e),
    }
}

/// The plain rename, once the name is known to be free.
fn looked_up_first(from: &Path, to: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(to) {
        Ok(_) if only_the_capitals(from, to) => through_another_name(from, to),
        Ok(_) => Err(taken()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => std::fs::rename(from, to),
        Err(e) => Err(e),
    }
}

/// `to` is `from` itself under other capitals: one file on a card that ignores case, which has no name `to` in its
/// folder's list (two links to one file on ext4 have).
fn only_the_capitals(from: &Path, to: &Path) -> bool {
    let (Some(a), Some(b)) = (from.file_name(), to.file_name()) else { return false };
    a != b
        && a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
        && same_file(from, to).unwrap_or(false)
        && std::fs::read_dir(to.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."))).is_ok_and(|rd| rd.flatten().all(|e| e.file_name() != b))
}

/// In two steps: such a card takes a new spelling of the same name for nothing to do.
fn through_another_name(from: &Path, to: &Path) -> io::Result<()> {
    let between = crate::files::part_beside(to);
    if between.symlink_metadata().is_ok() {
        return Err(taken());
    }
    std::fs::rename(from, &between)?;
    std::fs::rename(&between, to).inspect_err(|_| {
        let _ = std::fs::rename(&between, from);
    })
}

pub fn space(path: &Path) -> io::Result<Space> {
    let c = c_path(path)?;
    // SAFETY: a valid C path and a zeroed struct the call fills.
    let st = unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return Err(io::Error::last_os_error());
        }
        st
    };
    let one = st.f_frsize as u64;
    Ok(said(st.f_blocks as u64 * one, st.f_bavail as u64 * one, || on_fuse(&c)))
}

/// A place without a size says nothing about its room; and an sshfs whose other end doesn't say answers 1000 GiB, total
/// and free alike.
fn said(total: u64, free: u64, fuse: impl FnOnce() -> bool) -> Space {
    let made_up = total == 1000 << 30 && free == total && fuse();
    if total == 0 || made_up { Space { total: 0, free: None } } else { Space { total, free: Some(free) } }
}

fn on_fuse(c: &CStr) -> bool {
    const FUSE_SUPER_MAGIC: u64 = 0x6573_5546;
    // SAFETY: a valid C path and a zeroed struct the call fills.
    unsafe {
        let mut st: libc::statfs = std::mem::zeroed();
        libc::statfs(c.as_ptr(), &mut st) == 0 && st.f_type as u64 == FUSE_SUPER_MAGIC
    }
}

pub fn open_for_pieces(path: &Path) -> io::Result<File> {
    let f = File::open(path)?;
    // SAFETY: an open descriptor; the advice changes only how the kernel reads ahead for this open file.
    unsafe {
        libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_RANDOM);
    }
    Ok(f)
}

#[cfg(test)]
mod tests {
    use super::{looked_up_first, on_fuse, said};
    use crate::files::*;
    use crate::testing::{Folder, mount_casefold, own_mounts};
    use std::io;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_place_without_the_flag_looks_first() {
        let d = Folder::new();
        let (a, b, c) = (d.file("a", "a"), d.file("b", "b"), d.path().join("c"));
        assert_eq!(looked_up_first(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&b).unwrap(), b"b");
        looked_up_first(&a, &c).unwrap();
        assert_eq!(std::fs::read(&c).unwrap(), b"a");
        // a link that leads nowhere is a name taken too
        std::os::unix::fs::symlink("nowhere", &a).unwrap();
        assert_eq!(rename_no_replace(&c, &a).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(looked_up_first(&c, &a).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
    }

    /// A folder that ignores case, as a card does: one in memory, in a mount namespace of the test's own, where the
    /// kernel has them.
    #[test]
    fn new_capitals_on_a_place_that_ignores_case() {
        let d = Folder::new();
        if !own_mounts("sys::files::tests::new_capitals_on_a_place_that_ignores_case", &[("AH_AT", d.path().to_str().unwrap())]) {
            return;
        }
        let at = PathBuf::from(std::env::var_os("AH_AT").unwrap());
        if !mount_casefold(&at) {
            eprintln!("this kernel gives no folder that ignores case: not tested");
            return;
        }
        let a = at.join("abba.flac");
        std::fs::write(&a, "x").unwrap();
        assert!(at.join("ABBA.flac").exists(), "the folder does not ignore case");
        rename_no_replace(&a, &at.join("ABBA.flac")).unwrap();
        let names: Vec<_> = std::fs::read_dir(&at).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        assert_eq!(names, ["ABBA.flac"]);
        std::fs::write(at.join("other"), "o").unwrap();
        assert_eq!(rename_no_replace(&at.join("other"), &at.join("abba.FLAC")).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(at.join("abba.flac")).unwrap(), b"x");
    }

    #[test]
    fn permissions_and_links_are_kept() {
        use std::os::unix::fs::PermissionsExt;
        let d = Folder::new();
        let real = d.file("real.json", "one");
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = d.path().join("settings.json");
        std::os::unix::fs::symlink("real.json", &link).unwrap();
        replace(&link, b"two").unwrap();
        assert!(link.symlink_metadata().unwrap().is_symlink());
        // one that leads nowhere: the file itself, rather than nothing saved
        let lost = d.path().join("lost.json");
        std::os::unix::fs::symlink("none/x.json", &lost).unwrap();
        crate::files::replace(&lost, b"x").unwrap();
        assert_eq!(std::fs::read(&lost).unwrap(), b"x");
        assert_eq!(std::fs::read(&real).unwrap(), b"two");
        assert_eq!(std::fs::metadata(&real).unwrap().permissions().mode() & 0o777, 0o600);
        assert!(same_file(&real, &link).unwrap());
        assert_eq!(real_path(&link).unwrap(), real);
    }

    #[test]
    fn a_place_that_does_not_say_its_room() {
        // proc has no size
        assert_eq!(space(Path::new("/proc")).unwrap(), Space { total: 0, free: None });
        assert_ne!(disk_of(Path::new("/")).unwrap(), disk_of(Path::new("/proc")).unwrap());
        // sshfs's made-up 1000 GiB; a real disk of that size stays one
        let t = 1000u64 << 30;
        assert_eq!(said(t, t, || true), Space { total: 0, free: None });
        assert_eq!(said(t, t, || false).free, Some(t));
        assert_eq!(said(t, t - 1, || true).free, Some(t - 1));
        assert!(!on_fuse(c"/proc"));
    }

    #[test]
    fn a_locked_folder_is_not_writable() {
        use std::os::unix::fs::PermissionsExt;
        // SAFETY: a plain question.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let d = Folder::new();
        let f = d.path().join("locked");
        std::fs::create_dir(&f).unwrap();
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o500)).unwrap();
        assert!(!can_write(&f));
        std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
}
