// SPDX-License-Identifier: GPL-3.0-or-later
//! A graphics card too slow for the picture that was chosen (the player is
//! meant for as many computers as possible; without this it stuttered for
//! ever, silently). By itself nothing changes, on laptops and low power
//! systems too; the player says once that the card can't keep up. With "Draw
//! less when the graphics card can't keep up" on (Settings, Picture) it helps
//! itself, as follows.
//! Looked at once a second. The card is too slow when the
//! picture alone takes nearly all of the time there is; or perhaps, when many
//! pictures are lost while it takes a good part of it. Then a trial decides:
//! five seconds drawn with less, and if that did not help, the losses were
//! the processor's, the disk's or another program's, and everything is back
//! as it was. With less: first without the restoring shaders, then with the
//! simplest scaling. It says so once, in the information card always, and
//! nothing that was chosen is changed. After a calm minute the full picture
//! is tried again, later each time that failed; soon, when another program
//! had kept the card busy. Smooth motion has its own guard (ah-interp,
//! live.rs).

use std::time::Instant;

use ah_video::VideoEngine;

use crate::app::App;
use crate::clarity;
use crate::trace::trace;

/// The information card's words for smooth motion that stepped down wholly.
pub const TOO_SLOW: &str = "Off by itself: the card is too slow for it";

/// Why the motion engine does not start (`App::live_error`): its programs
/// need OpenGL 4.5, which cards have from about 2012 on.
pub const TOO_OLD: &str = "the graphics card is too old for it (OpenGL 4.5)";

/// How much of the chosen picture is drawn.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Draws {
    #[default]
    Chosen,
    /// without the restoring shaders (Detail, Crisp)
    NoShaders,
    /// and with the simplest scaling
    Simply,
}

/// Seconds looked at, and how many bad ones are too many.
const LOOK: usize = 6;
const BAD: usize = 5;
/// Calm seconds before the full picture is tried again; longer after each
/// try that failed, up to the most. Few (these two) when another program had
/// the card and has let it go.
const CALM: u32 = 60;
const CALM_MOST: u32 = 900;
const FREE: u32 = 10;
const FREE_MOST: u32 = 60;
/// A try that held this long did not fail.
const HELD: u32 = 30;
/// A trial's seconds (its first is not looked at: the change itself), and
/// how much of the losses may be left for it to have helped.
const TRIAL: u32 = 5;
const HELPED: f64 = 0.6;

/// One second of play.
#[derive(Clone, Copy)]
struct Second {
    /// the card's time for a picture, and the time there is (ms)
    takes: f64,
    there_is: f64,
    /// the share of the pictures that were lost
    lost: f64,
    /// there are shaders to leave out
    shaders: bool,
    /// another program has the card
    busy: bool,
}

#[derive(Default)]
pub struct Guard {
    pub draws: Draws,
    /// the last seconds: bad ones, by the time alone, their losses
    last: Vec<(bool, bool, f64)>,
    calm: u32,
    /// times the full picture was tried again and failed
    failed: u32,
    /// seconds since it was tried
    tried: Option<u32>,
    /// drawn with less to see whether that helps: (seconds, their losses, the
    /// losses before)
    trial: Option<(u32, f64, f64)>,
    /// what was drawn before the trial
    was: Draws,
    /// in this file the losses are not the card's
    others: bool,
    /// it stepped down while another program had the card
    pub shared: bool,
    drops: i64,
    at: f64,
    /// the frame the card has to draw: (its pixels on screen, frames a second)
    load: (u64, u32),
    pub told: bool,
    seen: Option<Instant>,
}

impl Guard {
    /// The new state when it changes.
    fn second(&mut self, s: Second) -> Option<Draws> {
        if let Some((n, lost, before)) = self.trial.as_mut() {
            *n += 1;
            if *n > 1 {
                *lost += s.lost;
            }
            if *n < TRIAL {
                return None;
            }
            let (left, before) = (*lost / (TRIAL - 1) as f64, *before);
            self.last.clear();
            if left <= HELPED * before {
                self.trial = None;
                return None;
            }
            // (without the shaders was not enough, or nothing is)
            self.draws = if self.draws == Draws::NoShaders { Draws::Simply } else { self.was };
            self.trial = (self.draws == Draws::Simply).then_some((0, 0.0, before));
            self.others = self.trial.is_none();
            return Some(self.draws);
        }
        let slow = s.takes > 0.9 * s.there_is;
        let bad = slow || !self.others && s.lost > 0.15 && s.takes > 0.4 * s.there_is;
        self.last.push((bad, slow, s.lost));
        if self.last.len() > LOOK {
            self.last.remove(0);
        }
        self.tried = self.tried.map(|t| t + 1);
        if self.tried.is_some_and(|t| t >= HELD) {
            // it holds: a bad time later on is a new one
            (self.tried, self.failed) = (None, 0);
        }
        if self.last.iter().filter(|b| b.0).count() >= BAD {
            let next = match self.draws {
                Draws::Chosen if s.shaders => Draws::NoShaders,
                Draws::Chosen | Draws::NoShaders => Draws::Simply,
                Draws::Simply => return None,
            };
            if self.tried.take().is_some() {
                self.failed += 1;
            }
            // (by its time alone the card is too slow for certain)
            let certain = self.last.iter().filter(|b| b.1).count() >= BAD;
            let lost = self.last.iter().map(|b| b.2).sum::<f64>() / self.last.len() as f64;
            self.trial = (!certain).then_some((0, 0.0, lost));
            (self.was, self.draws, self.calm, self.shared) = (self.draws, next, 0, s.busy);
            self.last.clear();
            return Some(next);
        }
        self.calm = if bad { 0 } else { self.calm + 1 };
        let longer = 1u32 << self.failed.min(4);
        let wait = if self.shared && !s.busy { (FREE * longer).min(FREE_MOST) } else { (CALM * longer * longer).min(CALM_MOST) };
        if self.draws != Draws::Chosen && self.calm >= wait {
            (self.draws, self.calm, self.tried) = (Draws::Chosen, 0, Some(0));
            self.last.clear();
            return Some(self.draws);
        }
        None
    }

    /// The card is too slow by its time alone, for most of the last seconds.
    fn certain(&mut self, slow: bool) -> bool {
        self.last.push((slow, slow, 0.0));
        if self.last.len() > LOOK {
            self.last.remove(0);
        }
        self.last.iter().filter(|b| b.1).count() >= BAD
    }

    /// It is drawn with less, and that helps.
    pub fn less(&self) -> bool {
        self.draws != Draws::Chosen && self.trial.is_none()
    }

    /// A picture was chosen anew, or there is less to draw now: from the
    /// start.
    pub fn again(&mut self) {
        *self = Guard { drops: self.drops, at: self.at, load: self.load, told: self.told, ..Guard::default() };
    }

    /// Another file: its losses are its own, and a trial ends where it
    /// began. True when that changes what is drawn.
    pub fn another_file(&mut self) -> bool {
        self.others = false;
        self.last.clear();
        let on_trial = self.trial.take().is_some();
        if on_trial {
            self.draws = self.was;
        }
        on_trial
    }
}

impl App {
    /// Once a second, with the player's GL context.
    pub fn slow_card_tick(&mut self) {
        let st = self.engine.state();
        let (fps, speed, at, drops) = (st.video.fps, st.speed.max(0.01), st.position, st.drops);
        let height = st.video.height;
        // (a song's visualizer is timed by the same clock, and has its own
        // guard; a rate no video has is a mistake in the file)
        let plays = !st.paused && !st.seeking && (1.0..=150.0).contains(&fps) && !self.audio_only();
        let moved = at - std::mem::replace(&mut self.slow.at, at);
        let dropped = (drops - std::mem::replace(&mut self.slow.drops, drops)).max(0) as f64;
        let second = self.slow.seen.replace(Instant::now()).map_or(0.0, |t| t.elapsed().as_secs_f64());
        let Some(takes) = self.comp.as_ref().map(|c| c.video_timer_ms) else { return };
        let load = self.comp.as_ref().and_then(|c| c.video_size()).map_or((0, 0), |(w, h)| (w as u64 * h as u64, (fps * speed).round() as u32));
        // a good deal less to draw than when it stepped down, or the setting
        // was switched off
        if self.slow.draws != Draws::Chosen && !self.settings.draw_less {
            self.slow.again();
            self.apply_clarity();
        }
        if self.slow.draws != Draws::Chosen && load.0 * (load.1 as u64) * 10 < self.slow.load.0 * (self.slow.load.1 as u64) * 7 && load.1 > 0 {
            trace("picture: there is less to draw now: all of it again");
            self.slow.again();
            self.apply_clarity();
        }
        // only a second that played through: no seek, no pause, no other
        // file, no window hidden (nothing is drawn then)
        let through = plays && (0.8..1.5).contains(&second) && (moved / speed - second).abs() < 0.3;
        if !through || takes <= 0.0 {
            self.slow.last.clear();
            return;
        }
        // (no more pictures are shown than the screen has room for)
        let shown = if self.display_hz > 1.0 { (fps * speed).min(self.display_hz) } else { fps * speed };
        let there_is = 1000.0 / shown;
        // (the restoring shaders only run above 1.3 times the video's size)
        let bigger = self.comp.as_ref().and_then(|c| c.video_size()).is_some_and(|(_, h)| h as f64 > 1.3 * height as f64);
        let shaders = bigger && !clarity::chain(self.clarity, self.strength, self.shader_dir.as_deref()).is_empty();
        let busy = self.gpu_load.as_ref().and_then(|g| g.get()).is_some_and(|l| l.busy());
        if !self.settings.draw_less {
            if self.slow.certain(takes > 0.9 * there_is && !busy) && !std::mem::replace(&mut self.slow.told, true) {
                trace(&format!("picture: the card takes {takes:.1} of {there_is:.1} ms a frame: only said"));
                self.pending_toast = Some(match shaders {
                    true => format!("The graphics card can't keep up with {} · Clean needs less", clarity::name(self.clarity)),
                    false => "The graphics card can't keep up with this video".into(),
                });
            }
            return;
        }
        let lost = dropped / (fps * speed * second);
        let new = self.slow.second(Second { takes, there_is, lost, shaders, busy });
        if self.slow.less() && !std::mem::replace(&mut self.slow.told, true) {
            self.pending_toast = Some(match self.slow.shared {
                true => "The graphics card is busy · drawn more simply for now".into(),
                false => format!("The graphics card can't keep up with {} · drawn more simply", clarity::name(self.clarity)),
            });
        }
        let Some(now) = new else { return };
        // (what the picture before it took says nothing about this one)
        if let Some(c) = self.comp.as_mut() {
            c.video_time_afresh();
        }
        trace(&format!("picture: drawn {now:?} (the card took {takes:.1} of {there_is:.1} ms a frame, {:.0} % of them lost{})", lost * 100.0, if self.slow.trial.is_some() { ": a trial" } else { "" }));
        if now != Draws::Chosen {
            self.slow.load = load;
        }
        self.apply_clarity();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn play(g: &mut Guard, n: usize, takes: f64, lost: f64, shaders: bool, busy: bool) -> Vec<Draws> {
        (0..n).filter_map(|_| g.second(Second { takes, there_is: 40.0, lost, shaders, busy })).collect()
    }

    fn run(g: &mut Guard, n: usize, takes: f64, lost: f64) -> Vec<Draws> {
        play(g, n, takes, lost, false, false)
    }

    #[test]
    fn a_fast_card_is_left_alone() {
        let mut g = Guard::default();
        // a slow disk or a busy processor loses pictures
        assert!(run(&mut g, 600, 1.0, 0.3).is_empty());
        // most of the time, and none lost: a card that has lowered its clock
        assert!(run(&mut g, 600, 34.0, 0.02).is_empty());
        // a moment of a busy card
        assert!(run(&mut g, 4, 45.0, 0.3).is_empty());
        assert!(run(&mut g, 600, 1.0, 0.0).is_empty());
    }

    #[test]
    fn a_slow_card_step_by_step() {
        let mut g = Guard::default();
        assert_eq!(play(&mut g, 5, 45.0, 0.5, true, false), [Draws::NoShaders]);
        assert!(g.less());
        assert_eq!(play(&mut g, 5, 38.0, 0.5, true, false), [Draws::Simply]);
        assert!(run(&mut g, 50, 45.0, 0.5).is_empty());
    }

    #[test]
    fn a_trial_decides() {
        // the picture is not all the card has to draw: less of it helps
        let mut g = Guard::default();
        assert_eq!(run(&mut g, 5, 28.0, 0.6), [Draws::Simply]);
        assert!(!g.less());
        assert!(run(&mut g, 30, 10.0, 0.05).is_empty());
        assert!(g.less());
        // it does not: as it was, after both steps, and no more of it
        let mut g = Guard::default();
        assert_eq!(play(&mut g, 5, 28.0, 0.6, true, false), [Draws::NoShaders]);
        assert_eq!(play(&mut g, 5, 10.0, 0.6, true, false), [Draws::Simply]);
        assert_eq!(play(&mut g, 5, 5.0, 0.6, true, false), [Draws::Chosen]);
        assert!(play(&mut g, 600, 28.0, 0.6, true, false).is_empty());
        g.another_file();
        assert_eq!(play(&mut g, 5, 28.0, 0.6, true, false), [Draws::NoShaders]);
        // the next file comes in the middle of it
        assert!(g.another_file() && g.draws == Draws::Chosen);
        // certain that it is too slow with the shaders, less than that is no
        // help: without the shaders it stays
        let mut g = Guard::default();
        assert_eq!(play(&mut g, 5, 45.0, 0.6, true, false), [Draws::NoShaders]);
        assert_eq!(play(&mut g, 5, 28.0, 0.6, true, false), [Draws::Simply]);
        assert_eq!(play(&mut g, 5, 28.0, 0.6, true, false), [Draws::NoShaders]);
        assert!(play(&mut g, 50, 28.0, 0.6, true, false).is_empty());
    }

    #[test]
    fn tried_again_later_each_time() {
        let mut g = Guard::default();
        run(&mut g, 5, 45.0, 0.5);
        for wait in [60, 240, 900, 900] {
            assert!(run(&mut g, wait - 1, 5.0, 0.0).is_empty());
            assert_eq!(run(&mut g, 1, 5.0, 0.0), [Draws::Chosen]);
            assert_eq!(run(&mut g, 5, 45.0, 0.5), [Draws::Simply]);
        }
        // a try that held: the next bad time counts from the start
        assert_eq!(run(&mut g, 900, 5.0, 0.0), [Draws::Chosen]);
        assert!(run(&mut g, 600, 5.0, 0.0).is_empty());
        assert_eq!(run(&mut g, 5, 45.0, 0.5), [Draws::Simply]);
        assert_eq!(run(&mut g, 60, 5.0, 0.0), [Draws::Chosen]);
        g.again();
        assert_eq!((g.draws, g.failed), (Draws::Chosen, 0));
    }

    #[test]
    fn another_program_had_the_card() {
        let mut g = Guard::default();
        assert_eq!(play(&mut g, 5, 45.0, 0.2, false, true), [Draws::Simply]);
        // half an hour of it, with a try now and then
        play(&mut g, 1800, 5.0, 0.0, false, true);
        play(&mut g, 5, 45.0, 0.2, false, true);
        // it lets go: all of it back soon
        assert_eq!(run(&mut g, 60, 3.0, 0.0), [Draws::Chosen]);
        assert!(run(&mut g, 600, 3.0, 0.0).is_empty());
    }
}
