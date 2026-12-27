// SPDX-License-Identifier: MPL-2.0
use std::io;

pub fn is_alive(pid: u32) -> bool {
    // (0 and numbers past pid_t would ask about groups of processes, not one)
    let Ok(n) = libc::pid_t::try_from(pid) else { return false };
    if n == 0 {
        return false;
    }
    // SAFETY: signal 0 is never sent, only asked about.
    if unsafe { libc::kill(n, 0) } == 0 {
        return true;
    }
    // (another user's process: it is there, and not ours to signal)
    io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH)
}

pub fn identify(_app_id: &str) -> crate::Result<()> {
    Ok(())
}

pub fn random_bytes(buffer: &mut [u8]) -> crate::Result<()> {
    // (256 bytes are the most it gives at once)
    for part in buffer.chunks_mut(256) {
        // SAFETY: getentropy fills exactly the part's length, or says it did not.
        if unsafe { libc::getentropy(part.as_mut_ptr().cast(), part.len()) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
    }
    Ok(())
}

pub fn clear_last_error() {
    // SAFETY: the calling thread's own.
    unsafe { *super::errno() = 0 };
}
