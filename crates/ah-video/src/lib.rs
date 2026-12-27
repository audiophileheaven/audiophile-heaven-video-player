// SPDX-License-Identifier: GPL-3.0-or-later
//! The `VideoEngine` interface: the only door between the UI and whatever
//! decodes and renders video. Today one implementation, [`mpv::MpvEngine`]
//! (libmpv render API over OpenGL). A full own engine (FFmpeg + libplacebo)
//! must be able to replace it piece by piece, so nothing mpv-specific leaks
//! through this file: no mpv handles, no mpv option names in the typed calls
//! (the `expert_option` escape hatch is the one exception and is named as
//! such).

use std::ffi::{CStr, c_void};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub mod mpv;

/// Where the engine draws a frame. New variants (D3D11 texture on Windows,
/// a Vulkan image for an own libplacebo renderer) are added here without
/// touching the UI's calls.
#[derive(Clone, Copy, Debug)]
pub enum RenderTarget {
    /// An OpenGL framebuffer object in the context that was current when
    /// [`VideoEngine::attach_gl`] ran. `fbo = 0` is the default framebuffer.
    OpenGl { fbo: u32, width: i32, height: i32, flip_y: bool, internal_format: u32 },
}

/// When the frame that is ready to render should be seen, on the engine's
/// clock ([`VideoEngine::clock_us`]).
#[derive(Clone, Copy, Debug, Default)]
pub struct FrameTiming {
    /// 0 when the frame has no time of its own (a redraw, paused).
    pub target_us: i64,
    /// The same frame drawn again (an option changed, a resize).
    pub redraw: bool,
}

/// The window system connection, for zero-copy hardware decoding interop
/// (VA-API needs it; NVIDIA's CUDA interop does not).
#[derive(Clone, Copy, Debug)]
pub enum NativeDisplay {
    None,
    /// `struct wl_display *`
    Wayland(*mut c_void),
    /// Xlib `Display *`
    X11(*mut c_void),
}

#[derive(Clone, Copy, Debug)]
pub enum Seek {
    Absolute(f64),
    Relative(f64),
    /// 0.0..=1.0 of the duration.
    Fraction(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SeekPrecision {
    /// Land on the exact frame (decodes from the previous keyframe).
    Exact,
    /// Land on the nearest keyframe (fast, coarse).
    Keyframe,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrackKind {
    Video,
    Audio,
    Subtitle,
}

#[derive(Clone, Debug)]
pub struct Track {
    pub id: i64,
    pub kind: TrackKind,
    pub title: String,
    pub lang: String,
    pub codec: String,
    pub external: bool,
    /// An external track's own file (its path), empty for one in the file.
    pub external_file: String,
    pub selected: bool,
    /// A cover (mpv's `albumart`: a picture embedded in a song, or a
    /// cover.jpg beside it), not a video.
    pub albumart: bool,
    /// Marked by the file: only what has to be read with any sound; the one
    /// to start with.
    pub forced: bool,
    pub default: bool,
}

impl Track {
    /// Short human label: "english · ass · external".
    pub fn label(&self) -> String {
        let mut parts = Vec::new();
        if !self.title.is_empty() {
            parts.push(self.title.clone());
        }
        if !self.lang.is_empty() {
            parts.push(self.lang.clone());
        }
        if !self.codec.is_empty() {
            parts.push(self.codec.clone());
        }
        if self.external {
            parts.push("external".into());
        }
        if parts.is_empty() {
            format!("track {}", self.id)
        } else {
            parts.join(" · ")
        }
    }
}

#[derive(Clone, Debug)]
pub struct Chapter {
    pub time: f64,
    pub title: String,
}

/// Deband strength in libplacebo's own units (pl_deband_params), so the
/// numbers carry over unchanged to any engine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Deband {
    pub iterations: u32,
    pub threshold: f64,
    pub radius: f64,
    pub grain: f64,
}

impl Deband {
    /// Smooths gradient steps, no measurable detail loss.
    pub const STANDARD: Deband = Deband { iterations: 2, threshold: 4.0, radius: 16.0, grain: 4.0 };
    /// For starved web video, after CPU deblocking.
    pub const STRONG: Deband = Deband { iterations: 4, threshold: 7.0, radius: 24.0, grain: 6.0 };
}

/// What a video's frames are, and with that how its comb lines are taken out:
/// nothing (whole), every field a picture of its own (television), the fields
/// of each picture put together again (film).
pub use ah_comb::Kind as Comb;

/// The same for a whole file: from when on it is what.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct CombPlan {
    pub parts: Vec<(f64, Comb)>,
    /// The file's frames a second (0: as the file says).
    pub fps: f64,
    /// Its pictures' format once they are in memory, as the engine names it
    /// ("" when that is not known).
    pub format: String,
}

impl CombPlan {
    pub fn at(&self, t: f64) -> Comb {
        self.parts.iter().rev().find(|p| p.0 <= t).or(self.parts.first()).map_or(Comb::Whole, |p| p.1)
    }
}

/// FFmpeg's deblock filter settings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Deblock {
    pub strong: bool,
    pub block: u32,
}

/// How audio leaves the player.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioPath {
    /// Precision volume: the gain is a 64-bit float multiply (no 1/256
    /// integer steps), metered, then a look-ahead limiter that is
    /// bit-transparent until a peak would pass its ceiling (0 dBFS at or
    /// below unity gain, -1 dBFS above); 32-bit float to the sound server.
    Precision,
    /// Unity gain, no filters, no resampling, exclusive where the sound
    /// server allows it: the samples reach the device untouched.
    BitPerfect,
}

#[derive(Clone, Debug, Default)]
pub struct VideoInfo {
    pub codec: String,
    pub width: i64,
    pub height: i64,
    pub fps: f64,
    pub pixel_format: String,
    pub hwdec: String,
    /// The display aspect (sample aspect applied, before rotation); 0 =
    /// not known yet.
    pub aspect: f64,
    /// The file's own rotation in degrees (the player's is added on top).
    pub rotate: i64,
    /// Dolby Vision that no ordinary player can show as it is stored.
    pub dolby: Option<DolbyVision>,
}

/// A film in Dolby Vision without a fallback picture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DolbyVision {
    pub profile: u8,
    /// It is shown in its own colours (no: the filter for it is missing here,
    /// or failed, and the picture is green and red).
    pub own_colours: bool,
}

#[derive(Clone, Debug, Default)]
pub struct AudioInfo {
    pub codec: String,
    pub format: String,
    pub rate: i64,
    /// channels in the decoded audio (0 = unknown)
    pub channels: i64,
    pub out_format: String,
    pub out_rate: i64,
    pub output: String,
    /// Peak after the precision gain, dBFS, over the meter's last window
    /// (None when not metered: bit-perfect, no audio).
    pub peak_db: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct PlaybackState {
    pub path: String,
    pub title: String,
    /// the file's own tags (songs mostly), empty when it has none
    pub artist: String,
    pub album: String,
    pub position: f64,
    pub duration: f64,
    pub paused: bool,
    pub ended: bool,
    /// nothing runs: no file, one still opening or that would not open, a
    /// buffer being filled (mpv's core-idle)
    pub idle: bool,
    pub seeking: bool,
    pub volume: f64,
    pub muted: bool,
    pub speed: f64,
    /// frames the video output dropped in this file (mpv's frame-drop-count)
    pub drops: i64,
    /// the engine's own audio/video offset (seconds; mpv's avsync)
    pub avsync: f64,
    pub video: VideoInfo,
    pub audio: AudioInfo,
}

/// GPU time of one render pass (one shader stage), from the renderer's own
/// timer queries. `desc` is the renderer's description, e.g. "ArtCNN (Conv-4)".
#[derive(Clone, Debug)]
pub struct PassTiming {
    pub desc: String,
    pub last_ns: u64,
    pub avg_ns: u64,
    pub peak_ns: u64,
}

#[derive(Clone, Debug, Default)]
pub struct FrameTimings {
    /// Passes run when a new video frame is rendered.
    pub fresh: Vec<PassTiming>,
    /// Passes run when the same frame is redrawn (OSD, resize).
    pub redraw: Vec<PassTiming>,
}

impl FrameTimings {
    pub fn fresh_total_avg_ms(&self) -> f64 {
        self.fresh.iter().map(|p| p.avg_ns as f64).sum::<f64>() / 1e6
    }
}

#[derive(Clone, Debug)]
pub enum EngineEvent {
    FileLoaded,
    /// Playback (re)started: first frame after a load or a seek is ready.
    PlaybackRestart,
    /// A seek began: frames from before it will not come any more.
    Seek,
    VideoReconfig,
    EndOfFile,
    Log { level: String, text: String },
    Shutdown,
}

#[derive(Debug)]
pub struct EngineError(pub String);

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for EngineError {}

pub type Result<T> = std::result::Result<T, EngineError>;

/// Called from any engine thread when the UI should call [`VideoEngine::poll`]
/// and redraw. Must be cheap and must not call back into the engine.
pub type Wakeup = Arc<dyn Fn() + Send + Sync>;

/// A sound being heard, for the visualizers: the file it comes from (an
/// external audio track's own file), which of its audio streams, where in it
/// the sound heard now is (mpv's `audio-pts`, the output's delay counted)
/// and its gain (a blend). The file, the stream and the place are one
/// moment's: asked together.
#[derive(Clone, Debug, PartialEq)]
pub struct HeardSound {
    /// mpv's own bytes (a name that is not UTF-8 stays as it is).
    pub path: std::path::PathBuf,
    pub stream: AudioStream,
    pub pts: f64,
    pub gain: f64,
}

/// Which audio stream of a file is heard, as another FFmpeg can find it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AudioStream {
    /// FFmpeg's index of the stream (mpv read the file through FFmpeg).
    Index(i64),
    /// The file's n-th audio stream, from 0 (mpv's own demuxer, Matroska
    /// say: its index need not be FFmpeg's).
    Nth(i64),
    /// Not one file FFmpeg can read the same way (a CUE sheet, an EDL).
    Unreadable,
}

impl Default for AudioStream {
    fn default() -> Self {
        AudioStream::Nth(0)
    }
}

/// Where the sound heard comes from: mpv's `path`, its `current-demuxer`
/// and its `current-tracks/audio` (JSON, as mpv writes a node).
pub fn heard_source(path: std::path::PathBuf, demuxer: Option<&str>, track: Option<&str>) -> (std::path::PathBuf, AudioStream) {
    let ext = |p: &std::path::Path| p.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).unwrap_or_default();
    if matches!(demuxer, Some("cue" | "edl" | "timeline")) || ext(&path) == "cue" || ext(&path) == "edl" {
        return (path, AudioStream::Unreadable);
    }
    let t = track.and_then(|t| serde_json::from_str::<serde_json::Value>(t).ok());
    let num = |k: &str| t.as_ref().and_then(|t| t.get(k)).and_then(|v| v.as_i64());
    let matroska = |p: &std::path::Path| matches!(ext(p).as_str(), "mkv" | "mka" | "mk3d" | "webm");
    if t.as_ref().and_then(|t| t.get("external")).and_then(|v| v.as_bool()) == Some(true) {
        // its own file (opened through FFmpeg unless it is Matroska)
        let Some(f) = t.as_ref().and_then(|t| t.get("external-filename")).and_then(|v| v.as_str()) else {
            return (path, AudioStream::Unreadable);
        };
        let f = std::path::PathBuf::from(f);
        let s = match num("ff-index") {
            Some(i) if !matroska(&f) => AudioStream::Index(i),
            _ => AudioStream::Nth(0),
        };
        return (f, s);
    }
    match (demuxer, num("ff-index")) {
        (Some("lavf"), Some(i)) => (path, AudioStream::Index(i)),
        // mpv numbers a file's audio tracks from 1 in its order, before
        // any external one
        _ => (path, AudioStream::Nth(num("id").map_or(0, |id| (id - 1).max(0)))),
    }
}

pub trait VideoEngine {
    /// Short name for the console ("mpv 0.42.0 / gpu").
    fn describe(&self) -> String;

    fn set_wakeup(&mut self, wakeup: Wakeup);

    /// Open a file, starting at `start` seconds when given (resume).
    fn load(&mut self, path: &Path, start: Option<f64>) -> Result<()>;
    fn set_paused(&mut self, paused: bool);
    fn seek(&mut self, to: Seek, precision: SeekPrecision);
    /// mpv-style volume: 100 = unity gain; above 100 amplifies.
    fn set_volume(&mut self, percent: f64);
    fn set_mute(&mut self, muted: bool);
    fn set_speed(&mut self, speed: f64);
    fn set_audio_path(&mut self, path: AudioPath) -> Result<()>;
    /// Which kinds of sound leave the player undecoded, for a receiver
    /// (mpv's `audio-spdif`: "ac3,dts"); empty: none.
    fn set_passthrough(&mut self, codecs: &str);
    /// Precision path gain as a factor (1.0 = unity). Moves the limiter's
    /// ceiling to -1 dBFS above unity (0 dBFS otherwise).
    fn set_gain(&mut self, gain: f64);
    /// The gain has come to rest: make it survive seeks and file changes.
    fn settle_gain(&mut self);
    /// Load an external subtitle file and show it.
    fn add_subtitle(&mut self, path: &Path);
    /// Pick a subtitle track (None = off).
    fn set_subtitle(&mut self, id: Option<i64>);
    /// The same for the file playing now alone: the next one starts with the
    /// track it would have had.
    fn subtitle_of_this_file(&mut self, id: Option<i64>);
    /// Subtitle size factor (1.0 = our default size).
    fn set_sub_scale(&mut self, scale: f64);
    /// Plain-text subtitles' distance from the bottom, in mpv's scaled
    /// pixels (a 720-pixel-high screen): above the control bar, in a film's
    /// black bar.
    fn set_sub_margin(&mut self, units: i64);
    /// Lifts bottom-placed subtitles, in percent of the way up (mpv's
    /// `sub-pos`: 100 = their own place, less = higher). Lines placed at the
    /// top stay. It moves ASS lines too: only for plain-text subtitles.
    fn set_sub_pos(&mut self, percent: f64);
    /// Smooth motion: frames resampled to the display's refresh and blended
    /// between (mpv's display-resample + interpolation). `display_hz` is
    /// the monitor's refresh (the render API cannot ask the display);
    /// `tscale` the blending filter. Off: audio-synced frames as encoded.
    fn set_smooth_motion(&mut self, on: bool, display_hz: f64, tscale: &str);
    fn frame_step(&mut self, forward: bool);

    fn tracks(&self) -> Vec<Track>;
    /// Whether `tracks` is the loaded file's whole list: false from a load
    /// until mpv has opened the file and answered for it (before then a
    /// song and a video look alike: no picture yet).
    fn tracks_known(&self) -> bool {
        true
    }
    /// Whether the file has a video track, and whether it has a cover (an
    /// `albumart` one): asked every refresh, so kept from the list's last
    /// change, not read from it each time.
    fn pictures(&self) -> (bool, bool) {
        let t = self.tracks();
        let v = |art: bool| t.iter().any(|t| t.kind == TrackKind::Video && t.albumart == art);
        (v(false), v(true))
    }
    /// Select the next track of a kind (wrapping through "off" for
    /// subtitles); returns the new selection, None when off.
    fn cycle_track(&mut self, kind: TrackKind) -> Option<Track>;
    fn chapters(&self) -> Vec<Chapter>;
    /// Save a picture of the current frame (with subtitles) into `dir`.
    fn screenshot(&mut self, dir: &Path) -> Result<()>;
    /// Save the current picture as it is in the file (no subtitles, its own
    /// size) to `path`, its format from the extension: a song's embedded
    /// cover for the desktop's media controls (MPRIS). Asynchronous.
    fn save_picture(&mut self, path: &Path) -> Result<()>;

    /// Audio outputs as (id, human description); "auto" first.
    fn audio_devices(&self) -> Vec<(String, String)>;
    fn audio_device(&self) -> String;
    fn set_audio_device(&mut self, id: &str);
    /// Display aspect override (width / height), None = the file's own.
    fn set_aspect(&mut self, aspect: Option<f64>);
    /// Zoom as a power of two (0 = fit, 0.5 = ×1.41, -0.5 = ×0.71).
    fn set_zoom(&mut self, log2: f64);
    /// Clockwise rotation in degrees (0, 90, 180, 270).
    fn set_rotation(&mut self, degrees: i32);
    /// Remove gradient banding (deband) before any other picture step.
    fn set_deband(&mut self, params: Option<Deband>);
    /// CPU deblocking of starved video before upload. Needs decoded frames
    /// in system memory, so hardware decoding switches to copy-back while
    /// it is on. Returns the decoder mode now in use.
    fn set_deblock(&mut self, deblock: Option<Deblock>) -> String;
    /// How this file's comb lines are taken out, from now on and whenever it
    /// is opened. While another file plays, nothing changes.
    fn set_comb(&mut self, path: &Path, plan: CombPlan);
    /// What is done now with the file on screen.
    fn comb(&self) -> Comb;
    /// Final image scaler (e.g. "ewa_lanczossharp").
    /// This part of the file over and over (seconds, both exact), or not.
    /// The next file is not looped.
    fn set_loop(&mut self, part: Option<(f64, f64)>);
    fn set_scaler(&mut self, name: &str);
    /// Everything else about scaling at its cheapest (as mpv's own "fast"
    /// profile), or back at mpv's defaults: for a slow graphics card.
    fn set_simple_scaling(&mut self, on: bool);

    /// The picture's colours corrected for a screen, by its profile's file
    /// (ICC); none: as they are in the file. `keep`: a folder for the tables
    /// computed from it.
    fn set_screen_profile(&mut self, profile: Option<&Path>, keep: &Path);

    /// Replace the restore/upscale shader chain (empty = none). Files are
    /// mpv-style user shaders (`//!HOOK`), which libplacebo also reads, so the
    /// format survives an engine swap.
    fn set_shader_chain(&mut self, shaders: &[PathBuf]) -> Result<()>;

    /// Escape hatch for expert settings that have no typed call yet.
    fn expert_option(&mut self, key: &str, value: &str) -> Result<()>;

    /// Drain pending events and refresh [`state`](Self::state).
    fn poll(&mut self) -> Vec<EngineEvent>;
    fn state(&self) -> &PlaybackState;
    /// Per-pass GPU timings of the video renderer, if it measures them.
    fn pass_timings(&self) -> Option<FrameTimings>;
    /// The engine's clock in microseconds (frame target times use it).
    fn clock_us(&self) -> i64;
    /// The media time of each frame queued for rendering since the last
    /// call, oldest first, in the order the renderer hands them over; NaN
    /// marks a new file, infinity a seek (the next one is the time asked for,
    /// not a frame's).
    fn take_frame_times(&mut self) -> Vec<f64>;

    /// The sounds heard now, the one on screen first (the visualizers;
    /// call once a picture). Never waits on the engine: what it returns was
    /// asked at an earlier picture, carried forward to now.
    fn heard_sounds(&self) -> Vec<HeardSound> {
        Vec::new()
    }
    /// Show the picture this much earlier than its sound (seconds; 0 = in
    /// step): the caller holds every frame back by the same amount, so a
    /// motion engine sees frames ahead. The sound itself is untouched.
    fn set_video_lookahead(&mut self, seconds: f64);
    /// The listener's own sound delay (seconds; + later, − earlier), on top
    /// of the lookahead: a Bluetooth output's lag, a film's lip sync.
    fn set_audio_delay(&mut self, seconds: f64);
    /// Subtitles later (+) or earlier (−), seconds.
    fn set_sub_delay(&mut self, seconds: f64);

    // ---- rendering: UI thread, graphics context current ----

    /// Create the renderer in the current OpenGL context.
    fn attach_gl(&mut self, get_proc_address: &dyn Fn(&CStr) -> *const c_void, display: NativeDisplay)
    -> Result<()>;
    /// True when a new frame should be rendered (call once per UI frame).
    fn frame_ready(&mut self) -> bool;
    /// When the frame the next [`render`](Self::render) draws should be
    /// seen (call before rendering it).
    fn next_frame_timing(&mut self) -> FrameTiming;
    fn render(&mut self, target: RenderTarget) -> Result<()>;
    /// Tell the engine the frame reached the screen (for its timing).
    fn report_swap(&mut self);
    /// Destroy the renderer while the context is still current.
    fn detach_gl(&mut self);
}
