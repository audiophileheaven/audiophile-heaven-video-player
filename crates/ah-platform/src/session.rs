// SPDX-License-Identifier: MPL-2.0
//! The session is ending, or someone asked the app to end: save now.

use crate::Result;

/// Call `end` when the user logs out, the computer shuts down, or the app is told to end (`kill`, the task manager's
/// polite way). It runs on a thread of the crate's own, once for each time it is asked: hand the news to the window's
/// loop, which ends the app as closing its window does.
///
/// There are a few seconds at most until the system ends the app itself (Windows about 5, Linux as the session has it).
/// Not told: a crash, a forced end, Ctrl+C in a terminal. Can be asked for once in a process.
///
/// Linux: SIGTERM and SIGHUP; a SIGHUP ignored by whoever started the app (`nohup`) stays ignored.
pub fn on_end(end: impl Fn() + Send + 'static) -> Result<()> {
    crate::sys::session::on_end(Box::new(end))
}
