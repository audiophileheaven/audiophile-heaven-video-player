// SPDX-License-Identifier: GPL-3.0-or-later
//! One window: with "one window" on, a second start hands its files to the
//! running player and exits, with the launcher's permission to come to the
//! front (raise.rs). Who is first, and how the files travel, is
//! `ah_platform::instance`'s part.

use std::path::PathBuf;
use std::time::Duration;

use ah_platform::instance::{Claim, Handover, Place, claim};

use crate::trace::trace;

/// What a start with "one window" on finds.
pub enum Start {
    /// The running player took the files: this one ends.
    HandedOver,
    /// This one plays; with the place of the one window, if it was free.
    Go(Option<Place>),
}

/// First thing in main. `hand_over`: these files go to a running player.
pub fn start(files: &[PathBuf], hand_over: bool) -> Start {
    match claim(crate::brand::SLUG) {
        Ok(Claim::First(place)) => Start::Go(Some(place)),
        Ok(Claim::Running(other)) if hand_over => {
            // (a link's own folder is not where its neighbours are)
            let files: Vec<PathBuf> = files.iter().map(|f| std::fs::canonicalize(f).unwrap_or_else(|_| f.clone())).collect();
            match other.open(&files) {
                Ok(()) => Start::HandedOver,
                Err(e) => {
                    trace(&format!("instance: the running player did not take the files: {e}"));
                    Start::Go(None)
                }
            }
        }
        Ok(Claim::Running(_)) => Start::Go(None),
        Err(e) => {
            trace(&format!("instance: every start its own window: {e}"));
            Start::Go(None)
        }
    }
}

/// Take later starts' files from now on; `open` runs on the UI thread with
/// what they sent. A second window (started without files) has no place at
/// first: it takes it when the first one has gone.
pub fn listen(place: Option<Place>, open: impl Fn(Handover) + Send + Sync + Clone + 'static) {
    let take = move |place: Place| {
        trace("instance: later starts send their files here");
        let listening = place.listen(move |h| {
            let open = open.clone();
            let _ = slint::invoke_from_event_loop(move || open(h));
        });
        // (for as long as the player runs)
        std::mem::forget(listening);
    };
    match place {
        Some(p) => take(p),
        None => {
            let _ = std::thread::Builder::new().name("ah-instance-wait".into()).spawn(move || {
                loop {
                    std::thread::sleep(Duration::from_secs(2));
                    match claim(crate::brand::SLUG) {
                        Ok(Claim::First(p)) => return take(p),
                        Ok(Claim::Running(_)) => {}
                        Err(_) => return,
                    }
                }
            });
        }
    }
}
