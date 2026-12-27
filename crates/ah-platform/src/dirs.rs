// SPDX-License-Identifier: MPL-2.0
//! The app's folders and the user's.
//!
//! On Linux these are the folders our apps have used so far, to the letter, so no one's settings are left behind:
//!
//! | | Linux | Windows | macOS (planned) |
//! |---|---|---|---|
//! | [`config`] | `$XDG_CONFIG_HOME` or `~/.config` | `%APPDATA%` | `~/Library/Application Support` |
//! | [`data`] | `$XDG_DATA_HOME` or `~/.local/share` | `%APPDATA%` | `~/Library/Application Support` |
//! | [`state`] | `$XDG_STATE_HOME` or `~/.local/state` | `%LOCALAPPDATA%` | `~/Library/Application Support` |
//! | [`cache`] | `$XDG_CACHE_HOME` or `~/.cache` | `%LOCALAPPDATA%` | `~/Library/Caches` |
//!
//! each with the app's own folder under it (Windows: the cache in a `Cache` folder inside that). Two of them can be one
//! folder: give files in them names of their own. Nothing here creates a folder or looks whether it exists. A path in an
//! `XDG_` variable counts only when it is absolute, as the rules of those variables say. None: this system doesn't say
//! (Linux: no `$HOME` either), or its half isn't written yet.

use std::path::PathBuf;

/// What the user set: small, worth a backup. `app` is the folder's name ("an-app").
pub fn config(app: &str) -> Option<PathBuf> {
    crate::sys::dirs::config(app)
}

/// What the app made that can't be made again: playlists, history.
pub fn data(app: &str) -> Option<PathBuf> {
    crate::sys::dirs::data(app)
}

/// What the app remembers of this computer: places in films, the last window.
pub fn state(app: &str) -> Option<PathBuf> {
    crate::sys::dirs::state(app)
}

/// What can be made again: covers, tags read. The system or the user may delete it at any time.
pub fn cache(app: &str) -> Option<PathBuf> {
    crate::sys::dirs::cache(app)
}

/// The user's own folder.
pub fn home() -> Option<PathBuf> {
    crate::sys::dirs::home()
}

/// `Music` in the user's own folder: for sound files an app makes. On Linux this is
/// `~/Music` even when the desktop's music folder is elsewhere or named in another language; that one is
/// [`user_folder`]`(Folder::Music)`.
pub fn music() -> Option<PathBuf> {
    crate::sys::dirs::music()
}

/// The downloads folder, as the desktop has it.
pub fn downloads() -> Option<PathBuf> {
    user_folder(Folder::Downloads)
}

/// A folder every desktop gives its user.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Folder {
    /// Music.
    Music,
    /// Downloads.
    Downloads,
    /// Pictures: a video player's screenshots.
    Pictures,
    /// Videos.
    Videos,
}

/// Where the desktop says this folder is (moved to another disk, named in the user's language); its English name in
/// the user's own folder when it doesn't say. It may not exist.
pub fn user_folder(folder: Folder) -> Option<PathBuf> {
    crate::sys::dirs::user_folder(folder)
}

/// Where files installed with the program can be, in the order to look: beside the program (`data/`), then where a
/// package puts them (Linux: `../share/<package>` from the program, `/usr/share/<package>`; Windows: beside the
/// program; macOS: the bundle's `Resources`). None of them may exist.
pub fn installed(package: &str) -> Vec<PathBuf> {
    crate::sys::dirs::installed(package)
}
