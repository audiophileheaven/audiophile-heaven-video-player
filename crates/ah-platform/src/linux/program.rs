// SPDX-License-Identifier: MPL-2.0
//! The desktop's helper programs (xdg-open, kdialog, zenity). In this crate's tests there are none but those the test
//! wrote itself, so none can open anything on the desktop of whoever runs them.

use std::process::{Command, Stdio};

/// A program by its name, saying nothing on this app's terminal.
pub fn named(name: &str) -> Command {
    #[cfg(not(test))]
    let mut c = Command::new(name);
    #[cfg(test)]
    let mut c = for_tests::script(name);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    for (k, v) in crate::process::others() {
        match v {
            Some(v) => c.env(k, v),
            None => c.env_remove(k),
        };
    }
    c
}

#[test]
fn what_is_the_apps_alone() {
    let p = crate::testing::Programs::new();
    p.add("xdg-open", "test -z \"$PATH_OF_THE_APP\" && test \"$AH_FOR_OTHERS\" = theirs");
    crate::process::for_other_programs("PATH_OF_THE_APP", Some("x".into()));
    assert!(!named("xdg-open").status().unwrap().success());
    crate::process::for_other_programs("PATH_OF_THE_APP", None);
    crate::process::for_other_programs("AH_FOR_OTHERS", Some("theirs".into()));
    assert!(named("xdg-open").status().unwrap().success());
}

#[cfg(test)]
pub mod for_tests {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::process::Command;

    thread_local! {
        static AT: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// The folder this thread's programs come from now on.
    pub fn set(folder: Option<PathBuf>) {
        AT.with(|a| *a.borrow_mut() = folder);
    }

    /// Read by a shell rather than run: a script just written can't be run while another test starts a program.
    pub fn script(name: &str) -> Command {
        let p = folder().join(name);
        if !p.exists() {
            return Command::new(p);
        }
        let mut c = Command::new("/bin/sh");
        c.arg(p);
        c
    }

    pub fn folder() -> PathBuf {
        AT.with(|a| a.borrow().clone()).unwrap_or_else(|| "/nonexistent/no-programs-in-tests".into())
    }
}
