// SPDX-License-Identifier: MPL-2.0
//! A lock file says who is first (the kernel lets go of it when its holder ends, however it ends); a socket beside it
//! takes the messages. Both in the user's own runtime folder, which no one else can enter.

use std::fs::{File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

use crate::instance::{Claim, Other, Place, read};
use crate::{Error, Result, Watch};

/// How long a later start waits for the first one.
const PATIENCE: Duration = Duration::from_secs(5);
/// The longest message: more files than any file manager hands over.
const MOST: u64 = 16 << 20;
const TAKEN: &[u8] = b"ok";

pub fn claim(app: &str) -> Result<Claim> {
    let folder = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).filter(|d| d.is_absolute()).ok_or(Error::Desktop("no XDG_RUNTIME_DIR".into()))?;
    claim_in(&folder, app)
}

pub fn claim_in(folder: &Path, app: &str) -> Result<Claim> {
    let lock = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).open(folder.join(format!("{app}.lock")))?;
    let folder = File::open(folder)?;
    let name = format!("{app}-open.sock");
    match lock.try_lock() {
        Ok(()) => first(folder, name, lock),
        Err(TryLockError::WouldBlock) => Ok(Claim::Running(Other::new(move |m| send(&folder, &name, m)))),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

/// A socket's address holds 107 bytes; through the open folder it is short however deep the folder is.
fn address(folder: &File, name: &str) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}/{name}", folder.as_raw_fd()))
}

fn first(folder: File, name: String, lock: File) -> Result<Claim> {
    let at = address(&folder, &name);
    // (left by a copy that crashed: no one answers there, the lock was free)
    let _ = std::fs::remove_file(&at);
    let door = UnixListener::bind(&at)?;
    door.set_nonblocking(true)?;
    let (tx, news) = channel();
    let (stop, stopped) = UnixStream::pair()?;
    let thread = std::thread::Builder::new().name("ah-instance".into()).spawn(move || {
        while wait(&[door.as_raw_fd(), stopped.as_raw_fd()]) == Some(0) {
            let Ok((s, _)) = door.accept() else {
                // (out of file descriptors, say: it would ask again at once, and again)
                std::thread::sleep(Duration::from_millis(50));
                continue;
            };
            if let Ok(h) = take(s) {
                let _ = tx.send(h);
            }
        }
        // the socket goes before the lock does: who is first next makes its own
        let _ = std::fs::remove_file(address(&folder, &name));
        // (said, not only closed: a program being started at this instant has a copy of the open file until it runs)
        let _ = lock.unlock();
    })?;
    let held = Watch::new(move || {
        drop(stop);
        let _ = thread.join();
    });
    Ok(Claim::First(Place::new(news, held)))
}

/// Wait until one of these can be read or was closed: which one.
fn wait(fds: &[i32]) -> Option<usize> {
    let mut p: Vec<libc::pollfd> = fds.iter().map(|&fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 }).collect();
    loop {
        // SAFETY: an array of open descriptors and its length; no limit of time.
        let n = unsafe { libc::poll(p.as_mut_ptr(), p.len() as libc::nfds_t, -1) };
        if n > 0 {
            // (the last one, the stop, before the others)
            return p.iter().rposition(|f| f.revents != 0);
        }
        if n < 0 && io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
            return None;
        }
    }
}

fn take(mut s: UnixStream) -> Result<crate::instance::Handover> {
    s.set_nonblocking(false)?;
    // (one that connects and says nothing holds the others up for two seconds, no longer)
    s.set_read_timeout(Some(Duration::from_secs(2)))?;
    s.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut m = Vec::new();
    (&mut s).take(MOST).read_to_end(&mut m)?;
    let h = read(&m)?;
    s.write_all(TAKEN)?;
    Ok(h)
}

fn send(folder: &File, name: &str, message: &[u8]) -> Result<()> {
    let end = Instant::now() + PATIENCE;
    let mut s = loop {
        match UnixStream::connect(address(folder, name)) {
            Ok(s) => break s,
            // (the first one has its lock and is making its socket)
            Err(_) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(e.into()),
        }
    };
    s.set_write_timeout(Some(PATIENCE))?;
    s.set_read_timeout(Some(PATIENCE))?;
    s.write_all(message)?;
    s.shutdown(std::net::Shutdown::Write)?;
    let mut answer = Vec::new();
    s.read_to_end(&mut answer)?;
    if answer == TAKEN { Ok(()) } else { Err(Error::Desktop("the running copy did not take the files".into())) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Folder;

    fn first(d: &Path) -> Place {
        match claim_in(d, "app").unwrap() {
            Claim::First(p) => p,
            Claim::Running(_) => panic!("someone is there"),
        }
    }

    #[test]
    fn what_a_crash_leaves_is_no_one() {
        let d = Folder::new();
        drop(UnixListener::bind(d.path().join("app-open.sock")).unwrap());
        d.file("app.lock", "");
        let (tx, rx) = channel();
        let l = first(d.path()).listen(move |h| tx.send(h).unwrap());
        let Claim::Running(o) = claim_in(d.path(), "app").unwrap() else { panic!("no one is there") };
        o.open(&["/x".into()]).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().files, [PathBuf::from("/x")]);
        drop(l);
        assert_eq!(d.names(), ["app.lock"], "nothing else left lying about");
    }

    #[test]
    fn a_long_folder_is_no_obstacle() {
        let d = Folder::new();
        let deep = d.path().join("x".repeat(120));
        std::fs::create_dir(&deep).unwrap();
        let p = first(&deep);
        let Claim::Running(o) = claim_in(&deep, "app").unwrap() else { panic!("no one is there") };
        o.open(&[]).unwrap();
        drop(p);
    }
}
