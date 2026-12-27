// SPDX-License-Identifier: GPL-3.0-or-later
//! The screen and the computer stay awake while something plays (nobody else
//! asks for it: libmpv's render API does not, so Plasma could dim, blank or
//! lock in the middle of a film).
//!
//! A video holds the screen and sleep; a song only sleep (its screen may go
//! dark). Let go on a pause, at the end, on Stop and at quit; kept over a
//! change of file. And only what moves plays: a file that cannot be opened, a
//! dead network folder or a stuck output says "playing" for ever, and the
//! screen would stay on all night. How the desktop is asked, that a short
//! pause asks it nothing, and what happens when it does not answer, takes
//! it back or crashes, is `ah_platform::awake`'s part.

use std::time::{Duration, Instant};

use ah_platform::awake::{Keep, Keeper, State};
use ah_video::VideoEngine;

use crate::app::App;
use crate::trace::trace;

/// Nothing running for this long (mpv's core idle: a file that will not
/// open, a dead network folder) is not playing, whatever the pause says.
const STILL: Duration = Duration::from_secs(20);
/// Running, and yet the position still for this long: not playing either (a
/// stuck output). Long: a lecture's slide is one picture for many minutes,
/// and mpv's position is the picture's.
const STUCK: Duration = Duration::from_secs(30 * 60);

/// The window's thread is asked for a sign of life this often...
const LOOK: Duration = Duration::from_secs(20);
/// ...and silent for this long it can say nothing any more, also not that
/// the film is over: let go until it goes on.
const DEAD: Duration = Duration::from_secs(60);

pub struct Inhibit {
    /// none where it cannot be asked for, and in a test on the desktop's
    /// own bus
    keeper: Option<Keeper>,
    /// where that stood when it was last looked at (for the trace)
    told: State,
    /// the position last seen, when it last moved, and when anything last ran
    at: f64,
    moved: Instant,
    ran: Instant,
    /// the last tick: a window that did not run saw nothing, and a time it
    /// did not see does not count
    seen: Instant,
    still: Duration,
}

/// (a test does not wait 20 s, or a minute)
fn ms(name: &str, usual: Duration) -> Duration {
    std::env::var(name).ok().and_then(|v| v.parse().ok()).map_or(usual, Duration::from_millis)
}

impl Inhibit {
    pub fn new(scripted: bool) -> Self {
        let bus = std::env::var("DBUS_SESSION_BUS_ADDRESS").unwrap_or_default();
        let may = !scripted || !(bus.is_empty() || bus.contains("/run/user/"));
        let dead = ms("AH_AWAKE_DEAD_MS", DEAD);
        let alive = move || crate::stall::quiet() < dead;
        let keeper = || Keeper::new(crate::brand::NAME, ms("AH_AWAKE_LOOK_MS", LOOK), alive).ok();
        Self {
            keeper: may.then(keeper).flatten(),
            told: State::Nothing,
            at: 0.0,
            moved: Instant::now(),
            ran: Instant::now(),
            seen: Instant::now(),
            still: ms("AH_AWAKE_STILL_MS", STILL),
        }
    }

    /// Whether what says it plays really does.
    fn moves(&mut self, plays: bool, position: f64, idle: bool) -> bool {
        let now = Instant::now();
        let gap = now - std::mem::replace(&mut self.seen, now);
        if gap > Duration::from_secs(1) {
            (self.moved, self.ran) = (self.moved + gap, self.ran + gap);
        }
        if !plays || position != self.at {
            self.at = position;
            (self.moved, self.ran) = (now, now);
        }
        if !idle {
            self.ran = now;
        }
        plays && self.ran.elapsed() < self.still && self.moved.elapsed() < STUCK
    }

    /// Where it stands, in the trace when that changed.
    fn tell(&mut self) {
        let Some(state) = self.keeper.as_ref().map(|k| k.state()).filter(|s| *s != self.told) else {
            return;
        };
        match &state {
            State::Held(by) => trace(&format!("awake: held by {by}")),
            State::Part(by) => trace(&format!("awake: only sleep held by {by}, not the screen (asked again later)")),
            State::Refused(why) => trace(&format!("awake: nobody here holds it (asked again later): {why}")),
            State::Stuck => trace("awake: the window was stuck: let go until it goes on"),
            State::Nothing => trace("awake: let go"),
            State::Asking => {}
        }
        self.told = state;
    }

    /// At quit: let go, waiting for it a moment at most (the desktop drops
    /// what is left when the player leaves the bus).
    pub fn end(&mut self) {
        if let Some(k) = self.keeper.take() {
            k.let_go(Duration::from_millis(300));
        }
    }
}

/// What is asked of the desktop.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Need {
    Nothing,
    This(Keep, &'static str),
    /// a file is opening, its tracks not known: as it was
    Unknown,
}

fn needs(plays: bool, picture: crate::vis_ui::FilePicture) -> Need {
    use crate::vis_ui::FilePicture;
    if !plays {
        return Need::Nothing;
    }
    match picture {
        FilePicture::Unknown => Need::Unknown,
        FilePicture::Video => Need::This(Keep::Screen, "Playing a video"),
        FilePicture::Cover | FilePicture::Nothing => Need::This(Keep::Computer, "Playing music"),
    }
}

impl App {
    /// Every housekeeping tick.
    pub fn inhibit_tick(&mut self) {
        let plays = self.current.is_some() && !self.paused_now() && !self.engine.state().ended;
        let (at, idle) = (self.engine.state().position, self.engine.state().idle);
        let plays = self.inhibit.moves(plays, at, idle);
        let need = needs(plays, self.file_picture());
        if let Some(k) = &mut self.inhibit.keeper {
            match need {
                Need::Nothing => k.keep(None),
                Need::This(what, why) => k.keep(Some((what, why))),
                Need::Unknown => k.stay(),
            }
        }
        self.inhibit.tell();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vis_ui::FilePicture;

    #[test]
    fn what_a_file_needs() {
        let what = |p| match needs(true, p) {
            Need::This(k, _) => Some(k),
            n => {
                assert_eq!(n, Need::Unknown);
                None
            }
        };
        assert_eq!(what(FilePicture::Video), Some(Keep::Screen));
        assert_eq!(what(FilePicture::Cover), Some(Keep::Computer));
        assert_eq!(what(FilePicture::Nothing), Some(Keep::Computer));
        // opening: as it was; not playing: nothing, whatever it is
        assert_eq!(what(FilePicture::Unknown), None);
        assert_eq!(needs(false, FilePicture::Video), Need::Nothing);
    }

    fn idle() -> Inhibit {
        let now = Instant::now();
        Inhibit { keeper: None, told: State::Nothing, at: 0.0, moved: now, ran: now, seen: now, still: STILL }
    }

    #[test]
    fn only_what_moves_plays() {
        let mut i = idle();
        let ago = |d: Duration| Instant::now().checked_sub(d).unwrap();
        assert!(i.moves(true, 1.0, false));
        // nothing runs, but not for long: a seek, a slow disk, a buffer
        assert!(i.moves(true, 1.0, true));
        // nothing for 20 s: a file that will not open, a dead network folder
        i.ran = ago(STILL);
        assert!(!i.moves(true, 1.0, true));
        // it runs again: at once
        assert!(i.moves(true, 1.0, false));
        // a lecture's slide: one picture for ten minutes, and it runs
        i.moved = ago(Duration::from_secs(600));
        assert!(i.moves(true, 1.0, false));
        // the window did not run for 25 s while a file opened: not counted
        (i.ran, i.seen) = (ago(Duration::from_secs(25)), ago(Duration::from_secs(25)));
        assert!(i.moves(true, 1.0, true));
        // said to run, and nothing for half an hour: a stuck output
        i.moved = ago(STUCK);
        assert!(!i.moves(true, 1.0, false));
        // a long pause is no stillness of play: resumed, it plays
        assert!(!i.moves(false, 1.0, true));
        assert!(i.moves(true, 1.0, true));
    }
}
