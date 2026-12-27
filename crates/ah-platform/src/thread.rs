// SPDX-License-Identifier: MPL-2.0
//! Priority and processor time of threads.

use std::time::Duration;

use crate::Result;

/// How far a thread steps back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Background {
    /// Less of the processor, the disk as before: for something the user is waiting to see, never ahead of the music.
    Processor,
    /// Less of the processor, and the disk only when no one else wants it: scans, copies, conversions.
    Work,
    /// As `Work`, and behind it where the system has such a step (Linux): measuring that can take all night.
    Idle,
}

/// Put **this thread** in the background, never the process: sound and window keep their priority. Call it first thing
/// on a thread made for the work; there is no way back here (Linux lets no one raise it again).
///
/// Threads it starts inherit it on Linux and not on Windows: call it on each. A thread already further back stays there. An error means part or all of
/// it was refused: go on all the same, the work only competes a little more.
pub fn background(how: Background) -> Result<()> {
    crate::sys::thread::background(how)
}

/// What this thread has used of the processor so far.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Usage {
    /// Processor time.
    pub cpu: Duration,
    /// How often it waited (for a lock, a disk, the graphics driver), and how often another thread took its core; 0
    /// where the system doesn't count.
    pub waited: u64,
    /// See `waited`.
    pub preempted: u64,
}

/// This thread's use of the processor: the difference of two is what the work between them took. Cheap enough for every
/// picture. Windows counts in steps of about 16 ms.
pub fn usage() -> Result<Usage> {
    crate::sys::thread::usage()
}

/// Every thread of this process: its name (Linux keeps the first 15 bytes) and its processor time so far, to a hundredth
/// of a second or two. For test runs and reports.
pub fn all() -> Result<Vec<(String, Duration)>> {
    crate::sys::thread::all()
}
