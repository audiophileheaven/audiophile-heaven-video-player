// SPDX-License-Identifier: GPL-3.0-or-later
//! Two players that change places, so one file's sound blends into the next
//! (and there is no popping when a new song starts).
//!
//! One player is on screen and everything the app asks goes to it. A file
//! change opens the new file on the other one, silent and unseen. At its
//! first frame the two change places: the picture is the new file's at once,
//! and the old player lets go of its video and plays on, sound only. When the
//! new sound is really heard (`listen`: some 80 ms later) it comes up while
//! the old one goes down, at equal power, and the old player stops.
//! Never more than two.
//!
//! Every setting goes to both, and is remembered for a second player made
//! later, so it does not matter which one a file lands on. What belongs to
//! one file (a seek, a pause, an added subtitle) goes to one.
//!
//! When two sounds cannot overlap (bit-perfect's exclusive output,
//! paused, no room in the video memory), a file opens in place, as ever.

use std::time::{Duration, Instant};

use super::*;
use crate::FrameTiming;

/// A sound let go of in a hurry (the next file wants its player): three
/// steps of PipeWire's usual 21 ms from where it still is loud, fewer from
/// lower down.
fn hurry(gain: f64) -> f64 {
    0.06 * (gain / 0.7).min(1.0)
}
/// Set to 0 (Off) nothing overlaps: the old sound goes down within this
/// long, which is less than the new one needs to be heard. (mpv's volume
/// moves once per buffer of the sound server, 10 or 21 ms: a shorter fade
/// has too few steps, and clicks.)
const OFF_S: f64 = 0.08;
/// And a new file that begins in its middle comes up within this long.
const OFF_IN_S: f64 = 0.04;
/// The new file plays but its first frame was not seen (a hidden window, no
/// video): change places all the same.
const NO_FRAME: Duration = Duration::from_millis(30);
/// The new file's picture is there and its sound is not: the old one goes
/// down after this long in any case.
const NO_SOUND: Duration = Duration::from_millis(1500);
/// The second player is made once the first file plays: its renderer takes
/// the UI's thread some 80 ms, which stands on the file's first picture. Or
/// in a quiet moment before: paused, or no file, this long.
const QUIET: Duration = Duration::from_millis(1500);
/// A second player that could not be made is tried again after this long.
const RETRY: Duration = Duration::from_secs(60);
/// How long the last file's frames are let go of after a change (mpv closes
/// the video in its own time).
const LETTING_GO: Duration = Duration::from_millis(3000);

/// What the player that is not on screen is doing.
enum Other {
    Idle,
    /// Its last file still sounds, in full, until the new one does.
    Playing { since: Instant },
    /// Its last file's sound is still going down.
    Fading,
    /// The same, in a hurry: it opens this file next.
    Waiting { path: PathBuf, start: Option<f64> },
    /// The one on screen had hardly come up when the next file was asked for:
    /// it goes down again and opens that file itself, under the sound of the
    /// file before, which stays (a burst of changes keeps its music).
    Again { path: PathBuf, start: Option<f64> },
    /// Opening this file, unseen and unheard.
    Opening { path: PathBuf, start: Option<f64>, plays: Option<Instant>, frame: bool },
}

type Setting = Box<dyn Fn(&mut MpvEngine)>;

pub struct BlendEngine {
    /// On screen.
    a: MpvEngine,
    b: Option<MpvEngine>,
    options: Vec<(String, String)>,
    wakeup: Option<Wakeup>,
    /// Every setting made so far, the last of each kind, in order.
    settings: Vec<(String, Setting)>,
    other: Other,
    /// How long two sounds overlap (seconds), as set; for the next change
    /// only; and for the change under way.
    secs: f64,
    next_secs: Option<f64>,
    now_secs: f64,
    /// The file under way begins in its middle.
    in_middle: bool,
    exclusive: bool,
    /// some kinds of sound go to a receiver undecoded
    receiver: bool,
    /// Whether the video memory has room for a second video.
    room: bool,
    /// The opening file's events, for the moment it comes on screen.
    held: Vec<EngineEvent>,
    out: Vec<EngineEvent>,
    /// The frame flag, read (and so cleared) before the players changed.
    frame: bool,
    swaps: u64,
    /// The window system's connection, for the second player's renderer.
    display: NativeDisplay,
    /// Nothing has moved since (paused, or no file).
    quiet: Option<Instant>,
    /// Since when the other player's video is closing.
    letting_go: Option<Instant>,
    /// The GL context that is current is the player's window's, for sure.
    gl_ours: bool,
    others_draw: bool,
    /// When a second player could not be made.
    none_made: Option<Instant>,
}

impl BlendEngine {
    pub fn new(options: &[(&str, &str)]) -> Result<Self> {
        Ok(Self {
            a: MpvEngine::new(options)?,
            b: None,
            options: options.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            wakeup: None,
            settings: Vec::new(),
            other: Other::Idle,
            secs: 0.0,
            next_secs: None,
            now_secs: 0.0,
            in_middle: false,
            exclusive: false,
            receiver: false,
            room: true,
            held: Vec::new(),
            out: Vec::new(),
            frame: false,
            swaps: 0,
            display: NativeDisplay::None,
            quiet: None,
            letting_go: None,
            gl_ours: false,
            others_draw: false,
            none_made: None,
        })
    }

    /// How long one file's sound overlaps the next's (0 = not at all, and
    /// still no click).
    pub fn set_blend(&mut self, secs: f64) {
        self.secs = secs;
    }

    /// The same, for the next change only.
    pub fn set_next_blend(&mut self, secs: Option<f64>) {
        self.next_secs = secs;
    }

    pub fn set_room(&mut self, room: bool) {
        self.room = room;
    }

    /// The graphics interop the second player's decoding needs (mpv's
    /// `gpu-hwdec-interop`). Trying them all takes a third of a second.
    pub fn set_interop(&mut self, name: &str) {
        self.options.retain(|(k, _)| k != "gpu-hwdec-interop");
        self.options.push(("gpu-hwdec-interop".into(), name.into()));
    }

    /// The file on screen has played (`MpvEngine::played`).
    pub fn played(&self) -> bool {
        self.a.played()
    }

    /// The same for the first, before its renderer is made.
    pub fn only_interop(&mut self, name: &str) -> bool {
        self.a.only_interop(name)
    }

    /// Make the second player (about 80 ms, once). Nothing when it is there,
    /// or not wanted.
    fn prepare(&mut self, get_proc_address: &dyn Fn(&CStr) -> *const c_void) {
        if self.exclusive || !self.room || self.b.is_some() || self.a.render.is_null() {
            return;
        }
        if self.none_made.is_some_and(|t| t.elapsed() < RETRY) {
            return;
        }
        let refs: Vec<(&str, &str)> = self.options.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        let made = MpvEngine::new(&refs).and_then(|mut b| {
            if let Some(w) = &self.wakeup {
                b.set_wakeup(w.clone());
            }
            for (_, set) in &self.settings {
                set(&mut b);
            }
            for (path, plan) in &self.a.combs {
                b.set_comb(path, plan.clone());
            }
            b.attach_gl(get_proc_address, self.display).map(|()| b)
        });
        match made {
            Ok(b) => self.b = Some(b),
            // no second player: files change as ever, until it can be made
            Err(_) => self.none_made = Some(Instant::now()),
        }
    }

    /// Let the second player go (the video memory is needed). The GL context
    /// must be current.
    pub fn drop_second(&mut self) {
        if self.changing() {
            self.in_place();
        }
        self.a.hold_gain(1.0);
        self.other = Other::Idle;
        if let Some(mut b) = self.b.take() {
            b.detach_gl();
        }
    }

    /// This file waits for the one before to end: its sound may go to the
    /// receiver.
    pub fn in_turn(&self, next: &Path) -> bool {
        self.receiver && !song(next)
    }

    /// Whether the next change would blend.
    fn blends(&self) -> bool {
        self.why_not().is_empty()
    }

    /// A file is on its way that is not on screen yet: what `state` tells is
    /// still the last file's.
    pub fn changing(&self) -> bool {
        matches!(self.other, Other::Waiting { .. } | Other::Again { .. } | Other::Opening { .. })
    }

    /// Why the next change would not blend ("" when it would).
    pub fn why_not(&self) -> &'static str {
        let st = &self.a.state;
        if self.exclusive {
            "bit-perfect"
        } else if st.audio.out_format.starts_with("spdif") {
            // (two such sounds cannot overlap, nor one and a common one)
            "to the receiver"
        } else if !self.room {
            "no room in the video memory"
        } else if st.paused || st.ended {
            "paused"
        } else if st.audio.out_format.is_empty() {
            "no sound"
        } else if self.b.is_none() {
            "no second player yet"
        } else {
            ""
        }
    }


    /// How often the players have changed places (tests).
    pub fn swaps(&self) -> u64 {
        self.swaps
    }

    /// A setting for both players, remembered under `key`.
    fn both(&mut self, key: &str, set: impl Fn(&mut MpvEngine) + 'static) {
        set(&mut self.a);
        if let Some(b) = self.b.as_mut() {
            set(b);
        }
        self.settings.retain(|(k, _)| k != key);
        self.settings.push((key.to_string(), Box::new(set)));
    }

    fn open_on_other(&mut self, path: PathBuf, start: Option<f64>) -> Result<()> {
        self.held.clear();
        // (a file at its end is paused too: mpv keeps it open)
        let paused = self.a.state.paused && !self.a.state.ended;
        let b = self.b.as_mut().expect("a second player");
        b.hold_gain(0.0);
        let _ = b.set_property("vid", "auto");
        let _ = b.set_property("pause", if paused { "yes" } else { "no" });
        let r = b.load(&path, start);
        self.other = Other::Opening { path, start, plays: None, frame: false };
        r
    }

    /// A change that had begun to blend happens in place after all.
    fn in_place(&mut self) {
        let was = std::mem::replace(&mut self.other, Other::Idle);
        if let Some(b) = self.b.as_mut() {
            b.hold_gain(0.0);
            let _ = b.command(&["stop"]);
        }
        self.a.hold_gain(1.0);
        self.held.clear();
        if let Other::Waiting { path, start } | Other::Again { path, start } | Other::Opening { path, start, .. } = was {
            let _ = self.a.load(&path, start);
        }
    }

    /// The players change places.
    fn swap(&mut self) {
        let Some(b) = self.b.as_mut() else { return };
        if let Other::Opening { frame, .. } = self.other {
            self.frame = frame;
        }
        std::mem::swap(&mut self.a, b);
        self.swaps += 1;
        self.out.append(&mut self.held);
        // its video goes at once (the memory, the decoder)
        let _ = b.set_property("vid", "no");
        self.letting_go = Some(Instant::now());
        self.other = Other::Playing { since: Instant::now() };
        if self.now_secs <= 0.0 {
            b.ramp(Fade::Cut, OFF_S);
            if !self.in_middle {
                // (from its first sample, as it is)
                self.a.hold_gain(1.0);
                self.other = Other::Fading;
            }
        }
        if self.a.state.paused || b.state.paused {
            // paused meanwhile: nothing sounds, nothing to blend
            self.hush();
        }
    }

    /// The old sound ends here and now; the new one is at full.
    fn hush(&mut self) {
        self.a.hold_gain(1.0);
        if let Some(b) = self.b.as_mut() {
            b.hold_gain(0.0);
            let _ = b.command(&["stop"]);
        }
        self.other = Other::Idle;
    }

    /// Move a change along. True when the players changed places: the app's
    /// events (`poll`) are then the new file's.
    pub fn step(&mut self) -> bool {
        let before = self.swaps;
        let Some(b) = self.b.as_mut() else { return false };
        // (a hidden window is not drawn: its players let go here)
        if self.gl_ours && !matches!(self.other, Other::Opening { .. }) && self.letting_go.is_some_and(|t| t.elapsed() < LETTING_GO) {
            b.release_frames();
        }
        match &mut self.other {
            Other::Idle => {}
            Other::Playing { since } => {
                let late = since.elapsed() >= NO_SOUND;
                if self.a.listen() || self.a.failed || late {
                    if self.now_secs > 0.0 {
                        self.a.ramp(Fade::In, self.now_secs);
                        b.ramp(Fade::Out, self.now_secs);
                    } else {
                        // (the old one is down, or nearly)
                        self.a.ramp(Fade::In, OFF_IN_S);
                        if b.gain_now() > 0.0 && b.ramp_done() {
                            b.ramp(Fade::Cut, OFF_S);
                        }
                    }
                    self.other = Other::Fading;
                }
            }
            Other::Fading => {
                if b.ramp_done() {
                    self.other = Other::Idle;
                }
            }
            Other::Again { .. } => {
                if self.a.ramp_done()
                    && let Other::Again { path, start } = std::mem::replace(&mut self.other, Other::Idle)
                {
                    let _ = self.a.load(&path, start);
                    self.other = Other::Playing { since: Instant::now() };
                }
            }
            Other::Waiting { .. } => {
                if b.ramp_done()
                    && let Other::Waiting { path, start } = std::mem::replace(&mut self.other, Other::Idle)
                {
                    let _ = self.open_on_other(path, start);
                }
            }
            Other::Opening { plays, frame, .. } => {
                if b.restarted {
                    plays.get_or_insert_with(Instant::now);
                }
                let seen = *frame || plays.is_some_and(|t| t.elapsed() >= NO_FRAME);
                // (a file that cannot be opened comes on screen as it did)
                if seen || b.failed {
                    self.swap();
                }
            }
        }
        self.swaps != before
    }

    /// Once a refresh, GL context current, before anything is drawn: the
    /// second player's renderer. True when the players changed places.
    pub fn pump_gl(&mut self, get_proc_address: &dyn Fn(&CStr) -> *const c_void) -> bool {
        self.gl_ours = true;
        let swapped = self.pump(get_proc_address);
        self.gl_ours = !self.others_draw;
        swapped
    }

    /// Another window of ours is up (Settings): outside of `pump_gl` the GL
    /// context that is current may be its own, and what is freed then would
    /// be freed there.
    pub fn set_others_draw(&mut self, yes: bool) {
        self.others_draw = yes;
        if yes {
            self.gl_ours = false;
        }
    }

    /// The last file's video is closing: the window should be drawn.
    pub fn letting_go(&self) -> bool {
        self.letting_go.is_some_and(|t| t.elapsed() < LETTING_GO)
    }

    fn pump(&mut self, get_proc_address: &dyn Fn(&CStr) -> *const c_void) -> bool {
        if self.a.state.paused || self.a.state.path.is_empty() {
            self.quiet.get_or_insert_with(Instant::now);
        } else {
            self.quiet = None;
        }
        if self.a.restarted || self.quiet.is_some_and(|t| t.elapsed() >= QUIET) {
            self.prepare(get_proc_address);
        }
        let Some(b) = self.b.as_mut() else { return false };
        // (mpv's renderer does its own chores in here too)
        let ready = b.frame_ready();
        if let Other::Opening { frame, .. } = &mut self.other {
            *frame |= ready && b.loaded;
        }
        self.step()
    }

    // ---- the one on screen's own ----

    pub fn set_shader_cache(&mut self, dir: PathBuf) {
        self.both("shader-cache", move |e| e.set_shader_cache(dir.clone()));
    }

    pub fn shader_cache(&self) -> &Path {
        self.a.shader_cache()
    }

    pub fn chapters_rev(&self) -> u64 {
        // (two players count apart: a change of players is a change)
        self.a.chapters_rev() + (self.swaps << 32)
    }

    pub fn set_log_level(&mut self, level: &str) {
        let l = level.to_string();
        self.both("log", move |e| e.set_log_level(&l));
    }

    /// mpv's place in the sound heard, on screen's player.

    /// Blocking read (tests' reports); see `MpvEngine::get_f64`.
    pub fn get_f64(&self, name: &str) -> Option<f64> {
        self.a.get_f64(name)
    }

    pub fn load_script(&mut self, path: &Path) -> Result<()> {
        let r = self.a.load_script(path);
        let p = path.to_path_buf();
        let set: Setting = Box::new(move |e| {
            let _ = e.load_script(&p);
        });
        if let Some(b) = self.b.as_mut() {
            set(b);
        }
        self.settings.push((format!("script {}", path.display()), set));
        r
    }
}

/// A file whose sound no receiver decodes.
fn song(p: &Path) -> bool {
    let e = p.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
    ["flac", "mp3", "m4a", "aac", "ogg", "opus", "wav", "aif", "aiff", "ape", "wv", "wma", "dsf", "dff"].contains(&e.as_str())
}

impl VideoEngine for BlendEngine {
    fn describe(&self) -> String {
        self.a.describe()
    }

    fn set_wakeup(&mut self, wakeup: Wakeup) {
        self.wakeup = Some(wakeup.clone());
        self.a.set_wakeup(wakeup.clone());
        if let Some(b) = self.b.as_mut() {
            b.set_wakeup(wakeup);
        }
    }

    fn load(&mut self, path: &Path, start: Option<f64>) -> Result<()> {
        // a film's sound may go to the receiver as it is: the output has to
        // be free for it
        if self.in_turn(path) {
            match self.other {
                Other::Idle => {}
                Other::Fading | Other::Playing { .. } => self.hush(),
                // (what was on its way is not opened any more)
                _ => {
                    self.other = Other::Idle;
                    self.in_place();
                }
            }
            self.now_secs = self.next_secs.take().unwrap_or(self.secs);
            self.in_middle = start.is_some_and(|s| s > 0.0);
            return self.a.load(path, start);
        }
        self.now_secs = self.next_secs.take().unwrap_or(self.secs);
        self.in_middle = start.is_some_and(|s| s > 0.0);
        match self.other {
            // only the newest wish counts
            Other::Waiting { .. } => {
                self.other = Other::Waiting { path: path.into(), start };
                Ok(())
            }
            Other::Again { .. } => {
                self.other = Other::Again { path: path.into(), start };
                Ok(())
            }
            Other::Opening { .. } => self.open_on_other(path.into(), start),
            Other::Idle if self.blends() => self.open_on_other(path.into(), start),
            // the new file does not sound yet: the next one takes its place,
            // under the sound of the one before
            Other::Playing { .. } if !self.a.state.paused => {
                self.other = Other::Playing { since: Instant::now() };
                self.a.load(path, start)
            }
            Other::Fading if self.blends() && self.a.gain_now() < self.b.as_ref().map_or(0.0, |b| b.gain_now()) => {
                if let Some(b) = self.b.as_mut() {
                    // (where it is; its file stays open)
                    let g = b.gain_now();
                    b.hold_gain(g);
                }
                let g = self.a.gain_now();
                self.a.ramp(Fade::Away, hurry(g));
                self.other = Other::Again { path: path.into(), start };
                Ok(())
            }
            Other::Fading if self.blends() => {
                if let Some(b) = self.b.as_mut() {
                    b.ramp(Fade::Cut, hurry(b.gain_now()));
                }
                self.other = Other::Waiting { path: path.into(), start };
                Ok(())
            }
            _ => self.a.load(path, start),
        }
    }

    fn set_paused(&mut self, paused: bool) {
        self.a.set_paused(paused);
        let Some(b) = self.b.as_mut() else { return };
        match self.other {
            Other::Opening { .. } => b.set_paused(paused),
            // a pause does not blend
            Other::Fading | Other::Playing { .. } if paused => self.hush(),
            Other::Waiting { .. } | Other::Again { .. } if paused => self.in_place(),
            _ => {}
        }
    }

    fn set_loop(&mut self, part: Option<(f64, f64)>) {
        self.a.set_loop(part);
    }

    fn seek(&mut self, to: Seek, precision: SeekPrecision) {
        match (&self.other, self.b.as_mut()) {
            (Other::Opening { .. }, Some(b)) => b.seek(to, precision),
            _ => self.a.seek(to, precision),
        }
    }

    fn set_volume(&mut self, _percent: f64) {
        // mpv's own volume is the blend's; the app's is the gain
        debug_assert!(false, "the volume is set_gain's");
    }

    fn set_mute(&mut self, muted: bool) {
        self.both("mute", move |e| e.set_mute(muted));
    }

    fn set_speed(&mut self, speed: f64) {
        self.both("speed", move |e| e.set_speed(speed));
    }

    fn set_audio_path(&mut self, path: AudioPath) -> Result<()> {
        self.exclusive = path == AudioPath::BitPerfect;
        if self.exclusive {
            // (it sets these itself)
            self.settings.retain(|(k, _)| k != "speed" && k != "mute");
            // one sound only from here on
            if self.changing() {
                self.in_place();
            } else {
                // (a sound coming up ends at full, to the bit)
                self.hush();
            }
        }
        self.both("audio-path", move |e| {
            let _ = e.set_audio_path(path);
        });
        Ok(())
    }

    fn set_passthrough(&mut self, codecs: &str) {
        self.receiver = !codecs.is_empty();
        let codecs = codecs.to_string();
        self.both("audio-spdif", move |e| e.set_passthrough(&codecs));
    }

    fn set_gain(&mut self, gain: f64) {
        self.both("gain", move |e| e.set_gain(gain));
    }

    fn settle_gain(&mut self) {
        self.a.settle_gain();
        if let Some(b) = self.b.as_mut() {
            b.settle_gain();
        }
    }

    fn add_subtitle(&mut self, path: &Path) {
        self.a.add_subtitle(path);
    }

    fn set_subtitle(&mut self, id: Option<i64>) {
        self.both("sid", move |e| e.set_subtitle(id));
    }

    fn subtitle_of_this_file(&mut self, id: Option<i64>) {
        self.settings.retain(|(k, _)| k != "sid");
        self.a.subtitle_of_this_file(id);
        if let Some(b) = self.b.as_mut() {
            b.subtitle_afresh();
        }
    }

    fn set_sub_scale(&mut self, scale: f64) {
        self.both("sub-scale", move |e| e.set_sub_scale(scale));
    }

    fn set_sub_pos(&mut self, percent: f64) {
        self.both("sub-pos", move |e| e.set_sub_pos(percent));
    }

    fn set_sub_margin(&mut self, units: i64) {
        self.both("sub-margin-y", move |e| e.set_sub_margin(units));
    }

    fn set_smooth_motion(&mut self, on: bool, display_hz: f64, tscale: &str) {
        let t = tscale.to_string();
        self.both("smooth-motion", move |e| e.set_smooth_motion(on, display_hz, &t));
    }

    fn frame_step(&mut self, forward: bool) {
        self.a.frame_step(forward);
    }

    fn tracks(&self) -> Vec<Track> {
        self.a.tracks()
    }

    fn tracks_known(&self) -> bool {
        self.a.tracks_known()
    }

    fn pictures(&self) -> (bool, bool) {
        self.a.pictures()
    }

    fn cycle_track(&mut self, kind: TrackKind) -> Option<Track> {
        let t = self.a.cycle_track(kind);
        let (prop, id) = match kind {
            TrackKind::Video => return t, // the file's own
            TrackKind::Audio => ("aid", t.as_ref().map(|t| t.id)),
            TrackKind::Subtitle => ("sid", t.as_ref().map(|t| t.id)),
        };
        let value = id.map_or("no".to_string(), |i| i.to_string());
        self.both(prop, move |e| {
            let _ = e.set_property(prop, &value);
        });
        t
    }

    fn chapters(&self) -> Vec<Chapter> {
        self.a.chapters()
    }

    fn screenshot(&mut self, dir: &Path) -> Result<()> {
        self.a.screenshot(dir)
    }

    fn save_picture(&mut self, path: &Path) -> Result<()> {
        self.a.save_picture(path)
    }

    fn audio_devices(&self) -> Vec<(String, String)> {
        self.a.audio_devices()
    }

    fn audio_device(&self) -> String {
        self.a.audio_device()
    }

    fn set_audio_device(&mut self, id: &str) {
        let id = id.to_string();
        self.both("audio-device", move |e| e.set_audio_device(&id));
    }

    fn set_aspect(&mut self, aspect: Option<f64>) {
        self.both("aspect", move |e| e.set_aspect(aspect));
    }

    fn set_zoom(&mut self, log2: f64) {
        self.both("zoom", move |e| e.set_zoom(log2));
    }

    fn set_rotation(&mut self, degrees: i32) {
        self.both("rotation", move |e| e.set_rotation(degrees));
    }

    fn set_deband(&mut self, params: Option<Deband>) {
        self.both("deband", move |e| e.set_deband(params));
    }

    fn set_deblock(&mut self, deblock: Option<Deblock>) -> String {
        let said = self.a.set_deblock(deblock);
        if let Some(b) = self.b.as_mut() {
            b.set_deblock(deblock);
        }
        self.settings.retain(|(k, _)| k != "deblock");
        self.settings.push((
            "deblock".into(),
            Box::new(move |e| {
                e.set_deblock(deblock);
            }),
        ));
        said
    }

    fn set_comb(&mut self, path: &Path, plan: crate::CombPlan) {
        if let Some(b) = self.b.as_mut() {
            b.set_comb(path, plan.clone());
        }
        self.a.set_comb(path, plan);
    }

    fn comb(&self) -> crate::Comb {
        self.a.comb()
    }

    fn set_scaler(&mut self, name: &str) {
        let n = name.to_string();
        self.both("scaler", move |e| e.set_scaler(&n));
    }

    fn set_screen_profile(&mut self, profile: Option<&Path>, keep: &Path) {
        let (p, k) = (profile.map(Path::to_path_buf), keep.to_path_buf());
        self.both("screen profile", move |e| e.set_screen_profile(p.as_deref(), &k));
    }

    fn set_simple_scaling(&mut self, on: bool) {
        self.both("simple scaling", move |e| e.set_simple_scaling(on));
    }

    fn set_shader_chain(&mut self, shaders: &[PathBuf]) -> Result<()> {
        let r = self.a.set_shader_chain(shaders);
        let list = shaders.to_vec();
        let set: Setting = Box::new(move |e| {
            let _ = e.set_shader_chain(&list);
        });
        if let Some(b) = self.b.as_mut() {
            set(b);
        }
        self.settings.retain(|(k, _)| k != "shaders");
        self.settings.push(("shaders".into(), set));
        r
    }

    fn expert_option(&mut self, key: &str, value: &str) -> Result<()> {
        let (k, v) = (key.to_string(), value.to_string());
        self.both(key, move |e| {
            let _ = e.expert_option(&k, &v);
        });
        Ok(())
    }

    fn poll(&mut self) -> Vec<EngineEvent> {
        let mut ev = self.a.poll();
        if let Some(b) = self.b.as_mut() {
            let mut theirs = b.poll();
            if matches!(self.other, Other::Opening { .. }) {
                self.held.append(&mut theirs);
            }
        }
        self.step();
        ev.append(&mut self.out);
        ev
    }

    fn state(&self) -> &PlaybackState {
        self.a.state()
    }

    fn pass_timings(&self) -> Option<FrameTimings> {
        self.a.pass_timings()
    }

    fn clock_us(&self) -> i64 {
        self.a.clock_us()
    }

    fn take_frame_times(&mut self) -> Vec<f64> {
        self.a.take_frame_times()
    }

    /// The player on screen's sound, and the other's while it is still heard
    /// (a blend: both songs feed the visualizer). Each comes with its own
    /// file: during a change the one on screen is still the song before.
    fn heard_sounds(&self) -> Vec<HeardSound> {
        let mut out = self.a.heard_sounds();
        if matches!(self.other, Other::Playing { .. } | Other::Fading | Other::Waiting { .. } | Other::Again { .. })
            && let Some(b) = self.b.as_ref()
            && b.gain_now() > 1e-4
            && !b.state.paused
        {
            out.extend(b.heard_sounds());
        }
        out
    }

    fn set_video_lookahead(&mut self, seconds: f64) {
        self.both("lookahead", move |e| e.set_video_lookahead(seconds));
    }

    fn set_audio_delay(&mut self, seconds: f64) {
        self.both("audio-delay", move |e| e.set_audio_delay(seconds));
    }

    fn set_sub_delay(&mut self, seconds: f64) {
        self.both("sub-delay", move |e| e.set_sub_delay(seconds));
    }

    fn attach_gl(&mut self, get_proc_address: &dyn Fn(&CStr) -> *const c_void, display: NativeDisplay) -> Result<()> {
        self.display = display;
        self.a.attach_gl(get_proc_address, display)
    }

    fn frame_ready(&mut self) -> bool {
        self.a.frame_ready() | std::mem::take(&mut self.frame)
    }

    fn next_frame_timing(&mut self) -> FrameTiming {
        self.a.next_frame_timing()
    }

    fn render(&mut self, target: RenderTarget) -> Result<()> {
        self.a.render(target)
    }

    fn report_swap(&mut self) {
        self.a.report_swap();
    }

    fn detach_gl(&mut self) {
        // (a second player without its renderer would come up black: the
        // next change makes another)
        self.drop_second();
        self.a.detach_gl();
    }
}

// ---- when a file is heard ----

/// The mark of `listen`'s question.
pub(super) const HEARD: u64 = u64::MAX;
/// A file whose sound is not heard this long after mpv plays it: never mind.
const HEARD_LATE: Duration = Duration::from_millis(400);

/// mpv says a file plays at its first picture; its sound starts later (some
/// 80 ms: it waits for the pictures the motion engine holds back). Until
/// then mpv has no place in the sound to tell.
#[derive(Default)]
pub(super) struct Heard {
    asked: bool,
    since: Option<Instant>,
    yes: bool,
}

impl Heard {
    pub(super) fn told(&mut self, yes: bool) {
        self.asked = false;
        self.yes |= yes;
    }
}

impl MpvEngine {
    /// Whether the file is heard by now (asks mpv, without waiting).
    fn listen(&mut self) -> bool {
        if !self.restarted {
            return false;
        }
        let since = *self.heard.since.get_or_insert_with(Instant::now);
        if !self.heard.yes && !self.heard.asked {
            if !self.tracks().iter().any(|t| t.kind == TrackKind::Audio && t.selected) {
                self.heard.yes = true;
                return true;
            }
            self.heard.asked = true;
            unsafe { ffi::mpv_get_property_async(self.handle, HEARD, cstr("audio-pts").as_ptr(), ffi::MPV_FORMAT_DOUBLE) };
        }
        self.heard.yes || since.elapsed() >= HEARD_LATE
    }
}

// ---- one player's loudness over time ----

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Fade {
    In,
    /// Down, and its file closes.
    Out,
    /// Down with nothing in its place (no curve, the smallest steps), and
    /// its file closes; or stays open.
    Cut,
    Away,
}

/// Equal power: In's and Out's squares always add up to 1.
fn gain_at(fade: Fade, x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    match fade {
        Fade::In => (x * std::f64::consts::FRAC_PI_2).sin(),
        Fade::Out => (x * std::f64::consts::FRAC_PI_2).cos(),
        Fade::Cut | Fade::Away => 1.0 - x,
    }
}

/// A player's gain on its way up or down, on a thread of its own: smooth
/// whatever the UI is doing. mpv applies it once per buffer the sound server
/// asks for (its own volume, after the buffered sound: at once).
pub(super) struct Ramp {
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    gain: Arc<AtomicU64>,
    thread: Option<std::thread::JoinHandle<()>>,
}

struct Handle(*mut ffi::mpv_handle);
// mpv's handle may be used from any thread
unsafe impl Send for Handle {}

fn set_gain_now(h: *mut ffi::mpv_handle, gain: f64) {
    // mpv's volume is cubic
    let v = cstr(&format!("{:.4}", 100.0 * gain.clamp(0.0, 1.0).cbrt()));
    let mut p: *const c_char = v.as_ptr();
    unsafe {
        ffi::mpv_set_property_async(h, 0, cstr("volume").as_ptr(), ffi::MPV_FORMAT_STRING, &mut p as *mut *const c_char as *mut c_void);
    }
}

impl MpvEngine {
    /// Let go of the last file's frames (its decoder's memory hangs on
    /// them): mpv's renderer does so in a render call, drawn or not.
    fn release_frames(&mut self) {
        if self.render.is_null() {
            return;
        }
        let (mut yes, mut no): (i32, i32) = (1, 0);
        let mut params = [
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_SKIP_RENDERING, data: &mut yes as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, data: &mut no as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_INVALID, data: ptr::null_mut() },
        ];
        unsafe { ffi::mpv_render_context_render(self.render, params.as_mut_ptr()) };
        // (mpv waits up to 0.2 s for a frame of it to be drawn and shown
        // before it closes the video, and its sound runs dry)
        self.report_swap();
    }

    pub(super) fn gain_now(&self) -> f64 {
        self.ramp.as_ref().map_or(self.held_gain, |r| f64::from_bits(r.gain.load(Ordering::Acquire)))
    }

    fn end_ramp(&mut self) {
        self.held_gain = self.gain_now();
        // (dropping it stops and joins its thread)
        self.ramp = None;
    }

    /// The gain, now.
    fn hold_gain(&mut self, gain: f64) {
        self.end_ramp();
        self.held_gain = gain;
        set_gain_now(self.handle, gain);
    }

    /// Nothing is fading.
    fn ramp_done(&self) -> bool {
        self.ramp.as_ref().is_none_or(|r| r.done.load(Ordering::Acquire))
    }

    /// The sound comes up, or goes down and the file is closed. From the
    /// gain it has.
    fn ramp(&mut self, fade: Fade, secs: f64) {
        self.end_ramp();
        let from = self.held_gain;
        let (stop, done, gain) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(from.to_bits())),
        );
        let h = Handle(self.handle);
        let (s, d, g) = (stop.clone(), done.clone(), gain.clone());
        let body = move || {
            let h = h;
            let t0 = Instant::now();
            loop {
                if s.load(Ordering::Acquire) {
                    return;
                }
                let x = t0.elapsed().as_secs_f64() / secs.max(0.001);
                let k = gain_at(fade, x);
                let now = match fade {
                    Fade::In => from + (1.0 - from) * k,
                    _ => from * k,
                };
                g.store(now.to_bits(), Ordering::Release);
                set_gain_now(h.0, now);
                if x >= 1.0 {
                    break;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            if fade != Fade::In && from > 0.02 {
                // the last buffer asked for at a gain above 0 plays out
                for _ in 0..5 {
                    std::thread::sleep(Duration::from_millis(5));
                    if s.load(Ordering::Acquire) {
                        return;
                    }
                }
            }
            if matches!(fade, Fade::Out | Fade::Cut) {
                let cmd = cstr("stop");
                let mut args = [cmd.as_ptr(), ptr::null()];
                unsafe { ffi::mpv_command_async(h.0, 0, args.as_mut_ptr()) };
            }
            d.store(true, Ordering::Release);
        };
        let thread = std::thread::Builder::new().name("ah-fade".into()).spawn(body).ok();
        if thread.is_none() {
            done.store(true, Ordering::Release);
        }
        self.ramp = Some(Ramp { stop, done, gain, thread });
    }
}

impl Drop for Ramp {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_gains_always_add_up_to_one_power() {
        for i in 0..=100 {
            let x = i as f64 / 100.0;
            let p = gain_at(Fade::In, x).powi(2) + gain_at(Fade::Out, x).powi(2);
            assert!((p - 1.0).abs() < 1e-9, "{x}: {p}");
        }
        assert_eq!(gain_at(Fade::In, 0.0), 0.0);
        assert!(gain_at(Fade::Out, 1.0) < 1e-9);
    }
}
