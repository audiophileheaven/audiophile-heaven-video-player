// SPDX-License-Identifier: GPL-3.0-or-later
//! `VideoEngine` on libmpv: decoding, A/V sync and audio stay in mpv; the
//! picture is drawn through the render API into an OpenGL FBO we own.
//!
//! Threading rule (libmpv render.h, "Threading"): the thread that renders
//! must never wait for the mpv core. Our UI thread is also the render
//! thread, so every command and property write here is asynchronous
//! (`mpv_command_async`, `mpv_set_property_async`) and every value we read
//! comes from observed properties. A synchronous call while mpv's video
//! output waits for a render makes both sides wait until mpv gives up after
//! 200 ms ("mpv_render_context_render() not being called or stuck"): that was
//! 400-600 ms per file change in 0.2.

mod blend;
mod comb;
mod dialect;
mod dolby;
mod dolby_still;
mod ffi;
pub mod reader;

pub use dolby::needs_own_colours;
pub use dolby_still::{Still, still};
pub use blend::BlendEngine;

use dialect::Dialect;
use std::ffi::{CStr, CString, c_char, c_void};
use std::path::{Path, PathBuf};
use std::ptr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::{
    AudioPath, AudioStream, Chapter, Deband, Deblock, EngineError, EngineEvent, FrameTimings, HeardSound, NativeDisplay, PassTiming,
    PlaybackState, RenderTarget, Result, Seek, SeekPrecision, Track, TrackKind, VideoEngine, Wakeup,
};

// Observed property ids.
const P_TIME: u64 = 1;
const P_DURATION: u64 = 2;
const P_PAUSE: u64 = 3;
const P_TITLE: u64 = 4;
const P_HWDEC: u64 = 5;
const P_CODEC: u64 = 6;
const P_EOF: u64 = 7;
const P_FPS: u64 = 8;
const P_PIXFMT: u64 = 9;
const P_W: u64 = 10;
const P_H: u64 = 11;
const P_VOLUME: u64 = 12;
const P_MUTE: u64 = 13;
const P_SPEED: u64 = 14;
const P_SEEKING: u64 = 15;
const P_PATH: u64 = 16;
const P_ACODEC: u64 = 17;
const P_AFMT: u64 = 18;
const P_ARATE: u64 = 19;
const P_ACH: u64 = 30;
const P_AOFMT: u64 = 20;
const P_AORATE: u64 = 21;
const P_AO: u64 = 22;
const P_TRACKS: u64 = 23;
const P_CHAPTERS: u64 = 24;
const P_ADEVS: u64 = 25;
const P_ADEV: u64 = 26;
const P_DROPS: u64 = 27;
const P_HWDEC_OPT: u64 = 28;
const P_AMETER: u64 = 29;
const P_AVSYNC: u64 = 31;
const P_ASPECT: u64 = 32;
const P_ROTATE: u64 = 33;
const P_ARTIST: u64 = 34;
const P_ALBUM: u64 = 35;
const P_IDLE: u64 = 36;
const P_GAMMA: u64 = 37;

/// Limiter ceilings (linear): 0 dBFS at or below unity gain (it only
/// catches decoder overs then), -1 dBFS above unity (1 dB margin for
/// inter-sample peaks, since alimiter reads sample peaks).
const CEIL_UNITY: f64 = 1.0;
const CEIL_BOOST: f64 = 0.891_250_938_133_745_6;

/// The precision chain (labels: ahvol, ahmeter, ahlim).
fn precision_chain(gain: f64) -> String {
    let ceil = if gain > 1.0 { CEIL_BOOST } else { CEIL_UNITY };
    format!(
        "@ahvol:lavfi=[volume=volume={gain:.9}:precision=double],\
         @ahmeter:lavfi=[astats=metadata=1:reset=12:measure_perchannel=none:measure_overall=Peak_level],\
         @ahlim:lavfi=[alimiter=limit={ceil:.9}:level=false:latency=true:attack=5:release=60],\
         @ahfmt:lavfi=[aformat=sample_fmts=flt]"
    )
}

// `ask_heard`'s three questions (request ids count up from 1; HEARD is the top).
const ASK_PATH: u64 = u64::MAX - 1;
const ASK_STREAM: u64 = u64::MAX - 2;
const ASK_DEMUX: u64 = u64::MAX - 3;
const ASK_PTS: u64 = u64::MAX - 4;
/// The loaded file's track list, asked for at its FILE_LOADED.
const ASK_TRACKS: u64 = u64::MAX - 5;
/// Its gamma, asked for when its first picture is there (`Kind`).
const ASK_KIND: u64 = u64::MAX - 6;
/// Only the wake that its answer brings is wanted: to look again.
const ASK_AGAIN: u64 = u64::MAX - 7;

/// How far a new file's kind (ordinary, HDR) is known and set: its first
/// picture is held back until then.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    /// The file has begun, no picture of it yet.
    New,
    /// The first is there, and mpv is asked.
    Asked,
    /// mpv is setting what depends on it (that request's reply).
    Setting(u64),
    /// The picture that was ready is no film's: let go, then as `New`.
    NotYet,
    Known,
}

/// Longer than this no picture is held back (mpv does not wait meanwhile, it
/// has been told that the picture was shown).
const HOLD_MAX: Duration = Duration::from_millis(400);
/// A picture that is seen longer than this stands: the slowest films change
/// theirs after 42 ms.
const STANDS: Duration = Duration::from_millis(70);
/// So long its answer is waited for on the spot.
const ANSWER: Duration = Duration::from_millis(4);

/// `ask_heard`'s question in flight (since when) and its answers.
#[derive(Default)]
struct Asks {
    since: std::cell::Cell<Option<Instant>>,
    path: std::cell::RefCell<Option<PathBuf>>,
    track: std::cell::RefCell<Option<String>>,
    demuxer: std::cell::RefCell<Option<String>>,
    last: std::cell::RefCell<Option<(PathBuf, AudioStream, f64, Instant)>>,
}

/// When an answer is true of: halfway between the question and its answer
/// read (mpv answers at once, but we read it only at the next wakeup).
fn reply_moment(asked: Instant, answered: Instant) -> Instant {
    asked + answered.saturating_duration_since(asked) / 2
}

/// A place heard `age` seconds ago, carried forward to now: as it plays,
/// held while paused or at its end. Playing, an answer older than a second
/// is no longer trusted (a seek may have come between).
fn carried(pts: f64, age: f64, still: bool, speed: f64) -> Option<f64> {
    if still {
        return Some(pts);
    }
    (age <= 1.0).then(|| pts + age * speed.max(0.0))
}

/// A C string from mpv as a path, its bytes as they are.
unsafe fn c_path(s: *const c_char) -> PathBuf {
    let b = unsafe { CStr::from_ptr(s) }.to_bytes();
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        PathBuf::from(std::ffi::OsString::from_vec(b.to_vec()))
    }
    #[cfg(not(unix))]
    {
        PathBuf::from(String::from_utf8_lossy(b).into_owned())
    }
}

/// Values read through observation (never with a blocking get).
#[derive(Default)]
struct Cached {
    version: String,
    tracks: String,
    chapters: String,
    chapters_rev: u64,
    audio_devices: String,
    audio_device: String,
    hwdec: String,
}

pub struct MpvEngine {
    handle: *mut ffi::mpv_handle,
    render: *mut ffi::mpv_render_context,
    // Boxed so its address is stable; mpv holds a raw pointer to it.
    wakeup: Option<Box<Wakeup>>,
    state: PlaybackState,
    shader_cache: PathBuf,
    cached: Cached,
    /// precision path: the gain now, the gain written into the `af` option
    /// (mpv rebuilds lavfi graphs from that text on every seek and file, so
    /// runtime commands alone are lost), whether the chain is installed
    gain: f64,
    af_gain: f64,
    precision_on: bool,
    /// pass on every log line (diagnostics), not only the decoder's
    all_logs: bool,
    /// async requests in flight: id -> what it was (for error messages)
    requests: std::cell::RefCell<std::collections::HashMap<u64, String>>,
    next_request: std::cell::Cell<u64>,
    /// Each new time-pos, in the order mpv queued the frames (NaN marks a
    /// seek or a new file): the media time of every frame the renderer
    /// will hand over, for our motion engine.
    frame_times: std::collections::VecDeque<f64>,
    /// The last file asked for: its request, whether mpv has begun with it
    /// (what comes before that is the file before's), and how far it is.
    load_request: u64,
    load_begun: bool,
    loaded: bool,
    /// The loaded file's track list has come (`tracks_known`): asked for at
    /// its FILE_LOADED, so it is complete (a cover.jpg beside the song
    /// included) and never the file before's.
    tracks_asked: bool,
    tracks_known: bool,
    /// `pictures`, from the list's last change.
    pictures: (bool, bool),
    restarted: bool,
    /// mpv began with the newest file; and it told a time of it. ("Restarted"
    /// is said even of a song that has no sound output and never plays.)
    begun: bool,
    played: bool,
    /// The file's gamma, as mpv names it; a screen's profile is in use; and
    /// whether the picture is made up for what that does (`keep_brightness`).
    gamma: String,
    kind: Kind,
    /// A new file's picture is there, held back until `kind` is known: when
    /// it is due.
    held: Option<crate::FrameTiming>,
    held_since: Option<Instant>,
    heard_early: Vec<EngineEvent>,
    profiled: bool,
    made_up: bool,
    failed: bool,
    /// When the file's sound is really heard (blend.rs, `listen`).
    heard: blend::Heard,
    /// The sound heard, for the visualizers (`ask_heard`).
    asks: Asks,
    /// The blend's gain (blend.rs): fading, or where it rests.
    ramp: Option<blend::Ramp>,
    held_gain: f64,
    /// mpv's audio-delay is both of these: the picture's lookahead (the
    /// ring holds each frame that long) and the listener's own delay
    lookahead: f64,
    user_audio_delay: f64,
    dialect: Dialect,
    simple_scaling: bool,
    looped: bool,
    /// the subtitle track was chosen for this file alone
    sub_for_now: bool,
    /// Comb lines (comb.rs): what is known of files, the file of this
    /// player, what is done with it, its own frames a second; and whether the
    /// filters were ever used (then every file says what it needs).
    combs: std::collections::HashMap<PathBuf, crate::CombPlan>,
    path: PathBuf,
    comb_now: crate::Comb,
    comb_used: bool,
    /// they were put in while the film played on (`filters`)
    comb_plays: bool,
    /// The filters as they were last given to mpv.
    comb_set: String,
    /// The one that smooths coarse blocks, if it is on.
    deblock: String,
    /// Dolby Vision in colours of its own (dolby.rs): what the hook found at
    /// the last opening; and this file's filters for it.
    dolby_found: Arc<dolby::Shared>,
    dolby: String,
    dolby_block: Option<dolby::Block>,
    dolby_clock: dolby::Clock,
    /// a jump has landed, its time is not told yet; its picture had the numbers
    /// of another frame and is drawn once more
    dolby_landed: bool,
    dolby_again: bool,
    dolby_once_more: bool,
    /// when its newest picture was drawn, until that has been looked at once more
    dolby_drawn: Option<Instant>,
    /// the film before this file had such colours; a picture was not drawn for
    /// that (`last_films_picture`)
    dolby_last: bool,
    dolby_owed: bool,
    /// the shaders of the picture choice, and when they were set
    chain: (Vec<PathBuf>, Option<Instant>),
    /// when the frame that is drawn next is due, and whether it is a new one
    /// (`next_frame_timing`)
    due: Option<(crate::FrameTiming, bool)>,
    /// a new frame was taken from mpv and not drawn yet (`hold`)
    undrawn: bool,
    /// the screenshot mpv has not answered for yet, and its name's pattern
    shot: Option<u64>,
    shot_name: String,
    file_fps: f64,
    /// how HDR is brought to an SDR screen (mpv's `tone-mapping`) now; None:
    /// given from outside
    curve: Option<&'static str>,
}

// The mpv handle is thread-safe; the render context is only touched on the
// UI thread (enforced by &mut self and the GL context being current).
unsafe impl Send for MpvEngine {}

fn cstr(s: &str) -> CString {
    CString::new(s).unwrap_or_else(|_| CString::new(s.replace('\0', "")).unwrap())
}

fn check(code: i32, what: &str) -> Result<()> {
    if code >= 0 {
        Ok(())
    } else {
        let msg = unsafe { CStr::from_ptr(ffi::mpv_error_string(code)) }.to_string_lossy();
        Err(EngineError(format!("{what}: {msg}")))
    }
}

unsafe extern "C" fn on_wakeup(d: *mut c_void) {
    let w = unsafe { &*(d as *const Wakeup) };
    w();
}

unsafe extern "C" fn get_proc_trampoline(ctx: *mut c_void, name: *const c_char) -> *mut c_void {
    let f = unsafe { &*(ctx as *const &dyn Fn(&CStr) -> *const c_void) };
    f(unsafe { CStr::from_ptr(name) }) as *mut c_void
}

impl MpvEngine {
    /// Create and initialise mpv. `options` are set before initialisation
    /// (pre-init options such as `hwdec`, `vo`, `log-file`).
    pub fn new(options: &[(&str, &str)]) -> Result<Self> {
        let handle = unsafe { ffi::mpv_create() };
        if handle.is_null() {
            return Err(EngineError("mpv_create failed".into()));
        }
        let mut engine = Self {
            handle,
            dialect: Dialect::of(|_, _| true),
            simple_scaling: false,
            looped: false,
            sub_for_now: false,
            combs: Default::default(),
            path: PathBuf::new(),
            comb_now: crate::Comb::Whole,
            comb_used: false,
            comb_plays: false,
            comb_set: String::new(),
            deblock: String::new(),
            dolby_found: Default::default(),
            dolby: String::new(),
            dolby_block: None,
            dolby_clock: Default::default(),
            dolby_landed: false,
            dolby_again: false,
            dolby_once_more: false,
            dolby_drawn: None,
            dolby_last: false,
            dolby_owed: false,
            chain: (Vec::new(), None),
            due: None,
            undrawn: false,
            shot: None,
            shot_name: String::new(),
            file_fps: 0.0,
            curve: (!options.iter().any(|o| o.0 == "tone-mapping")).then_some("auto"),
            render: ptr::null_mut(),
            wakeup: None,
            state: PlaybackState::default(),
            shader_cache: default_shader_cache(),
            cached: Cached::default(),
            gain: 1.0,
            af_gain: 1.0,
            precision_on: false,
            all_logs: false,
            requests: Default::default(),
            next_request: std::cell::Cell::new(1),
            frame_times: std::collections::VecDeque::new(),
            load_request: 0,
            load_begun: true,
            loaded: false,
            tracks_asked: false,
            tracks_known: false,
            pictures: (false, false),
            restarted: false,
            begun: false,
            played: false,
            gamma: String::new(),
            kind: Kind::Known,
            held: None,
            held_since: None,
            heard_early: Vec::new(),
            profiled: false,
            made_up: false,
            failed: false,
            ramp: None,
            held_gain: 1.0,
            lookahead: 0.0,
            user_audio_delay: 0.0,
            heard: Default::default(),
            asks: Default::default(),
        };
        // Our defaults: the render API, no mpv UI, no auto-loaded scripts we
        // do not use (each Lua script costs start time and memory).
        let defaults: &[(&str, &str)] = &[
            ("vo", "libmpv"),
            ("hwdec", "auto-safe"),
            ("terminal", "no"),
            ("osc", "no"),
            ("input-default-bindings", "no"),
            ("input-vo-keyboard", "no"),
            ("load-stats-overlay", "no"),
            ("load-console", "no"),
            ("load-auto-profiles", "no"),
            ("load-select", "no"),
            ("load-positioning", "no"),
            ("load-commands", "no"),
            ("load-context-menu", "no"),
            ("ytdl", "no"),
            ("keep-open", "yes"),
            ("idle", "yes"),
        ];
        let set = |k: &str, v: &str| unsafe { ffi::mpv_set_option_string(handle, cstr(k).as_ptr(), cstr(v).as_ptr()) };
        engine.dialect = Dialect::of(|k, v| set(k, v) >= 0);
        for (k, v) in defaults.iter().chain(engine.dialect.defaults()) {
            // (one an older mpv does not have is no loss)
            set(k, v);
        }
        for (k, v) in options {
            for (k, v) in engine.dialect.say(k, v) {
                // an option it does not take is said and passed over: a
                // player that looks a little different is better than none
                if let Err(e) = check(set(&k, &v), &format!("option {k}={v}")) {
                    eprintln!("ah-video: mpv: {e}");
                }
            }
        }
        check(unsafe { ffi::mpv_initialize(handle) }, "mpv_initialize")?;
        engine.dolby_found = dolby::listen(handle);
        engine.dialect.lists = engine.get_string("option-info/hwdec/type").is_some_and(|t| t == "String list");
        unsafe {
            // "v" so the decoder's reasons reach us (why hardware decoding
            // fell back); poll() passes on only the decoder's v lines
            ffi::mpv_request_log_messages(handle, cstr("v").as_ptr());
            let obs = |id, name: &str, fmt| ffi::mpv_observe_property(handle, id, cstr(name).as_ptr(), fmt);
            obs(P_TIME, "time-pos", ffi::MPV_FORMAT_DOUBLE);
            obs(P_DURATION, "duration", ffi::MPV_FORMAT_DOUBLE);
            obs(P_PAUSE, "pause", ffi::MPV_FORMAT_FLAG);
            obs(P_TITLE, "media-title", ffi::MPV_FORMAT_STRING);
            obs(P_HWDEC, "hwdec-current", ffi::MPV_FORMAT_STRING);
            obs(P_CODEC, "video-format", ffi::MPV_FORMAT_STRING);
            obs(P_EOF, "eof-reached", ffi::MPV_FORMAT_FLAG);
            obs(P_IDLE, "core-idle", ffi::MPV_FORMAT_FLAG);
            obs(P_FPS, "container-fps", ffi::MPV_FORMAT_DOUBLE);
            obs(P_PIXFMT, "video-params/hw-pixelformat", ffi::MPV_FORMAT_STRING);
            // (not `video-dec-params`: VP9 in WebM names its HDR in the
            // container only, and there that is still "auto")
            obs(P_GAMMA, "video-params/gamma", ffi::MPV_FORMAT_STRING);
            obs(P_W, "video-params/w", ffi::MPV_FORMAT_INT64);
            obs(P_H, "video-params/h", ffi::MPV_FORMAT_INT64);
            obs(P_ASPECT, "video-params/aspect", ffi::MPV_FORMAT_DOUBLE);
            obs(P_ROTATE, "video-params/rotate", ffi::MPV_FORMAT_INT64);
            obs(P_VOLUME, "volume", ffi::MPV_FORMAT_DOUBLE);
            obs(P_MUTE, "mute", ffi::MPV_FORMAT_FLAG);
            obs(P_SPEED, "speed", ffi::MPV_FORMAT_DOUBLE);
            obs(P_SEEKING, "seeking", ffi::MPV_FORMAT_FLAG);
            obs(P_PATH, "path", ffi::MPV_FORMAT_STRING);
            obs(P_ACODEC, "audio-codec-name", ffi::MPV_FORMAT_STRING);
            obs(P_AFMT, "audio-params/format", ffi::MPV_FORMAT_STRING);
            obs(P_ARATE, "audio-params/samplerate", ffi::MPV_FORMAT_INT64);
            obs(P_ACH, "audio-params/channel-count", ffi::MPV_FORMAT_INT64);
            obs(P_AOFMT, "audio-out-params/format", ffi::MPV_FORMAT_STRING);
            obs(P_AORATE, "audio-out-params/samplerate", ffi::MPV_FORMAT_INT64);
            obs(P_AO, "current-ao", ffi::MPV_FORMAT_STRING);
            obs(P_TRACKS, "track-list", ffi::MPV_FORMAT_STRING);
            obs(P_CHAPTERS, "chapter-list", ffi::MPV_FORMAT_STRING);
            obs(P_ADEVS, "audio-device-list", ffi::MPV_FORMAT_STRING);
            obs(P_ADEV, "audio-device", ffi::MPV_FORMAT_STRING);
            obs(P_DROPS, "frame-drop-count", ffi::MPV_FORMAT_INT64);
            obs(P_AVSYNC, "avsync", ffi::MPV_FORMAT_DOUBLE);
            // (tag names are matched without regard to case)
            obs(P_ARTIST, "metadata/by-key/artist", ffi::MPV_FORMAT_STRING);
            obs(P_ALBUM, "metadata/by-key/album", ffi::MPV_FORMAT_STRING);
            obs(P_HWDEC_OPT, "hwdec", ffi::MPV_FORMAT_STRING);
            obs(P_AMETER, "af-metadata/ahmeter", ffi::MPV_FORMAT_STRING);
        }
        engine.state = PlaybackState::default();
        // read once, before any render context exists (blocking is fine here)
        engine.cached.version = engine.get_string("mpv-version").unwrap_or_default();
        Ok(engine)
    }

    fn request(&self, what: impl FnOnce() -> String) -> u64 {
        let id = self.next_request.get();
        self.next_request.set(id + 1);
        let mut r = self.requests.borrow_mut();
        // replies always come; the bound only guards against a stuck core
        if r.len() < 4096 {
            r.insert(id, what());
        }
        id
    }

    /// A command whose reply is not checked: mpv's af-command reports an
    /// error when any filter in the lavfi graph (mpv's own format filters)
    /// does not know the command, even though the target applied it.
    fn quiet_command(&self, args: &[&str]) {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(ptr::null());
        unsafe { ffi::mpv_command_async(self.handle, 0, ptrs.as_mut_ptr()) };
    }

    /// Queue a command; it runs in order with every other request.
    fn command(&self, args: &[&str]) -> Result<()> {
        let owned: Vec<CString> = args.iter().map(|a| cstr(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(ptr::null());
        let id = self.request(|| format!("command {}", args.join(" ")));
        check(
            unsafe { ffi::mpv_command_async(self.handle, id, ptrs.as_mut_ptr()) },
            &format!("command {}", args.join(" ")),
        )
    }

    /// mpv's events, the first of them waited for so long (seconds), after
    /// those heard while a new film's first picture was held.
    fn listen_for(&mut self, first: f64) -> Vec<EngineEvent> {
        let mut out = std::mem::take(&mut self.heard_early);
        let mut wait = first;
        loop {
            let ev = unsafe { &*ffi::mpv_wait_event(self.handle, std::mem::take(&mut wait)) };
            match ev.event_id {
                ffi::MPV_EVENT_NONE => break,
                ffi::MPV_EVENT_SHUTDOWN => {
                    out.push(EngineEvent::Shutdown);
                    break;
                }
                ffi::MPV_EVENT_PROPERTY_CHANGE => {
                    let p = unsafe { &*(ev.data as *const ffi::mpv_event_property) };
                    self.apply_property(ev.reply_userdata, p);
                }
                // (the file before's, still in the queue)
                ffi::MPV_EVENT_START_FILE => {
                    self.begun = self.load_begun;
                    self.kind = Kind::New;
                }
                ffi::MPV_EVENT_FILE_LOADED | ffi::MPV_EVENT_PLAYBACK_RESTART | ffi::MPV_EVENT_END_FILE if !self.load_begun => {}
                ffi::MPV_EVENT_FILE_LOADED => {
                    self.loaded = true;
                    let found = self.dolby_found.get();
                    (self.state.video.dolby, self.dolby) = (found.dolby, found.vf.clone());
                    drop(found);
                    // (a picture choice made while the file was opening may have
                    // reached mpv after the film's own shader: once more)
                    if self.state.video.dolby.is_some_and(|d| d.own_colours) && self.chain.1.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
                        let _ = self.set_shader_chain(&self.chain.0.clone());
                        self.chain.1 = None;
                    }
                    // the whole list as it stands now (an observed change may
                    // come later than this event, or show the list half made)
                    self.tracks_asked = true;
                    unsafe { ffi::mpv_get_property_async(self.handle, ASK_TRACKS, c"track-list".as_ptr(), ffi::MPV_FORMAT_STRING) };
                    self.frame_times.push_back(f64::NAN);
                    out.push(EngineEvent::FileLoaded)
                }
                ffi::MPV_EVENT_COMMAND_REPLY | ffi::MPV_EVENT_SET_PROPERTY_REPLY => {
                    let what = self.requests.borrow_mut().remove(&ev.reply_userdata);
                    if matches!(self.kind, Kind::Setting(id) if id == ev.reply_userdata) {
                        self.kind = Kind::Known;
                    }
                    if !self.load_begun && ev.reply_userdata == self.load_request {
                        self.load_begun = true;
                        self.failed = ev.error < 0;
                    }
                    // (mpv does not write over a picture: there is one of this
                    // very second already. Once more, with a number)
                    let shot = self.shot.take_if(|id| *id == ev.reply_userdata).is_some();
                    if shot && ev.error < 0 && !self.shot_name.is_empty() {
                        let name = format!("{} (%01n)", self.shot_name);
                        if self.set_property("screenshot-template", &name).and_then(|_| self.command(&["screenshot", "subtitles"])).is_ok() {
                            continue;
                        }
                    }
                    if ev.error < 0 && ev.reply_userdata != 0 {
                        let msg = unsafe { CStr::from_ptr(ffi::mpv_error_string(ev.error)) }.to_string_lossy();
                        out.push(EngineEvent::Log {
                            level: "warn".into(),
                            text: format!("[ah] {}: {msg}", what.unwrap_or_else(|| "request".into())),
                        });
                    }
                }
                ffi::MPV_EVENT_GET_PROPERTY_REPLY => {
                    // (after a new load: the file before's)
                    if ev.reply_userdata == blend::HEARD && self.load_begun {
                        self.heard.told(ev.error >= 0);
                    } else if (ASK_PTS..=ASK_PATH).contains(&ev.reply_userdata) {
                        self.heard_reply(ev);
                    } else if ev.reply_userdata == ASK_KIND && self.kind == Kind::Asked {
                        let p = (ev.error >= 0 && !ev.data.is_null()).then(|| unsafe { &*(ev.data as *const ffi::mpv_event_property) });
                        match p.filter(|p| p.format == ffi::MPV_FORMAT_STRING && !p.data.is_null()) {
                            Some(p) => self.learn_kind(unsafe { CStr::from_ptr(*(p.data as *const *const c_char)) }.to_string_lossy().into_owned()),
                            // (no film yet: a picture held is the file before's)
                            None => self.kind = if self.held.is_some() { Kind::NotYet } else { Kind::New },
                        }
                    } else if ev.reply_userdata == ASK_TRACKS && self.tracks_asked {
                        // (mpv answers in order: an answer for the file
                        // before came before this file's FILE_LOADED)
                        let p = (ev.error >= 0 && !ev.data.is_null()).then(|| unsafe { &*(ev.data as *const ffi::mpv_event_property) });
                        if let Some(p) = p.filter(|p| p.format == ffi::MPV_FORMAT_STRING && !p.data.is_null()) {
                            self.set_tracks(unsafe { CStr::from_ptr(*(p.data as *const *const c_char)) }.to_string_lossy().into_owned());
                        }
                        self.tracks_known = true;
                    }
                }
                ffi::MPV_EVENT_PLAYBACK_RESTART => {
                    self.restarted = true;
                    self.dolby_landed = true;
                    self.dolby_again |= std::mem::take(&mut self.dolby_owed);
                    out.push(EngineEvent::PlaybackRestart)
                }
                ffi::MPV_EVENT_SEEK => {
                    self.dolby_clock.new_start();
                    self.frame_times.push_back(f64::INFINITY);
                    out.push(EngineEvent::Seek)
                }
                ffi::MPV_EVENT_VIDEO_RECONFIG => out.push(EngineEvent::VideoReconfig),
                ffi::MPV_EVENT_END_FILE => {
                    // (its reason comes first in the event's data)
                    let reason = if ev.data.is_null() { 0 } else { unsafe { *(ev.data as *const i32) } };
                    if reason == ffi::MPV_END_FILE_REASON_ERROR {
                        self.failed = true;
                        // (it never played, a song without any sound output:
                        // what stands here is still the last file's. One that
                        // broke off keeps its place: a network folder gone)
                        if !self.played {
                            self.state.title.clear();
                            self.state.position = 0.0;
                        }
                    }
                    out.push(EngineEvent::EndOfFile)
                }
                ffi::MPV_EVENT_LOG_MESSAGE => {
                    let m = unsafe { &*(ev.data as *const ffi::mpv_event_log_message) };
                    let s = |p: *const c_char| unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
                    // verbose lines: only the decoder and the hwdec interops,
                    // unless someone asked for everything (set_log_level)
                    if !self.all_logs && m.log_level > 30 {
                        let prefix = unsafe { CStr::from_ptr(m.prefix) }.to_bytes();
                        if !(prefix == b"vd" || prefix.starts_with(b"libmpv_render")) {
                            continue;
                        }
                    }
                    out.push(EngineEvent::Log {
                        level: s(m.level),
                        text: format!("[{}] {}", s(m.prefix), s(m.text).trim_end()),
                    });
                }
                _ => {}
            }
        }
        out
    }

    fn ask_kind(&mut self) {
        unsafe { ffi::mpv_get_property_async(self.handle, ASK_KIND, c"video-params/gamma".as_ptr(), ffi::MPV_FORMAT_STRING) };
        self.kind = Kind::Asked;
    }

    /// The frame mpv has handed to its renderer and nobody has drawn yet; empty
    /// where there is none.
    fn next_frame_info(&self) -> ffi::mpv_render_frame_info {
        let mut info = ffi::mpv_render_frame_info::default();
        let p = ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_NEXT_FRAME_INFO, data: &mut info as *mut _ as *mut c_void };
        if unsafe { ffi::mpv_render_context_get_info(self.render, p) } < 0 {
            return Default::default();
        }
        info
    }

    /// mpv has a picture ready, but it is the last film's once more, while a new
    /// file opens: the shader of a film's own colours has just come or gone, and
    /// it would flash in false ones. It is taken and not drawn; what was drawn
    /// last stays on screen.
    fn last_films_picture(&mut self) -> bool {
        if self.restarted || self.held.is_some() || !(self.dolby_last || self.dolby_found.get().dolby.is_some_and(|d| d.own_colours)) {
            return false;
        }
        // (before the file is open it can only be the last film's, a new one
        // that was still waiting for its moment too)
        let time = self.next_frame_timing();
        if self.loaded && (self.undrawn || self.due.is_some_and(|d| d.1) || !time.redraw) {
            return false;
        }
        self.due = None;
        let (mut skip, mut block) = (1i32, 0i32);
        let mut params = [
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_SKIP_RENDERING, data: &mut skip as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, data: &mut block as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_INVALID, data: ptr::null_mut() },
        ];
        unsafe {
            ffi::mpv_render_context_render(self.render, params.as_mut_ptr());
            ffi::mpv_render_context_report_swap(self.render);
        }
        // (if it was the new film's after all, mpv says so in a moment)
        self.dolby_owed = true;
        true
    }

    /// The picture that is ready is taken from mpv but not drawn: mpv changes
    /// no setting before it is rid of it. The next `render` draws it, and
    /// `next_frame_timing` still knows its time.
    fn hold(&mut self, ready: bool) {
        if !ready {
            return;
        }
        self.held = None;
        let time = self.next_frame_timing();
        self.undrawn |= self.due.is_some_and(|d| d.1);
        let (mut skip, mut block) = (1i32, 0i32);
        let mut params = [
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_SKIP_RENDERING, data: &mut skip as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, data: &mut block as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_INVALID, data: ptr::null_mut() },
        ];
        unsafe {
            ffi::mpv_render_context_render(self.render, params.as_mut_ptr());
            // (it waits for this word too, up to 200 ms)
            ffi::mpv_render_context_report_swap(self.render);
        }
        self.held = Some(time);
    }

    /// The kind of picture is known (ordinary, HDR and which): what depends on
    /// it is set, and the new file's first picture goes once mpv has done it.
    fn learn_kind(&mut self, gamma: String) {
        let before = self.next_request.get();
        self.curve_for(&gamma);
        self.gamma = gamma;
        self.keep_brightness();
        let last = self.next_request.get();
        self.kind = match self.kind {
            Kind::Known => Kind::Known,
            _ if last != before => Kind::Setting(last - 1),
            // (told twice, by its answer and by the change)
            Kind::Setting(id) => Kind::Setting(id),
            _ => Kind::Known,
        };
    }

    /// The profile is for the colours. With one, mpv takes an ordinary film for
    /// BT.1886 on a screen of endless contrast, gamma 2.4 (grey 128 became 119,
    /// 32 became 25), where without one it goes out as it is, for a screen of
    /// 2.2: a raw factor of 2.4/2.2 on the way in makes it 2.2 again. HDR, and
    /// files that name another curve, are calculated right by themselves.
    fn keep_brightness(&mut self) {
        // (a file's curve not known yet: as with the last one)
        if matches!(self.gamma.as_str(), "" | "auto") && self.profiled && self.made_up {
            return;
        }
        let up = self.profiled && matches!(self.gamma.as_str(), "" | "auto" | "bt.1886");
        if up != self.made_up {
            self.made_up = up;
            let _ = self.set_property("gamma-factor", if up { "1.090909" } else { "1" });
        }
    }

    /// HDR on an SDR screen, by the file's kind (`video-params/gamma`). For HLG
    /// (YouTube's, phones') mpv's own choice burns bright parts out to flat
    /// white; "hable" keeps them and comes half as far from libplacebo's
    /// picture (5.0 instead of 9.4 Lab units on average). For PQ (films) it was
    /// too dark at times, so that stays mpv's. gpu-next (mpv 0.43) brings
    /// libplacebo's own.
    fn curve_for(&mut self, gamma: &str) {
        let curve = if gamma == "hlg" { "hable" } else { "auto" };
        if self.curve.is_some_and(|c| c != curve) {
            self.curve = Some(curve);
            let _ = self.set_property("tone-mapping", curve);
        }
    }

    /// The next file starts with the subtitle track it would have by itself.
    pub fn subtitle_afresh(&mut self) {
        self.sub_for_now = true;
    }

    /// Every request so far has been answered (as far as `poll` has read).
    pub fn settled(&self) -> bool {
        self.requests.borrow().is_empty()
    }

    /// Where adapted shader copies are kept (default: XDG cache).
    pub fn set_shader_cache(&mut self, dir: PathBuf) {
        self.shader_cache = dir;
    }

    pub fn shader_cache(&self) -> &Path {
        &self.shader_cache
    }

    /// Blocking read. Only for use before `attach_gl` (or on an engine that
    /// never renders): with a render context it can stall the render thread.
    pub fn get_string(&self, name: &str) -> Option<String> {
        debug_assert!(self.render.is_null(), "blocking get of {name} with a render context");
        let p = unsafe { ffi::mpv_get_property_string(self.handle, cstr(name).as_ptr()) };
        if p.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        unsafe { ffi::mpv_free(p as *mut c_void) };
        Some(s)
    }

    /// The track list as mpv gave it (JSON), and what it says of pictures.
    fn set_tracks(&mut self, s: String) {
        self.cached.tracks = s;
        let t = self.tracks();
        let v = |art: bool| t.iter().any(|t| t.kind == TrackKind::Video && t.albumart == art);
        self.pictures = (v(false), v(true));
    }

    /// Ask mpv, without waiting, which file it plays, which audio stream and
    /// where in it the sound heard now is (`audio-pts`: its output's delay
    /// counted). The three are queued together, and mpv answers queued
    /// requests in one go, so they belong to one moment. One question at a
    /// time (asked again after a second if a busy core never answers).
    pub(crate) fn ask_heard(&self) {
        if self.asks.since.get().is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
            return;
        }
        for (id, name, format) in [
            (ASK_PATH, c"path", ffi::MPV_FORMAT_STRING),
            (ASK_STREAM, c"current-tracks/audio", ffi::MPV_FORMAT_STRING),
            (ASK_DEMUX, c"current-demuxer", ffi::MPV_FORMAT_STRING),
            (ASK_PTS, c"audio-pts", ffi::MPV_FORMAT_DOUBLE),
        ] {
            unsafe { ffi::mpv_get_property_async(self.handle, id, name.as_ptr(), format) };
        }
        self.asks.since.set(Some(Instant::now()));
    }

    /// The answer to `ask_heard`: its file, stream and place, carried forward
    /// to now (playing at its speed); nothing while unknown (no sound yet, or
    /// no answer for a second).
    pub(crate) fn heard_now(&self) -> Option<(PathBuf, AudioStream, f64)> {
        let (path, stream, pts, at) = self.asks.last.borrow().clone()?;
        let still = self.state.paused || self.state.ended;
        Some((path, stream, carried(pts, at.elapsed().as_secs_f64(), still, self.state.speed)?))
    }

    /// One of the answers to `ask_heard`.
    fn heard_reply(&mut self, ev: &ffi::mpv_event) {
        let p = (ev.error >= 0 && !ev.data.is_null()).then(|| unsafe { &*(ev.data as *const ffi::mpv_event_property) });
        let p = p.filter(|p| !p.data.is_null());
        unsafe {
            match ev.reply_userdata {
                ASK_PATH => {
                    *self.asks.path.borrow_mut() =
                        p.filter(|p| p.format == ffi::MPV_FORMAT_STRING).map(|p| c_path(*(p.data as *const *const c_char)));
                }
                ASK_STREAM | ASK_DEMUX => {
                    let s = p.filter(|p| p.format == ffi::MPV_FORMAT_STRING).map(|p| {
                        CStr::from_ptr(*(p.data as *const *const c_char)).to_string_lossy().into_owned()
                    });
                    *if ev.reply_userdata == ASK_STREAM { &self.asks.track } else { &self.asks.demuxer }.borrow_mut() = s;
                }
                _ => {
                    // (the last of the four: the moment is complete)
                    let pts = p.filter(|p| p.format == ffi::MPV_FORMAT_DOUBLE).map(|p| *(p.data as *const f64));
                    let asked = self.asks.since.take().unwrap_or_else(Instant::now);
                    let path = self.asks.path.borrow_mut().take();
                    let (track, demuxer) = (self.asks.track.borrow_mut().take(), self.asks.demuxer.borrow_mut().take());
                    *self.asks.last.borrow_mut() = match (path, pts) {
                        (Some(path), Some(pts)) => {
                            let (path, stream) = crate::heard_source(path, demuxer.as_deref(), track.as_deref());
                            Some((path, stream, pts, reply_moment(asked, Instant::now())))
                        }
                        _ => None,
                    };
                }
            }
        }
    }

    /// Blocking read; see `get_string`.
    pub fn get_f64(&self, name: &str) -> Option<f64> {
        debug_assert!(self.render.is_null(), "blocking get of {name} with a render context");
        let mut v = 0f64;
        let r = unsafe {
            ffi::mpv_get_property(self.handle, cstr(name).as_ptr(), ffi::MPV_FORMAT_DOUBLE, &mut v as *mut f64 as *mut c_void)
        };
        (r >= 0).then_some(v)
    }

    /// Queue a property write (asynchronous; errors arrive as log events),
    /// in the words of the mpv that is there (dialect.rs).
    pub fn set_property(&self, name: &str, value: &str) -> Result<()> {
        self.dialect.say(name, value).iter().try_for_each(|(name, value)| self.write_property(name, value))
    }

    fn write_property(&self, name: &str, value: &str) -> Result<()> {
        let id = self.request(|| format!("set {name}={value}"));
        let v = cstr(value);
        let mut p: *const c_char = v.as_ptr();
        check(
            unsafe {
                ffi::mpv_set_property_async(
                    self.handle,
                    id,
                    cstr(name).as_ptr(),
                    ffi::MPV_FORMAT_STRING,
                    &mut p as *mut *const c_char as *mut c_void,
                )
            },
            &format!("set {name}"),
        )
    }

    /// Before `attach_gl`: the only graphics interop to load (mpv's
    /// `gpu-hwdec-interop`; through the render API it loads every one it has,
    /// whatever `hwdec` says). False: it has none of that name, and will.
    pub fn only_interop(&self, name: &str) -> bool {
        self.render.is_null() && unsafe { ffi::mpv_set_property_string(self.handle, c"gpu-hwdec-interop".as_ptr(), cstr(name).as_ptr()) >= 0 }
    }

    /// This file has played: the place `state` tells is its own.
    pub fn played(&self) -> bool {
        self.played
    }

    /// Bumped whenever the chapter list changes (marks on the seek bar).
    pub fn chapters_rev(&self) -> u64 {
        self.cached.chapters_rev
    }

    /// Which of mpv's log messages reach `poll` ("warn" by default; "v" for
    /// diagnostics).
    pub fn set_log_level(&mut self, level: &str) {
        self.all_logs = true;
        unsafe { ffi::mpv_request_log_messages(self.handle, cstr(level).as_ptr()) };
    }

    /// Load an mpv Lua script (used by the benchmark harness).
    pub fn load_script(&self, path: &Path) -> Result<()> {
        self.command(&["load-script", &path.to_string_lossy()])
    }

    fn apply_property(&mut self, id: u64, p: &ffi::mpv_event_property) {
        unsafe {
            if p.data.is_null() || p.format == ffi::MPV_FORMAT_NONE {
                match id {
                    P_HWDEC => self.state.video.hwdec.clear(),
                    P_TRACKS => self.set_tracks(String::new()),
                    P_CHAPTERS => {
                        self.cached.chapters.clear();
                        self.cached.chapters_rev += 1;
                    }
                    P_DROPS => self.state.drops = 0,
                    P_AVSYNC => self.state.avsync = 0.0,
                    P_ARTIST => self.state.artist.clear(),
                    P_ALBUM => self.state.album.clear(),
                    P_AMETER => self.state.audio.peak_db = None,
                    P_AFMT => self.state.audio.format.clear(),
                    P_AOFMT => self.state.audio.out_format.clear(),
                    P_DURATION => self.state.duration = 0.0,
                    P_ASPECT => self.state.video.aspect = 0.0,
                    P_ROTATE => self.state.video.rotate = 0,
                    _ => {}
                }
                return;
            }
            match (id, p.format) {
                (P_TIME, ffi::MPV_FORMAT_DOUBLE) => {
                    let v = *(p.data as *const f64);
                    if self.frame_times.back().is_none_or(|b| *b != v) {
                        self.frame_times.push_back(v);
                        if self.frame_times.len() > 64 {
                            self.frame_times.pop_front();
                        }
                    }
                    self.state.position = v;
                    // (the first time told after a jump: by now its picture
                    // has been drawn, and mpv says which it is)
                    self.dolby_landed &= self.state.paused;
                    if self.dolby_landed
                        && let Some(b) = self.dolby_block.as_mut()
                        && let Some(wrong) = b.stands_at(&self.dolby_found, &mut self.dolby_clock, v)
                    {
                        (self.dolby_landed, self.dolby_again) = (false, self.dolby_again | wrong);
                    }
                    self.played |= self.begun;
                    if self.begun {
                        self.comb_while(v);
                    }
                }
                (P_VOLUME, ffi::MPV_FORMAT_DOUBLE) => self.state.volume = *(p.data as *const f64),
                (P_SPEED, ffi::MPV_FORMAT_DOUBLE) => self.state.speed = *(p.data as *const f64),
                (P_MUTE, ffi::MPV_FORMAT_FLAG) => self.state.muted = *(p.data as *const i32) != 0,
                (P_SEEKING, ffi::MPV_FORMAT_FLAG) => self.state.seeking = *(p.data as *const i32) != 0,
                (P_ARATE, ffi::MPV_FORMAT_INT64) => self.state.audio.rate = *(p.data as *const i64),
                (P_ACH, ffi::MPV_FORMAT_INT64) => self.state.audio.channels = *(p.data as *const i64),
                (P_AORATE, ffi::MPV_FORMAT_INT64) => self.state.audio.out_rate = *(p.data as *const i64),
                (P_DURATION, ffi::MPV_FORMAT_DOUBLE) => self.state.duration = *(p.data as *const f64),
                (P_FPS, ffi::MPV_FORMAT_DOUBLE) => {
                    self.file_fps = *(p.data as *const f64);
                    self.comb_rate();
                    self.comb_fed();
                }
                (P_PAUSE, ffi::MPV_FORMAT_FLAG) => self.state.paused = *(p.data as *const i32) != 0,
                (P_EOF, ffi::MPV_FORMAT_FLAG) => self.state.ended = *(p.data as *const i32) != 0,
                (P_IDLE, ffi::MPV_FORMAT_FLAG) => self.state.idle = *(p.data as *const i32) != 0,
                (P_W, ffi::MPV_FORMAT_INT64) => self.state.video.width = *(p.data as *const i64),
                (P_H, ffi::MPV_FORMAT_INT64) => self.state.video.height = *(p.data as *const i64),
                (P_ASPECT, ffi::MPV_FORMAT_DOUBLE) => self.state.video.aspect = *(p.data as *const f64),
                (P_ROTATE, ffi::MPV_FORMAT_INT64) => self.state.video.rotate = *(p.data as *const i64),
                (P_DROPS, ffi::MPV_FORMAT_INT64) => self.state.drops = *(p.data as *const i64),
                (P_AVSYNC, ffi::MPV_FORMAT_DOUBLE) => self.state.avsync = *(p.data as *const f64),
                (_, ffi::MPV_FORMAT_STRING) => {
                    let s = CStr::from_ptr(*(p.data as *const *const c_char)).to_string_lossy().into_owned();
                    match id {
                        P_TITLE => self.state.title = s,
                        P_ARTIST => self.state.artist = s,
                        P_ALBUM => self.state.album = s,
                        P_HWDEC => self.state.video.hwdec = s,
                        P_CODEC => self.state.video.codec = s,
                        P_PIXFMT => {
                            self.state.video.pixel_format = s;
                            self.comb_fed();
                        }
                        P_GAMMA => self.learn_kind(s),
                        P_PATH => self.state.path = s,
                        P_ACODEC => self.state.audio.codec = s,
                        P_AFMT => self.state.audio.format = s,
                        P_AOFMT => self.state.audio.out_format = s,
                        P_AO => self.state.audio.output = s,
                        P_TRACKS => self.set_tracks(s),
                        P_CHAPTERS => {
                            self.cached.chapters = s;
                            self.cached.chapters_rev += 1;
                        }
                        P_ADEVS => self.cached.audio_devices = s,
                        P_ADEV => self.cached.audio_device = s,
                        P_HWDEC_OPT => self.cached.hwdec = s,
                        P_AMETER => {
                            self.state.audio.peak_db = serde_json::from_str::<serde_json::Value>(&s)
                                .ok()
                                .and_then(|v| v.get("lavfi.astats.Overall.Peak_level").and_then(|x| x.as_str()).and_then(|x| x.parse::<f64>().ok()))
                                .filter(|x| x.is_finite());
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

impl VideoEngine for MpvEngine {
    fn describe(&self) -> String {
        let ver = &self.cached.version;
        format!("{} · render api opengl · renderer gpu", ver.trim_start_matches("mpv ").to_lowercase())
    }

    fn set_wakeup(&mut self, wakeup: Wakeup) {
        unsafe {
            ffi::mpv_set_wakeup_callback(self.handle, None, ptr::null_mut());
            if !self.render.is_null() {
                ffi::mpv_render_context_set_update_callback(self.render, None, ptr::null_mut());
            }
        }
        let boxed = Box::new(wakeup);
        let d = &*boxed as *const Wakeup as *mut c_void;
        unsafe {
            ffi::mpv_set_wakeup_callback(self.handle, Some(on_wakeup), d);
            if !self.render.is_null() {
                ffi::mpv_render_context_set_update_callback(self.render, Some(on_wakeup), d);
            }
        }
        self.wakeup = Some(boxed);
    }

    fn load(&mut self, path: &Path, start: Option<f64>) -> Result<()> {
        // the new file's filters are built from the option text: bring it
        // up to date first (same request queue, so it lands before loadfile)
        self.settle_gain();
        // (a subtitle track chosen for the last file alone)
        if std::mem::take(&mut self.sub_for_now) {
            let _ = self.set_property("sid", "auto");
        }
        // (mpv would loop the same seconds of every file)
        if self.looped {
            self.set_loop(None);
        }
        // `start` as an option of this file alone, so the next file starts
        // at 0 without resetting anything.
        self.state.ended = false;
        (self.due, _) = (None, self.dolby_clock.new_start());
        self.dolby_found.asked.store(true, Ordering::Relaxed);
        (self.dolby_landed, self.undrawn) = (false, false);
        // (`frame_ready`; several files in a row: any of them)
        self.dolby_last = self.state.video.dolby.is_some_and(|d| d.own_colours) || (self.dolby_last && !self.restarted);
        self.dolby_owed = false;
        (self.load_begun, self.loaded, self.restarted, self.failed) = (false, false, false, false);
        (self.begun, self.played) = (false, false);
        (self.tracks_asked, self.tracks_known) = (false, false);
        self.heard = Default::default();
        self.load_request = self.next_request.get();
        let p = path.to_string_lossy();
        let own: Vec<String> = start.map(|s| format!("start={s:.3}")).into_iter().chain(self.comb_for_load(path, start.unwrap_or(0.0))).collect();
        if own.is_empty() { self.command(&["loadfile", &p, "replace"]) } else { self.command(&self.dialect.load(&p, &own.join(","))) }
    }

    fn set_paused(&mut self, paused: bool) {
        // the pause first: mpv runs requests in order, and rebuilding the
        // filters before it held the pause back
        let _ = self.set_property("pause", if paused { "yes" } else { "no" });
        if paused {
            // no sound flows while paused: a good moment to make the gain stick
            self.settle_gain();
        }
    }

    fn set_loop(&mut self, part: Option<(f64, f64)>) {
        self.looped = part.is_some();
        let at = |t: Option<f64>| t.map_or("no".into(), |t| format!("{t:.4}"));
        let _ = self.set_property("ab-loop-a", &at(part.map(|p| p.0)));
        let _ = self.set_property("ab-loop-b", &at(part.map(|p| p.1)));
    }

    fn seek(&mut self, to: Seek, precision: SeekPrecision) {
        // a seek rebuilds the filters anyway: rebuild them with today's gain
        self.settle_gain();
        self.comb_at(match to {
            Seek::Absolute(s) => s,
            Seek::Relative(s) => self.state.position + s,
            Seek::Fraction(f) => self.state.duration * f,
        });
        self.dolby_found.asked.store(true, Ordering::Relaxed);
        let p = match precision {
            SeekPrecision::Exact => "exact",
            SeekPrecision::Keyframe => "keyframes",
        };
        let _ = match to {
            Seek::Absolute(s) => self.command(&["seek", &format!("{s:.3}"), &format!("absolute+{p}")]),
            Seek::Relative(s) => self.command(&["seek", &format!("{s:.3}"), &format!("relative+{p}")]),
            Seek::Fraction(f) => self.command(&[
                "seek",
                &format!("{:.4}", (f * 100.0).clamp(0.0, 100.0)),
                &format!("absolute-percent+{p}"),
            ]),
        };
    }

    fn set_volume(&mut self, percent: f64) {
        let _ = self.set_property("volume", &format!("{percent:.3}"));
    }

    fn set_mute(&mut self, muted: bool) {
        let _ = self.set_property("mute", if muted { "yes" } else { "no" });
    }

    fn set_speed(&mut self, speed: f64) {
        let _ = self.set_property("speed", &format!("{speed:.4}"));
    }

    fn set_audio_path(&mut self, path: AudioPath) -> Result<()> {
        match path {
            AudioPath::Precision => {
                // mpv's own volume stays at unity; the gain is ours, in
                // double precision, metered and limited (see precision_chain)
                self.set_property("volume", "100")?;
                // float to the output comes from the chain's last filter, not
                // from mpv's audio-format option: that option cannot be
                // cleared again ("no" and "" are rejected), so bit-perfect
                // would keep getting float
                self.set_property("audio-exclusive", "no")?;
                self.set_property("af", &precision_chain(self.gain))?;
                self.af_gain = self.gain;
                self.precision_on = true;
            }
            AudioPath::BitPerfect => {
                self.set_property("volume", "100")?;
                self.set_property("mute", "no")?;
                self.set_property("af", "")?;
                self.set_property("replaygain", "no")?;
                self.set_property("speed", "1")?;
                self.set_property("audio-samplerate", "0")?;
                self.set_property("audio-exclusive", "yes")?;
                self.precision_on = false;
                self.state.audio.peak_db = None;
            }
        }
        // the output must reopen with the new format
        let _ = self.command(&["ao-reload"]);
        Ok(())
    }

    fn set_passthrough(&mut self, codecs: &str) {
        let _ = self.set_property("audio-spdif", codecs);
        // The sound playing now changes with it. (Its track chosen afresh:
        // after mpv 0.42's own `ao-reload` across such a change its sound
        // chain waits for ever, and the film is silent.)
        let on = self.tracks().iter().find(|t| t.kind == TrackKind::Audio && t.selected).map(|t| t.id);
        if let Some(id) = on {
            let _ = self.set_property("aid", "no");
            let _ = self.set_property("aid", &id.to_string());
        }
    }

    fn set_gain(&mut self, gain: f64) {
        let gain = gain.clamp(0.0, 4.0);
        let before = self.gain;
        self.gain = gain;
        if !self.precision_on {
            return;
        }
        // live, while the volume moves (lost at the next seek: settle_gain
        // writes it into the option text once the volume rests)
        self.quiet_command(&["af-command", "ahvol", "volume", &format!("{gain:.9}")]);
        if (before > 1.0) != (gain > 1.0) {
            let ceil = if gain > 1.0 { CEIL_BOOST } else { CEIL_UNITY };
            self.quiet_command(&["af-command", "ahlim", "limit", &format!("{ceil:.9}")]);
        }
    }

    /// Write the gain into the `af` text (a filter rebuild, which drops about
    /// 0.4 ms of sound: measured 2026-12-03). Only done where the sound is
    /// cut anyway: seeks, file and track changes, output changes, pause.
    fn settle_gain(&mut self) {
        if self.precision_on && (self.af_gain - self.gain).abs() > 1e-9 {
            let _ = self.set_property("af", &precision_chain(self.gain));
            self.af_gain = self.gain;
        }
    }

    fn add_subtitle(&mut self, path: &Path) {
        let _ = self.command(&["sub-add", &path.to_string_lossy(), "select"]);
    }

    fn subtitle_of_this_file(&mut self, id: Option<i64>) {
        self.set_subtitle(id);
        self.sub_for_now = true;
    }

    fn set_subtitle(&mut self, id: Option<i64>) {
        self.sub_for_now = false;
        let _ = self.set_property("sid", &id.map(|i| i.to_string()).unwrap_or_else(|| "no".into()));
    }

    fn set_sub_pos(&mut self, percent: f64) {
        let _ = self.set_property("sub-pos", &format!("{:.3}", percent.clamp(0.0, 100.0)));
    }

    fn set_sub_margin(&mut self, units: i64) {
        let _ = self.set_property("sub-margin-y", &format!("{}", units.max(0)));
    }

    fn set_sub_scale(&mut self, scale: f64) {
        let _ = self.set_property("sub-scale", &format!("{:.3}", scale.clamp(0.5, 2.5)));
    }

    fn set_smooth_motion(&mut self, on: bool, display_hz: f64, tscale: &str) {
        if display_hz > 1.0 {
            let _ = self.set_property("display-fps-override", &format!("{display_hz:.3}"));
        }
        if on {
            let _ = self.set_property("tscale", tscale);
            let _ = self.set_property("video-sync", "display-resample");
            let _ = self.set_property("interpolation", "yes");
        } else {
            let _ = self.set_property("interpolation", "no");
            let _ = self.set_property("video-sync", "audio");
        }
    }

    fn frame_step(&mut self, forward: bool) {
        if forward {
            self.dolby_clock.step();
        } else {
            self.dolby_found.asked.store(true, Ordering::Relaxed);
        }
        let _ = self.command(&[if forward { "frame-step" } else { "frame-back-step" }]);
    }

    fn tracks_known(&self) -> bool {
        self.tracks_known
    }

    fn pictures(&self) -> (bool, bool) {
        self.pictures
    }

    fn tracks(&self) -> Vec<Track> {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&self.cached.tracks) else { return vec![] };
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|t| {
                        let kind = match t.get("type")?.as_str()? {
                            "video" => TrackKind::Video,
                            "audio" => TrackKind::Audio,
                            "sub" => TrackKind::Subtitle,
                            _ => return None,
                        };
                        let s = |k: &str| t.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
                        Some(Track {
                            id: t.get("id")?.as_i64()?,
                            kind,
                            title: s("title"),
                            lang: s("lang"),
                            codec: s("codec"),
                            external: t.get("external").and_then(|x| x.as_bool()).unwrap_or(false),
                            external_file: s("external-filename"),
                            selected: t.get("selected").and_then(|x| x.as_bool()).unwrap_or(false),
                            albumart: t.get("albumart").and_then(|x| x.as_bool()).unwrap_or(false),
                            forced: t.get("forced").and_then(|x| x.as_bool()).unwrap_or(false),
                            default: t.get("default").and_then(|x| x.as_bool()).unwrap_or(false),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn cycle_track(&mut self, kind: TrackKind) -> Option<Track> {
        // decided from the observed list (no blocking read afterwards):
        // next track of the kind, then "off", then the first again
        let prop = match kind {
            TrackKind::Video => "vid",
            TrackKind::Audio => "aid",
            TrackKind::Subtitle => "sid",
        };
        let of: Vec<Track> = self.tracks().into_iter().filter(|t| t.kind == kind).collect();
        if of.is_empty() {
            return None;
        }
        let next = match of.iter().position(|t| t.selected) {
            None => Some(0),
            Some(i) if i + 1 < of.len() => Some(i + 1),
            Some(_) => None,
        };
        if kind == TrackKind::Audio {
            self.settle_gain();
        }
        match next {
            Some(i) => {
                let _ = self.set_property(prop, &of[i].id.to_string());
                let mut t = of[i].clone();
                t.selected = true;
                Some(t)
            }
            None => {
                let _ = self.set_property(prop, "no");
                None
            }
        }
    }

    fn chapters(&self) -> Vec<Chapter> {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&self.cached.chapters) else { return vec![] };
        v.as_array()
            .map(|a| {
                a.iter()
                    .map(|c| Chapter {
                        time: c.get("time").and_then(|x| x.as_f64()).unwrap_or(0.0),
                        title: c.get("title").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn audio_devices(&self) -> Vec<(String, String)> {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&self.cached.audio_devices) else { return vec![] };
        v.as_array()
            .map(|a| {
                a.iter()
                    .filter_map(|d| {
                        let name = d.get("name")?.as_str()?.to_string();
                        let desc = d.get("description").and_then(|x| x.as_str()).unwrap_or(&name).to_string();
                        Some((name, desc))
                    })
                    .collect()
            })
            .unwrap_or_default()
    }

    fn audio_device(&self) -> String {
        if self.cached.audio_device.is_empty() { "auto".into() } else { self.cached.audio_device.clone() }
    }

    fn set_audio_device(&mut self, id: &str) {
        self.settle_gain();
        if self.set_property("audio-device", id).is_ok() {
            // known at once (mpv's change event comes later): what follows
            // the change (the output's own delay) reads the new one
            self.cached.audio_device = id.to_string();
        }
    }

    fn set_aspect(&mut self, aspect: Option<f64>) {
        let v = aspect.map(|a| format!("{a:.6}")).unwrap_or_else(|| "no".into());
        let _ = self.set_property("video-aspect-override", &v);
    }

    fn set_zoom(&mut self, log2: f64) {
        let _ = self.set_property("video-zoom", &format!("{log2:.4}"));
    }

    fn set_rotation(&mut self, degrees: i32) {
        let _ = self.set_property("video-rotate", &format!("{}", degrees.rem_euclid(360)));
    }

    fn set_deband(&mut self, params: Option<Deband>) {
        match params {
            None => {
                let _ = self.set_property("deband", "no");
            }
            Some(d) => {
                // mpv's options use their own scale; vo_gpu_next.c (0.42)
                // divides threshold by 16.384 and grain by 8.192 to get
                // libplacebo's units, and the legacy renderer reads the same
                // options. So multiply back.
                let _ = self.set_property("deband-iterations", &d.iterations.to_string());
                let _ = self.set_property("deband-threshold", &format!("{:.3}", d.threshold * 16.384));
                let _ = self.set_property("deband-range", &format!("{:.0}", d.radius));
                let _ = self.set_property("deband-grain", &format!("{:.3}", d.grain * 8.192));
                let _ = self.set_property("deband", "yes");
            }
        }
    }

    fn set_deblock(&mut self, deblock: Option<Deblock>) -> String {
        // the caller switches decoding to a copy-back mode first (a CPU
        // filter needs the frames in system memory)
        match deblock {
            Some(d) => {
                let vf = format!(
                    "@ahdeblock:lavfi=[deblock=filter={}:block={}]",
                    if d.strong { "strong" } else { "weak" },
                    d.block
                );
                self.deblock = vf.clone();
                let _ = self.command(&["vf", "set", &self.all_filters()]);
                vf
            }
            None => {
                self.deblock.clear();
                let _ = self.command(&["vf", "remove", "@ahdeblock"]);
                String::new()
            }
        }
    }

    fn set_comb(&mut self, path: &Path, plan: crate::CombPlan) {
        self.comb_told(path, plan);
    }

    fn comb(&self) -> crate::Comb {
        self.comb_now
    }

    fn set_scaler(&mut self, name: &str) {
        let _ = self.set_property("scale", name);
    }

    fn set_screen_profile(&mut self, profile: Option<&Path>, keep: &Path) {
        if profile.is_some() {
            let _ = std::fs::create_dir_all(keep);
            let _ = self.set_property("icc-cache-dir", &keep.to_string_lossy());
        }
        self.profiled = profile.is_some();
        // (every profile the same way: its own black is met by the table's
        // black point compensation; `keep_brightness` counts on it)
        let _ = self.set_property("icc-force-contrast", if self.profiled { "inf" } else { "no" });
        self.keep_brightness();
        let _ = self.set_property("icc-profile", &profile.map(|p| p.to_string_lossy().into_owned()).unwrap_or_default());
    }

    fn set_simple_scaling(&mut self, on: bool) {
        if std::mem::replace(&mut self.simple_scaling, on) == on {
            return;
        }
        let yes = if on { "no" } else { "yes" };
        for (k, v) in [
            ("dscale", if on { "bilinear" } else { "hermite" }),
            ("correct-downscaling", yes),
            ("linear-downscaling", yes),
            ("sigmoid-upscaling", yes),
            ("hdr-compute-peak", if on { "no" } else { "auto" }),
        ] {
            let _ = self.set_property(k, v);
        }
    }

    fn screenshot(&mut self, dir: &Path) -> Result<()> {
        std::fs::create_dir_all(dir).map_err(|e| EngineError(format!("screenshot dir: {e}")))?;
        self.set_property("screenshot-dir", &dir.to_string_lossy())?;
        self.shot = Some(self.next_request.get());
        self.command(&["screenshot", "subtitles"])
    }

    fn save_picture(&mut self, path: &Path) -> Result<()> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(|e| EngineError(format!("picture dir: {e}")))?;
        }
        self.command(&["screenshot-to-file", &path.to_string_lossy(), "video"])
    }

    fn set_shader_chain(&mut self, shaders: &[PathBuf]) -> Result<()> {
        // (a film's own colours come first: dolby.rs, which puts its shader
        // into the list itself, at a file's opening, under the same lock)
        self.chain = (shaders.to_vec(), Some(Instant::now()));
        let found = self.dolby_found.clone();
        let _list = found.list.lock().unwrap_or_else(|e| e.into_inner());
        if found.get().dolby.is_some_and(|d| d.own_colours) {
            // (in one go: between two commands a picture would be drawn without
            // the film's own colours)
            let mut all = vec![dolby::shader_file()];
            for s in shaders {
                all.push(adapt_for_legacy_gpu(s, &self.shader_cache).map_err(|e| EngineError(format!("shader {}: {e}", s.display())))?);
            }
            let between = if cfg!(windows) { ";" } else { ":" };
            let all: Vec<String> = all.iter().map(|p| p.to_string_lossy().replace(between, &format!("\\{between}"))).collect();
            return self.command(&["change-list", "glsl-shaders", "set", &all.join(between)]);
        }
        self.command(&["change-list", "glsl-shaders", "clr", ""])?;
        for s in shaders {
            // The render API in mpv <= 0.42 runs the legacy `gpu` renderer,
            // which is stricter than libplacebo about hook outputs.
            let path = adapt_for_legacy_gpu(s, &self.shader_cache)
                .map_err(|e| EngineError(format!("shader {}: {e}", s.display())))?;
            self.command(&["change-list", "glsl-shaders", "append", &path.to_string_lossy()])?;
        }
        Ok(())
    }

    fn expert_option(&mut self, key: &str, value: &str) -> Result<()> {
        if key == "screenshot-template" {
            self.shot_name = value.into();
        }
        self.set_property(key, value)
    }

    fn poll(&mut self) -> Vec<EngineEvent> {
        self.listen_for(0.0)
    }

    fn state(&self) -> &PlaybackState {
        &self.state
    }

    fn pass_timings(&self) -> Option<FrameTimings> {
        // With a render context, `vo-passes` is a VO query that the core must
        // forward to the render thread, i.e. the UI thread calling this: it
        // blocks until mpv's timeout (~230 ms, measured) and then returns
        // nothing (the libmpv VO does not implement it in 0.42). Never ask.
        if !self.render.is_null() {
            return None;
        }
        let json = self.get_string("vo-passes")?;
        let v: serde_json::Value = serde_json::from_str(&json).ok()?;
        let read = |key: &str| -> Vec<PassTiming> {
            v.get(key)
                .and_then(|a| a.as_array())
                .map(|a| {
                    a.iter()
                        .map(|p| PassTiming {
                            desc: p.get("desc").and_then(|d| d.as_str()).unwrap_or("").to_string(),
                            last_ns: p.get("last").and_then(|d| d.as_u64()).unwrap_or(0),
                            avg_ns: p.get("avg").and_then(|d| d.as_u64()).unwrap_or(0),
                            peak_ns: p.get("peak").and_then(|d| d.as_u64()).unwrap_or(0),
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        Some(FrameTimings { fresh: read("fresh"), redraw: read("redraw") })
    }

    fn heard_sounds(&self) -> Vec<HeardSound> {
        self.ask_heard();
        self.heard_now().map(|(path, stream, pts)| HeardSound { path, stream, pts, gain: self.gain_now() }).into_iter().collect()
    }

    fn take_frame_times(&mut self) -> Vec<f64> {
        self.frame_times.drain(..).collect()
    }

    fn clock_us(&self) -> i64 {
        unsafe { ffi::mpv_get_time_us(self.handle) }
    }

    fn set_video_lookahead(&mut self, seconds: f64) {
        // mpv's audio-delay: positive delays the sound against the picture
        // mpv shows; the caller shows each picture this much later, so both
        // stay in step and the samples themselves are never touched
        self.lookahead = seconds;
        let _ = self.set_property("audio-delay", &format!("{:.6}", self.lookahead + self.user_audio_delay));
    }

    fn set_audio_delay(&mut self, seconds: f64) {
        self.user_audio_delay = seconds;
        let _ = self.set_property("audio-delay", &format!("{:.6}", self.lookahead + self.user_audio_delay));
    }

    fn set_sub_delay(&mut self, seconds: f64) {
        let _ = self.set_property("sub-delay", &format!("{seconds:.6}"));
    }

    fn attach_gl(&mut self, get_proc_address: &dyn Fn(&CStr) -> *const c_void, display: NativeDisplay) -> Result<()> {
        if !self.render.is_null() {
            return Ok(());
        }
        let loader: &dyn Fn(&CStr) -> *const c_void = get_proc_address;
        let mut init = ffi::mpv_opengl_init_params {
            get_proc_address: Some(get_proc_trampoline),
            get_proc_address_ctx: &loader as *const _ as *mut c_void,
        };
        let api = cstr("opengl");
        // the renderer the whole picture path is built and tested on (the
        // clarity shaders are adapted to it, the ring takes its frames):
        // mpv 0.43 would switch every embedder that names none to gpu-next.
        // gpu-next comes in on purpose, measured first.
        let renderer = cstr("gpu");
        let mut params = vec![
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_API_TYPE, data: api.as_ptr() as *mut c_void },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_OPENGL_INIT_PARAMS,
                data: &mut init as *mut _ as *mut c_void,
            },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_RENDERER, data: renderer.as_ptr() as *mut c_void },
        ];
        // VA-API interop (AMD, Intel) needs the window system connection.
        match display {
            NativeDisplay::Wayland(d) if !d.is_null() => {
                params.push(ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_WL_DISPLAY, data: d })
            }
            NativeDisplay::X11(d) if !d.is_null() => {
                params.push(ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_X11_DISPLAY, data: d })
            }
            _ => {}
        }
        params.push(ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_INVALID, data: ptr::null_mut() });
        let mut ctx = ptr::null_mut();
        check(
            unsafe { ffi::mpv_render_context_create(&mut ctx, self.handle, params.as_mut_ptr()) },
            "mpv_render_context_create",
        )?;
        self.render = ctx;
        self.dolby_block = dolby::Block::new(get_proc_address);
        self.dolby_found.too_old.store(self.dolby_block.is_none(), Ordering::Relaxed);
        if let Some(w) = &self.wakeup {
            let d = &**w as *const Wakeup as *mut c_void;
            unsafe { ffi::mpv_render_context_set_update_callback(ctx, Some(on_wakeup), d) };
        }
        Ok(())
    }

    fn frame_ready(&mut self) -> bool {
        if self.render.is_null() {
            return false;
        }
        let ready = unsafe { ffi::mpv_render_context_update(self.render) & ffi::MPV_RENDER_UPDATE_FRAME != 0 };
        // a new file's first picture waits until mpv has been told what its
        // kind needs (one refresh or two): an HDR film after an ordinary one
        // was too bright for a sixth of a second
        if !ready && self.held.is_none() {
            // (the film stumbled and this picture stands: mpv has said meanwhile
            // which one it is. Not in a pause: then it has told of the next one)
            if self.state.paused {
                self.dolby_drawn = None;
            }
            if self.dolby_drawn.is_some_and(|t| t.elapsed() > STANDS) {
                self.dolby_drawn = None;
                // (one that waits for its moment to be drawn: that is the one
                // mpv spoke of)
                let waits = self.next_frame_info().flags & ffi::MPV_RENDER_FRAME_INFO_PRESENT != 0;
                if let (Some(b), false, false) = (self.dolby_block.as_mut(), waits, self.dolby_clock.jumps()) {
                    self.dolby_again |= b.stands_now(&self.dolby_found, &mut self.dolby_clock);
                }
            }
            self.dolby_once_more = std::mem::take(&mut self.dolby_again);
            return self.dolby_once_more;
        }
        if ready && self.last_films_picture() {
            return false;
        }
        if self.kind == Kind::New {
            self.ask_kind();
        }
        let since = *self.held_since.get_or_insert_with(Instant::now);
        let mut taken = false;
        match self.kind {
            Kind::Asked | Kind::Setting(_) if since.elapsed() < HOLD_MAX => {
                self.hold(ready);
                taken = true;
                // (rid of the picture, mpv mostly answers within a
                // millisecond: a refresh saved at every change of film)
                let t0 = Instant::now();
                while ready && matches!(self.kind, Kind::Asked | Kind::Setting(_)) && t0.elapsed() < ANSWER {
                    self.heard_early = self.listen_for(0.001);
                }
                if matches!(self.kind, Kind::Asked | Kind::Setting(_)) {
                    return false;
                }
                if self.kind == Kind::NotYet {
                    self.kind = Kind::New;
                }
            }
            // (no answer for so long: mpv is opening the file, and this was
            // a picture of the one before)
            Kind::NotYet | Kind::Asked => self.kind = Kind::New,
            _ => self.kind = Kind::Known,
        }
        if since.elapsed() < HOLD_MAX && self.dolby_block.as_ref().is_some_and(|b| b.awaits(&self.dolby_found)) {
            if !taken {
                self.hold(ready);
            }
            unsafe { ffi::mpv_get_property_async(self.handle, ASK_AGAIN, c"pause".as_ptr(), ffi::MPV_FORMAT_FLAG) };
            return false;
        }
        self.held_since = None;
        if ready && !taken {
            self.held = None;
        }
        true
    }

    fn next_frame_timing(&mut self) -> crate::FrameTiming {
        // (taken from mpv already, drawn now: `hold`)
        if let Some(t) = self.held.take() {
            self.due = Some((t, false));
            return t;
        }
        if self.render.is_null() {
            return crate::FrameTiming::default();
        }
        let info = self.next_frame_info();
        // render.h says target_time is in mpv_get_time_us()'s microseconds;
        // mpv 0.37+ keeps time in nanoseconds inside and hands that value
        // over unconverted (measured with 0.42: 1000x the clock). Tell the
        // units apart by size against the clock (a ratio of 1 or 1000).
        let now_us = unsafe { ffi::mpv_get_time_us(self.handle) };
        let mut target = info.target_time;
        if target > 50 * now_us.max(0) + 10_000_000 {
            target /= 1000;
        }
        let timing = crate::FrameTiming {
            target_us: if info.flags & ffi::MPV_RENDER_FRAME_INFO_PRESENT != 0 { target } else { 0 },
            // (or it is this player that wants the same picture once more)
            redraw: info.flags & ffi::MPV_RENDER_FRAME_INFO_REDRAW != 0 || (std::mem::take(&mut self.dolby_once_more) && info.flags & ffi::MPV_RENDER_FRAME_INFO_PRESENT == 0),
        };
        let new = info.flags & (ffi::MPV_RENDER_FRAME_INFO_PRESENT | ffi::MPV_RENDER_FRAME_INFO_REDRAW | ffi::MPV_RENDER_FRAME_INFO_REPEAT);
        self.due = Some((timing, new == ffi::MPV_RENDER_FRAME_INFO_PRESENT));
        timing
    }

    fn render(&mut self, target: RenderTarget) -> Result<()> {
        if self.render.is_null() {
            return Err(EngineError("render before attach_gl".into()));
        }
        self.held = None;
        // (one that was held is new when it is drawn at last, though mpv may
        // call it a redraw by then)
        let undrawn = std::mem::take(&mut self.undrawn);
        if self.dolby_found.get().dolby.is_some_and(|d| d.own_colours) {
            if self.dolby_block.is_some() && self.due.is_none() {
                // (the seek pictures' player never asks)
                self.next_frame_timing();
            }
            if let Some(b) = self.dolby_block.as_mut() {
                let now = unsafe { ffi::mpv_get_time_us(self.handle) } as f64 / 1e6;
                let (due, new) = self.due.take().unwrap_or_default();
                let new = undrawn || new;
                if new {
                    self.dolby_drawn = Some(Instant::now());
                }
                b.give(&self.dolby_found, &mut self.dolby_clock, now, (due, new), self.state.speed, self.state.paused);
            }
        }
        let RenderTarget::OpenGl { fbo, width, height, flip_y, internal_format } = target;
        let mut fbo = ffi::mpv_opengl_fbo { fbo: fbo as i32, w: width, h: height, internal_format: internal_format as i32 };
        let mut flip: i32 = flip_y as i32;
        // Never block the UI thread waiting for the frame's display time: the
        // UI keeps animating at the display rate between video frames.
        let mut block: i32 = 0;
        let mut params = [
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_OPENGL_FBO, data: &mut fbo as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_FLIP_Y, data: &mut flip as *mut _ as *mut c_void },
            ffi::mpv_render_param {
                type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                data: &mut block as *mut _ as *mut c_void,
            },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_INVALID, data: ptr::null_mut() },
        ];
        check(unsafe { ffi::mpv_render_context_render(self.render, params.as_mut_ptr()) }, "render")
    }

    fn report_swap(&mut self) {
        if !self.render.is_null() {
            unsafe { ffi::mpv_render_context_report_swap(self.render) };
        }
    }

    fn detach_gl(&mut self) {
        if !self.render.is_null() {
            unsafe {
                ffi::mpv_render_context_set_update_callback(self.render, None, ptr::null_mut());
                ffi::mpv_render_context_free(self.render);
            }
            self.render = ptr::null_mut();
        }
    }
}

impl Drop for MpvEngine {
    fn drop(&mut self) {
        // The render context must be freed with its GL context current; the
        // UI does that in its teardown. If it did not, leak it rather than
        // touch GL without a context.
        self.ramp = None;
        unsafe {
            ffi::mpv_set_wakeup_callback(self.handle, None, ptr::null_mut());
            ffi::mpv_terminate_destroy(self.handle);
        }
        dolby::gone(&self.dolby_found);
    }
}

fn default_shader_cache() -> PathBuf {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".cache")))
        .unwrap_or_else(std::env::temp_dir);
    base.join("ah-video-engine/shaders")
}

/// Adapt a user shader written for libplacebo (gpu-next) to mpv's legacy
/// `gpu` renderer, which the render API uses up to mpv 0.42:
/// - it refuses a hook that writes a plane back with more components than
///   the plane has (ArtCNN's last pass writes LUMA as a vec4): clamp
///   `//!COMPONENTS` of passes storing into LUMA/ALPHA (1) or CHROMA (2);
/// - it pastes pass bodies after its own header, so `#extension` lines end
///   up mid-source: drop them (see below).
/// Returns a cached copy, or the original path when nothing needed changing.
pub fn adapt_for_legacy_gpu(src: &Path, cache: &Path) -> std::io::Result<PathBuf> {
    let text = std::fs::read_to_string(src)?;
    let lines: Vec<&str> = text.lines().collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut changed = false;
    let mut i = 0;
    while i < lines.len() {
        // mpv's legacy renderer pastes pass bodies after its own GLSL header,
        // so an `#extension` inside a user shader is no longer at the top and
        // strict compilers (NVIDIA, GLSL 4.6) reject it. Shaders that use one
        // guard it with #ifdef and fall back, so dropping the line is safe.
        if lines[i].trim_start().starts_with("#extension") {
            out.push(format!("// (removed for mpv's gpu renderer) {}", lines[i].trim()));
            changed = true;
            i += 1;
            continue;
        }
        if !lines[i].starts_with("//!") {
            out.push(lines[i].to_string());
            i += 1;
            continue;
        }
        // one pass header = a run of //! lines
        let start = i;
        while i < lines.len() && lines[i].starts_with("//!") {
            i += 1;
        }
        let header = &lines[start..i];
        let word = |l: &str| l.trim_start_matches("//!").split_whitespace().next().unwrap_or("").to_string();
        let args = |l: &str| l.trim_start_matches("//!").split_whitespace().skip(1).map(str::to_string).collect::<Vec<_>>();
        let saves = header.iter().any(|l| word(l) == "SAVE" && args(l).first().map(|a| a != "HOOKED").unwrap_or(false));
        let hooks: Vec<String> = header.iter().filter(|l| word(l) == "HOOK").flat_map(|l| args(l)).collect();
        let max = if saves {
            None
        } else if hooks.iter().any(|h| h == "LUMA" || h == "ALPHA") {
            Some(1)
        } else if hooks.iter().any(|h| h == "CHROMA") {
            Some(2)
        } else {
            None
        };
        for l in header {
            if let (Some(max), "COMPONENTS") = (max, word(l).as_str()) {
                let n: u32 = args(l).first().and_then(|a| a.parse().ok()).unwrap_or(max);
                if n > max {
                    out.push(format!("//!COMPONENTS {max}"));
                    changed = true;
                    continue;
                }
            }
            out.push(l.to_string());
        }
    }
    if !changed {
        return Ok(src.to_path_buf());
    }
    std::fs::create_dir_all(cache)?;
    let stem = src.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    // hash of the source and of these rules, so neither an updated shader
    // nor a change here ever reuses a stale copy
    const RULES_VERSION: &str = "legacy-gpu-2";
    let mut h: u64 = 0xcbf29ce484222325;
    for b in RULES_VERSION.as_bytes().iter().chain(text.as_bytes()) {
        h = (h ^ *b as u64).wrapping_mul(0x100000001b3);
    }
    let dst = cache.join(format!("{stem}.legacy-gpu.{h:016x}.glsl"));
    if !dst.exists() {
        std::fs::write(&dst, out.join("\n") + "\n")?;
    }
    Ok(dst)
}

#[cfg(test)]
mod heard_tests {
    use super::*;
    use crate::{AudioStream, heard_source};

    #[test]
    fn a_reply_is_dated_halfway() {
        let asked = Instant::now();
        let answered = asked + Duration::from_millis(40);
        assert_eq!(reply_moment(asked, answered), asked + Duration::from_millis(20));
        // (an answer read "before" its question: the question's moment)
        assert_eq!(reply_moment(answered, asked), answered);
    }

    #[test]
    fn a_place_is_carried_while_it_plays_only() {
        assert_eq!(carried(10.0, 0.5, false, 1.0), Some(10.5));
        assert_eq!(carried(10.0, 0.5, false, 2.0), Some(11.0));
        assert_eq!(carried(10.0, 0.5, false, -1.0), Some(10.0));
        // paused or at its end: held, however old the answer
        assert_eq!(carried(10.0, 0.5, true, 1.0), Some(10.0));
        assert_eq!(carried(10.0, 30.0, true, 1.0), Some(10.0));
        // playing, an answer over a second old is not trusted
        assert_eq!(carried(10.0, 1.5, false, 1.0), None);
    }

    #[test]
    fn the_stream_as_ffmpeg_finds_it() {
        let p = || PathBuf::from("/m/a.flac");
        // FFmpeg's own demuxer: its index
        let t = r#"{"id":1,"type":"audio","ff-index":2,"external":false}"#;
        assert_eq!(heard_source(p(), Some("lavf"), Some(t)), (p(), AudioStream::Index(2)));
        // mpv's own Matroska demuxer: the n-th audio stream
        let k = || PathBuf::from("/m/b.mka");
        let t = r#"{"id":2,"type":"audio","ff-index":3,"external":false}"#;
        assert_eq!(heard_source(k(), Some("mkv"), Some(t)), (k(), AudioStream::Nth(1)));
        // unknown demuxer or track: the first audio
        assert_eq!(heard_source(p(), None, None), (p(), AudioStream::Nth(0)));
        assert_eq!(heard_source(p(), Some("lavf"), Some("not json")), (p(), AudioStream::Nth(0)));
        // an external track: its own file
        let t = r#"{"id":3,"type":"audio","ff-index":0,"external":true,"external-filename":"/m/dub.ac3"}"#;
        assert_eq!(heard_source(PathBuf::from("/m/v.mp4"), Some("lavf"), Some(t)), (PathBuf::from("/m/dub.ac3"), AudioStream::Index(0)));
        let t = r#"{"id":3,"type":"audio","ff-index":1,"external":true,"external-filename":"/m/dub.mka"}"#;
        assert_eq!(heard_source(PathBuf::from("/m/v.mp4"), Some("lavf"), Some(t)).1, AudioStream::Nth(0));
        let t = r#"{"id":3,"type":"audio","external":true}"#;
        assert_eq!(heard_source(p(), Some("lavf"), Some(t)).1, AudioStream::Unreadable);
        // a CUE sheet or an EDL: not one file FFmpeg reads the same way
        assert_eq!(heard_source(PathBuf::from("/m/album.cue"), Some("cue"), None).1, AudioStream::Unreadable);
        assert_eq!(heard_source(PathBuf::from("/m/ALBUM.CUE"), None, None).1, AudioStream::Unreadable);
        assert_eq!(heard_source(PathBuf::from("/m/x.edl"), Some("edl"), None).1, AudioStream::Unreadable);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_stays() {
        use std::os::unix::ffi::OsStrExt;
        let raw = b"/m/caf\xe9.flac\0";
        let p = unsafe { c_path(raw.as_ptr() as *const c_char) };
        assert_eq!(p.as_os_str().as_bytes(), &raw[..raw.len() - 1]);
    }
}
