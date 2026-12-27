// SPDX-License-Identifier: MPL-2.0
//! Files, without losing any: rename without replacing, replace whole or not at all, is it the same file, how much
//! room is there.
//!
//! Everything here waits for the disk: call it off the window's thread when the disk may be asleep, a card, or a phone.
//! Errors are [`std::io::Error`]s, so `kind()` and the system's own number stay readable.

use std::fs::File;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Rename a file or folder, never replacing what is there: [`io::ErrorKind::AlreadyExists`] then, and both stay as they
/// were. On the same disk only.
///
/// A name that changes only in its capitals ("abba.flac" to "ABBA.flac") works on a card that ignores case too. Where
/// the place can't promise it in one step (a phone over KDE Connect), the name is looked up first and then renamed: a
/// file that comes there in that instant would be replaced.
pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    crate::sys::files::rename_no_replace(from, to)
}

pub(crate) fn taken() -> io::Error {
    // (in words: "entity already exists" read oddly in a message)
    io::Error::new(io::ErrorKind::AlreadyExists, "a file of that name is there already")
}

/// Rename a file over the one that may be there, in one step: whoever opens `to` finds the old file or the new one,
/// never none and never half of one. On the same disk only. Where a file in use can't be replaced (Windows) it is
/// tried again for a moment, then the system's error comes back and the old file stays.
pub fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
    crate::sys::files::rename_replacing(from, to)
}

/// Write a whole file: the old one stays until the new one is complete, whatever happens to the app meanwhile. It is
/// written beside it first (see [`part_beside`]), keeps the old one's permissions, and a link stays a link (what it
/// leads to is replaced). The folder must exist.
///
/// It does not wait for the disk to have it, so it is quick enough for settings; a power cut in the seconds after can
/// cost the change. For that, [`replace_flushed`].
pub fn replace(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_by(path, bytes, false)
}

/// As [`replace`], and on the disk when it returns: for a card that may be pulled. Slow on hard disks and cards.
pub fn replace_flushed(path: &Path, bytes: &[u8]) -> io::Result<()> {
    replace_by(path, bytes, true)
}

fn replace_by(path: &Path, bytes: &[u8], flush: bool) -> io::Result<()> {
    // two threads writing one file would share the part file
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    // a link to the file (settings kept in another folder) stays a link
    let path = match std::fs::symlink_metadata(path) {
        // (one that leads nowhere is replaced by the file)
        Ok(m) if m.file_type().is_symlink() => real_path(path).unwrap_or_else(|_| path.to_path_buf()),
        _ => path.to_path_buf(),
    };
    let part = part_beside(&path);
    let done = (|| {
        let mut f = File::create(&part)?;
        f.write_all(bytes)?;
        if let Ok(old) = std::fs::metadata(&path) {
            // (a card has none to keep: refused there, and nothing lost by it)
            let _ = f.set_permissions(old.permissions());
        }
        if flush {
            f.sync_all()?;
        }
        drop(f);
        rename_replacing(&part, &path)?;
        if flush {
            crate::sys::files::flush_name(&path);
        }
        Ok(())
    })();
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done
}

/// A name to write a file under before it takes its place: hidden, in the same folder (so the rename is one step), this
/// process's own, ending in `.part`, and never too long. For copies that are checked before they are named.
pub fn part_beside(path: &Path) -> PathBuf {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let tail = format!(".{}.part", std::process::id());
    let mut end = name.len().min(255 - 1 - tail.len());
    while !name.is_char_boundary(end) {
        end -= 1;
    }
    path.with_file_name(format!(".{}{tail}", &name[..end]))
}

/// Whether both paths lead to one file or folder (two links, two spellings on a card that ignores case). An error when
/// either can't be looked at.
pub fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
    crate::sys::files::same_file(a, b)
}

/// Which disk (file system) a place is on. Two places with the same one can be renamed between, and a player's top that
/// changes its disk is no longer the player. Good only while the disk stays connected: to know a disk again tomorrow,
/// see [`crate::drives::Drive::id`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DiskId(pub(crate) u64);

/// The disk a place that exists is on.
pub fn disk_of(path: &Path) -> io::Result<DiskId> {
    crate::sys::files::disk_of(path)
}

/// A place's size and room, in bytes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Space {
    /// The whole size; 0 when it doesn't say.
    pub total: u64,
    /// What this user can still write; None when the place doesn't say, or answers a made-up number (a phone over KDE
    /// Connect).
    pub free: Option<u64>,
}

impl Space {
    /// Whether this many bytes fit; a place that doesn't say is given the benefit of the doubt.
    pub fn holds(&self, bytes: u64) -> bool {
        self.free.is_none_or(|f| bytes <= f)
    }
}

/// The room on the disk that holds this place.
pub fn space(path: &Path) -> io::Result<Space> {
    crate::sys::files::space(path)
}

/// Whether a file could be made in this folder (permissions, a read-only disk). Only a hint: the write itself decides.
pub fn can_write(folder: &Path) -> bool {
    crate::sys::files::can_write(folder)
}

/// The path with every link and `..` followed, as the disk has it, in the form other programs take (on Windows without
/// the `\\?\` prefix [`std::fs::canonicalize`] puts before it). It must exist.
pub fn real_path(path: &Path) -> io::Result<PathBuf> {
    crate::sys::files::real_path(path)
}

/// Open a file to read a little here and there (its tags): the system is asked not to read ahead, which on a hard disk
/// brings in megabytes no one wants. Where it can't be asked, it is an ordinary open file.
pub fn open_for_pieces(path: &Path) -> io::Result<File> {
    crate::sys::files::open_for_pieces(path)
}

/// Run something that looks at a disk, for at most `most`: None when it hasn't answered by then (a phone or a network
/// disk gone quiet holds its caller for minutes otherwise). It runs on a thread of its own, which is left behind until
/// the disk lets go.
pub fn within<T: Send + 'static>(most: Duration, look: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("ah-look".into())
        .spawn(move || {
            let _ = tx.send(look());
        })
        .ok()?;
    rx.recv_timeout(most).ok()
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::testing::Folder;

    fn read(p: &Path) -> String {
        std::fs::read_to_string(p).unwrap()
    }

    #[test]
    fn a_rename_never_replaces() {
        let d = Folder::new();
        let (a, b, c) = (d.file("a", "a"), d.file("b", "b"), d.path().join("c"));
        assert_eq!(rename_no_replace(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!((read(&a), read(&b)), ("a".into(), "b".into()));
        rename_no_replace(&a, &c).unwrap();
        assert!(!a.exists());
        assert_eq!(read(&c), "a");
        assert_eq!(rename_no_replace(&d.path().join("none"), &d.path().join("x")).unwrap_err().kind(), io::ErrorKind::NotFound);
        // folders too, empty or not
        d.file("f1/x", "1");
        std::fs::create_dir(d.path().join("f2")).unwrap();
        assert_eq!(rename_no_replace(&d.path().join("f1"), &d.path().join("f2")).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        rename_no_replace(&d.path().join("f1"), &d.path().join("f3")).unwrap();
        assert_eq!(read(&d.path().join("f3/x")), "1");
    }

    #[test]
    fn a_name_changes_only_its_capitals() {
        if !crate::testing::not_under_wine("a new name that differs only in its capitals") {
            return;
        }
        let d = Folder::new();
        let a = d.file("abba.flac", "x");
        rename_no_replace(&a, &d.path().join("ABBA.flac")).unwrap();
        assert_eq!(d.names(), ["ABBA.flac"]);
    }

    #[test]
    fn two_links_to_one_file_are_two_names() {
        let d = Folder::new();
        let a = d.file("abba", "x");
        let b = d.path().join("ABBA 2");
        std::fs::hard_link(&a, &b).unwrap();
        assert!(same_file(&a, &b).unwrap());
        assert_eq!(rename_no_replace(&a, &b).unwrap_err().kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(d.names(), ["ABBA 2", "abba"]);
    }

    #[test]
    fn a_file_is_replaced_whole() {
        let d = Folder::new();
        let p = d.path().join("settings.json");
        replace(&p, b"one").unwrap();
        assert_eq!(read(&p), "one");
        replace_flushed(&p, b"two").unwrap();
        assert_eq!(read(&p), "two");
        assert_eq!(d.names(), ["settings.json"], "no part file left");
        // it can't be: nothing left behind
        d.file("folder/x", "");
        assert!(replace(&d.path().join("folder"), b"x").is_err());
        assert!(replace(&d.path().join("none/x"), b"x").is_err());
        assert_eq!(d.names(), ["folder", "settings.json"]);
    }

    #[test]
    fn many_threads_leave_one_whole_file() {
        let d = Folder::new();
        let p = d.path().join("f");
        std::thread::scope(|s| {
            for i in 0..8u8 {
                let p = &p;
                s.spawn(move || (0..20).for_each(|_| replace(p, &[b'a' + i; 5000]).unwrap()));
            }
        });
        let b = std::fs::read(&p).unwrap();
        assert!(b.len() == 5000 && b.iter().all(|x| *x == b[0]));
        assert_eq!(d.names(), ["f"]);
    }

    #[test]
    fn part_names_fit() {
        let d = Folder::new();
        let p = part_beside(&d.path().join("a.flac"));
        assert_eq!(p, d.path().join(format!(".a.flac.{}.part", std::process::id())));
        let long = "音".repeat(85);
        let n = part_beside(&d.path().join(&long)).file_name().unwrap().to_str().unwrap().to_string();
        assert!(n.len() <= 255 && n.starts_with(".音") && n.ends_with(".part"));
        // and the longest name can really be written
        replace(&d.path().join(&long), b"x").unwrap();
        assert_eq!(d.names(), [long]);
    }

    #[test]
    fn the_same_file_and_disk() {
        let d = Folder::new();
        let (a, b) = (d.file("a", ""), d.file("b", ""));
        assert!(same_file(&a, &d.path().join(".").join("a")).unwrap());
        assert!(!same_file(&a, &b).unwrap() && same_file(d.path(), &d.path().join(".")).unwrap());
        assert!(same_file(&a, &d.path().join("none")).is_err() && disk_of(&d.path().join("none")).is_err());
        assert_eq!(disk_of(&a).unwrap(), disk_of(d.path()).unwrap());
        d.file("f/x", "");
        assert_eq!(real_path(&d.path().join("f").join("..").join("a")).unwrap(), a);
    }

    #[test]
    fn room_and_writing() {
        let d = Folder::new();
        let s = space(d.path()).unwrap();
        assert!(s.total > 0 && s.free.unwrap() <= s.total);
        assert_eq!(space(&d.file("a", "")).unwrap().total, s.total, "a file's place is its disk");
        assert!(space(&d.path().join("none")).is_err());
        assert!(Space { total: 9, free: None }.holds(u64::MAX) && !Space { total: 9, free: Some(3) }.holds(4));
        assert!(can_write(d.path()) && !can_write(&d.path().join("none")));
        assert_eq!(d.names(), ["a"], "asking leaves nothing behind");
    }

    #[test]
    fn pieces_and_waiting() {
        use std::io::{Read, Seek, SeekFrom};
        let d = Folder::new();
        let mut f = open_for_pieces(&d.file("a", "some text")).unwrap();
        let mut s = String::new();
        f.seek(SeekFrom::Start(5)).unwrap();
        f.read_to_string(&mut s).unwrap();
        assert_eq!(s, "text");
        assert_eq!(within(Duration::from_secs(5), || 7), Some(7));
        assert_eq!(within(Duration::from_millis(20), || std::thread::sleep(Duration::from_millis(400))), None);
    }
}
