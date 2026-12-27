// SPDX-License-Identifier: GPL-3.0-or-later
//! The programs the player starts for itself: ffmpeg and ffprobe (the
//! visualizers, a song's waveform, clips, the playlist's lengths). Named by
//! AH_FFMPEG (tests name a missing one), else found where the system looks,
//! which on Windows is beside the player first.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;
use std::process::Command;

pub fn ffmpeg() -> OsString {
    std::env::var_os("AH_FFMPEG").unwrap_or_else(|| "ffmpeg".into())
}

/// It comes with ffmpeg: beside the one that is named.
pub fn ffprobe() -> OsString {
    beside(std::env::var_os("AH_FFMPEG"), "ffprobe")
}

fn beside(named: Option<OsString>, name: &str) -> OsString {
    let p = named.map(PathBuf::from).filter(|p| p.parent().is_some_and(|d| !d.as_os_str().is_empty()));
    p.map_or(name.into(), |p| p.with_file_name(name).into_os_string())
}

/// To start it, with no console window of its own (Windows opens one for
/// such a program when the player has none).
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000);
    c
}

/// ffmpeg, ready to be told what to do; it does not outlive us.
pub fn ffmpeg_of_ours() -> Command {
    let mut c = command(ffmpeg());
    dies_with_us(&mut c);
    c
}

/// It ends when the thread that started it ends, whatever ended that (Linux
/// only: elsewhere it finishes its work alone).
#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
pub fn dies_with_us(c: &mut Command) {
    #[cfg(target_os = "linux")]
    // Safety: one system call between fork and exec
    unsafe {
        std::os::unix::process::CommandExt::pre_exec(c, || {
            libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
            Ok(())
        });
    }
}

/// What it writes, or None when it takes longer than this (a file on a
/// network folder that went away): it is ended then and not waited for.
pub fn output_within(c: &mut Command, limit: std::time::Duration) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut child = c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null()).spawn().ok()?;
    let mut pipe = child.stdout.take()?;
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = pipe.read_to_end(&mut v);
        let _ = tx.send(v);
    });
    let out = rx.recv_timeout(limit).ok();
    if out.is_none() {
        let _ = child.kill();
    }
    std::thread::spawn(move || child.wait());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ffprobe_is_beside_the_named_ffmpeg() {
        assert_eq!(beside(None, "ffprobe"), "ffprobe");
        assert_eq!(beside(Some("ffmpeg8".into()), "ffprobe"), "ffprobe");
        assert_eq!(PathBuf::from(beside(Some("/opt/x/ffmpeg".into()), "ffprobe")), PathBuf::from("/opt/x/ffprobe"));
    }
}
