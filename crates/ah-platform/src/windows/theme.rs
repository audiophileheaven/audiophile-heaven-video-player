// SPDX-License-Identifier: MPL-2.0
//! "Choose your default app mode" in the settings, as Windows keeps it in the registry.

use std::sync::Arc;

use windows::Win32::Foundation::{ERROR_SUCCESS, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_NOTIFY, KEY_QUERY_VALUE, REG_NOTIFY_CHANGE_LAST_SET, REG_NOTIFY_THREAD_AGNOSTIC, RRF_RT_REG_DWORD, RegGetValueW, RegNotifyChangeKeyValue, RegOpenKeyExW,
};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};
use windows::core::{Owned, PCWSTR, w};

use super::wide;
use crate::prefs::Theme;
use crate::{Result, Watch};

const KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize";
const VALUE: PCWSTR = w!("AppsUseLightTheme");

pub fn theme() -> Result<Theme> {
    Ok(read(KEY))
}

fn read(key: &str) -> Theme {
    let (k, mut v, mut n) = (wide(key), 0u32, 4u32);
    // SAFETY: NUL-ended texts, a number and its size.
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), VALUE, RRF_RT_REG_DWORD, None, Some((&raw mut v).cast()), Some(&mut n)) };
    match (r, v) {
        (ERROR_SUCCESS, 0) => Theme::Dark,
        (ERROR_SUCCESS, _) => Theme::Light,
        _ => Theme::Unset,
    }
}

pub fn watch(news: Box<dyn Fn(Theme) + Send>) -> Result<Watch> {
    watch_key(KEY, news)
}

struct Event(Owned<HANDLE>);
// SAFETY: a handle of the process, not of a thread.
unsafe impl Send for Event {}
unsafe impl Sync for Event {}

impl Event {
    fn new() -> Result<Event> {
        // SAFETY: a new event without a name.
        Ok(Event(unsafe { Owned::new(CreateEventW(None, false, false, None)?) }))
    }

    fn handle(&self) -> HANDLE {
        *self.0
    }
}

fn watch_key(key: &str, news: Box<dyn Fn(Theme) + Send>) -> Result<Watch> {
    let stop = Arc::new(Event::new()?);
    let (stopped, changed, key) = (stop.clone(), Event::new()?, key.to_string());
    std::thread::Builder::new().name("ah-theme".into()).spawn(move || {
        let k = wide(&key);
        let mut open = HKEY::default();
        // SAFETY: a NUL-ended text and a key the call fills; it is closed when this thread ends.
        let there = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), None, KEY_NOTIFY | KEY_QUERY_VALUE, &mut open) } == ERROR_SUCCESS;
        if !there {
            return news(Theme::Unset);
        }
        let open = unsafe { Owned::new(open) };
        let mut last = None;
        loop {
            // (asked for before it is read, so no change falls between)
            // SAFETY: the key and the event are open.
            let asked = unsafe { RegNotifyChangeKeyValue(*open, false, REG_NOTIFY_CHANGE_LAST_SET | REG_NOTIFY_THREAD_AGNOSTIC, Some(changed.handle()), true) };
            let now = read(&key);
            if last != Some(now) {
                last = Some(now);
                news(now);
            }
            // SAFETY: two open events.
            if asked != ERROR_SUCCESS || unsafe { WaitForMultipleObjects(&[stopped.handle(), changed.handle()], false, INFINITE) }.0 != WAIT_OBJECT_0.0 + 1 {
                return;
            }
        }
    })?;
    Ok(Watch::new(move || {
        // SAFETY: the event is open.
        let _ = unsafe { SetEvent(stop.handle()) };
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::{RecvTimeoutError, channel};
    use std::time::Duration;
    use windows::Win32::System::Registry::{KEY_WRITE, REG_DWORD, REG_OPTION_VOLATILE, RegCreateKeyExW, RegDeleteTreeW, RegSetValueExW};

    /// A key of the test's own: the user's theme is never touched.
    struct Own(String, HKEY);

    impl Own {
        fn new() -> Own {
            let name = format!(r"Software\ah-platform-test-{}", std::process::id());
            let (k, mut open) = (wide(&name), HKEY::default());
            let r = unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()), None, None, REG_OPTION_VOLATILE, KEY_WRITE, None, &mut open, None) };
            assert_eq!(r, ERROR_SUCCESS);
            Own(name, open)
        }

        fn set(&self, name: PCWSTR, v: u32) {
            assert_eq!(unsafe { RegSetValueExW(self.1, name, None, REG_DWORD, Some(&v.to_le_bytes())) }, ERROR_SUCCESS);
        }
    }

    impl Drop for Own {
        fn drop(&mut self) {
            let k = wide(&self.0);
            unsafe {
                drop(Owned::new(self.1));
                let _ = RegDeleteTreeW(HKEY_CURRENT_USER, PCWSTR(k.as_ptr()));
            }
        }
    }

    #[test]
    fn a_change_is_heard() {
        let own = Own::new();
        let (tx, rx) = channel();
        let w = watch_key(&own.0, Box::new(move |t| tx.send(t).unwrap())).unwrap();
        let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(next(), Theme::Unset);
        own.set(VALUE, 0);
        assert_eq!(next(), Theme::Dark);
        own.set(w!("SystemUsesLightTheme"), 1);
        own.set(VALUE, 1);
        assert_eq!(next(), Theme::Light);
        drop(w);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Err(RecvTimeoutError::Disconnected));
    }

    #[test]
    fn no_such_setting() {
        let (tx, rx) = channel();
        let _w = watch_key(r"Software\ah-platform-none", Box::new(move |t| tx.send(t).unwrap())).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok(Theme::Unset));
        crate::prefs::theme().unwrap();
    }
}
