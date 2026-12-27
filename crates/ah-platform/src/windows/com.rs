// SPDX-License-Identifier: MPL-2.0
//! The shell's calls want a thread set up for COM in their own way: each gets a new one, so no other thread is changed.

use windows::Win32::System::Com::{COINIT_APARTMENTTHREADED, COINIT_DISABLE_OLE1DDE, CoInitializeEx, CoUninitialize};

use crate::Result;

pub fn on_a_thread<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    std::thread::scope(|s| {
        let t = std::thread::Builder::new().name("ah-shell".into()).spawn_scoped(s, || {
            // SAFETY: this thread's own set-up, undone before it ends; what `work` made of COM is gone by then.
            unsafe {
                CoInitializeEx(None, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE).ok()?;
                let r = work();
                CoUninitialize();
                r
            }
        })?;
        t.join().unwrap_or_else(|_| Err(crate::Error::Desktop("the shell's thread was lost".into())))
    })
}
