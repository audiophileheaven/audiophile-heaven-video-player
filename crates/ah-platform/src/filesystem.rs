// SPDX-License-Identifier: MPL-2.0
//! The file systems a drive, a player's card or a phone can have, and what each one limits.
//!
//! Pure tables: [`FileSystem::named`] takes the operating system's own word ("vfat", "FAT32", "msdos") and
//! [`FileSystem::limits`] answers. On APFS, NTFS and network places a volume can be set up either way; the answer is
//! then the usual one, and the careful one where it matters: two names a target may take for one file are said to be
//! the same.

use crate::names::NameRules;

/// The operating system whose words and habits are meant.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum System {
    /// Linux.
    Linux,
    /// Windows.
    Windows,
    /// macOS.
    Mac,
}

impl System {
    /// The one this was built for (Linux for any other Unix).
    pub const HERE: System = if cfg!(windows) {
        System::Windows
    } else if cfg!(target_os = "macos") {
        System::Mac
    } else {
        System::Linux
    };
}

/// A kind of file system.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// FAT12, FAT16, FAT32: small cards and sticks, most music players.
    Fat,
    /// exFAT: cards from 64 GB up.
    ExFat,
    /// Windows' own.
    Ntfs,
    /// Apple's own.
    Apfs,
    /// Apple's older one (HFS+).
    HfsPlus,
    /// Linux's own (ext4, btrfs, xfs, f2fs ...).
    Linux,
    /// A Windows or Samba share.
    WindowsShare,
    /// Another network place (NFS ...).
    Network,
    /// A phone or another computer over SSH (KDE Connect).
    Ssh,
    /// A disc (ISO 9660, UDF).
    Disc,
    /// Not one of these, or not known.
    Other,
}

/// A place's file system.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct FileSystem {
    /// The operating system's own word for it ("vfat", "exfat", "ext4"; Windows "FAT32"; macOS "msdos").
    pub name: String,
    /// What it is.
    pub kind: Kind,
    /// Who mounted it (the same card has other habits on another system).
    pub system: System,
}

/// What a file system limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// The largest file it holds, in bytes: 4 GiB less one byte on FAT. None: more than any music or film needs.
    pub largest_file: Option<u64>,
    /// "ABBA" and "Abba" are one file there.
    pub ignores_case: bool,
    /// "é" as one character and as e + accent are one name there (Apple's file systems). Elsewhere they are two files
    /// that look alike.
    pub ignores_form: bool,
    /// The names it takes. For FAT, exFAT and NTFS these are Windows' whole rules, wherever it is mounted now: a card
    /// has to be readable there.
    pub names: NameRules,
}

const GIB: u64 = 1 << 30;

impl FileSystem {
    /// From the operating system's own word for it. Windows' words come from `GetVolumeInformationW`, macOS's from
    /// `statfs`, Linux's from the mount table.
    pub fn named(name: &str, system: System) -> FileSystem {
        let low = name.to_ascii_lowercase();
        let kind = match low.as_str() {
            "vfat" | "msdos" | "fat" | "fat12" | "fat16" | "fat32" | "umsdos" => Kind::Fat,
            "exfat" | "fuse.exfat" => Kind::ExFat,
            "ntfs" | "ntfs3" | "fuse.ntfs" | "fuse.ntfs-3g" | "refs" | "ufsd_ntfs" => Kind::Ntfs,
            "apfs" | "fuse.apfs" => Kind::Apfs,
            "hfs" | "hfsplus" => Kind::HfsPlus,
            "ext2" | "ext3" | "ext4" | "btrfs" | "xfs" | "f2fs" | "bcachefs" | "zfs" | "jfs" | "reiserfs" | "nilfs2" => Kind::Linux,
            "cifs" | "smb3" | "smbfs" => Kind::WindowsShare,
            "nfs" | "nfs4" | "9p" | "ceph" | "afpfs" | "webdav" | "davfs" | "fuse.davfs" => Kind::Network,
            "fuse.sshfs" => Kind::Ssh,
            "iso9660" | "udf" | "cd9660" | "cdfs" => Kind::Disc,
            _ => Kind::Other,
        };
        FileSystem { name: name.to_string(), kind, system }
    }

    /// Not known.
    pub fn unknown() -> FileSystem {
        FileSystem::named("", System::HERE)
    }

    /// What it limits.
    pub fn limits(&self) -> Limits {
        let l = |ignores_case, ignores_form, names| Limits { largest_file: None, ignores_case, ignores_form, names };
        let here_ignores = self.system != System::Linux;
        match self.kind {
            Kind::Fat => Limits { largest_file: Some(4 * GIB - 1), ..l(true, false, NameRules::WINDOWS) },
            Kind::ExFat => l(true, false, NameRules::WINDOWS),
            // (Linux keeps "ABBA" and "Abba" apart on NTFS)
            Kind::Ntfs => l(here_ignores, false, NameRules::WINDOWS),
            Kind::Apfs => l(true, true, NameRules::UNIX),
            Kind::HfsPlus => l(true, true, NameRules { longest: crate::names::Longest::Utf16(255), ..NameRules::UNIX }),
            // (the server decides, and a Windows or Samba one ignores case)
            Kind::WindowsShare => l(true, false, NameRules::WINDOWS),
            // (a phone's shared storage ignores case, and refuses what FAT refuses; a server that tells them apart
            // loses nothing by being asked for two different names)
            Kind::Ssh => l(true, false, NameRules::WINDOWS),
            // ("fuseblk" is NTFS or exFAT through a helper, the word does not say which)
            Kind::Other if self.name == "fuseblk" => l(true, false, NameRules::WINDOWS),
            Kind::Linux | Kind::Network | Kind::Disc | Kind::Other if self.system == System::Windows => l(true, false, NameRules::WINDOWS),
            Kind::Linux | Kind::Network | Kind::Disc | Kind::Other => l(here_ignores, here_ignores, NameRules::UNIX),
        }
    }
}

impl Limits {
    /// A file of this many bytes can be stored.
    pub fn holds(&self, bytes: u64) -> bool {
        self.largest_file.is_none_or(|most| bytes <= most)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(name: &str, s: System) -> Limits {
        FileSystem::named(name, s).limits()
    }

    #[test]
    fn fat_is_known_by_every_systems_word() {
        for (n, s) in [("vfat", System::Linux), ("msdos", System::Linux), ("FAT32", System::Windows), ("FAT", System::Windows), ("msdos", System::Mac)] {
            let l = on(n, s);
            assert_eq!(FileSystem::named(n, s).kind, Kind::Fat, "{n}");
            assert!(l.ignores_case && !l.ignores_form);
            // one byte under 4 GiB is the most
            assert!(l.holds(4_294_967_295) && !l.holds(4_294_967_296), "{n}");
            assert_eq!(l.names, NameRules::WINDOWS);
        }
        assert!(on("exfat", System::Linux).holds(u64::MAX) && on("exFAT", System::Windows).ignores_case);
    }

    #[test]
    fn linux_as_the_music_app_has_it() {
        // case_blind(): vfat, msdos, exfat, fuse.sshfs
        for n in ["vfat", "msdos", "exfat", "fuse.sshfs"] {
            assert!(on(n, System::Linux).ignores_case, "{n}");
        }
        for n in ["ext4", "btrfs", "xfs", "ntfs3", "nfs4", "", "something"] {
            assert!(!on(n, System::Linux).ignores_case, "{n}");
        }
        // more careful than it: a Windows share, NTFS or exFAT through a helper
        assert!(on("cifs", System::Linux).ignores_case && on("fuseblk", System::Linux).ignores_case);
    }

    #[test]
    fn windows_and_mac() {
        let ntfs = on("NTFS", System::Windows);
        assert!(ntfs.ignores_case && !ntfs.ignores_form && ntfs.holds(1 << 40));
        let apfs = on("apfs", System::Mac);
        assert!(apfs.ignores_case && apfs.ignores_form);
        assert_eq!(apfs.names, NameRules::UNIX);
        assert!(on("hfs", System::Mac).ignores_form);
        // a server's folder on Windows still goes through Windows
        assert_eq!(on("NFS", System::Windows).names, NameRules::WINDOWS);
    }
}
