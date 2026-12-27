// SPDX-License-Identifier: MPL-2.0
//! What the Audiophile Heaven desktop apps ask of the operating system: plain functions and small types that mean the
//! same on every system, so Windows and macOS are filled in once and not in each app.
//!
//! | Module | What it is for |
//! |---|---|
//! | [`dirs`] | the app's folders and the user's |
//! | [`drives`] | drives, music players and phones: which are here, news of changes, eject |
//! | [`filesystem`] | what each file system limits (pure rules) |
//! | [`files`] | rename without replacing, replace safely, same file, free space |
//! | [`names`] | file names every target takes (pure rules) |
//! | [`keys`] | is it the same name: case and accents (pure rules; feature `unicode`) |
//! | [`urls`] | `file://` addresses both ways (pure rules) |
//! | [`open`] | a link in the browser, a file in the file manager (feature `desktop`) |
//! | [`choose`] | the desktop's file and folder choosers (feature `desktop`) |
//! | [`thread`] | background priority for one thread, processor time |
//! | [`process`] | is a process alive, random bytes, memory |
//! | [`clock`] | local time |
//! | [`prefs`] | the double-click time, light or dark (the theme: feature `desktop`) |
//! | [`session`] | the session is ending: save now |
//! | [`awake`] | don't sleep, don't blank the screen (feature `desktop`) |
//! | [`media`] | the desktop's media controls (feature `desktop`) |
//! | [`instance`] | one running copy, which opens what later starts are given |
//!
//! # What holds everywhere
//!
//! - **What a system can't do is said, not hidden.** A part this system doesn't have (yet) answers
//!   [`Error::NotHere`] (as an [`std::io::Error`]: [`std::io::ErrorKind::Unsupported`]) and does nothing.
//! - **No runtime.** Nothing here needs async code or an event loop. A function either returns at once or says that it
//!   waits; news arrives on a thread of the crate's own, never on the window's: hand it over.
//! - **Off the window's thread**: whatever looks at a disk or asks the desktop can take seconds (a sleeping disk, a
//!   phone over Wi-Fi). Each function's text says so.
//! - Paths are the user's, in any script, and need not be UTF-8.
//!
//! # State of the systems
//!
//! Linux and Windows are complete; Windows is not yet proven on a real PC. macOS
//! has the pure rules and what every Unix has (local time, the session's end, processes, half of the file calls); every
//! other part answers "not here yet". To fill a part in, write `src/macos/<part>.rs` with the functions its module in
//! `src/missing.rs` has, and change the part's line in `src/macos/mod.rs`; no other file changes.

#![warn(missing_docs)]
// (what only a written half uses)
#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

#[cfg(feature = "desktop")]
pub mod awake;
#[cfg(feature = "desktop")]
pub mod choose;
pub mod clock;
pub mod dirs;
pub mod drives;
mod error;
pub mod files;
pub mod filesystem;
pub mod instance;
#[cfg(feature = "unicode")]
pub mod keys;
#[cfg(feature = "desktop")]
pub mod media;
pub mod names;
#[cfg(feature = "desktop")]
pub mod open;
pub mod prefs;
pub mod process;
pub mod session;
pub mod thread;
pub mod urls;
mod watch;

pub use error::{Error, Result};
pub use watch::Watch;

// The halves: exactly one is `sys`. The "not here yet" one is also built with Linux's tests, so it cannot fall behind.
#[cfg(any(not(target_os = "linux"), test))]
mod missing;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod unix;

#[cfg(target_os = "linux")]
#[path = "linux/mod.rs"]
mod sys;
#[cfg(target_os = "macos")]
#[path = "macos/mod.rs"]
mod sys;
#[cfg(windows)]
#[path = "windows/mod.rs"]
mod sys;
#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
use missing as sys;

#[cfg(test)]
mod testing;
