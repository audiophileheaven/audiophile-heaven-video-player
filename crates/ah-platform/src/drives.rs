// SPDX-License-Identifier: MPL-2.0
//! Drives, music players and phones: which are here now, their room, news when one comes or goes.
//!
//! [`disks`] answers "where can music be?" (a folder chooser's list), [`players`] "what can music be copied to?" (sticks,
//! cards, players that show themselves as a drive, phones). What a place's file system limits is in
//! [`crate::filesystem::FileSystem::limits`].
//!
//! Everything here looks at disks: off the window's thread. A phone that doesn't answer is waited for three seconds at
//! most.
//!
//! **Not covered:** a phone or player that speaks only MTP, on any system (it has no folder to write to). On Linux a
//! phone is one KDE Connect has mounted; on Windows there is none.

use std::path::{Path, PathBuf};

use crate::files::Space;
use crate::filesystem::FileSystem;
use crate::{Result, Watch};

/// A place with a file system of its own.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Drive {
    /// What to remember it by: the same after it was unplugged, on another socket, under another letter. On Linux
    /// `uuid:<file system's UUID>` and `kdeconnect:<phone's id>` (settings are kept under it), or
    /// `dev:<device>` for a file system without one, which is only as steady as the device's name. Windows writes a file
    /// system's number the same way, so a card keeps its id from one system to the other.
    pub id: String,
    /// Its name for the user: its label, the phone's name, or its folder's name. Two sticks with one label get their
    /// folders' names, which the desktop keeps apart.
    pub name: String,
    /// The label written on the file system, when it has one and the system says.
    pub label: Option<String>,
    /// Its top folder; for a phone, its shared storage. Write only under it.
    pub path: PathBuf,
    /// What it is.
    pub kind: Kind,
    /// Its file system.
    pub fs: FileSystem,
    /// Its size and room.
    pub space: Space,
    /// It can't be written now (a card's lock, a damaged file system).
    pub read_only: bool,
    /// The system's name for the device under it (`/dev/sdb1`), when there is one.
    pub device: Option<String>,
}

/// What a drive is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// A disk that stays: built in, or set up to be there at every start.
    Disk,
    /// One the desktop connected when it was plugged in: a stick, a card, a player, an external disk.
    Removable,
    /// A phone.
    Phone,
    /// A place on the network.
    Network,
}

/// Every place music can be, by its path: disks, removable drives, network places. Linux: without the system's own places,
/// other users' drives, and what lies in the user's own folder. Windows: every letter with something in it but optical
/// drives, `C:` too.
pub fn disks() -> Result<Vec<Drive>> {
    Finder::new().disks()
}

/// What music can be copied to: removable drives and phones, in the order they were connected.
pub fn players() -> Result<Vec<Drive>> {
    Finder::new().players()
}

/// The file system a place is on. For a place that isn't there, its nearest folder's as written; unknown when the system
/// doesn't say.
pub fn file_system(path: &Path) -> Result<FileSystem> {
    Finder::new().file_system(path)
}

/// Call `news` whenever a drive, card or phone comes or goes (or anything else is mounted), on a thread of the crate's
/// own, until the result is dropped. It says only that something changed: ask [`players`] again. Costs nothing while
/// nothing changes.
pub fn watch(news: impl Fn() + Send + 'static) -> Result<Watch> {
    crate::sys::drives::watch(Box::new(news))
}

/// Make a drive safe to pull out: everything written, no longer connected, and the player told so. Waits until it is,
/// which can take minutes after a large copy. An error says who still uses it, in the system's words, and the drive stays
/// as it was. Not for phones, network places and, on Windows, external hard disks ([`crate::Error::NotHere`]).
#[cfg(feature = "desktop")]
pub fn eject(drive: &Drive) -> Result<()> {
    crate::sys::eject::eject(drive)
}

/// Looks for drives; for tests and test runs it can look at made-up ones.
#[derive(Clone, Debug, Default)]
pub struct Finder(crate::sys::drives::Finder);

/// Made-up drives, so a test run never sees the user's own. Windows has no such table: there are then no drives at all.
#[derive(Clone, Debug, Default)]
pub struct Pretend {
    /// A file as `/proc/self/mountinfo` or `/proc/mounts` is written, instead of the system's.
    pub table: PathBuf,
    /// The folder the table's places are under: "a second disk at /mnt" without mounting one.
    pub under: Option<PathBuf>,
    /// KDE Connect's settings folder (phones' names).
    pub kdeconnect: Option<PathBuf>,
    /// The user's own folder.
    pub home: Option<PathBuf>,
}

impl Finder {
    /// The real drives.
    pub fn new() -> Finder {
        Finder::default()
    }

    /// Made-up ones.
    pub fn pretend(p: Pretend) -> Finder {
        Finder(crate::sys::drives::Finder::pretend(p))
    }

    /// As [`disks`].
    pub fn disks(&self) -> Result<Vec<Drive>> {
        self.0.disks()
    }

    /// As [`players`].
    pub fn players(&self) -> Result<Vec<Drive>> {
        self.0.players()
    }

    /// As [`file_system`].
    pub fn file_system(&self, path: &Path) -> Result<FileSystem> {
        self.0.file_system(path)
    }
}
