// SPDX-License-Identifier: MPL-2.0
//! A byte down a pipe wakes a thread: no timer looks for the signal, and nothing but `write` runs in its handler.

use std::io;
use std::os::fd::IntoRawFd;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};

static PIPE: AtomicI32 = AtomicI32::new(-1);
static ASKED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    let fd = PIPE.load(Ordering::Relaxed);
    if fd >= 0 {
        // SAFETY: write(2) may be called in a signal handler; the byte's value does not matter. errno is kept as the
        // interrupted code had it.
        unsafe {
            let e = *super::errno();
            libc::write(fd, [1u8].as_ptr().cast(), 1);
            *super::errno() = e;
        }
    }
}

pub fn on_end(end: Box<dyn Fn() + Send>) -> crate::Result<()> {
    if ASKED.swap(true, Ordering::SeqCst) {
        return Err(io::Error::new(io::ErrorKind::AlreadyExists, "the session's end is already listened for").into());
    }
    let (read, write) = match io::pipe() {
        Ok(ends) => ends,
        Err(e) => {
            ASKED.store(false, Ordering::SeqCst);
            return Err(e.into());
        }
    };
    // the reader first: a signal caught with no one to tell would be swallowed, where the default ends the app
    std::thread::Builder::new().name("ah-end".into()).spawn(move || {
        use std::io::Read;
        let mut read = read;
        let mut b = [0u8; 1];
        // (an interrupted read is tried again by read_exact)
        while read.read_exact(&mut b).is_ok() {
            end();
        }
    })?;
    // (the write end stays open for the handler, for the process's life)
    PIPE.store(write.into_raw_fd(), Ordering::Relaxed);
    // SAFETY: the handler only writes to the pipe; an ignored SIGHUP is put back as it was found.
    unsafe {
        let handler = on_signal as *const () as libc::sighandler_t;
        libc::signal(libc::SIGTERM, handler);
        if libc::signal(libc::SIGHUP, handler) == libc::SIG_IGN {
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use crate::testing::alone;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    fn send(signal: i32) {
        // SAFETY: a signal to this process, which this test runs alone in.
        unsafe { libc::kill(libc::getpid(), signal) };
    }

    #[test]
    fn a_logout_is_heard_every_time() {
        if alone("unix::session::tests::a_logout_is_heard_every_time", &[]) {
            let (tx, rx) = channel();
            crate::session::on_end(move || tx.send(()).unwrap()).unwrap();
            for s in [libc::SIGTERM, libc::SIGHUP, libc::SIGTERM] {
                send(s);
                rx.recv_timeout(Duration::from_secs(5)).expect("not heard");
            }
            assert!(rx.recv_timeout(Duration::from_millis(50)).is_err(), "heard once each");
            assert!(crate::session::on_end(|| {}).is_err(), "a second listener is refused");
        }
    }

    #[test]
    fn nohup_stays_nohup() {
        if alone("unix::session::tests::nohup_stays_nohup", &[]) {
            // SAFETY: as nohup(1) does before it starts a program.
            unsafe { libc::signal(libc::SIGHUP, libc::SIG_IGN) };
            let (tx, rx) = channel();
            crate::session::on_end(move || tx.send(()).unwrap()).unwrap();
            send(libc::SIGHUP);
            assert!(rx.recv_timeout(Duration::from_millis(100)).is_err());
            send(libc::SIGTERM);
            rx.recv_timeout(Duration::from_secs(5)).unwrap();
        }
    }
}
