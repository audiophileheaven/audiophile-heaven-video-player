// SPDX-License-Identifier: MPL-2.0
//! One named pipe is both the place and the door: only one process can make its first instance, it is there as long as
//! that process keeps it, and Windows takes it down when the process ends, however it ends.

use std::fs::OpenOptions;
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_IO_PENDING, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile, SECURITY_IDENTIFICATION, WriteFile};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeServerProcessId, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE};
use windows::Win32::System::RemoteDesktop::ProcessIdToSessionId;
use windows::Win32::System::Threading::{CreateEventW, INFINITE, SetEvent, WaitForMultipleObjects};
use windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
use windows::core::{Owned, PCWSTR};

use super::{io_error, wide};
use crate::instance::{Claim, Handover, Other, Place, read};
use crate::{Error, Result, Watch};

/// How long a later start waits for the first one.
const PATIENCE: Duration = Duration::from_secs(5);
/// How long the first one waits for a later start that says nothing.
const SHORT: u32 = 2000;
/// The longest message: more files than any file manager hands over.
const MOST: usize = 16 << 20;
const TAKEN: &[u8; 2] = b"ok";

/// The pipe's name. It is one for the whole computer, and each session of each user has its own copy of the app.
pub fn door(app: &str) -> Result<String> {
    let mut session = 0;
    // SAFETY: a plain question.
    unsafe { ProcessIdToSessionId(std::process::id(), &mut session) }?;
    Ok(format!(r"\\.\pipe\{app}-{session}"))
}

pub fn claim(app: &str) -> Result<Claim> {
    let name = door(app)?;
    let w = wide(&name);
    // SAFETY: a NUL-ended name; the handle is checked below.
    let pipe = unsafe {
        CreateNamedPipeW(PCWSTR(w.as_ptr()), PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE | PIPE_REJECT_REMOTE_CLIENTS, 1, 4096, 4096, 0, None)
    };
    if !pipe.is_invalid() {
        return first(Shared(pipe));
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error().map(|n| n as u32) {
        Some(n) if n == ERROR_ACCESS_DENIED.0 || n == ERROR_PIPE_BUSY.0 => Ok(Claim::Running(Other::new(move |m| {
            let m = m.to_vec();
            // (its answer is waited for on a thread that is left behind when none comes)
            crate::files::within(PATIENCE + Duration::from_secs(1), move || send(&name, &m)).unwrap_or_else(|| Err(Error::Desktop("the running copy does not answer".into())))
        }))),
        _ => Err(e.into()),
    }
}

/// A handle used by one thread at a time.
struct Shared(HANDLE);
// SAFETY: these are handles of the process, not of a thread.
unsafe impl Send for Shared {}
unsafe impl Sync for Shared {}

impl Drop for Shared {
    fn drop(&mut self) {
        // SAFETY: closed once, by its owner.
        drop(unsafe { Owned::new(self.0) });
    }
}

fn event() -> Result<Shared> {
    // SAFETY: a new event without a name.
    Ok(Shared(unsafe { CreateEventW(None, true, false, None) }?))
}

fn first(pipe: Shared) -> Result<Claim> {
    let stop = std::sync::Arc::new(event()?);
    let done = event()?;
    let (tx, news) = channel();
    let stopped = stop.clone();
    let thread = std::thread::Builder::new().name("ah-instance".into()).spawn(move || {
        let door = Door { pipe, done, stop: stopped };
        while door.someone() {
            if let Ok(h) = door.take() {
                let _ = tx.send(h);
            }
            // SAFETY: the pipe is open; ready for the next one.
            let _ = unsafe { DisconnectNamedPipe(door.pipe.0) };
        }
    })?;
    let held = Watch::new(move || {
        // SAFETY: the event is open.
        let _ = unsafe { SetEvent(stop.0) };
        let _ = thread.join();
    });
    Ok(Claim::First(Place::new(news, held)))
}

struct Door {
    pipe: Shared,
    /// Set when a call to the pipe has its answer.
    done: Shared,
    stop: std::sync::Arc<Shared>,
}

impl Door {
    /// Wait for a later start; false when it is time to go.
    fn someone(&self) -> bool {
        loop {
            match self.run(INFINITE, |o| unsafe { ConnectNamedPipe(self.pipe.0, Some(o)) }) {
                Ok(_) => return true,
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_CONNECTED.0 as i32) => return true,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => return false,
                Err(_) => {
                    // (one that came and went before it was seen, or trouble: not in a hurry again)
                    // SAFETY: the pipe is open.
                    let _ = unsafe { DisconnectNamedPipe(self.pipe.0) };
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
        }
    }

    /// Its message, and the answer that it was taken.
    fn take(&self) -> Result<Handover> {
        let mut size = [0; 4];
        self.fill(&mut size)?;
        let size = u32::from_le_bytes(size) as usize;
        if size > MOST {
            return Err(Error::Desktop("too long a message".into()));
        }
        let mut m = vec![0; size];
        self.fill(&mut m)?;
        let h = read(&m)?;
        self.run(SHORT, |o| unsafe { WriteFile(self.pipe.0, Some(TAKEN), None, Some(o)) })?;
        // until it has read that and gone: closing the pipe first would take the answer away
        let mut b = [0];
        let _ = self.run(SHORT, |o| unsafe { ReadFile(self.pipe.0, Some(&mut b), None, Some(o)) });
        Ok(h)
    }

    fn fill(&self, all: &mut [u8]) -> io::Result<()> {
        let mut at = 0;
        while at < all.len() {
            let n = self.run(SHORT, |o| unsafe { ReadFile(self.pipe.0, Some(&mut all[at..]), None, Some(o)) })?;
            if n == 0 {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            at += n;
        }
        Ok(())
    }

    /// Start a call to the pipe and wait for it: how many bytes it moved. `Interrupted` when it is time to go.
    fn run(&self, most: u32, start: impl FnOnce(*mut OVERLAPPED) -> windows::core::Result<()>) -> io::Result<usize> {
        let mut o = OVERLAPPED { hEvent: self.done.0, ..Default::default() };
        // SAFETY: `o` and the buffers of `start` stay where they are until the call is over: finished, or called off and
        // waited for.
        unsafe {
            if let Err(e) = start(&mut o) {
                if e.code() != ERROR_IO_PENDING.to_hresult() {
                    return Err(io_error(e));
                }
                let woke = WaitForMultipleObjects(&[self.stop.0, self.done.0], false, most);
                if woke.0 != WAIT_OBJECT_0.0 + 1 {
                    let _ = CancelIoEx(self.pipe.0, Some(&o));
                    let _ = GetOverlappedResult(self.pipe.0, &o, &mut 0, true);
                    return Err(if woke == WAIT_OBJECT_0 { io::ErrorKind::Interrupted } else { io::ErrorKind::TimedOut }.into());
                }
            }
            let mut n = 0;
            GetOverlappedResult(self.pipe.0, &o, &mut n, true).map_err(io_error)?;
            Ok(n as usize)
        }
    }
}

fn send(name: &str, message: &[u8]) -> Result<()> {
    let end = Instant::now() + PATIENCE;
    let mut s = loop {
        // (it may know who asks, and no more)
        match OpenOptions::new().read(true).write(true).security_qos_flags(SECURITY_IDENTIFICATION.0).open(name) {
            Ok(s) => break s,
            // (another start is being heard)
            Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) && Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.into()),
        }
    };
    let mut pid = 0;
    // the user started this process, so it may take the focus: that right goes to the running one
    // SAFETY: an open pipe and a number the call fills.
    unsafe {
        if GetNamedPipeServerProcessId(HANDLE(s.as_raw_handle()), &mut pid).is_ok() {
            let _ = AllowSetForegroundWindow(pid);
        }
    }
    s.write_all(&(message.len() as u32).to_le_bytes())?;
    s.write_all(message)?;
    let mut answer = [0; 2];
    s.read_exact(&mut answer)?;
    if &answer == TAKEN { Ok(()) } else { Err(Error::Desktop("the running copy did not take the files".into())) }
}

/// For tests: a place of the test's own (`folder` names it).
#[cfg(test)]
pub fn claim_in(folder: &std::path::Path, app: &str) -> Result<Claim> {
    claim(&format!("{app}-{}", folder.file_name().unwrap().to_string_lossy()))
}
