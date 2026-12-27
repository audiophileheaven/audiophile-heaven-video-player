// SPDX-License-Identifier: MPL-2.0
//! A window no one sees, on a thread of its own: Windows tells of drives and of the session's end only by messages to
//! windows, and shows media controls only for one. It is never shown, and has no place in the task bar.

use std::sync::OnceLock;
use std::sync::mpsc::channel;
use std::thread::JoinHandle;

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CREATESTRUCTW, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GWLP_USERDATA, GetMessageW, GetWindowLongPtrW, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
    SetWindowLongPtrW, WM_APP, WM_CLOSE, WM_DESTROY, WM_NCCREATE, WNDCLASSW, WS_EX_TOOLWINDOW, WS_OVERLAPPED,
};
use windows::core::{PCWSTR, w};

use crate::Result;

/// Hears a message and its two values. Some: the answer; None: Windows' own.
pub type Hear = Box<dyn Fn(u32, usize, isize) -> Option<isize> + Send>;

const GO: u32 = WM_APP + 1;

/// Gone when dropped.
pub struct Window {
    at: isize,
    thread: Option<JoinHandle<()>>,
}

impl Window {
    /// Its number, for calls that want a window.
    pub fn hwnd(&self) -> HWND {
        HWND(self.at as *mut _)
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        // SAFETY: a message to a window of this process; one that is gone is an error, no more.
        let _ = unsafe { PostMessageW(Some(self.hwnd()), GO, WPARAM(0), LPARAM(0)) };
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

pub fn open(name: &str, hear: Hear) -> Result<Window> {
    let (tx, rx) = channel();
    let thread = std::thread::Builder::new().name(name.into()).spawn(move || {
        // SAFETY: the window lives on this thread, and `hear` outlives it: the loop ends only once it is destroyed.
        unsafe {
            let made = class().and_then(|c| {
                let of = Some((&raw const hear).cast());
                CreateWindowExW(WS_EX_TOOLWINDOW, c, w!("Audiophile Heaven"), WS_OVERLAPPED, 0, 0, 0, 0, None, None, None, of)
            });
            let open = made.is_ok();
            let _ = tx.send(made.map(|h| h.0 as isize));
            let mut m = MSG::default();
            while open && GetMessageW(&mut m, None, 0, 0).0 > 0 {
                DispatchMessageW(&m);
            }
        }
    })?;
    let at = rx.recv().map_err(|_| std::io::Error::other("the window's thread was lost"))??;
    Ok(Window { at, thread: Some(thread) })
}

/// The one kind of window these are, made known once.
fn class() -> windows::core::Result<PCWSTR> {
    static CLASS: OnceLock<windows::core::Result<()>> = OnceLock::new();
    let name = w!("AudiophileHeavenHidden");
    CLASS
        .get_or_init(|| {
            // SAFETY: a struct of plain values and texts that live as long as the program.
            unsafe {
                let c = WNDCLASSW { lpfnWndProc: Some(answer), hInstance: GetModuleHandleW(None)?.into(), lpszClassName: name, ..Default::default() };
                if RegisterClassW(&c) == 0 { Err(windows::core::Error::from_thread()) } else { Ok(()) }
            }
        })
        .clone()
        .map(|_| name)
}

unsafe extern "system" fn answer(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    // SAFETY: called by Windows on the window's thread; the pointer is the one given at its making, valid until the
    // window is gone.
    unsafe {
        match m {
            WM_NCCREATE => {
                let made = &*(l.0 as *const CREATESTRUCTW);
                SetWindowLongPtrW(h, GWLP_USERDATA, made.lpCreateParams as isize);
            }
            GO => {
                let _ = DestroyWindow(h);
                return LRESULT(0);
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                return LRESULT(0);
            }
            _ => {
                let hear = GetWindowLongPtrW(h, GWLP_USERDATA) as *const Hear;
                if let Some(r) = hear.as_ref().and_then(|f| f(m, w.0, l.0)) {
                    return LRESULT(r);
                }
                // (someone asks every window to close: this one goes with its owner)
                if m == WM_CLOSE {
                    return LRESULT(0);
                }
            }
        }
        DefWindowProcW(h, m, w, l)
    }
}
