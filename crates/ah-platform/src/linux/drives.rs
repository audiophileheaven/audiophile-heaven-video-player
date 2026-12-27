// SPDX-License-Identifier: MPL-2.0
//! From the mount table and `/dev/disk`: nothing is asked of a service, so it works in any desktop.

use std::collections::HashMap;
use std::io;
use std::os::fd::{AsRawFd, RawFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::drives::{Drive, Kind, Pretend};
use crate::files::{Space, space, within};
use crate::filesystem::{self, FileSystem, System};
use crate::{Result, Watch};

const TABLE: &str = "/proc/self/mountinfo";

/// File systems that are never a disk with music on it.
const VIRTUAL: &[&str] = &[
    "proc", "sysfs", "tmpfs", "devtmpfs", "devpts", "cgroup", "cgroup2", "securityfs", "pstore", "efivarfs", "bpf", "tracefs", "debugfs", "configfs",
    "fusectl", "mqueue", "hugetlbfs", "autofs", "binfmt_misc", "ramfs", "nsfs", "rpc_pipefs", "overlay", "squashfs", "selinuxfs", "nfsd", "zram", "swap",
];

/// The system's own places, never offered (what is under them neither).
const SYSTEM: &[&str] =
    &["/", "/boot", "/efi", "/usr", "/var", "/tmp", "/etc", "/opt", "/srv", "/root", "/proc", "/sys", "/dev", "/run", "/snap", "/nix", "/gnu", "/home", "/swap"];

/// Where to look: the system's own places unless a test says otherwise.
#[derive(Clone, Debug, Default)]
pub struct Finder(Option<Pretend>);

/// One line of the mount table.
#[derive(Clone, Debug, PartialEq)]
struct Mount {
    place: String,
    fs: String,
    source: String,
    read_only: bool,
}

impl Finder {
    pub fn pretend(p: Pretend) -> Finder {
        Finder(Some(p))
    }

    fn mounts(&self) -> Result<Vec<Mount>> {
        let bytes = std::fs::read(self.0.as_ref().map_or(Path::new(TABLE), |p| &p.table))?;
        Ok(table(&String::from_utf8_lossy(&bytes)))
    }

    fn home(&self) -> Option<PathBuf> {
        self.0.as_ref().and_then(|p| p.home.clone()).or_else(super::dirs::home)
    }

    /// A place of the table as it can be opened here.
    fn at(&self, place: &str) -> PathBuf {
        match self.0.as_ref().and_then(|p| p.under.as_ref()) {
            Some(under) => under.join(place.trim_start_matches('/')),
            None => place.into(),
        }
    }

    pub fn disks(&self) -> Result<Vec<Drive>> {
        let home = self.home();
        let mut mounts: Vec<Mount> = self.mounts()?.into_iter().filter(|m| offered(m, home.as_deref())).collect();
        mounts.sort_by(|a, b| a.place.cmp(&b.place));
        let by = By::now();
        Ok(mounts.iter().filter(|m| self.at(&m.place).is_dir()).map(|m| self.drive(m, &by)).collect())
    }

    pub fn players(&self) -> Result<Vec<Drive>> {
        let home = self.home();
        let by = By::now();
        let mut out = Vec::new();
        for m in self.mounts()? {
            if let Some(id) = self.phone(&m) {
                out.extend(self.look_at_phone(&m, id));
            } else if removable(&m.place) && !another_users(&m.place, home.as_deref()) {
                out.push(self.drive(&m, &by));
            }
        }
        Ok(out)
    }

    pub fn file_system(&self, path: &Path) -> Result<FileSystem> {
        let p = std::fs::canonicalize(path).or_else(|_| std::path::absolute(path)).unwrap_or_else(|_| path.to_path_buf());
        let mut best: Option<(usize, String)> = None;
        for m in self.mounts()? {
            // (of two over one another the later one is seen)
            if p.starts_with(self.at(&m.place)) && best.as_ref().is_none_or(|b| m.place.len() >= b.0) {
                best = Some((m.place.len(), m.fs));
            }
        }
        Ok(best.map_or_else(FileSystem::unknown, |(_, fs)| FileSystem::named(&fs, System::Linux)))
    }

    fn drive(&self, m: &Mount, by: &By) -> Drive {
        let dev = std::fs::canonicalize(&m.source).unwrap_or_else(|_| PathBuf::from(&m.source));
        let path = self.at(&m.place);
        let fs = FileSystem::named(&m.fs, System::Linux);
        let kind = if removable(&m.place) {
            Kind::Removable
        } else if matches!(fs.kind, filesystem::Kind::WindowsShare | filesystem::Kind::Network | filesystem::Kind::Ssh) {
            Kind::Network
        } else {
            Kind::Disk
        };
        let label = by.label.get(&dev).cloned();
        let folder = path.file_name().map_or_else(|| m.place.clone(), |n| n.to_string_lossy().into_owned());
        Drive {
            id: by.uuid.get(&dev).map_or_else(|| format!("dev:{}", m.source), |u| format!("uuid:{u}")),
            // (the desktop names a removable drive's folder after its label, with a number when there are two)
            name: if kind == Kind::Removable { folder } else { label.clone().unwrap_or(folder) },
            label,
            kind,
            fs,
            space: space(&path).unwrap_or_default(),
            read_only: m.read_only,
            device: m.source.starts_with("/dev/").then(|| m.source.clone()),
            path,
        }
    }

    /// The id of a phone KDE Connect has mounted (an sshfs at /run/user/<user>/<id>). Another sshfs there, a server of
    /// the user's, is none unless KDE Connect knows its id.
    fn phone<'a>(&self, m: &'a Mount) -> Option<&'a str> {
        // SAFETY: getuid(2) cannot fail.
        let mine = format!("/run/user/{}/", unsafe { libc::getuid() });
        let id = m.place.rsplit('/').next().filter(|id| !id.is_empty())?;
        (m.fs == "fuse.sshfs" && (self.0.is_some() || m.place.starts_with(&mine)) && (m.source.starts_with("kdeconnect@") || self.phone_name(id).is_some())).then_some(id)
    }

    fn phone_name(&self, id: &str) -> Option<String> {
        let folder = self.0.as_ref().and_then(|p| p.kdeconnect.clone()).or_else(|| Some(super::dirs::settings()?.join("kdeconnect")))?;
        phone_name_in(&std::fs::read_to_string(folder.join("trusted_devices")).ok()?, id)
    }

    /// Looked at for three seconds at most: a phone gone quiet over Wi-Fi holds no other player back.
    fn look_at_phone(&self, m: &Mount, id: &str) -> Option<Drive> {
        /// Each phone's storage as first found: a later look never moves the copies to another folder of the phone.
        static STORAGE: Mutex<Option<HashMap<PathBuf, PathBuf>>> = Mutex::new(None);
        let known = |top: &Path| STORAGE.lock().ok()?.as_ref()?.get(top).cloned();
        let top = self.at(&m.place);
        let (t, before) = (top.clone(), known(&top));
        let looked = within(Duration::from_secs(3), move || {
            let storage = before.filter(|p| p.is_dir()).or_else(|| phone_storage(&t))?;
            let room = space(&storage).unwrap_or_default();
            Some((storage, room))
        });
        let (path, space) = match looked {
            Some(None) => return None,
            Some(Some((storage, room))) => {
                if let Ok(mut s) = STORAGE.lock() {
                    s.get_or_insert_default().insert(top, storage.clone());
                }
                (storage, room)
            }
            // slow to answer, as during its own copy: still where it was found, its room unknown; one never seen yet is
            // left out until it answers
            None => (known(&top)?, Space::default()),
        };
        Some(Drive {
            id: format!("kdeconnect:{id}"),
            name: self.phone_name(id).unwrap_or_else(|| "Phone".into()),
            label: None,
            path,
            kind: Kind::Phone,
            fs: FileSystem::named(&m.fs, System::Linux),
            space,
            read_only: m.read_only,
            device: None,
        })
    }
}

/// The mount table's lines, as `/proc/self/mountinfo` or `/proc/mounts` writes them.
fn table(text: &str) -> Vec<Mount> {
    let mut v: Vec<Mount> = Vec::new();
    for line in text.lines() {
        let m = if let Some((left, right)) = line.split_once(" - ") {
            // id parent major:minor root PLACE OPTIONS [more...] - FS SOURCE super-options
            let (l, r): (Vec<&str>, Vec<&str>) = (left.split(' ').collect(), right.split(' ').collect());
            if l.len() < 6 || r.len() < 2 {
                continue;
            }
            Mount { place: unescape(l[4]), fs: r[0].into(), source: unescape(r[1]), read_only: read_only(l[5]) || r.get(2).is_some_and(|o| read_only(o)) }
        } else {
            // SOURCE PLACE FS OPTIONS 0 0
            let f: Vec<&str> = line.split_whitespace().collect();
            if f.len() < 3 {
                continue;
            }
            Mount { place: unescape(f[1]), fs: f[2].into(), source: unescape(f[0]), read_only: f.get(3).is_some_and(|o| read_only(o)) }
        };
        // of two over one another the later one is seen; one line for each place
        v.retain(|o| o.place != m.place);
        v.push(m);
    }
    v
}

fn read_only(options: &str) -> bool {
    options.split(',').any(|o| o == "ro")
}

/// The escapes the system writes into names: `\040` (octal: the mount table) and `\x20` (hex: labels in
/// /dev/disk/by-label). Bytes spelled out this way that make UTF-8 together become their letter.
fn unescape(s: &str) -> String {
    let b = s.as_bytes();
    let digit = |i: usize, base: u32| b.get(i).and_then(|&c| (c as char).to_digit(base));
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let code = if b[i] != b'\\' {
            None
        } else if b.get(i + 1) == Some(&b'x') {
            digit(i + 2, 16).zip(digit(i + 3, 16)).map(|(h, l)| h * 16 + l)
        } else {
            digit(i + 1, 8).zip(digit(i + 2, 8)).zip(digit(i + 3, 8)).map(|((h, m), l)| h * 64 + m * 8 + l)
        };
        match code.and_then(|c| u8::try_from(c).ok()) {
            Some(c) => {
                out.push(c);
                i += 4;
            }
            None => {
                out.push(b[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Mounted by the desktop when it was plugged in.
fn removable(place: &str) -> bool {
    place.starts_with("/run/media/") || place.starts_with("/media/")
}

/// Under /run/media the desktop gives each user a folder.
fn another_users(place: &str, home: Option<&Path>) -> bool {
    let Some((who, _)) = place.strip_prefix("/run/media/").and_then(|r| r.split_once('/')) else { return false };
    home.and_then(Path::file_name).is_some_and(|n| n != who) && user_name().is_none_or(|n| n != who)
}

/// This user's login name (the home folder can be called something else).
fn user_name() -> Option<String> {
    let mut buf = vec![0 as libc::c_char; 4096];
    // SAFETY: the call fills the zeroed struct, whose strings point into the buffer, read here before it goes.
    unsafe {
        let mut pw: libc::passwd = std::mem::zeroed();
        let mut found = std::ptr::null_mut();
        if libc::getpwuid_r(libc::getuid(), &mut pw, buf.as_mut_ptr(), buf.len(), &mut found) != 0 || found.is_null() || pw.pw_name.is_null() {
            return None;
        }
        Some(std::ffi::CStr::from_ptr(pw.pw_name).to_string_lossy().into_owned())
    }
}

/// Worth offering as a place for music.
fn offered(m: &Mount, home: Option<&Path>) -> bool {
    if VIRTUAL.contains(&m.fs.as_str()) || m.fs.starts_with("fuse.") && !m.fs.starts_with("fuse.ntfs") {
        return false;
    }
    let under = |s: &str| s != "/" && m.place.strip_prefix(s).is_some_and(|r| r.is_empty() || r.starts_with('/'));
    if removable(&m.place) {
        return !another_users(&m.place, home);
    }
    // (places in the user's own folder are reached through it)
    m.place != "/" && !SYSTEM.iter().any(|s| under(s)) && !home.is_some_and(|h| Path::new(&m.place).starts_with(h))
}

/// The disks' UUIDs and labels, by their device.
struct By {
    uuid: HashMap<PathBuf, String>,
    label: HashMap<PathBuf, String>,
}

impl By {
    fn now() -> By {
        let read = |folder: &str| -> Vec<(PathBuf, String)> {
            let Ok(rd) = std::fs::read_dir(folder) else { return Vec::new() };
            rd.flatten().filter_map(|e| Some((std::fs::canonicalize(e.path()).ok()?, e.file_name().to_string_lossy().into_owned()))).collect()
        };
        // (the UUID as the file is called: choices are kept by it)
        By { uuid: read("/dev/disk/by-uuid").into_iter().collect(), label: read("/dev/disk/by-label").into_iter().map(|(d, l)| (d, unescape(&l))).collect() }
    }
}

/// The phone's storage under its mount: the folder with the phone's own folders, the mount itself first, then the usual
/// names, then one level down (64 folders at most: each look goes over Wi-Fi). None: not a phone's storage, and its
/// read-only top is never offered.
fn phone_storage(top: &Path) -> Option<PathBuf> {
    let holds = |d: &Path| ["Music", "DCIM", "Android", "Download"].iter().any(|n| d.join(n).is_dir());
    if holds(top) {
        return Some(top.to_path_buf());
    }
    let usual = ["storage/emulated/0", "Internal shared storage", "Internal storage", "primary", "sdcard"];
    if let Some(d) = usual.iter().map(|c| top.join(c)).find(|d| holds(d)) {
        return Some(d);
    }
    let mut kids: Vec<PathBuf> = std::fs::read_dir(top).ok()?.flatten().take(64).filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.path()).collect();
    kids.sort();
    kids.into_iter().find(|k| holds(k))
}

/// A paired phone's name from KDE Connect's list: "[id]", then "name=".
fn phone_name_in(text: &str, id: &str) -> Option<String> {
    let mut inside = false;
    for l in text.lines().map(str::trim) {
        if let Some(g) = l.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = g == id;
        } else if inside && let Some(n) = l.strip_prefix("name=") {
            return Some(n.trim().to_string()).filter(|n| !n.is_empty());
        }
    }
    None
}

pub fn watch(news: Box<dyn Fn() + Send>) -> Result<Watch> {
    let table = std::fs::File::open(TABLE)?;
    // the kernel marks the open table when a mount comes or goes (POLLPRI): nothing runs until then
    let (stop, stopped) = UnixStream::pair()?;
    std::thread::Builder::new().name("ah-drives".into()).spawn(move || while changed(table.as_raw_fd(), stopped.as_raw_fd()) { news() })?;
    Ok(Watch::new(move || drop(stop)))
}

/// Waits: true when the table changed, false when it is time to stop.
fn changed(table: RawFd, stopped: RawFd) -> bool {
    let mut p = [libc::pollfd { fd: table, events: libc::POLLPRI, revents: 0 }, libc::pollfd { fd: stopped, events: libc::POLLIN, revents: 0 }];
    loop {
        // SAFETY: two open descriptors; no limit of time.
        let n = unsafe { libc::poll(p.as_mut_ptr(), 2, -1) };
        if n > 0 {
            return p[1].revents == 0 && p[0].revents & libc::POLLNVAL == 0;
        }
        if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drives::Finder;
    use crate::testing::{Folder, own_mounts};

    const INFO: &str = "\
22 1 0:21 / / rw - btrfs /dev/nvme0n1p2 rw
23 22 0:5 / /proc rw - proc proc rw
30 22 0:30 / /boot rw - vfat /dev/nvme0n1p1 rw
31 22 8:33 / /mnt/DISK1 rw,noatime shared:5 master:1 - ext4 /dev/sdc1 rw
32 22 8:2 / /mnt/DISK2 rw - ntfs3 /dev/sda2 rw
33 22 8:49 / /run/media/anna/Transfer\\040Drive rw - exfat /dev/sdd1 rw
34 22 8:50 / /run/media/someone/Other rw - exfat /dev/sde1 rw
35 22 0:40 / /home rw - btrfs /dev/nvme0n1p2 rw
36 22 0:41 / /home/anna/.cache rw - btrfs /dev/nvme0n1p2 rw
37 22 0:42 / /data ro - xfs /dev/sdf1 rw
38 22 0:43 / /run/user/1000 rw - tmpfs tmpfs rw
39 22 0:44 / /var/lib/docker rw - ext4 /dev/sdg1 rw
40 22 0:45 / /mnt/nas rw - cifs //nas/music rw
41 22 0:46 / /mnt/cloud rw - fuse.rclone remote: rw
42 22 0:47 / /run/media/mmcblk0p1 rw - vfat /dev/mmcblk0p1 ro
43 22 0:48 / /mnt/auto rw - autofs systemd-1 rw
44 43 0:49 / /mnt/auto rw - ext4 /dev/sdh1 rw
45 22 0:50 / /homework rw - ext4 /dev/sdi1 rw
46 22 0:51 / /media/Caf\u{e9}\\011x rw - vfat /dev/sdj1 rw
broken line
";

    /// The table's places made as folders under one of the test's own.
    fn fake(text: &str) -> (Folder, Finder) {
        let d = Folder::new();
        d.file("table", text);
        for m in table(text) {
            std::fs::create_dir_all(d.path().join("top").join(m.place.trim_start_matches('/'))).unwrap();
        }
        let p = Pretend { table: d.path().join("table"), under: Some(d.path().join("top")), kdeconnect: Some(d.path().join("kdeconnect")), home: Some("/home/anna".into()) };
        (d, Finder::pretend(p))
    }

    fn places(d: &Folder, v: &[Drive]) -> Vec<String> {
        let top = d.path().join("top");
        v.iter().map(|x| format!("/{}", x.path.strip_prefix(&top).unwrap().display())).collect()
    }

    #[test]
    fn the_disks_are_offered_and_the_system_is_not() {
        let (d, f) = fake(INFO);
        let v = f.disks().unwrap();
        assert_eq!(
            places(&d, &v),
            ["/data", "/homework", "/media/Caf\u{e9}\tx", "/mnt/DISK1", "/mnt/DISK2", "/mnt/auto", "/mnt/nas", "/run/media/anna/Transfer Drive", "/run/media/mmcblk0p1"]
        );
        let at = |n: &str| v.iter().find(|x| x.path.ends_with(n)).unwrap();
        assert_eq!((at("DISK1").kind, at("nas").kind, at("Transfer Drive").kind), (Kind::Disk, Kind::Network, Kind::Removable));
        assert!(at("data").read_only && at("mmcblk0p1").read_only && !at("DISK1").read_only);
        // where one was mounted over another, the one that is seen
        assert_eq!((at("auto").fs.name.as_str(), at("auto").device.as_deref()), ("ext4", Some("/dev/sdh1")));
        assert_eq!((at("nas").device.as_deref(), at("nas").id.as_str()), (None, "dev://nas/music"));
        assert!(at("DISK1").space.total > 0);
    }

    #[test]
    fn players_are_what_was_plugged_in() {
        let (d, f) = fake(INFO);
        let v = f.players().unwrap();
        // as they were connected
        assert_eq!(places(&d, &v), ["/run/media/anna/Transfer Drive", "/run/media/mmcblk0p1", "/media/Caf\u{e9}\tx"]);
        assert_eq!((v[0].name.as_str(), v[0].id.as_str(), v[0].fs.kind), ("Transfer Drive", "dev:/dev/sdd1", filesystem::Kind::ExFat));
        assert!(v[1].fs.limits().largest_file.is_some());
    }

    #[test]
    fn the_older_table_reads_the_same() {
        let old = "/dev/sdd1 /run/media/anna/Transfer\\040Drive exfat rw,nosuid 0 0\n/dev/sdf1 /data xfs ro 0 0\nproc /proc proc rw 0 0\n";
        let (d, f) = fake(old);
        assert_eq!(places(&d, &f.players().unwrap()), ["/run/media/anna/Transfer Drive"]);
        let disks = f.disks().unwrap();
        assert_eq!(places(&d, &disks), ["/data", "/run/media/anna/Transfer Drive"]);
        assert!(disks[0].read_only && !disks[1].read_only);
    }

    #[test]
    fn names_read_as_written() {
        assert_eq!(unescape("A\\x20DISK\\x20OF\\x2024TB"), "A DISK OF 24TB");
        assert_eq!(unescape("Caf\\xc3\\xa9"), "Café");
        assert_eq!(unescape("/run/media/u/MY\\040CARD"), "/run/media/u/MY CARD");
        assert_eq!(unescape("plain\\name\\x"), "plain\\name\\x");
        assert_eq!(unescape("a\\134b\\777\\04"), "a\\b\\777\\04");
    }

    #[test]
    fn the_file_system_of_a_place() {
        let (d, f) = fake(INFO);
        let on = |p: &str| f.file_system(&d.path().join("top").join(p)).unwrap().name;
        assert_eq!(on("mnt/DISK1/Rock/x.flac"), "ext4");
        assert_eq!(on("mnt/DISK1x"), "btrfs");
        assert_eq!(on("mnt/auto"), "ext4");
        assert_eq!(on("home/anna/.cache/a"), "btrfs");
        // the real one
        assert_eq!(crate::drives::file_system(Path::new("/proc/self")).unwrap().name, "proc");
    }

    #[test]
    fn a_kde_connect_phone() {
        // SAFETY: getuid(2) cannot fail.
        let run = format!("/run/user/{}", unsafe { libc::getuid() });
        let (d, f) = fake(&format!(
            "50 1 0:60 / {run}/abc123 rw - fuse.sshfs kdeconnect@192.168.1.5:/ rw\n51 1 0:61 / {run}/server rw - fuse.sshfs me@server:/srv rw\n52 1 0:62 / {run}/empty rw - fuse.sshfs kdeconnect@192.168.1.6:/ rw\n53 1 0:63 / {run}/def456 rw - fuse.sshfs other@192.168.1.7:/ rw\n"
        ));
        let top = d.path().join("top").join(&run[1..]);
        for p in ["abc123/storage/emulated/0/DCIM", "abc123/storage/emulated/0/Music", "server/Music", "def456/Internal shared storage/Download", "empty/x"] {
            std::fs::create_dir_all(top.join(p)).unwrap();
        }
        d.file("kdeconnect/trusted_devices", "[zzz]\nname=Other\n[abc123]\ncertificate=x\nname=My phone\ntype=phone\n[def456]\nname=\n");
        let v = f.players().unwrap();
        // (a server of the user's is no phone; one with an empty name in KDE Connect's list has none there)
        assert_eq!(v.iter().map(|p| (p.id.as_str(), p.name.as_str())).collect::<Vec<_>>(), [("kdeconnect:abc123", "My phone")]);
        assert_eq!((v[0].path.clone(), v[0].kind), (top.join("abc123/storage/emulated/0"), Kind::Phone));
        assert!(v[0].fs.limits().ignores_case);
        // the storage stays the one first found, though the mount's top has a Music folder now
        std::fs::create_dir_all(top.join("abc123/Music")).unwrap();
        assert_eq!(f.players().unwrap()[0].path, v[0].path);
        // no phone in a list of disks
        assert!(f.disks().unwrap().is_empty());
    }

    #[test]
    fn a_phones_storage() {
        let d = Folder::new();
        let make = |p: &str| std::fs::create_dir_all(d.path().join(p)).unwrap();
        // the top itself first, never an old phone's backup folder inside it
        make("a/Music");
        make("a/sdcard/Music");
        make("b/Zeta/Android");
        make("b/Alpha/x");
        make("c/x");
        let s = |p: &str| phone_storage(&d.path().join(p));
        assert_eq!(s("a"), Some(d.path().join("a")));
        assert_eq!(s("b"), Some(d.path().join("b/Zeta")));
        assert_eq!((s("c"), s("none")), (None, None));
    }

    #[test]
    fn no_table_is_an_error_and_an_empty_one_no_drives() {
        let (_d, f) = fake("");
        assert!(f.disks().unwrap().is_empty() && f.players().unwrap().is_empty());
        assert_eq!(f.file_system(Path::new("/")).unwrap().name, "");
        assert!(Finder::pretend(Pretend { table: "/none".into(), ..Default::default() }).disks().is_err());
    }

    /// Mounts of the test's own, in a namespace of its own: no real drive, and nothing outside it sees them.
    #[test]
    fn news_of_a_mount() {
        let d = Folder::new();
        if !own_mounts("sys::drives::tests::news_of_a_mount", &[("AH_AT", d.path().to_str().unwrap())]) {
            return;
        }
        let at = std::env::var("AH_AT").unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let w = crate::drives::watch(move || tx.send(()).unwrap()).unwrap();
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err(), "news of nothing");
        let run = |c: &[&str]| assert!(std::process::Command::new(c[0]).args(&c[1..]).status().unwrap().success());
        run(&["mount", "-t", "tmpfs", "card", &at]);
        rx.recv_timeout(Duration::from_secs(5)).expect("the mount was not heard");
        while rx.recv_timeout(Duration::from_millis(100)).is_ok() {}
        run(&["umount", &at]);
        rx.recv_timeout(Duration::from_secs(5)).expect("the unmount was not heard");
        drop(w);
        // (the channel closes with the thread that held its other end)
        while rx.recv_timeout(Duration::from_secs(5)).is_ok() {}
        run(&["mount", "-t", "tmpfs", "card", &at]);
        assert_eq!(rx.recv_timeout(Duration::from_millis(100)), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
        // for the rest of the program's life: it had ended at once
        let (tx, rx) = std::sync::mpsc::channel();
        crate::drives::watch(move || tx.send(()).unwrap()).unwrap().forever();
        run(&["umount", &at]);
        rx.recv_timeout(Duration::from_secs(5)).expect("not heard after forever()");
    }
}
