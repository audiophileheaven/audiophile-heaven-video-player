// SPDX-License-Identifier: MPL-2.0
//! Hand something to another program: a link to the browser, a file to the file manager.
//!
//! Both ask the desktop and wait for its answer: off the window's thread. They return when the desktop took it, which
//! is before a page or window is there.

use std::path::Path;

use crate::{Error, Result};

/// Open a web page (`https:`, `http:`) or a new message (`mailto:`) in the user's own program for it. Any other address
/// is refused before anything is asked, so a link from a feed or a tag can never start a program or open a file.
pub fn link(url: &str) -> Result<()> {
    let known = ["https:", "http:", "mailto:"].iter().any(|s| url.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s)));
    if !known || url.chars().any(|c| c.is_control() || c == ' ') {
        return Err(Error::Io(std::io::Error::new(std::io::ErrorKind::InvalidInput, format!("not a web address: {url}"))));
    }
    crate::sys::open::link(url)
}

/// Show a file in the file manager, selected in its folder; a folder is opened there. Where no file manager can select,
/// or the file is not there any more, its folder is opened. That must exist.
pub fn reveal(path: &Path) -> Result<()> {
    let path = std::path::absolute(path)?;
    match (std::fs::metadata(&path), path.parent()) {
        (Ok(m), _) => crate::sys::open::reveal(&path, m.is_dir()),
        (Err(_), Some(folder)) if folder.is_dir() => crate::sys::open::reveal(folder, true),
        (Err(e), _) => Err(e.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_and_mail() {
        for u in ["file:///etc/passwd", "/usr/bin/xterm", "javascript:alert(1)", "", "h", "smb://x/y", "--help", "https:/ /x y", "http://x\n", "é"] {
            assert!(matches!(link(u), Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput), "{u}");
        }
    }
}
