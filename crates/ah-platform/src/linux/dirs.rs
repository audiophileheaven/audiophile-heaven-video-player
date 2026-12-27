// SPDX-License-Identifier: MPL-2.0
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::dirs::Folder;

/// A folder from its variable when that is an absolute path, else under the user's own folder.
fn base(var: Option<OsString>, home: Option<OsString>, under: &str) -> Option<PathBuf> {
    var.map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| home.map(|h| PathBuf::from(h).join(under)))
}

fn from_env(var: &str, under: &str) -> Option<PathBuf> {
    base(std::env::var_os(var), std::env::var_os("HOME"), under)
}

/// Where every app's settings are.
pub fn settings() -> Option<PathBuf> {
    from_env("XDG_CONFIG_HOME", ".config")
}

pub fn config(app: &str) -> Option<PathBuf> {
    settings().map(|d| d.join(app))
}

pub fn data(app: &str) -> Option<PathBuf> {
    from_env("XDG_DATA_HOME", ".local/share").map(|d| d.join(app))
}

pub fn state(app: &str) -> Option<PathBuf> {
    from_env("XDG_STATE_HOME", ".local/state").map(|d| d.join(app))
}

pub fn cache(app: &str) -> Option<PathBuf> {
    from_env("XDG_CACHE_HOME", ".cache").map(|d| d.join(app))
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

pub fn music() -> Option<PathBuf> {
    home().map(|h| h.join("Music"))
}

pub fn user_folder(folder: Folder) -> Option<PathBuf> {
    let home = home()?;
    let text = settings().and_then(|c| std::fs::read_to_string(c.join("user-dirs.dirs")).ok()).unwrap_or_default();
    Some(user_folder_in(&text, &home, folder))
}

fn user_folder_in(text: &str, home: &Path, folder: Folder) -> PathBuf {
    let (key, english) = match folder {
        Folder::Music => ("XDG_MUSIC_DIR", "Music"),
        Folder::Downloads => ("XDG_DOWNLOAD_DIR", "Downloads"),
        Folder::Pictures => ("XDG_PICTURES_DIR", "Pictures"),
        Folder::Videos => ("XDG_VIDEOS_DIR", "Videos"),
    };
    // a line of shell: XDG_MUSIC_DIR="$HOME/Musik" or ="/mnt/Music"; the last one counts
    let said = text.lines().rev().find_map(|l| {
        let v = l.trim().strip_prefix(key)?.trim_start().strip_prefix('=')?.trim();
        let v = v.strip_prefix('"').and_then(|v| v.strip_suffix('"')).unwrap_or(v);
        let v = unquoted(v);
        match v.strip_prefix("$HOME") {
            Some("") => Some(home.to_path_buf()),
            Some(rest) => rest.strip_prefix('/').map(|r| home.join(r)),
            None => v.starts_with('/').then(|| PathBuf::from(&v)),
        }
    });
    said.unwrap_or_else(|| home.join(english))
}

/// The shell's backslashes taken off (`\"`, `\\`, `` \` ``, `\$`).
fn unquoted(v: &str) -> String {
    let mut out = String::with_capacity(v.len());
    let mut it = v.chars();
    while let Some(c) = it.next() {
        out.push(if c == '\\' { it.next().unwrap_or(c) } else { c });
    }
    out
}

pub fn installed(package: &str) -> Vec<PathBuf> {
    let mut places = Vec::new();
    if let Some(dir) = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf)) {
        places.push(dir.join("data"));
        places.push(dir.join("../share").join(package));
    }
    places.push(Path::new("/usr/share").join(package));
    places
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::alone;

    #[test]
    fn an_absolute_variable_else_home() {
        let b = |v: Option<&str>, h: Option<&str>| base(v.map(Into::into), h.map(Into::into), ".config");
        assert_eq!(b(Some("/c"), Some("/home/u")), Some("/c".into()));
        assert_eq!(b(None, Some("/home/u")), Some("/home/u/.config".into()));
        assert_eq!(b(Some(""), Some("/home/u")), Some("/home/u/.config".into()));
        assert_eq!(b(Some("rel/c"), Some("/home/u")), Some("/home/u/.config".into()));
        assert_eq!(b(Some("rel"), None), None);
    }

    /// The folders on Linux, letter by letter.
    #[test]
    fn the_apps_folders_are_where_they_were() {
        let home = [("HOME", "/home/u"), ("XDG_CONFIG_HOME", ""), ("XDG_DATA_HOME", ""), ("XDG_CACHE_HOME", ""), ("XDG_STATE_HOME", "")];
        if alone("sys::dirs::tests::the_apps_folders_are_where_they_were", &home) {
            let p = |o: Option<PathBuf>| o.unwrap().display().to_string();
            let app = "an-app";
            assert_eq!(p(crate::dirs::config(app).map(|d| d.join("settings.json"))), "/home/u/.config/an-app/settings.json");
            assert_eq!(p(crate::dirs::data(app).map(|d| d.join("lists.tsv"))), "/home/u/.local/share/an-app/lists.tsv");
            assert_eq!(p(crate::dirs::cache(app)), "/home/u/.cache/an-app");
            assert_eq!(p(crate::dirs::music().map(|d| d.join("Converted"))), "/home/u/Music/Converted");
            let video = "audiophile-heaven-video-player";
            assert_eq!(p(crate::dirs::config(video)), "/home/u/.config/audiophile-heaven-video-player");
            assert_eq!(p(crate::dirs::state(video)), "/home/u/.local/state/audiophile-heaven-video-player");
            assert_eq!(p(crate::dirs::cache(video)), "/home/u/.cache/audiophile-heaven-video-player");
            assert_eq!(p(crate::dirs::user_folder(Folder::Pictures)), "/home/u/Pictures");
        }
    }

    #[test]
    fn the_variables_move_them() {
        let env = [("HOME", "/home/u"), ("XDG_CONFIG_HOME", "/x/c"), ("XDG_DATA_HOME", "/x/d"), ("XDG_CACHE_HOME", "/x/k"), ("XDG_STATE_HOME", "/x/s")];
        if alone("sys::dirs::tests::the_variables_move_them", &env) {
            let all = [crate::dirs::config("a"), crate::dirs::data("a"), crate::dirs::cache("a"), crate::dirs::state("a")];
            assert_eq!(all.map(|p| p.unwrap()), ["/x/c/a", "/x/d/a", "/x/k/a", "/x/s/a"].map(PathBuf::from));
        }
    }

    #[test]
    fn the_desktops_folders() {
        let text = "# comment\nXDG_DOWNLOAD_DIR=\"$HOME/Descărcări\"\nXDG_MUSIC_DIR=\"/mnt/DISK1/My \\\"Music\\\"\"\nXDG_PICTURES_DIR=\"$HOMEx/y\"\nXDG_VIDEOS_DIR=\"$HOME/\"\n#XDG_MUSIC_DIR=\"/no\"\n";
        let f = |k| user_folder_in(text, Path::new("/home/u"), k);
        assert_eq!(f(Folder::Downloads), Path::new("/home/u/Descărcări"));
        assert_eq!(f(Folder::Music), Path::new("/mnt/DISK1/My \"Music\""));
        // neither under $HOME nor absolute: not a folder
        assert_eq!(f(Folder::Pictures), Path::new("/home/u/Pictures"));
        assert_eq!(f(Folder::Videos), Path::new("/home/u"));
        assert_eq!(user_folder_in("", Path::new("/home/u"), Folder::Downloads), Path::new("/home/u/Downloads"));
    }

    #[test]
    fn installed_files_beside_the_program_first() {
        let p = installed("an-app-player");
        let exe = std::env::current_exe().unwrap();
        assert_eq!(p[0], exe.parent().unwrap().join("data"));
        assert_eq!(p[1], exe.parent().unwrap().join("../share/an-app-player"));
        assert_eq!(p[2], Path::new("/usr/share/an-app-player"));
    }
}
