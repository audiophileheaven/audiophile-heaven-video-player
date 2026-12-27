// SPDX-License-Identifier: MPL-2.0
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::UI::Shell::{
    FOLDERID_Downloads, FOLDERID_LocalAppData, FOLDERID_Music, FOLDERID_Pictures, FOLDERID_Profile, FOLDERID_RoamingAppData, FOLDERID_Videos, KF_FLAG_DONT_VERIFY,
    SHGetKnownFolderPath,
};
use windows::core::GUID;

use crate::dirs::Folder;

/// Where the user has this folder now (another disk, OneDrive), there or not.
fn known(id: &GUID) -> Option<PathBuf> {
    // SAFETY: the system gives a NUL-ended text, freed here once it is copied.
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DONT_VERIFY, None).ok()?;
        let path = PathBuf::from(OsString::from_wide(p.as_wide()));
        CoTaskMemFree(Some(p.as_ptr().cast()));
        path.is_absolute().then_some(path)
    }
}

pub fn config(app: &str) -> Option<PathBuf> {
    known(&FOLDERID_RoamingAppData).map(|d| d.join(app))
}

pub fn data(app: &str) -> Option<PathBuf> {
    config(app)
}

pub fn state(app: &str) -> Option<PathBuf> {
    known(&FOLDERID_LocalAppData).map(|d| d.join(app))
}

pub fn cache(app: &str) -> Option<PathBuf> {
    state(app).map(|d| d.join("Cache"))
}

pub fn home() -> Option<PathBuf> {
    known(&FOLDERID_Profile)
}

pub fn music() -> Option<PathBuf> {
    user_folder(Folder::Music)
}

pub fn user_folder(folder: Folder) -> Option<PathBuf> {
    let (id, english) = match folder {
        Folder::Music => (&FOLDERID_Music, "Music"),
        Folder::Downloads => (&FOLDERID_Downloads, "Downloads"),
        Folder::Pictures => (&FOLDERID_Pictures, "Pictures"),
        Folder::Videos => (&FOLDERID_Videos, "Videos"),
    };
    known(id).or_else(|| home().map(|h| h.join(english)))
}

pub fn installed(_package: &str) -> Vec<PathBuf> {
    let dir = std::env::current_exe().ok().and_then(|e| e.parent().map(Path::to_path_buf));
    dir.into_iter().flat_map(|d| [d.join("data"), d]).collect()
}

#[cfg(test)]
mod tests {
    use crate::dirs::*;

    #[test]
    fn the_apps_folders() {
        let end = |p: Option<std::path::PathBuf>| {
            let p = p.unwrap();
            assert!(p.is_absolute(), "{}", p.display());
            p.components().rev().take(3).map(|c| c.as_os_str().to_string_lossy().into_owned()).collect::<Vec<_>>()
        };
        assert_eq!(end(config("ah-music")), ["ah-music", "Roaming", "AppData"]);
        assert_eq!(end(state("ah-music")), ["ah-music", "Local", "AppData"]);
        assert_eq!(end(cache("ah-music"))[..2], ["Cache", "ah-music"]);
        assert_eq!(data("a"), config("a"));
        assert!(home().unwrap().is_dir());
        for f in [Folder::Music, Folder::Downloads, Folder::Pictures, Folder::Videos] {
            assert!(user_folder(f).unwrap().is_absolute(), "{f:?}");
        }
        assert!(installed("x")[0].ends_with("data"));
    }
}
