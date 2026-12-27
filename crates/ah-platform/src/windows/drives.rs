// SPDX-License-Identifier: MPL-2.0
//! Drives by their letters. (One mounted in a folder instead has no entry of its own.)

use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::Duration;

use windows::Win32::Foundation::{HANDLE, NO_ERROR};
use windows::Win32::NetworkManagement::WNet::WNetGetConnectionW;
use windows::Win32::Storage::FileSystem::{
    BusType1394, BusTypeMmc, BusTypeSd, BusTypeUsb, FILE_ID_INFO, FileIdInfo, GetDriveTypeW, GetFileInformationByHandleEx, GetLogicalDrives, GetVolumeInformationW,
    GetVolumeNameForVolumeMountPointW, GetVolumePathNameW,
};
use windows::Win32::System::Diagnostics::Debug::{SEM_FAILCRITICALERRORS, SetThreadErrorMode, THREAD_ERROR_MODE};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::Ioctl::{IOCTL_STORAGE_QUERY_PROPERTY, PropertyStandardQuery, STORAGE_DEVICE_DESCRIPTOR, STORAGE_PROPERTY_QUERY, StorageDeviceProperty};
use windows::Win32::UI::WindowsAndMessaging::{DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE, DBT_DEVTYP_VOLUME, DEV_BROADCAST_HDR, WM_DEVICECHANGE};
use windows::core::{PCWSTR, PWSTR};

use super::window::{self, Hear};
use super::{text, wide, wide_path};
use crate::drives::{Drive, Kind, Pretend};
use crate::files::{space, within};
use crate::filesystem::{self, FileSystem, System};
use crate::{Result, Watch};

/// What `GetDriveTypeW` answers.
const REMOVABLE: u32 = 2;
pub const FIXED: u32 = 3;
const REMOTE: u32 = 4;
const IN_MEMORY: u32 = 6;
/// `FILE_READ_ONLY_VOLUME`
const READ_ONLY: u32 = 0x8_0000;

#[derive(Clone, Debug, Default)]
pub struct Finder {
    pretend: bool,
}

impl Finder {
    /// None but made-up drives, and there is no table of those here: no drives.
    pub fn pretend(_: Pretend) -> Finder {
        Finder { pretend: true }
    }

    pub fn disks(&self) -> Result<Vec<Drive>> {
        Ok(if self.pretend { Vec::new() } else { letters().into_iter().filter_map(drive).collect() })
    }

    pub fn players(&self) -> Result<Vec<Drive>> {
        Ok(self.disks()?.into_iter().filter(|d| d.kind == Kind::Removable).collect())
    }

    pub fn file_system(&self, path: &Path) -> Result<FileSystem> {
        Ok(volume_of(path).map_or_else(FileSystem::unknown, |v| v.fs))
    }
}

fn letters() -> Vec<char> {
    // SAFETY: a plain question.
    let set = unsafe { GetLogicalDrives() };
    ('A'..='Z').enumerate().filter(|(i, _)| set & 1 << i != 0).map(|x| x.1).collect()
}

/// A drive without a card in it is an error here, never a window that asks for one.
struct Quiet(THREAD_ERROR_MODE);

impl Quiet {
    fn new() -> Quiet {
        let mut before = THREAD_ERROR_MODE(0);
        // SAFETY: this thread's own setting.
        let _ = unsafe { SetThreadErrorMode(SEM_FAILCRITICALERRORS, Some(&mut before)) };
        Quiet(before)
    }
}

impl Drop for Quiet {
    fn drop(&mut self) {
        // SAFETY: as above.
        let _ = unsafe { SetThreadErrorMode(self.0, None) };
    }
}

struct Volume {
    label: String,
    serial: u32,
    fs: FileSystem,
    read_only: bool,
}

/// What is on the drive with this top folder (`E:\`). None: no card in it, or not one Windows can read.
fn volume(top: &str) -> Option<Volume> {
    let _quiet = Quiet::new();
    let w = wide(top);
    let (mut label, mut fs, mut serial, mut flags) = ([0; 262], [0; 262], 0, 0);
    // SAFETY: a NUL-ended text, two buffers with their sizes and two numbers the call fills.
    unsafe { GetVolumeInformationW(PCWSTR(w.as_ptr()), Some(&mut label), Some(&mut serial), None, Some(&mut flags), Some(&mut fs)) }.ok()?;
    Some(Volume { label: text(&label), serial, fs: FileSystem::named(&text(&fs), System::Windows), read_only: flags & READ_ONLY != 0 })
}

fn volume_of(path: &Path) -> Option<Volume> {
    let w = wide_path(&std::path::absolute(path).ok()?).ok()?;
    let mut top = vec![0; w.len() + 8];
    // SAFETY: a NUL-ended text and a buffer that holds any part of it.
    unsafe { GetVolumePathNameW(PCWSTR(w.as_ptr()), &mut top) }.ok()?;
    let top = text(&top);
    // (a long path's prefix is no part of its drive)
    let top = top.strip_prefix(r"\\?\").filter(|t| t.as_bytes().get(1) == Some(&b':')).unwrap_or(&top);
    // (a disk mounted in a folder that can't be asked: the drive the folder is on)
    volume(top).or_else(|| volume(top.get(..3).filter(|t| t.ends_with(":\\"))?))
}

/// The disk a folder is on can't be written.
pub fn locked(folder: &Path) -> bool {
    volume_of(folder).is_some_and(|v| v.read_only)
}

fn drive(letter: char) -> Option<Drive> {
    let top = format!("{letter}:\\");
    let w = wide(&top);
    // SAFETY: a NUL-ended text.
    let kind = match unsafe { GetDriveTypeW(PCWSTR(w.as_ptr())) } {
        REMOVABLE => Kind::Removable,
        FIXED if plugged_in(letter) => Kind::Removable,
        FIXED | IN_MEMORY => Kind::Disk,
        REMOTE => Kind::Network,
        _ => return None,
    };
    // (a server that is switched off is waited for minutes)
    let (at, look) = (PathBuf::from(&top), top.clone());
    let look = move || volume(&look).map(|v| (v, space(Path::new(&look)).unwrap_or_default()));
    let (v, room) = if kind == Kind::Network { within(Duration::from_secs(3), look)?? } else { look()? };
    let server = (kind == Kind::Network).then(|| connection(letter)).flatten();
    let label = Some(v.label.clone()).filter(|l| !l.is_empty());
    Some(Drive {
        id: match &server {
            Some(s) => format!("dev:{s}"),
            None => id(&top, &v),
        },
        name: label.clone().or_else(|| server.clone()).unwrap_or_else(|| format!("{letter}:")),
        label,
        path: at,
        kind,
        fs: v.fs,
        space: room,
        read_only: v.read_only,
        device: (kind != Kind::Network).then(|| format!(r"\\.\{letter}:")),
    })
}

/// The file system's own number, written as Linux writes it: a card is known by one id on both.
fn id(top: &str, v: &Volume) -> String {
    let long = || {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        // (FILE_FLAG_BACKUP_SEMANTICS: a folder)
        let f = std::fs::OpenOptions::new().access_mode(0).custom_flags(0x0200_0000).open(top).ok()?;
        let mut i = FILE_ID_INFO::default();
        // SAFETY: an open handle, and a struct of the size given.
        unsafe { GetFileInformationByHandleEx(HANDLE(f.as_raw_handle()), FileIdInfo, (&raw mut i).cast(), size_of::<FILE_ID_INFO>() as u32) }.ok()?;
        Some(i.VolumeSerialNumber)
    };
    if v.fs.kind == filesystem::Kind::Ntfs
        && let Some(n) = long().filter(|n| *n != 0)
    {
        return format!("uuid:{n:016X}");
    }
    if v.serial != 0 {
        return format!("uuid:{:04X}-{:04X}", v.serial >> 16, v.serial & 0xffff);
    }
    let w = wide(top);
    let mut name = [0; 64];
    // SAFETY: a NUL-ended text and a buffer larger than any such name.
    let known = unsafe { GetVolumeNameForVolumeMountPointW(PCWSTR(w.as_ptr()), &mut name) }.is_ok();
    // (this computer's own name for it)
    if known { format!("dev:{}", text(&name)) } else { format!("dev:{top}") }
}

/// A "fixed" disk on a cable or in a card slot: an external one.
fn plugged_in(letter: char) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    // (asking what it is needs no right to read it)
    let Ok(f) = std::fs::OpenOptions::new().access_mode(0).open(format!(r"\\.\{letter}:")) else { return false };
    let ask = STORAGE_PROPERTY_QUERY { PropertyId: StorageDeviceProperty, QueryType: PropertyStandardQuery, ..Default::default() };
    // (the answer has texts after it, which are cut off)
    let mut d = STORAGE_DEVICE_DESCRIPTOR::default();
    let mut n = 0;
    // SAFETY: an open device, a question and an answer with their sizes.
    let said = unsafe {
        DeviceIoControl(
            HANDLE(f.as_raw_handle()),
            IOCTL_STORAGE_QUERY_PROPERTY,
            Some((&raw const ask).cast()),
            size_of_val(&ask) as u32,
            Some((&raw mut d).cast()),
            size_of_val(&d) as u32,
            Some(&mut n),
            None,
        )
    };
    said.is_ok() && [BusTypeUsb, BusTypeSd, BusTypeMmc, BusType1394].contains(&d.BusType)
}

/// The server's folder behind a letter (`\\nas\music`).
fn connection(letter: char) -> Option<String> {
    let w = wide(format!("{letter}:"));
    let mut b = [0; 1024];
    let mut n = b.len() as u32;
    // SAFETY: a NUL-ended text, and a buffer with its size.
    let r = unsafe { WNetGetConnectionW(PCWSTR(w.as_ptr()), Some(PWSTR(b.as_mut_ptr())), &mut n) };
    (r == NO_ERROR).then(|| text(&b)).filter(|s| !s.is_empty())
}

pub fn watch(news: Box<dyn Fn() + Send>) -> Result<Watch> {
    let (tx, rx) = channel();
    // (told on another thread: Windows waits for its messages to be answered)
    std::thread::Builder::new().name("ah-drives".into()).spawn(move || rx.iter().for_each(|()| news()))?;
    let hear: Hear = Box::new(move |m, w, l| {
        // SAFETY: with these two, Windows gives what came or went by address.
        let volume = m == WM_DEVICECHANGE
            && [DBT_DEVICEARRIVAL, DBT_DEVICEREMOVECOMPLETE].contains(&(w as u32))
            && unsafe { (l as *const DEV_BROADCAST_HDR).as_ref() }.is_some_and(|h| h.dbch_devicetype == DBT_DEVTYP_VOLUME);
        if volume {
            let _ = tx.send(());
        }
        None
    });
    let window = window::open("ah-drives-window", hear)?;
    Ok(Watch::new(move || drop(window)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drives::{disks, file_system, players};
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, SendMessageW};

    #[test]
    fn the_drives_of_this_computer() {
        let all = disks().unwrap();
        let c = all.iter().find(|d| d.path == Path::new("C:\\")).expect("there is always a C:");
        assert_ne!(c.kind, Kind::Network);
        assert!(c.space.total > 0 && !c.fs.name.is_empty() && c.id.contains(':'));
        assert_eq!(c.device.as_deref(), Some(r"\\.\C:"));
        assert!(players().unwrap().iter().all(|d| d.kind == Kind::Removable));
        let home = std::env::current_exe().unwrap();
        assert!(!file_system(&home).unwrap().name.is_empty());
        assert_eq!(file_system(Path::new("C:\\none\\at all.flac")).unwrap(), c.fs, "a file that isn't there yet");
    }

    #[test]
    fn a_serial_as_linux_writes_it() {
        let v = |fs: &str, serial| Volume { label: String::new(), serial, fs: FileSystem::named(fs, System::Windows), read_only: false };
        assert_eq!(id("Q:\\", &v("FAT32", 0x1A2B_003C)), "uuid:1A2B-003C");
        assert_eq!(id("Q:\\", &v("exFAT", 0x0000_0001)), "uuid:0000-0001");
        assert_eq!(id("Q:\\", &v("FAT32", 0)), "dev:Q:\\");
    }

    #[test]
    fn made_up_drives_are_never_the_real_ones() {
        let f = crate::drives::Finder::pretend(Default::default());
        assert!(f.disks().unwrap().is_empty() && f.players().unwrap().is_empty());
    }

    /// The message as Windows sends it; whether it does for a real card is for a real PC.
    #[test]
    fn news_of_a_drive() {
        let (tx, rx) = channel();
        let w = crate::drives::watch(move || tx.send(()).unwrap()).unwrap();
        let of = |kind| DEV_BROADCAST_HDR { dbch_size: size_of::<DEV_BROADCAST_HDR>() as u32, dbch_devicetype: kind, dbch_reserved: 0 };
        // every hidden window of this process gets it, as with a real one
        let say = |what: u32, h: &DEV_BROADCAST_HDR| unsafe {
            let mut at = None;
            while let Ok(w) = FindWindowExW(None, at, windows::core::w!("AudiophileHeavenHidden"), None) {
                let mut pid = 0;
                windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId(w, Some(&mut pid));
                if pid == std::process::id() {
                    SendMessageW(w, WM_DEVICECHANGE, Some(WPARAM(what as usize)), Some(LPARAM(h as *const _ as isize)));
                }
                at = Some(w);
            }
        };
        say(DBT_DEVICEARRIVAL, &of(DBT_DEVTYP_VOLUME));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        say(DBT_DEVICEREMOVECOMPLETE, &of(DBT_DEVTYP_VOLUME));
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        // a sound card (a device's interface) is no drive
        say(DBT_DEVICEARRIVAL, &of(windows::Win32::UI::WindowsAndMessaging::DBT_DEVTYP_DEVICEINTERFACE));
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        drop(w);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    }
}
