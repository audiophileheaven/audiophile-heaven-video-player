// SPDX-License-Identifier: MPL-2.0
use windows::Win32::Foundation::{E_ACCESSDENIED, ERROR_SUCCESS, HANDLE, STILL_ACTIVE, SetLastError};
use windows::Win32::Security::Cryptography::{BCRYPT_USE_SYSTEM_PREFERRED_RNG, BCryptGenRandom};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Threading::{GetCurrentProcess, GetExitCodeProcess, GetProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::core::{HSTRING, Owned};

pub fn is_alive(pid: u32) -> bool {
    // SAFETY: plain questions; the handle is closed when it is dropped.
    unsafe {
        let p: Owned<HANDLE> = match OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
            Ok(h) => Owned::new(h),
            // (someone else's: it is there)
            Err(e) => return e.code() == E_ACCESSDENIED,
        };
        // (Windows takes 5 for 4: numbers are multiples of four)
        if GetProcessId(*p) != pid {
            return false;
        }
        // one that ended stays known while anyone has a handle to it
        let mut code = 0;
        GetExitCodeProcess(*p, &mut code).is_err() || code == STILL_ACTIVE.0 as u32
    }
}

pub fn identify(app_id: &str) -> crate::Result<()> {
    // SAFETY: a NUL-ended text.
    unsafe { SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(app_id)) }?;
    Ok(())
}

pub fn random_bytes(buffer: &mut [u8]) -> crate::Result<()> {
    // SAFETY: it fills exactly the buffer.
    unsafe { BCryptGenRandom(None, buffer, BCRYPT_USE_SYSTEM_PREFERRED_RNG) }.ok()?;
    Ok(())
}

pub fn memory() -> Option<u64> {
    let mut m = PROCESS_MEMORY_COUNTERS::default();
    // SAFETY: this process, and a struct of the size given.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut m, size_of::<PROCESS_MEMORY_COUNTERS>() as u32) };
    ok.as_bool().then_some(m.WorkingSetSize as u64)
}

pub fn clear_last_error() {
    unsafe extern "C" {
        /// The C library's own (libsndfile's calls set it).
        fn _set_errno(value: i32) -> i32;
    }
    // SAFETY: both set a number of the calling thread's.
    unsafe {
        _set_errno(0);
        SetLastError(ERROR_SUCCESS);
    }
}
