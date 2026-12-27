// SPDX-License-Identifier: MPL-2.0
//! Windows asks every window whether the session may end, then tells it that it does. It ends the app as soon as the last
//! window has answered, so the answer is held back while the app saves.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::channel;
use std::time::Duration;

use windows::Win32::UI::WindowsAndMessaging::{WM_CLOSE, WM_ENDSESSION, WM_QUERYENDSESSION};

use super::window::{self, Hear};

/// Windows waits five seconds for a window. (The app ends itself long before that; its end ends the wait.)
const HOLD: Duration = if cfg!(test) { Duration::from_millis(20) } else { Duration::from_secs(4) };

static ASKED: AtomicBool = AtomicBool::new(false);

pub fn on_end(end: Box<dyn Fn() + Send>) -> crate::Result<()> {
    if ASKED.swap(true, Ordering::SeqCst) {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, "the session's end is already listened for").into());
    }
    let window = listen(end).inspect_err(|_| ASKED.store(false, Ordering::SeqCst))?;
    // for the process's life
    std::mem::forget(window);
    Ok(())
}

fn listen(end: Box<dyn Fn() + Send>) -> crate::Result<window::Window> {
    let (tx, rx) = channel();
    std::thread::Builder::new().name("ah-end".into()).spawn(move || rx.iter().for_each(|()| end()))?;
    let hear: Hear = Box::new(move |m, w, _| match m {
        WM_QUERYENDSESSION => Some(1),
        WM_ENDSESSION if w != 0 => {
            let _ = tx.send(());
            std::thread::sleep(HOLD);
            Some(0)
        }
        // the polite way to end a program without a window of its own (`taskkill`)
        WM_CLOSE => {
            let _ = tx.send(());
            Some(0)
        }
        _ => None,
    });
    window::open("ah-session", hear)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;

    /// The messages as Windows sends them; whether it sends them at a real logout is for a real PC.
    #[test]
    fn the_end_is_heard() {
        let (tx, rx) = channel();
        let w = listen(Box::new(move || tx.send(()).unwrap())).unwrap();
        // SAFETY: messages to a window of this process.
        let say = |m, v| unsafe { SendMessageW(w.hwnd(), m, Some(WPARAM(v)), Some(LPARAM(0))) }.0;
        assert_eq!(say(WM_QUERYENDSESSION, 0), 1, "it never stands in the way");
        // it was called off
        say(WM_ENDSESSION, 0);
        assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
        say(WM_ENDSESSION, 1);
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        say(WM_CLOSE, 0);
        rx.recv_timeout(Duration::from_secs(5)).unwrap();
        drop(w);
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    }
}
