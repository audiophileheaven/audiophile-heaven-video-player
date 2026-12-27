// SPDX-License-Identifier: GPL-3.0-or-later
//! Diagnostics for a stuck window: where it stands. Two checks, one line each when they trip and one when they end, on stderr and
//! in the input trace:
//! - the window thread stops (a watchdog thread sees no heartbeat for 2 s):
//!   it is blocked inside a call, and the last step it began says which
//!   (our drawing, Slint presenting a frame of the player or of Settings);
//! - the thread runs but the player window draws nothing for 2 s while a
//!   video plays and nothing hides it: the redraw chain broke. A redraw is
//!   then asked of winit directly, past Slint's own pending flag, and the
//!   line after says whether frames came back.

use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

/// Where the window thread is.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Step {
    /// Between our calls: Slint and winit (events, layout).
    Slint = 0,
    Housekeeping = 1,
    /// Our part of the player's frame (mpv, the motion engine, the glass).
    PlayerDraw = 2,
    /// After our part of the player's frame: Slint presents it (eglSwapBuffers).
    PlayerPresent = 3,
    /// The Settings window's frame (Slint draws it).
    SettingsDraw = 4,
    /// After the Settings window's frame: Slint presents it (eglSwapBuffers).
    SettingsPresent = 5,
}

impl Step {
    fn name(v: u8) -> &'static str {
        match v {
            1 => "the housekeeping step",
            2 => "drawing the player's frame (mpv, motion engine, glass)",
            3 => "Slint presenting the player's frame (eglSwapBuffers) or what follows it",
            4 => "drawing the Settings window",
            5 => "Slint presenting the Settings window's frame (eglSwapBuffers) or what follows it",
            _ => "Slint's event handling between frames",
        }
    }
}

static T0: OnceLock<Instant> = OnceLock::new();
static BEAT: AtomicU64 = AtomicU64::new(0);
static STEP: AtomicU8 = AtomicU8::new(0);
static STEP_AT: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> u64 {
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

fn report(line: &str) {
    eprintln!("ah-player: {line}");
    crate::trace::trace(line);
    crate::trace::flush();
}

/// The window thread is alive (the 10 ms housekeeping timer).
pub fn beat() {
    BEAT.store(now_ms(), Ordering::Relaxed);
}

/// How long the window thread has been silent.
pub fn quiet() -> Duration {
    Duration::from_millis(now_ms().saturating_sub(BEAT.load(Ordering::Relaxed)))
}

/// The window thread begins `s`.
pub fn step(s: Step) {
    let n = now_ms();
    BEAT.store(n, Ordering::Relaxed);
    STEP.store(s as u8, Ordering::Relaxed);
    STEP_AT.store(n, Ordering::Relaxed);
}

/// Slint is presenting the player's frame: the GL context that is current
/// is the player's window's (Settings has another).
pub fn player_presents() -> bool {
    STEP.load(Ordering::Relaxed) == Step::PlayerPresent as u8
}

/// Start the watchdog thread (once).
pub fn start() {
    static STARTED: OnceLock<()> = OnceLock::new();
    if STARTED.set(()).is_err() {
        return;
    }
    beat();
    let _ = std::thread::Builder::new().name("ah-watchdog".into()).spawn(|| {
        let mut stuck_since: Option<u64> = None;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let (n, b) = (now_ms(), BEAT.load(Ordering::Relaxed));
            let gap = n.saturating_sub(b);
            if gap >= 2000 && stuck_since.is_none() {
                stuck_since = Some(b);
                WATCHDOG_AT.store(n, Ordering::Relaxed);
                let s = STEP.load(Ordering::Relaxed);
                let since = n.saturating_sub(STEP_AT.load(Ordering::Relaxed));
                report(&format!(
                    "stall: the window thread has not run for {:.1} s, blocked in {} (begun {:.1} s ago)",
                    gap as f64 / 1000.0,
                    Step::name(s),
                    since as f64 / 1000.0
                ));
            } else if gap < 2000 {
                if let Some(b0) = stuck_since.take() {
                    WATCHDOG_AT.store(n, Ordering::Relaxed);
                    report(&format!("stall: the window thread runs again after {:.1} s", n.saturating_sub(b0) as f64 / 1000.0));
                }
            }
        }
    });
}

/// winit asked the player window to draw (input.rs, before Slint draws).
pub fn redraw_requested() {
    REDRAWS.fetch_add(1, Ordering::Relaxed);
}

static REDRAWS: AtomicU64 = AtomicU64::new(0);
/// When the watchdog last saw the window thread stuck or come back (ms).
static WATCHDOG_AT: AtomicU64 = AtomicU64::new(0);

/// The player window's frame check (state kept by the caller).
pub struct FrameCheck {
    /// When the frames stopped.
    stopped: Instant,
    /// When winit was last asked for a redraw directly, and winit's redraw
    /// count then.
    asked: Instant,
    redraws_at_ask: u64,
    /// Settled: in the journal (a real stall) or in the trace only (the
    /// compositor sends no frames: minimised, hidden, another desktop).
    verdict: Option<bool>,
}

/// From housekeeping: `drawing` = a video plays and nothing of ours hides
/// the window; `last_frame` = its last frame. Returns true when winit
/// should be asked for a redraw directly. Only real stalls reach the
/// journal (every minimise used to write a "stall" line there):
/// - the player had stopped asking for frames and a direct ask restarts
///   them (our own bug);
/// - redraws arrive but no frame is drawn.
///
/// No redraw from the compositor at all (a minimised or hidden window on
/// Wayland) goes to the trace only, and right after a watchdog report the
/// same stall is not reported twice.
pub fn player_frames(state: &mut Option<FrameCheck>, drawing: bool, last_frame: Option<Instant>, settings_open: bool) -> bool {
    let quiet = last_frame.map(|t| t.elapsed()).unwrap_or_default();
    let settings = if settings_open { "open" } else { "closed" };
    let redraws = REDRAWS.load(Ordering::Relaxed);
    if !drawing {
        *state = None;
        return false;
    }
    let Some(c) = state.as_mut() else {
        if quiet < Duration::from_secs(2) {
            return false;
        }
        // the watchdog already told this one
        if now_ms().saturating_sub(WATCHDOG_AT.load(Ordering::Relaxed)) < quiet.as_millis() as u64 + 2000 {
            return false;
        }
        let now = Instant::now();
        crate::trace::trace(&format!("stall check: no frame for {:.1} s (Settings {settings}); asking winit for a redraw", quiet.as_secs_f64()));
        *state = Some(FrameCheck { stopped: now - quiet, asked: now, redraws_at_ask: redraws, verdict: None });
        return true;
    };
    let gone = c.stopped.elapsed().as_secs_f64();
    if quiet < Duration::from_millis(500) {
        // frames again
        match c.verdict {
            None => report(&format!(
                "stall: the player stopped asking for frames for {gone:.1} s while a video played (Settings {settings}); a direct redraw started them again"
            )),
            Some(true) => report(&format!("stall: the player window draws again after {gone:.1} s")),
            Some(false) => crate::trace::trace(&format!("stall check: frames again after {gone:.1} s (the window was held by the compositor)")),
        }
        *state = None;
        return false;
    }
    if c.verdict.is_none() {
        if redraws > c.redraws_at_ask && c.asked.elapsed() >= Duration::from_secs(1) {
            c.verdict = Some(true);
            report(&format!("stall: redraws arrive but the player window draws nothing for {gone:.1} s (Settings {settings})"));
        } else if redraws == c.redraws_at_ask && c.asked.elapsed() >= Duration::from_secs(2) {
            c.verdict = Some(false);
            crate::trace::trace(&format!(
                "stall check: no redraw from the compositor for {gone:.1} s (minimised, hidden or on another desktop); not a stall"
            ));
        }
    }
    // still nothing: ask again every 2 s
    if c.asked.elapsed() >= Duration::from_secs(2) {
        c.asked = Instant::now();
        c.redraws_at_ask = redraws;
        return true;
    }
    false
}
