// SPDX-License-Identifier: MPL-2.0
//! This process and others.

use crate::Result;

/// Whether a process with this number runs now. For what a run that ended badly left behind (`copy-<pid>-1.flac`): only
/// a sure "no" is false. True when the system can't tell, so nothing of a running copy is ever deleted; a number given
/// to another process since is "alive" too.
pub fn is_alive(pid: u32) -> bool {
    crate::sys::process::is_alive(pid)
}

/// Say which app this process is ("com.audiophile_heaven.Music"), first thing, before any window is made. Windows puts its
/// windows together in the task bar by it, and names the media controls after the start menu's entry with this id. Nothing
/// to do elsewhere: the window's class (Linux) and the bundle (macOS) say it there.
pub fn identify(app_id: &str) -> Result<()> {
    crate::sys::process::identify(app_id)
}

/// Programs started for the user from now on (a browser, a file manager, a chooser) find this variable so: a value, or
/// none. For what an app sets for itself alone, such as `FONTCONFIG_FILE`: a browser started by a link would keep it for
/// as long as it runs. Linux; elsewhere the desktop starts them.
pub fn for_other_programs(variable: &str, value: Option<std::ffi::OsString>) {
    let mut o = OTHERS.lock().unwrap_or_else(|e| e.into_inner());
    o.retain(|(k, _)| k != variable);
    o.push((variable.into(), value));
}

type Variable = (String, Option<std::ffi::OsString>);

static OTHERS: std::sync::Mutex<Vec<Variable>> = std::sync::Mutex::new(Vec::new());

/// See [`for_other_programs`].
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn others() -> Vec<Variable> {
    OTHERS.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Fill the buffer with random bytes from the system, good enough for keys. On an error the buffer's content is not
/// random: don't use it.
pub fn random_bytes(buffer: &mut [u8]) -> Result<()> {
    crate::sys::process::random_bytes(buffer)
}

/// 64 random bits from the system.
pub fn random_u64() -> Result<u64> {
    let mut b = [0u8; 8];
    random_bytes(&mut b)?;
    Ok(u64::from_le_bytes(b))
}

/// The memory this process holds now, in bytes (Linux: resident; Windows: the working set; macOS: the footprint).
/// None when the system doesn't say.
pub fn memory() -> Option<u64> {
    crate::sys::process::memory()
}

/// Forget this thread's last system error, so what `std::io::Error::last_os_error` says after a C library's call is
/// that call's own (a stale one, or "Success", was shown to the user otherwise).
pub fn clear_last_error() {
    crate::sys::process::clear_last_error()
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;

    #[test]
    fn who_is_alive() {
        assert!(is_alive(std::process::id()));
        let mut c = crate::testing::sleeper();
        let pid = c.id();
        assert!(is_alive(pid));
        c.kill().unwrap();
        c.wait().unwrap();
        drop(c);
        assert!(!is_alive(pid));
        // never a question about a group of processes, or about all of them
        assert!(!is_alive(0) && !is_alive(u32::MAX) && !is_alive(1 << 31));
    }

    #[test]
    fn an_app_has_an_id() {
        identify("com.audiophile_heaven.Test").unwrap();
    }

    #[test]
    fn random() {
        let mut a = vec![0u8; 1000];
        random_bytes(&mut a).unwrap();
        assert!(a.iter().filter(|b| **b == 0).count() < 50);
        random_bytes(&mut []).unwrap();
        assert_ne!(random_u64().unwrap(), random_u64().unwrap());
    }

    #[test]
    fn memory_and_last_error() {
        assert!(memory().unwrap() > 1 << 20);
        assert!(std::fs::File::open("/none/at/all").is_err());
        clear_last_error();
        assert_eq!(std::io::Error::last_os_error().raw_os_error(), Some(0));
    }
}
