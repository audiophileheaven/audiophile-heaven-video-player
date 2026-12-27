// SPDX-License-Identifier: GPL-3.0-or-later
//! The desktop around us: its file choosers, its file manager, its light or
//! dark setting (all through `ah_platform`), and the clipboard. Every call
//! runs on its own thread and reports back through the event loop: the UI
//! (and the video) never wait on the desktop.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use ah_platform::choose::{Dialog, Picked};
use ah_platform::prefs::{self, Theme};
use ah_platform::{open, urls};

use crate::playlist::{AUDIO_EXTS, VIDEO_EXTS};
use crate::trace::trace;

/// A line of a dropped or pasted list, or an argument: "file:///a%20b" ->
/// "/a b"; plain paths pass through.
pub fn uri_to_path(s: &str) -> Option<PathBuf> {
    let s = s.trim();
    // (a list's comments; an address has no such start)
    if s.is_empty() || s.starts_with('#') {
        return None;
    }
    if Path::new(s).is_absolute() { Some(PathBuf::from(s)) } else { urls::from_url(s) }
}

/// A scripted run (a test): the desktop is never touched.
static SCRIPTED: AtomicBool = AtomicBool::new(false);
pub fn set_scripted(on: bool) {
    SCRIPTED.store(on, Ordering::Release);
}

/// The file in the file manager's window, selected there ("Show in
/// folder"). On its own thread: the UI never waits on the desktop. Tests:
/// with `AH_SHOW_IN_FOLDER_LOG` the URI is written there instead, and a
/// scripted run never reaches the desktop either way (the D-Bus it runs
/// under may be a real desktop's).
pub fn show_in_folder(p: &Path) {
    let uri = urls::to_url(p);
    trace(&format!("show in folder: {uri}"));
    if let Some(log) = std::env::var_os("AH_SHOW_IN_FOLDER_LOG") {
        use std::io::Write as _;
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log) {
            let _ = writeln!(f, "{uri}");
        }
        return;
    }
    if SCRIPTED.load(Ordering::Acquire) {
        return;
    }
    let p = p.to_path_buf();
    let _ = std::thread::Builder::new().name("ah-show".into()).spawn(move || {
        if let Err(e) = open::reveal(&p) {
            eprintln!("ah-player: show in folder: {e}");
        }
    });
}

/// The desktop's own chooser, asked on its own thread; `done` runs on the
/// UI thread with what was chosen (nothing, when it was closed).
fn choose(d: Dialog, start: Option<PathBuf>, done: impl FnOnce(Vec<PathBuf>) + Send + 'static) {
    if SCRIPTED.load(Ordering::Acquire) {
        return trace("chooser: a scripted run opens none");
    }
    std::thread::spawn(move || {
        let d = match &start {
            Some(dir) => d.start(dir),
            None => d,
        };
        let paths = match d.filter("all files", &["*"]).files() {
            Ok(Picked::Paths(p)) => p,
            Ok(Picked::Cancelled | Picked::Busy) => Vec::new(),
            Err(e) => {
                eprintln!("ah-player: open dialog: {e}");
                Vec::new()
            }
        };
        let _ = slint::invoke_from_event_loop(move || done(paths));
    });
}

fn by_name(exts: &[&str]) -> Vec<String> {
    exts.iter().map(|e| format!("*.{e}")).collect()
}

/// Ask for video files.
pub fn open_dialog(start_dir: Option<PathBuf>, done: impl FnOnce(Vec<PathBuf>) + Send + 'static) {
    // (videos and music: a song opens with its album as the list)
    let names = by_name(&[VIDEO_EXTS, AUDIO_EXTS].concat());
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    let d = Dialog::new("open video").button("open").filter("Videos and music", &names).types(&["video/*", "audio/*"]);
    choose(d, start_dir, done);
}

/// Ask for subtitle files.
pub fn open_subtitle_dialog(start_dir: Option<PathBuf>, done: impl FnOnce(Vec<PathBuf>) + Send + 'static) {
    let names = by_name(crate::playlist::SUB_EXTS);
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    choose(Dialog::new("add subtitles").button("add").filter("subtitles", &names), start_dir, done);
}

/// Follow the system light/dark setting: `apply(Some(true))` = dark,
/// `Some(false)` = light, `None` = no preference. Called once at start and
/// on every change.
pub fn watch_color_scheme(apply: impl Fn(Option<bool>) + Send + Sync + Clone + 'static) {
    let watch = prefs::watch_theme(move |t| {
        let a = apply.clone();
        let v = match t {
            Theme::Dark => Some(true),
            Theme::Light => Some(false),
            Theme::Unset => None,
        };
        let _ = slint::invoke_from_event_loop(move || a(v));
    });
    match watch {
        Ok(w) => w.forever(),
        Err(e) => eprintln!("ah-player: no colour scheme from the desktop ({e}); dark"),
    }
}

/// Files copied in Dolphin (text/uri-list) or pasted paths.
pub fn paste_paths() -> Vec<PathBuf> {
    let Ok(mut cb) = arboard::Clipboard::new() else { return vec![] };
    let text = cb.get_text().unwrap_or_default();
    text.lines().filter_map(uri_to_path).filter(|p| p.exists()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn uris() {
        assert_eq!(uri_to_path("http://x"), None);
        #[cfg(unix)]
        {
            assert_eq!(uri_to_path("file:///a%20b/%E5%88%9D.mkv"), Some(PathBuf::from("/a b/初.mkv")));
            assert_eq!(uri_to_path("/x/y.mp4"), Some(PathBuf::from("/x/y.mp4")));
            assert_eq!(uri_to_path("file:///end%2"), Some(PathBuf::from("/end%2")));
        }
        #[cfg(windows)]
        {
            assert_eq!(uri_to_path("file:///C:/a%20b/%E5%88%9D.mkv"), Some(PathBuf::from("C:/a b/初.mkv")));
            assert_eq!(uri_to_path(r"C:\x\y.mp4"), Some(PathBuf::from(r"C:\x\y.mp4")));
        }
        // a comment in a list, a file on another computer
        assert_eq!(uri_to_path("# /a"), None);
        assert_eq!(uri_to_path("file://nas/x.mkv"), cfg!(windows).then(|| PathBuf::from(r"\\nas\x.mkv")));
    }
}
