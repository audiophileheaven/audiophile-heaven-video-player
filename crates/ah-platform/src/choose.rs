// SPDX-License-Identifier: MPL-2.0
//! The desktop's own file and folder choosers.
//!
//! ```no_run
//! use ah_platform::choose::{Dialog, Picked};
//!
//! std::thread::spawn(|| {
//!     let picked = Dialog::new("Import ParametricEQ.txt").filter("ParametricEQ", &["*.txt"]).filter("All files", &["*"]).file();
//!     match picked {
//!         Ok(Picked::Paths(files)) => println!("{}", files[0].display()),
//!         Ok(Picked::Cancelled | Picked::Busy) => {}
//!         Err(e) => eprintln!("no chooser here: {e}"),
//!     }
//! });
//! ```
//!
//! A chooser waits for the user, for minutes if need be: never on the window's thread. One is open at a time in the
//! whole app: a second click while one is up gets [`Picked::Busy`] and opens nothing.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Result;

/// What the user did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Picked {
    /// These were chosen: absolute paths, at least one.
    Paths(Vec<PathBuf>),
    /// Closed without choosing.
    Cancelled,
    /// A chooser of this app is open already.
    Busy,
}

impl Picked {
    /// The first path, None when there is none.
    pub fn one(self) -> Option<PathBuf> {
        match self {
            Picked::Paths(p) => p.into_iter().next(),
            _ => None,
        }
    }
}

/// A question for the user. An error from its last step (`folder`, `file`, `files`, `save`) means there is no chooser
/// on this desktop, or it broke: nothing was asked, so another way to ask is right.
#[derive(Clone, Debug, Default)]
pub struct Dialog {
    pub(crate) title: String,
    pub(crate) start: Option<PathBuf>,
    pub(crate) filters: Vec<Filter>,
    pub(crate) button: Option<String>,
    pub(crate) tools_first: bool,
}

/// Some files, by name.
#[derive(Clone, Debug)]
pub(crate) struct Filter {
    pub name: String,
    pub patterns: Vec<String>,
    pub types: Vec<String>,
}

/// What is asked for.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum What {
    Folder,
    File,
    Files,
    /// A file to write, with the name offered.
    Save(String),
}

impl Dialog {
    /// With this title.
    pub fn new(title: &str) -> Dialog {
        Dialog { title: title.into(), ..Dialog::default() }
    }

    /// The folder it opens in (the desktop's own choice otherwise, and when this one isn't there or doesn't answer).
    pub fn start(mut self, folder: &Path) -> Dialog {
        self.start = Some(folder.to_path_buf());
        self
    }

    /// Offer files of these patterns (`"*.flac"`) under a name ("Music"); the first filter is the one shown. The user can
    /// still choose any file where the desktop lets them.
    pub fn filter(mut self, name: &str, patterns: &[&str]) -> Dialog {
        self.filters.push(Filter { name: name.into(), patterns: patterns.iter().map(|p| p.to_string()).collect(), types: Vec::new() });
        self
    }

    /// In the last filter, files of these media types too (`"video/*"`), whatever their names. Linux: the desktop's
    /// portal tells capitals apart in patterns, and a camera's `FILM.MP4` is only found by its type. No effect elsewhere
    /// (Windows' patterns ignore capitals).
    pub fn types(mut self, types: &[&str]) -> Dialog {
        if let Some(f) = self.filters.last_mut() {
            f.types.extend(types.iter().map(|t| t.to_string()));
        }
        self
    }

    /// The word on the button that accepts ("Add"), where the desktop takes one.
    pub fn button(mut self, word: &str) -> Dialog {
        self.button = Some(word.into());
        self
    }

    /// Linux: ask with kdialog or zenity first and only then through the desktop's portal, as our apps have done so
    /// far. The portal comes first otherwise. No effect elsewhere.
    pub fn tools_first(mut self) -> Dialog {
        self.tools_first = true;
        self
    }

    /// A folder.
    pub fn folder(self) -> Result<Picked> {
        self.ask(What::Folder)
    }

    /// One file to read.
    pub fn file(self) -> Result<Picked> {
        self.ask(What::File)
    }

    /// One or more files to read.
    pub fn files(self) -> Result<Picked> {
        self.ask(What::Files)
    }

    /// Where to write a file, with this name offered. The chooser itself asks before a file there is replaced.
    pub fn save(self, name: &str) -> Result<Picked> {
        self.ask(What::Save(name.into()))
    }

    fn ask(mut self, what: What) -> Result<Picked> {
        static OPEN: AtomicBool = AtomicBool::new(false);
        if OPEN.swap(true, Ordering::SeqCst) {
            return Ok(Picked::Busy);
        }
        struct Close;
        impl Drop for Close {
            fn drop(&mut self) {
                OPEN.store(false, Ordering::SeqCst);
            }
        }
        let _close = Close;
        // (a network folder whose server is gone would hold it up, and every chooser after it: it opens elsewhere)
        self.start = self.start.filter(|p| {
            let p = p.clone();
            crate::files::within(std::time::Duration::from_secs(1), move || p.is_dir()) == Some(true)
        });
        Ok(match crate::sys::choose::ask(&self, &what)? {
            Picked::Paths(p) if p.is_empty() => Picked::Cancelled,
            p => p,
        })
    }
}
