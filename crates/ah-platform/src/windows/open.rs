// SPDX-License-Identifier: MPL-2.0
use std::path::Path;

use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{ILFree, SHParseDisplayName};
use windows::core::PCWSTR;

use super::{com, wide};
use crate::Result;

/// What is handed to the shell.
#[derive(Clone, Copy)]
enum Start<'a> {
    /// To its own program, as a double-click does.
    Open(PCWSTR),
    /// To Explorer, its folder opened and it selected.
    Select(&'a Item),
}

/// The shell's own form of a path.
struct Item(*mut ITEMIDLIST);

impl Item {
    fn of(path: &Path) -> Result<Item> {
        let w = wide(path);
        let mut p = std::ptr::null_mut();
        // SAFETY: a NUL-ended text and a pointer the call fills.
        unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut p, 0, None) }?;
        Ok(Item(p))
    }
}

impl Drop for Item {
    fn drop(&mut self) {
        // SAFETY: given by the shell, freed once.
        unsafe { ILFree(Some(self.0)) };
    }
}

pub fn link(url: &str) -> Result<()> {
    com::on_a_thread(|| start(Start::Open(PCWSTR(wide(url).as_ptr()))))
}

pub fn reveal(path: &Path, folder: bool) -> Result<()> {
    com::on_a_thread(|| if folder { start(Start::Open(PCWSTR(wide(path).as_ptr()))) } else { start(Start::Select(&Item::of(path)?)) })
}

/// The one place that starts anything.
#[cfg(not(test))]
fn start(what: Start) -> Result<()> {
    use windows::Win32::UI::Shell::{SHOpenFolderAndSelectItems, ShellExecuteW};
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::w;
    // SAFETY: a NUL-ended text or an item, both alive until the call returns.
    unsafe {
        match what {
            Start::Open(what) => {
                // (32 and less are its errors)
                if ShellExecuteW(None, w!("open"), what, None, None, SW_SHOWNORMAL).0 as usize <= 32 {
                    return Err(std::io::Error::last_os_error().into());
                }
            }
            Start::Select(item) => SHOpenFolderAndSelectItems(item.0, None, 0)?,
        }
    }
    Ok(())
}

/// In tests nothing is started: it is written down.
#[cfg(test)]
fn start(what: Start) -> Result<()> {
    // SAFETY: as above.
    let line = match what {
        Start::Open(what) => format!("open {}", unsafe { what.to_string() }.unwrap()),
        Start::Select(item) => format!("select {}", !item.0.is_null()),
    };
    tests::DONE.lock().unwrap().push(line);
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::open::{link, reveal};
    use crate::testing::Folder;
    use std::sync::Mutex;

    pub static DONE: Mutex<Vec<String>> = Mutex::new(Vec::new());

    #[test]
    fn what_the_shell_is_given() {
        let d = Folder::new();
        let f = d.file("Café #1 音.flac", "");
        link("https://www.audiophile-heaven.com/?q=a%20b&c").unwrap();
        reveal(d.path()).unwrap();
        reveal(&f).unwrap();
        reveal(&d.path().join("none")).unwrap();
        assert!(reveal(&d.path().join("none/at/all")).is_err());
        assert_eq!(*DONE.lock().unwrap(), ["open https://www.audiophile-heaven.com/?q=a%20b&c".to_string(), format!("open {}", d.path().display()), "select true".into(), format!("open {}", d.path().display())]);
    }
}
