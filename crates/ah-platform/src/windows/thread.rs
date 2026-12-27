// SPDX-License-Identifier: MPL-2.0
use std::time::Duration;

use windows::Win32::Foundation::{ERROR_THREAD_MODE_ALREADY_BACKGROUND, FILETIME, HANDLE, HLOCAL, LocalFree};
use windows::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThread, GetThreadDescription, GetThreadTimes, OpenThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_PRIORITY_BELOW_NORMAL,
    THREAD_PRIORITY_LOWEST, THREAD_QUERY_LIMITED_INFORMATION,
};
use windows::core::Owned;

use crate::thread::{Background, Usage};

pub fn background(how: Background) -> crate::Result<()> {
    // SAFETY: the calling thread's own priority.
    let set = |p| unsafe { SetThreadPriority(GetCurrentThread(), p) };
    if how == Background::Processor {
        return Ok(set(THREAD_PRIORITY_BELOW_NORMAL)?);
    }
    // processor, disk and memory, all of this thread alone
    match set(THREAD_MODE_BACKGROUND_BEGIN) {
        Err(e) if e.code() != ERROR_THREAD_MODE_ALREADY_BACKGROUND.to_hresult() => {
            // (at least the processor)
            let _ = set(THREAD_PRIORITY_LOWEST);
            Err(e.into())
        }
        _ => Ok(()),
    }
}

fn cpu(thread: HANDLE) -> windows::core::Result<Duration> {
    let mut t = [FILETIME::default(); 4];
    let [made, ended, kernel, user] = &mut t;
    // SAFETY: a thread's handle and four times the call fills.
    unsafe { GetThreadTimes(thread, made, ended, kernel, user) }?;
    let n = |t: FILETIME| (t.dwHighDateTime as u64) << 32 | t.dwLowDateTime as u64;
    // (in tenths of a microsecond)
    Ok(Duration::from_nanos((n(t[2]) + n(t[3])) * 100))
}

pub fn usage() -> crate::Result<Usage> {
    // SAFETY: the calling thread.
    Ok(Usage { cpu: cpu(unsafe { GetCurrentThread() })?, waited: 0, preempted: 0 })
}

pub fn all() -> crate::Result<Vec<(String, Duration)>> {
    let mut v = Vec::new();
    // SAFETY: a list of threads walked as documented; each handle is closed when it is dropped, each name freed once it is
    // copied.
    unsafe {
        let me = GetCurrentProcessId();
        let list: Owned<HANDLE> = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0)?);
        let mut t = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..Default::default() };
        let mut more = Thread32First(*list, &mut t).is_ok();
        while more {
            // (one that ends meanwhile is left out)
            if t.th32OwnerProcessID == me
                && let Ok(h) = OpenThread(THREAD_QUERY_LIMITED_INFORMATION, false, t.th32ThreadID)
            {
                let h: Owned<HANDLE> = Owned::new(h);
                let name = GetThreadDescription(*h).map_or_else(
                    |_| String::new(),
                    |p| {
                        let s = String::from_utf16_lossy(p.as_wide());
                        LocalFree(Some(HLOCAL(p.as_ptr().cast())));
                        s
                    },
                );
                if let Ok(used) = cpu(*h) {
                    v.push((name, used));
                }
            }
            more = Thread32Next(*list, &mut t).is_ok();
        }
    }
    Ok(v)
}

#[cfg(test)]
mod tests {
    use crate::thread::*;
    use windows::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};

    fn now() -> i32 {
        // SAFETY: a plain question about the calling thread.
        unsafe { GetThreadPriority(GetCurrentThread()) }
    }

    #[test]
    fn only_the_thread_that_asks() {
        let before = now();
        for how in [Background::Processor, Background::Work, Background::Idle] {
            std::thread::spawn(move || {
                let (first, again) = (background(how), background(how));
                if how == Background::Processor {
                    assert_eq!(now(), -1);
                } else if crate::testing::not_under_wine("a thread's background mode") {
                    first.unwrap();
                    again.unwrap();
                } else {
                    assert_eq!((first.is_err(), now()), (true, -2), "at least the processor");
                }
                assert_eq!(std::thread::spawn(now).join().unwrap(), before, "a thread it starts does not go with it");
            })
            .join()
            .unwrap();
            assert_eq!(now(), before, "the others stay");
        }
    }
}
