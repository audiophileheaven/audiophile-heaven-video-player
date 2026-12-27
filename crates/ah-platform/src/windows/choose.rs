// SPDX-License-Identifier: MPL-2.0
//! Windows' own file dialog.

use windows::Win32::Foundation::{ERROR_CANCELLED, HWND};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, CoTaskMemFree};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FOS_ALLOWMULTISELECT, FOS_FORCEFILESYSTEM, FOS_NOCHANGEDIR, FOS_OVERWRITEPROMPT, FOS_PICKFOLDERS, FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog,
    IShellItem, SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::{GetForegroundWindow, GetWindowThreadProcessId};
use windows::core::{HSTRING, Interface, PCWSTR};

use super::{com, wide};
use crate::Result;
use crate::choose::{Dialog, Picked, What};

pub fn ask(d: &Dialog, what: &What) -> Result<Picked> {
    com::on_a_thread(|| {
        // SAFETY: COM calls on a thread set up for them.
        unsafe {
            let dialog = dialog(d, what)?;
            match show(&dialog, in_front()) {
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(Picked::Cancelled),
                r => r?,
            }
            let mut paths = Vec::new();
            if *what == What::Files {
                let all = dialog.cast::<IFileOpenDialog>()?.GetResults()?;
                for i in 0..all.GetCount()? {
                    paths.push(path(&all.GetItemAt(i)?)?);
                }
            } else {
                paths.push(path(&dialog.GetResult()?)?);
            }
            Ok(Picked::Paths(paths))
        }
    })
}

/// The app's window when it is the one in front: the dialog belongs to it then, and stays before it.
fn in_front() -> Option<HWND> {
    let mut pid = 0;
    // SAFETY: plain questions.
    let w = unsafe { GetForegroundWindow() };
    unsafe { GetWindowThreadProcessId(w, Some(&mut pid)) };
    (pid == std::process::id()).then_some(w)
}

/// The dialog, ready to show.
///
/// # Safety
/// On a thread set up for COM.
unsafe fn dialog(d: &Dialog, what: &What) -> windows::core::Result<IFileDialog> {
    // SAFETY: the caller's promise; every text lives until the call that takes it returns.
    unsafe {
        let dialog: IFileDialog = match what {
            What::Save(_) => CoCreateInstance::<_, IFileSaveDialog>(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?.cast()?,
            _ => CoCreateInstance::<_, IFileOpenDialog>(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?.cast()?,
        };
        let more = match what {
            What::Folder => FOS_PICKFOLDERS,
            What::Files => FOS_ALLOWMULTISELECT,
            What::Save(_) => FOS_OVERWRITEPROMPT,
            What::File => Default::default(),
        };
        // (only what has a path; the program's own folder stays)
        dialog.SetOptions(dialog.GetOptions()? | FOS_FORCEFILESYSTEM | FOS_NOCHANGEDIR | more)?;
        dialog.SetTitle(&HSTRING::from(&d.title))?;
        if let Some(b) = &d.button {
            dialog.SetOkButtonLabel(&HSTRING::from(b))?;
        }
        if let Some(s) = d.start.as_ref().filter(|p| p.is_dir())
            && let Ok(at) = SHCreateItemFromParsingName::<_, _, IShellItem>(PCWSTR(wide(s).as_ptr()), None)
        {
            dialog.SetFolder(&at)?;
        }
        if *what != What::Folder && !d.filters.is_empty() {
            let texts: Vec<(Vec<u16>, Vec<u16>)> = d.filters.iter().map(|f| (wide(&f.name), wide(pattern(&f.patterns)))).collect();
            let specs: Vec<COMDLG_FILTERSPEC> = texts.iter().map(|(n, p)| COMDLG_FILTERSPEC { pszName: PCWSTR(n.as_ptr()), pszSpec: PCWSTR(p.as_ptr()) }).collect();
            dialog.SetFileTypes(&specs)?;
        }
        if let What::Save(name) = what {
            dialog.SetFileName(&HSTRING::from(name))?;
            // a name typed without an extension gets the offered one's
            if let Some(e) = std::path::Path::new(name).extension() {
                dialog.SetDefaultExtension(&HSTRING::from(e))?;
            }
        }
        Ok(dialog)
    }
}

/// `*.flac;*.mp3`; for every file, `*.*` as Windows has it.
fn pattern(p: &[String]) -> String {
    p.iter().map(|p| if p == "*" { "*.*" } else { p }).collect::<Vec<_>>().join(";")
}

/// # Safety
/// On the thread the item was made on.
unsafe fn path(i: &IShellItem) -> windows::core::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    // SAFETY: the caller's promise; the text is freed once it is copied.
    unsafe {
        let p = i.GetDisplayName(SIGDN_FILESYSPATH)?;
        let path = std::ffi::OsString::from_wide(p.as_wide()).into();
        CoTaskMemFree(Some(p.as_ptr().cast()));
        Ok(path)
    }
}

/// The one place a dialog is shown.
///
/// # Safety
/// On the thread the dialog was made on.
#[cfg(not(test))]
unsafe fn show(d: &IFileDialog, over: Option<HWND>) -> windows::core::Result<()> {
    // SAFETY: the caller's promise.
    unsafe { d.Show(over) }
}

/// In tests none is ever shown: it is as if the user closed it.
#[cfg(test)]
unsafe fn show(_: &IFileDialog, _: Option<HWND>) -> windows::core::Result<()> {
    Err(ERROR_CANCELLED.to_hresult().into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Folder;

    #[test]
    fn ready_to_show() {
        let d = Folder::new();
        let ask = Dialog::new("Add music").start(d.path()).filter("Music", &["*.flac", "*.mp3"]).filter("All", &["*"]).button("Add");
        for (what, flag) in [(What::Folder, FOS_PICKFOLDERS), (What::Files, FOS_ALLOWMULTISELECT), (What::File, FOS_FORCEFILESYSTEM), (What::Save("Liste é.csv".into()), FOS_OVERWRITEPROMPT)] {
            com::on_a_thread(|| unsafe {
                let w = dialog(&ask, &what)?;
                assert!(w.GetOptions()?.contains(flag | FOS_NOCHANGEDIR), "{what:?}");
                assert_eq!(path(&w.GetFolder()?)?, d.path());
                if let What::Save(name) = &what {
                    let n = w.GetFileName()?;
                    assert_eq!(n.to_string().unwrap(), *name);
                    CoTaskMemFree(Some(n.as_ptr().cast()));
                }
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(ask.clone().files().unwrap(), Picked::Cancelled);
        assert_eq!(pattern(&["*.flac".into(), "*".into()]), "*.flac;*.*");
    }
}
