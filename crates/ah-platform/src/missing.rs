// SPDX-License-Identifier: MPL-2.0
//! Every part's "not here yet": what a system answers until its half is written. Each part here has exactly the
//! functions its public module calls, so a new half starts as a copy of one of these modules.

#![allow(dead_code, unused_variables)]

fn not<T>(what: &'static str) -> crate::Result<T> {
    Err(crate::Error::NotHere(what))
}

pub mod clock {
    use crate::clock::Local;

    pub fn local(seconds: i64) -> Option<Local> {
        None
    }

    pub fn day_start(year: i32, month: u32, day: u32) -> Option<i64> {
        None
    }
}

pub mod dirs {
    use crate::dirs::Folder;
    use std::path::PathBuf;

    pub fn config(app: &str) -> Option<PathBuf> {
        None
    }

    pub fn data(app: &str) -> Option<PathBuf> {
        None
    }

    pub fn state(app: &str) -> Option<PathBuf> {
        None
    }

    pub fn cache(app: &str) -> Option<PathBuf> {
        None
    }

    pub fn home() -> Option<PathBuf> {
        None
    }

    pub fn music() -> Option<PathBuf> {
        None
    }

    pub fn user_folder(folder: Folder) -> Option<PathBuf> {
        None
    }

    pub fn installed(package: &str) -> Vec<PathBuf> {
        Vec::new()
    }
}

pub mod drives {
    use super::not;
    use crate::drives::{Drive, Pretend};
    use crate::filesystem::FileSystem;
    use crate::{Result, Watch};
    use std::path::Path;

    #[derive(Clone, Debug, Default)]
    pub struct Finder;

    impl Finder {
        pub fn pretend(p: Pretend) -> Finder {
            Finder
        }

        pub fn disks(&self) -> Result<Vec<Drive>> {
            not("the list of drives")
        }

        pub fn players(&self) -> Result<Vec<Drive>> {
            not("the list of players")
        }

        pub fn file_system(&self, path: &Path) -> Result<FileSystem> {
            not("a place's file system")
        }
    }

    pub fn watch(news: Box<dyn Fn() + Send>) -> Result<Watch> {
        not("news of drives")
    }
}

pub mod files {
    use super::not;
    use crate::files::{DiskId, Space};
    use std::fs::File;
    use std::io;
    use std::path::{Path, PathBuf};

    pub fn rename_no_replace(from: &Path, to: &Path) -> io::Result<()> {
        Ok(not("renaming without replacing")?)
    }

    pub fn rename_replacing(from: &Path, to: &Path) -> io::Result<()> {
        Ok(not("replacing a file in one step")?)
    }

    pub fn flush_name(path: &Path) {}

    pub fn same_file(a: &Path, b: &Path) -> io::Result<bool> {
        Ok(not("comparing two files' places")?)
    }

    pub fn disk_of(path: &Path) -> io::Result<DiskId> {
        Ok(not("which disk a file is on")?)
    }

    pub fn space(path: &Path) -> io::Result<Space> {
        Ok(not("a disk's room")?)
    }

    pub fn can_write(folder: &Path) -> bool {
        false
    }

    pub fn real_path(path: &Path) -> io::Result<PathBuf> {
        Ok(not("a path's links")?)
    }

    pub fn open_for_pieces(path: &Path) -> io::Result<File> {
        File::open(path)
    }
}

pub mod instance {
    pub fn claim(app: &str) -> crate::Result<crate::instance::Claim> {
        super::not("one running copy")
    }
}

pub mod prefs {
    pub fn double_click_time() -> Option<std::time::Duration> {
        None
    }
}

pub mod process {
    pub fn is_alive(pid: u32) -> bool {
        true
    }

    pub fn identify(app_id: &str) -> crate::Result<()> {
        super::not("naming the app")
    }

    pub fn random_bytes(buffer: &mut [u8]) -> crate::Result<()> {
        super::not("random bytes")
    }

    pub fn memory() -> Option<u64> {
        None
    }

    pub fn clear_last_error() {}
}

pub mod session {
    pub fn on_end(end: Box<dyn Fn() + Send>) -> crate::Result<()> {
        super::not("news of the session's end")
    }
}

pub mod thread {
    use super::not;
    use crate::thread::{Background, Usage};
    use std::time::Duration;

    pub fn background(how: Background) -> crate::Result<()> {
        not("a thread's priority")
    }

    pub fn usage() -> crate::Result<Usage> {
        not("a thread's processor time")
    }

    pub fn all() -> crate::Result<Vec<(String, Duration)>> {
        not("the threads' processor time")
    }
}

#[cfg(feature = "desktop")]
pub mod awake {
    use crate::awake::{Heard, Keep, News};
    use std::sync::mpsc::Sender;

    /// What the system says of what was asked; a system that says nothing has none.
    pub enum Word {}

    pub struct Ask;

    impl Ask {
        pub fn new(app: &str) -> crate::Result<Ask> {
            super::not("keeping the computer awake")
        }

        pub fn heard(&mut self, w: Word) -> Heard {
            match w {}
        }

        pub fn take(&mut self, what: Keep, reason: &str, news: &Sender<News>) -> crate::Result<Taken> {
            super::not("keeping the computer awake")
        }
    }

    /// What is held, let go of when it is dropped.
    pub struct Taken {
        pub by: &'static str,
        pub lit: bool,
        pub all: bool,
    }
}

#[cfg(feature = "desktop")]
pub mod choose {
    use crate::choose::{Dialog, Picked, What};

    pub fn ask(d: &Dialog, what: &What) -> crate::Result<Picked> {
        super::not("the desktop's file chooser")
    }
}

#[cfg(feature = "desktop")]
pub mod eject {
    pub fn eject(d: &crate::drives::Drive) -> crate::Result<()> {
        super::not("ejecting a drive")
    }
}

#[cfg(feature = "desktop")]
pub mod media {
    use crate::media::{About, Calls, Msg};
    use std::sync::mpsc::Receiver;
    use std::thread::JoinHandle;

    pub fn start(about: About, calls: Calls, rx: Receiver<Msg>) -> crate::Result<JoinHandle<()>> {
        super::not("the desktop's media controls")
    }
}

#[cfg(feature = "desktop")]
pub mod open {
    use std::path::Path;

    pub fn link(url: &str) -> crate::Result<()> {
        super::not("opening a link")
    }

    pub fn reveal(path: &Path, folder: bool) -> crate::Result<()> {
        super::not("showing a file in its folder")
    }
}

#[cfg(feature = "desktop")]
pub mod theme {
    use crate::prefs::Theme;

    pub fn theme() -> crate::Result<Theme> {
        super::not("the desktop's theme")
    }

    pub fn watch(news: Box<dyn Fn(Theme) + Send>) -> crate::Result<crate::Watch> {
        super::not("news of the desktop's theme")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn what_is_missing_says_so() {
        let p = Path::new("/none");
        let io = [files::rename_no_replace(p, p).err(), files::rename_replacing(p, p).err(), files::same_file(p, p).err(), files::disk_of(p).err(), files::space(p).err(), files::real_path(p).err()];
        assert!(io.into_iter().all(|e| crate::Error::from(e.unwrap()).is_not_here()));
        let f = drives::Finder;
        let said = [
            f.disks().err(),
            f.players().err(),
            f.file_system(p).err(),
            drives::watch(Box::new(|| {})).err(),
            instance::claim("x").err(),
            process::random_bytes(&mut []).err(),
            process::identify("x").err(),
            session::on_end(Box::new(|| {})).err(),
            thread::background(crate::thread::Background::Work).err(),
            thread::usage().err(),
            thread::all().err(),
        ];
        assert!(said.into_iter().all(|e| e.unwrap().is_not_here()));
        // and the careful answer where there is no room for an error
        assert!(process::is_alive(1) && !files::can_write(p) && dirs::config("x").is_none() && clock::local(0).is_none());
        assert_eq!(super::not::<()>("ejecting a drive").unwrap_err().to_string(), "ejecting a drive: not available on this system yet");
    }

    #[cfg(feature = "desktop")]
    #[test]
    fn so_does_the_desktops_part() {
        use crate::choose::{Dialog, What};
        let said = [
            open::link("x").err(),
            open::reveal(Path::new("/"), true).err(),
            choose::ask(&Dialog::new("x"), &What::File).err(),
            theme::theme().err(),
            theme::watch(Box::new(|_| {})).err(),
        ];
        assert!(said.into_iter().all(|e| e.unwrap().is_not_here()));
    }
}
