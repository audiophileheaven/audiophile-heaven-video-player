// SPDX-License-Identifier: GPL-3.0-or-later
//! Keeps the files the user is likely to open next warm: the next and the
//! previous file in the playlist's current order (in shuffle that is the next
//! shuffled file). Only the parts mpv reads to start a file are warmed: the
//! head (container headers, the first seconds), the tail (Matroska cues, an mp4
//! index at the end) and the region around a saved resume position.
//!
//! The warming reads those ranges once on a background thread at idle I/O
//! priority, through one 1 MiB scratch buffer: the data lands in the
//! kernel's page cache, not in the player's memory. The page cache is
//! reclaimable, so under memory pressure the kernel drops these pages first.
//! The budget is fixed: at most HEAD + TAIL + AROUND per file and two files, 2
//! x 48 MiB. (`posix_fadvise(WILLNEED)` alone is not enough: on ntfs3 it
//! brought in 256 KiB, measured 2026-12-03.)

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, Sender, channel};

const HEAD: u64 = 32 << 20;
const TAIL: u64 = 4 << 20;
const AROUND: u64 = 12 << 20;

/// One file to warm: its path and, if it will resume, where (0..1 of the file).
#[derive(Clone, Debug)]
pub struct Want {
    pub path: PathBuf,
    pub resume_fraction: Option<f64>,
}

pub struct Prefetcher {
    tx: Option<Sender<Vec<Want>>>,
    last: Vec<PathBuf>,
}

impl Prefetcher {
    pub fn new() -> Self {
        let (tx, rx) = channel::<Vec<Want>>();
        let ok = std::thread::Builder::new().name("ah-prefetch".into()).spawn(move || worker(rx)).is_ok();
        Self { tx: ok.then_some(tx), last: Vec::new() }
    }

    /// Forget the last request (the next one is sent even if identical).
    pub fn forget(&mut self) {
        self.last.clear();
    }

    /// Warm these files (skips a request identical to the last one).
    pub fn want(&mut self, files: Vec<Want>) {
        let paths: Vec<PathBuf> = files.iter().map(|w| w.path.clone()).collect();
        if paths == self.last {
            return;
        }
        self.last = paths;
        if let Some(tx) = self.tx.as_ref() {
            let _ = tx.send(files);
        }
    }
}

fn worker(rx: Receiver<Vec<Want>>) {
    // (the warming never competes with the file that plays)
    let _ = ah_platform::thread::background(ah_platform::thread::Background::Work);
    while let Ok(mut job) = rx.recv() {
        // only the newest request matters
        while let Ok(newer) = rx.try_recv() {
            job = newer;
        }
        for w in job {
            warm(&w);
        }
    }
}

#[cfg(target_os = "linux")]
fn warm(w: &Want) {
    use std::os::unix::fs::FileExt;
    let Ok(f) = std::fs::File::open(&w.path) else { return };
    let Ok(len) = f.metadata().map(|m| m.len()) else { return };
    let mut buf = vec![0u8; 1 << 20];
    let mut read = |off: u64, n: u64| {
        let end = (off + n).min(len);
        let mut at = off.min(len);
        while at < end {
            let want = ((end - at) as usize).min(buf.len());
            match f.read_at(&mut buf[..want], at) {
                Ok(0) | Err(_) => break,
                Ok(k) => at += k as u64,
            }
        }
    };
    read(0, HEAD);
    read(len.saturating_sub(TAIL), TAIL);
    if let Some(fr) = w.resume_fraction {
        let at = (len as f64 * fr.clamp(0.0, 1.0)) as u64;
        read(at.saturating_sub(AROUND / 4), AROUND);
    }
}

#[cfg(not(target_os = "linux"))]
fn warm(_w: &Want) {
    // Windows: PrefetchVirtualMemory on a mapping would do the same; later.
}

/// Tests only: drop a file's pages from the page cache (no root needed for
/// clean pages), so a switch can be measured cold.
#[cfg(target_os = "linux")]
pub fn evict(path: &std::path::Path) {
    use std::os::fd::AsRawFd;
    if let Ok(f) = std::fs::File::open(path) {
        unsafe { libc::posix_fadvise(f.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    }
}

#[cfg(not(target_os = "linux"))]
pub fn evict(_path: &std::path::Path) {}
