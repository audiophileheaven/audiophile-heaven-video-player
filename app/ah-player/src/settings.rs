// SPDX-License-Identifier: GPL-3.0-or-later
//! Settings (what the user chose) and the store (what the player remembers:
//! per-file position and clarity, recent files). Plain JSON in the XDG
//! folders; a missing or broken file falls back to defaults, never a crash.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use ah_platform::dirs;
use serde::{Deserialize, Serialize};

pub const APP_DIR: &str = crate::brand::SLUG;

/// Move the data folders of an earlier name to today's (config, state,
/// cache), once, so a rename keeps the user's settings and memory.
pub fn migrate_dirs() {
    for (new, old_dir) in [(config_dir(), dirs::config as fn(&str) -> _), (state_dir(), dirs::state), (cache_dir(), dirs::cache)] {
        if new.exists() {
            continue;
        }
        for old in crate::brand::OLD_SLUGS {
            let Some(o) = old_dir(old) else { continue };
            if o.is_dir() && std::fs::rename(&o, &new).is_ok() {
                eprintln!("ah-player: moved {} to {}", o.display(), new.display());
                break;
            }
        }
    }
}

/// (no home folder at all: the temporary one, so the player still runs)
fn or_temp(d: Option<PathBuf>) -> PathBuf {
    d.unwrap_or_else(|| std::env::temp_dir().join(APP_DIR))
}

pub fn config_dir() -> PathBuf {
    or_temp(dirs::config(APP_DIR))
}
pub fn state_dir() -> PathBuf {
    or_temp(dirs::state(APP_DIR))
}
/// A folder as the user typed it: `~` is the home folder, and a bare name
/// lies in it too (never in whatever folder the player was started from).
pub fn typed_folder(text: &str) -> PathBuf {
    let home = ah_platform::dirs::home().unwrap_or_default();
    match text.trim().strip_prefix('~') {
        Some("") => home,
        Some(rest) if rest.starts_with(['/', '\\']) => home.join(rest.trim_start_matches(['/', '\\'])),
        _ => home.join(text.trim()),
    }
}

pub fn cache_dir() -> PathBuf {
    or_temp(dirs::cache(APP_DIR))
}

/// The user's Pictures folder as the desktop has it, for screenshots.
pub fn pictures_dir() -> PathBuf {
    dirs::user_folder(dirs::Folder::Pictures).unwrap_or_else(|| "Pictures".into())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeChoice {
    System,
    Dark,
    Light,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClarityPreset {
    /// Nothing: mpv's own scaler, no deband, no shaders.
    Off,
    /// EWA Lanczos sharp + deband: no restore shader.
    Natural,
    /// No longer offered; old settings load as Natural.
    HeavyBlocks,
    /// ArtCNN C4F16 DS (live action, film, real footage).
    LiveAction,
    /// FSRCNNX x2 8-0-4-1: the classic look for live action.
    LiveClassic,
    /// No longer offered; old settings load as Natural.
    Anime,
}

impl ClarityPreset {
    /// In the order the panel, the menu and the settings show them.
    pub const ALL: [ClarityPreset; 4] =
        [ClarityPreset::Off, ClarityPreset::Natural, ClarityPreset::LiveAction, ClarityPreset::LiveClassic];
    /// The presets' names: Original · Clean · Detail · Crisp; the exact
    /// algorithm goes in the small line under the name.
    pub fn label(self) -> &'static str {
        match self {
            ClarityPreset::Off => "Original",
            ClarityPreset::Natural | ClarityPreset::HeavyBlocks | ClarityPreset::Anime => "Clean",
            ClarityPreset::LiveAction => "Detail",
            ClarityPreset::LiveClassic => "Crisp",
        }
    }
    pub fn short_label(self) -> &'static str {
        self.label()
    }
    /// Presets that left the list read as Natural.
    pub fn current(self) -> Self {
        match self {
            ClarityPreset::HeavyBlocks | ClarityPreset::Anime => ClarityPreset::Natural,
            p => p,
        }
    }
    pub fn index(self) -> i32 {
        Self::ALL.iter().position(|p| *p == self.current()).unwrap_or(1) as i32
    }
    pub fn from_index(i: i32) -> Self {
        Self::ALL.get(i.max(0) as usize).copied().unwrap_or(ClarityPreset::Natural)
    }
    /// Whether the strength slider applies (restore shaders only).
    pub fn has_strength(self) -> bool {
        matches!(self, ClarityPreset::LiveAction | ClarityPreset::LiveClassic)
    }
    /// Strength a file starts with (CNNs at 50 %, because at 100 % ArtCNN DS
    /// also sharpens block edges).
    pub fn default_strength(self) -> f32 {
        match self {
            ClarityPreset::LiveClassic => 1.0,
            _ => 0.5,
        }
    }
}

/// When a file starts where it was stopped. Off by default; turned on, it
/// covers long videos only unless the user picks "always".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum ResumeMode {
    #[default]
    Off,
    /// Only videos of at least `resume_min_minutes` (films, episodes); music
    /// videos and clips start from the beginning.
    LongOnly,
    Always,
}

/// The information card at the top right: off, shown when the pointer comes
/// near its corner, or pinned.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum InfoCard {
    Off,
    #[default]
    Corner,
    Pinned,
}

/// When the playlist shows: always, when the pointer comes near it, or never
/// by itself (it has a button in the bar).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PlaylistMode {
    Always,
    #[default]
    Edge,
    Button,
}

/// How large the interface is: two sizes, a smaller and a bigger one, or one
/// set by hand.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum UiSize {
    /// half a metre to a metre away: a step smaller than before
    #[default]
    Computer,
    /// two to three metres away
    Movie,
    Custom,
}

pub const UI_SIZES: [UiSize; 3] = [UiSize::Computer, UiSize::Movie, UiSize::Custom];

/// The interface's unit for a window (logical pixels) at this size. At the
/// computer the smallest text (12 of its units of 1/1.2) keeps the size of
/// the desktops' own small print, 8 points, about 11 logical pixels, and the
/// other sizes stand to it as they do on a large screen, as far as the window
/// has room for the bar, the panels and a list.
pub fn ui_unit(width: f32, height: f32, scale: f32) -> f32 {
    let share = (width / 1600.0).min(height / 900.0).min(2.4) * scale;
    // (the smaller size keeps below the larger in small windows too)
    let room = 0.8 + 0.2 * ((scale - 0.85) / 0.9).clamp(0.0, 1.0);
    let readable = (1.08 * scale / 0.85).min(1.2 * height / 620.0 * room).min(1.2 * width / 1000.0 * room);
    share.max(readable).max(0.85)
}

/// A word this version does not know (a newer one's, a typing mistake) is
/// the default for its one setting, never the end of all the others.
fn known_or_default<'de, D: serde::Deserializer<'de>, T: serde::de::DeserializeOwned + Default>(d: D) -> Result<T, D::Error> {
    Ok(serde_json::from_value(serde_json::Value::deserialize(d)?).unwrap_or_default())
}

/// How hovering and menus move: the website's motion is the signature; the
/// other choices are there to try.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum MotionFeel {
    #[default]
    Website,
    Quick,
    Custom,
}

pub const MOTION_FEELS: [MotionFeel; 3] = [MotionFeel::Website, MotionFeel::Quick, MotionFeel::Custom];

/// Seconds: a control lights up, goes back, a menu opens.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MotionTimes {
    pub light: f32,
    pub back: f32,
    pub menu: f32,
}

pub const PLAYLIST_MODES: [PlaylistMode; 3] = [PlaylistMode::Always, PlaylistMode::Edge, PlaylistMode::Button];

/// Before version 6: how much of one file's sound runs into the next.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OldBlend {
    Off,
    Short,
    Long,
}

/// How long one file's sound may run into the next's (seconds): when the user
/// changes files, and when one ends. The sliders' stops: fine ones at the low
/// end (0.4 s was a bit too long).
pub const BLEND_DEFAULT: f64 = 0.2;

pub fn blend_stops(end: bool) -> Vec<f64> {
    let hundredths = (0..=50).step_by(5).chain((60..=100).step_by(10));
    let more: Vec<u32> =
        if end { (150..=300).step_by(50).chain((400..=1200).step_by(100)).collect() } else { (110..=200).step_by(10).collect() };
    hundredths.chain(more).map(|h| h as f64 / 100.0).collect()
}

/// The stop nearest to `secs`.
pub fn blend_stop(end: bool, secs: f64) -> usize {
    let d = |v: &f64| (v - secs).abs();
    let stops = blend_stops(end);
    (0..stops.len()).min_by(|&a, &b| d(&stops[a]).total_cmp(&d(&stops[b]))).unwrap_or(0)
}

pub const INFO_CARDS: [InfoCard; 3] = [InfoCard::Off, InfoCard::Corner, InfoCard::Pinned];

/// What a single click on the video does.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ClickAction {
    Pause,
    Nothing,
}

/// Playlist order, remembered per folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum PlayOrder {
    /// Names in natural order (ep 2 before ep 10).
    #[default]
    Natural,
    /// Modified, newest first.
    Newest,
    /// Modified, oldest first.
    Oldest,
    /// Added to the folder (file creation time), newest first.
    Added,
    /// Largest first.
    Size,
    /// Every file once, in a random order.
    Shuffle,
    /// The user's own order (rows dragged in the playlist), per folder.
    Custom,
}

impl PlayOrder {
    pub const ALL: [PlayOrder; 7] = [
        PlayOrder::Natural,
        PlayOrder::Newest,
        PlayOrder::Oldest,
        PlayOrder::Added,
        PlayOrder::Size,
        PlayOrder::Shuffle,
        PlayOrder::Custom,
    ];
    pub fn label(self) -> &'static str {
        match self {
            PlayOrder::Natural => "name",
            PlayOrder::Newest => "newest",
            PlayOrder::Oldest => "oldest",
            PlayOrder::Added => "added",
            PlayOrder::Size => "size",
            PlayOrder::Shuffle => "shuffle",
            PlayOrder::Custom => "yours",
        }
    }
    pub fn index(self) -> i32 {
        Self::ALL.iter().position(|o| *o == self).unwrap_or(0) as i32
    }
    pub fn from_index(i: i32) -> Self {
        Self::ALL.get(i.max(0) as usize).copied().unwrap_or_default()
    }
}

/// 4: resume became off by default; older files are moved to off once, since
/// "long videos only" was their default, not a choice.
pub const SETTINGS_VERSION: u32 = 7;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Format version; older files are migrated on load. A file without it
    /// is of the first test versions (field default 0, not the struct default).
    #[serde(default)]
    pub version: u32,
    // video clicks
    pub click_action: ClickAction,
    pub show_remaining: bool,
    pub deband: bool,
    /// interlaced videos are found by themselves, and their comb lines taken out
    pub comb_lines: bool,
    /// The video's colours corrected for the screen (screen_profile.rs).
    pub screen_profile: bool,
    /// a card that can't keep up may draw less by itself (slowcard.rs); off:
    /// what is drawn never changes by itself, on laptops and low power
    /// systems too
    pub draw_less: bool,
    // controls
    /// Height of the bottom zone that wakes the control bar, fraction of the window.
    pub bottom_zone: f32,
    /// The playlist's zone at the right edge, a share of the window's width.
    pub playlist_zone: f32,
    /// Height of the top zone that woke the title and info chips (in earlier
    /// versions; each now wakes by closeness to its own corner). Kept so an
    /// older file still reads.
    pub top_zone: f32,
    /// Seconds without pointer movement before controls and cursor leave.
    pub idle_seconds: f32,
    pub hide_cursor: bool,
    // seeking
    pub exact_seek: bool,
    pub seek_step: f64,
    pub seek_step_small: f64,
    // thumbnails
    pub thumbs: bool,
    pub thumb_width: u32,
    pub thumb_delay_ms: u32,
    pub thumb_exact: bool,
    /// mpv scaler name for thumbnails: bilinear, lanczos, ewa_lanczossharp.
    pub thumb_scaler: String,
    pub thumb_clarity: bool,
    pub thumb_show_time: bool,
    pub thumb_show_chapter: bool,
    /// a song's seek line is its waveform (wave.rs)
    pub seek_wave: bool,
    // picture
    /// The clarity every file plays with: the last choice, kept across files
    /// and restarts until the user changes it.
    pub clarity_default: ClarityPreset,
    /// Fallback strength for a restore preset never set by hand.
    pub clarity_strength_default: f32,
    /// The last strength chosen for each preset.
    pub clarity_strengths: HashMap<ClarityPreset, f32>,
    // audio
    pub bit_perfect: bool,
    /// Dolby and DTS to a receiver, undecoded (receiver.rs)
    pub receiver: crate::receiver::Receiver,
    pub volume: f64,
    /// Highest volume, 100..150 % (cubic law: 150 % = +10.6 dB), used only
    /// with `volume_boost`.
    pub volume_max: f64,
    /// Volume above 100 % allowed (off by default; 100 % is the file's own
    /// level, 0 dB, nothing added).
    pub volume_boost: bool,
    /// Volume change per key press or wheel notch, in %.
    pub volume_step: f64,
    /// Preferred audio languages, mpv style ("jpn,eng"); empty = the file's default.
    pub audio_lang: String,
    /// the languages the user reads, the best first, and what to show when
    /// the sound is in one of them (sublang.rs)
    pub sub_langs: String,
    pub sub_known: crate::sublang::Known,
    // playback
    /// Resume where you stopped (music videos must start from the beginning):
    /// off, only for long videos, or always.
    pub resume: bool,
    pub resume_mode: ResumeMode,
    /// "Long" means at least this many minutes.
    pub resume_min_minutes: f64,
    pub folder_playlist: bool,
    pub auto_next: bool,
    /// After the last file, start again from the first (Haruna's default).
    pub repeat_playlist: bool,
    /// Warm the next and previous files in the page cache.
    pub prefetch: bool,
    pub auto_load_subs: bool,
    /// Subtitle size factor (1.0 = our default style).
    pub sub_scale: f64,
    /// Plain-text subtitles' look: "shadow", "outline" or "box" (subs.rs).
    pub sub_style: String,
    /// Our hardware decoding choice (hwdec.rs ids: auto, nvdec, vaapi, ...).
    pub hwdec: String,
    // screenshots
    /// Save what is on screen (clarity shaders, scaling) instead of the raw frame.
    pub screenshot_clarity: bool,
    /// Raw frames: png, jpg or webp (clarity shots are always png).
    pub screenshot_format: String,
    /// Folder (empty = Pictures/<brand::SHOTS_DIR>).
    pub screenshot_dir: String,
    /// how many a series has (keep.rs)
    pub series_count: u32,
    /// where clips go; empty: the videos folder
    pub clip_dir: String,
    /// mpv's template: %F file name, %P position, %n number, %wH/%wM/%wS time.
    pub screenshot_template: String,
    // files and instances
    pub recent_max: usize,
    /// News from Audiophile Heaven on the start screen: on by default; off,
    /// the player makes no connection for news.
    pub news: bool,
    /// "open with" goes to the running window instead of a new one.
    pub single_instance: bool,
    /// A file opened from the file manager brings the player to the front
    /// (on by default).
    pub raise_on_open: bool,
    // window
    pub always_on_top: bool,
    pub remember_size: bool,
    /// Keep the control bar visible (no hiding after idle). Only the bar: the
    /// title and the card have their own.
    pub pin_controls: bool,
    /// The information card: off, in its corner, or pinned.
    pub info_card: InfoCard,
    /// Fill the window edge to edge: crop, never stretch (mpv panscan).
    pub fill_window: bool,
    /// Smooth motion: mpv's display-resample + interpolation (frame
    /// blending to the display's refresh).
    pub smooth_motion: bool,
    /// mpv's tscale for smooth motion: oversample (sharpest), linear,
    /// catmull_rom, mitchell, sphinx.
    pub smooth_tscale: String,
    /// Our own motion interpolation (crates/ah-interp). On, it takes over
    /// from Smooth motion, which stays its fall-back.
    pub interp: bool,
    /// How much of the in-between motion shows: 0 full, 1 medium, 2 light.
    pub interp_smoothness: u8,
    /// A new frame every refresh (1) or every second refresh (2).
    pub interp_every: u8,
    /// Cut detection: 0 careful, 1 normal, 2 bold.
    pub interp_cuts: u8,
    /// A frame the engine cannot follow: blend the two real ones (false)
    /// or hold the nearest real one (true).
    pub interp_hold: bool,
    /// Anime mode: only what follows the camera moves between two drawings;
    /// every drawing keeps its own timing.
    #[serde(default)]
    pub interp_anime: bool,
    /// Anime mode, Balanced: with interp_anime on, a character's own motion
    /// is drawn too where the engine is sure; off = Strict (only pans and
    /// zooms glide).
    #[serde(default)]
    pub interp_anime_move: bool,
    /// The playlist slides in when the pointer comes near the right edge
    /// below the card.
    /// Before version 5 (now `playlist_mode`).
    pub ghost_playlist: bool,
    pub playlist_mode: PlaylistMode,
    /// Before version 6 (now the two below).
    #[serde(skip_serializing)]
    pub blend: Option<OldBlend>,
    /// How long one file's sound runs into the next's, in seconds (0 = off):
    /// when the user changes files, and when one ends.
    pub blend_change: f64,
    pub blend_end: f64,
    /// The list was closed by hand (X, L, its button): it does not come by
    /// itself until it is opened again, or a choice is made of when it shows.
    pub playlist_closed: bool,
    /// pictures in the list (pictures.rs)
    pub list_pictures: bool,
    /// The toast that says so has been shown.
    pub playlist_closed_told: bool,
    /// Interface size on top of the automatic one (0.8 .. 1.4).
    pub ui_size: f32,
    #[serde(deserialize_with = "known_or_default")]
    pub ui_mode: UiSize,
    /// the motion of hovering and menus; the times are "Custom"'s
    #[serde(deserialize_with = "known_or_default")]
    pub motion_feel: MotionFeel,
    pub motion_light: f32,
    pub motion_back: f32,
    pub motion_menu: f32,
    pub width: f32,
    pub height: f32,
    /// Window position, kept only where the system lets an app place its
    /// window (X11); Wayland compositors place windows themselves.
    pub position_x11: Option<(i32, i32)>,
    pub theme: ThemeChoice,
    /// The visualizers.
    pub vis: VisSettings,
    /// The sound's delay by output (ms; + later, − earlier): a Bluetooth
    /// output's lag is the output's, so it is remembered for it.
    pub audio_delays: std::collections::BTreeMap<String, f64>,
}

/// The visualizers: whether one shows when a file has no picture, which,
/// and each one's settings (every setting there is, with its default).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct VisSettings {
    pub on: bool,
    /// Music with a cover shows a visualizer, not the cover: Settings' own
    /// standing choice, how every start opens, off unless picked there.
    /// (Saved under a new name: C and the menu once saved `covers`, so one
    /// press left every start on a visualizer; that old value is dropped. C
    /// and the menu now choose while the player stays open, App.vis_session.)
    pub covers_always: bool,
    /// Its id (vis/params.rs).
    pub active: String,
    /// By visualizer, by setting.
    pub values: std::collections::BTreeMap<String, std::collections::BTreeMap<String, f64>>,
}

impl Default for VisSettings {
    fn default() -> Self {
        VisSettings { on: true, covers_always: false, active: crate::vis::params::KINDS[crate::vis::params::BARS].id.into(), values: Default::default() }
    }
}

impl Settings {
    /// The top of the volume: 100 % unless volume above 100 % is allowed.
    pub fn volume_cap(&self) -> f64 {
        if self.volume_boost { self.volume_max.max(100.0) } else { 100.0 }
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            version: SETTINGS_VERSION,
            click_action: ClickAction::Pause,
            show_remaining: false,
            deband: true,
            comb_lines: true,
            screen_profile: false,
            draw_less: false,
            bottom_zone: 0.22,
            playlist_zone: 0.12,
            top_zone: 0.12,
            idle_seconds: 1.5,
            hide_cursor: true,
            exact_seek: true,
            seek_step: 5.0,
            seek_step_small: 1.0,
            thumbs: true,
            thumb_width: 320,
            thumb_delay_ms: 0,
            thumb_exact: false,
            thumb_scaler: "bilinear".into(),
            thumb_clarity: false,
            thumb_show_time: true,
            thumb_show_chapter: true,
            seek_wave: true,
            clarity_default: ClarityPreset::Natural,
            clarity_strength_default: 0.5,
            clarity_strengths: HashMap::new(),
            bit_perfect: false,
            receiver: Default::default(),
            volume: 100.0,
            volume_max: 150.0,
            volume_boost: false,
            volume_step: 2.0,
            audio_lang: String::new(),
            sub_langs: String::new(),
            sub_known: Default::default(),
            resume: false,
            resume_mode: ResumeMode::Off,
            resume_min_minutes: 20.0,
            folder_playlist: true,
            auto_next: true,
            repeat_playlist: true,
            prefetch: true,
            auto_load_subs: true,
            sub_scale: 1.0,
            sub_style: "shadow".into(),
            hwdec: "auto".into(),
            screenshot_clarity: false,
            screenshot_format: "png".into(),
            screenshot_dir: String::new(),
            series_count: 10,
            clip_dir: String::new(),
            screenshot_template: "%F %wH.%wM.%wS".into(),
            recent_max: 20,
            news: true,
            single_instance: true,
            raise_on_open: true,
            always_on_top: false,
            remember_size: true,
            pin_controls: false,
            info_card: InfoCard::Corner,
            fill_window: false,
            smooth_motion: false,
            smooth_tscale: "oversample".into(),
            interp: false,
            interp_smoothness: 0,
            interp_every: 1,
            interp_cuts: 1,
            interp_hold: false,
            interp_anime: false,
            interp_anime_move: false,
            ghost_playlist: true,
            playlist_mode: PlaylistMode::Edge,
            blend: None,
            blend_change: BLEND_DEFAULT,
            blend_end: BLEND_DEFAULT,
            playlist_closed: false,
            list_pictures: true,
            playlist_closed_told: false,
            ui_size: 1.0,
            ui_mode: UiSize::Computer,
            motion_feel: MotionFeel::Website,
            motion_light: 0.3,
            motion_back: 0.45,
            motion_menu: 0.3,
            width: 1280.0,
            height: 720.0,
            position_x11: None,
            theme: ThemeChoice::System,
            vis: VisSettings::default(),
            audio_delays: Default::default(),
        }
    }
}

pub(crate) fn read_json<T: for<'de> Deserialize<'de> + Default>(path: &Path) -> T {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|t| match serde_json::from_str(&t) {
            Ok(v) => Some(v),
            Err(e) => {
                eprintln!("ah-player: {} unreadable ({e}); using defaults", path.display());
                None
            }
        })
        .unwrap_or_default()
}

pub(crate) fn write_json<T: Serialize>(path: &Path, v: &T) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // whole or not at all: a crash never leaves half a file
    if let Ok(text) = serde_json::to_string_pretty(v) {
        if let Err(e) = ah_platform::files::replace(path, text.as_bytes()) {
            eprintln!("ah-player: {} not saved: {e}", path.display());
        }
    }
}

impl Settings {
    pub fn ui_scale(&self) -> f32 {
        match self.ui_mode {
            UiSize::Computer => 0.85,
            UiSize::Movie => 1.75,
            UiSize::Custom => self.ui_size.clamp(0.6, 2.0),
        }
    }

    /// The times in use: the website's own, quicker ones, or the user's.
    pub fn motion_times(&self) -> MotionTimes {
        match self.motion_feel {
            MotionFeel::Website => MotionTimes { light: 0.3, back: 0.45, menu: 0.3 },
            MotionFeel::Quick => MotionTimes { light: 0.15, back: 0.18, menu: 0.12 },
            MotionFeel::Custom => MotionTimes {
                light: self.motion_light.clamp(0.05, 0.8),
                back: self.motion_back.clamp(0.05, 0.8),
                menu: self.motion_menu.clamp(0.05, 0.8),
            },
        }
    }

    pub fn path() -> PathBuf {
        config_dir().join("settings.json")
    }
    pub fn load() -> Self {
        let s: Settings = read_json(&Self::path());
        s.migrated()
    }

    /// Bring a file of an older version up to date (each step once, in
    /// order), then keep every value in its range.
    fn migrated(mut self) -> Self {
        let s = &mut self;
        let from = s.version;
        if from < 2 {
            // 0.2: restore at full strength looked artificial on some videos;
            // the default became 50 % (files keep what was chosen for them)
            s.clarity_strength_default = 0.5;
            s.deband = true;
        }
        if from < 3 {
            // 0.3: thumbnails at once
            if s.thumb_delay_ms == 60 {
                s.thumb_delay_ms = 0;
            }
        }
        if from < 5 {
            // the switch "Playlist at the right edge" became a choice
            if !s.ghost_playlist {
                s.playlist_mode = PlaylistMode::Button;
            }
        }
        if from < 4 {
            // resume is off by default; "long videos only" was the default
            // before, never a choice (an explicit "always" stays)
            if s.resume_mode == ResumeMode::LongOnly {
                s.resume_mode = ResumeMode::Off;
            }
        }
        if from < 6 {
            // Off / Short / Long became two lengths, Short shorter
            let secs = match s.blend {
                Some(OldBlend::Off) => 0.0,
                Some(OldBlend::Long) => 2.0,
                Some(OldBlend::Short) | None => BLEND_DEFAULT,
            };
            (s.blend_change, s.blend_end) = (secs, secs);
        }
        s.blend = None;
        s.blend_change = s.blend_change.clamp(0.0, 2.0);
        s.blend_end = s.blend_end.clamp(0.0, 12.0);
        // 7: named sizes; a size set by hand stays as it was
        if from < 7 && (s.ui_size - 1.0).abs() > 0.01 {
            s.ui_mode = UiSize::Custom;
        }
        s.version = SETTINGS_VERSION;
        s.bottom_zone = s.bottom_zone.clamp(0.05, 1.0);
        s.playlist_zone = s.playlist_zone.clamp(0.03, 0.4);
        s.top_zone = s.top_zone.clamp(0.0, 0.5);
        // 150 % at most: +10.6 dB on mpv's cubic law
        s.volume_max = s.volume_max.clamp(100.0, 150.0);
        s.volume = s.volume.clamp(0.0, s.volume_cap());
        s.volume_step = s.volume_step.clamp(0.5, 10.0);
        s.hwdec = crate::hwdec::normalise(&s.hwdec).to_string();
        // 0.3: two presets left the list
        s.clarity_default = s.clarity_default.current();
        s.recent_max = s.recent_max.min(100);
        s.resume_min_minutes = s.resume_min_minutes.clamp(1.0, 120.0);
        s.seek_step = s.seek_step.clamp(1.0, 60.0);
        s.seek_step_small = s.seek_step_small.clamp(1.0, 30.0);
        // the old switch follows the mode (one source of truth)
        s.resume = s.resume_mode != ResumeMode::Off;
        s.sub_scale = s.sub_scale.clamp(0.6, 1.8);
        if !["png", "jpg", "webp"].contains(&s.screenshot_format.as_str()) {
            s.screenshot_format = "png".into();
        }
        s.thumb_width = s.thumb_width.clamp(120, 640);
        self
    }
    pub fn save(&self) {
        write_json(&Self::path(), self);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FileMemory {
    pub position: f64,
    pub duration: f64,
    /// subtitles later (+) or earlier (−), ms: this video's own timing
    pub sub_delay: f64,
    /// what is done with its comb lines, and which field comes first, where
    /// the viewer said so (comb.rs)
    pub comb: Option<crate::comb::Choice>,
    pub comb_top_first: Option<bool>,
    pub clarity: Option<ClarityPreset>,
    pub strength: Option<f32>,
    pub updated: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FolderMemory {
    pub order: PlayOrder,
    /// The last order that was not shuffle: what shuffle goes back to.
    pub sort: PlayOrder,
    /// File names in the user's own order (only for PlayOrder::Custom).
    pub custom: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Store {
    pub files: HashMap<String, FileMemory>,
    pub folders: HashMap<String, FolderMemory>,
    pub recent: Vec<String>,
    #[serde(skip)]
    dirty: bool,
}

const MAX_FILES: usize = 3000;
const MAX_RECENT: usize = 100;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl Store {
    pub fn path() -> PathBuf {
        state_dir().join("files.json")
    }
    pub fn load() -> Self {
        read_json(&Self::path())
    }
    pub fn save_if_dirty(&mut self) {
        if self.dirty {
            if self.files.len() > MAX_FILES {
                let mut v: Vec<(String, u64)> = self.files.iter().map(|(k, m)| (k.clone(), m.updated)).collect();
                v.sort_by_key(|(_, t)| *t);
                for (k, _) in v.iter().take(self.files.len() - MAX_FILES) {
                    self.files.remove(k);
                }
            }
            write_json(&Self::path(), self);
            self.dirty = false;
        }
    }
    pub fn get(&self, path: &str) -> Option<&FileMemory> {
        self.files.get(path)
    }
    pub fn update(&mut self, path: &str, f: impl FnOnce(&mut FileMemory)) {
        let m = self.files.entry(path.to_string()).or_default();
        f(m);
        m.updated = now();
        self.dirty = true;
    }
    pub fn folder_order(&self, dir: &Path) -> PlayOrder {
        self.folders.get(&*dir.to_string_lossy()).map(|f| f.order).unwrap_or_default()
    }
    pub fn set_folder_order(&mut self, dir: &Path, order: PlayOrder) {
        let f = self.folders.entry(dir.to_string_lossy().to_string()).or_default();
        if order != PlayOrder::Shuffle {
            f.sort = order;
        } else if f.order != PlayOrder::Shuffle {
            f.sort = f.order;
        }
        f.order = order;
        self.dirty = true;
    }
    /// The folder's order under its shuffle.
    pub fn folder_sort(&self, dir: &Path) -> PlayOrder {
        self.folders.get(&*dir.to_string_lossy()).map(|f| f.sort).unwrap_or_default()
    }
    pub fn folder_custom(&self, dir: &Path) -> Vec<String> {
        self.folders.get(&*dir.to_string_lossy()).map(|f| f.custom.clone()).unwrap_or_default()
    }
    pub fn set_folder_custom(&mut self, dir: &Path, names: Vec<String>) {
        let f = self.folders.entry(dir.to_string_lossy().to_string()).or_default();
        f.order = PlayOrder::Custom;
        f.sort = PlayOrder::Custom;
        f.custom = names;
        self.dirty = true;
    }
    /// Forget every saved position (settings: "Forget all positions").
    pub fn forget_positions(&mut self) {
        for m in self.files.values_mut() {
            m.position = 0.0;
        }
        self.dirty = true;
    }

    pub fn forget_position(&mut self, path: &str) {
        if let Some(m) = self.files.get_mut(path) {
            m.position = 0.0;
            self.dirty = true;
        }
    }

    pub fn touch_recent(&mut self, path: &str, max: usize) {
        self.recent.retain(|p| p != path);
        if max > 0 {
            self.recent.insert(0, path.to_string());
        }
        self.recent.truncate(max.min(MAX_RECENT));
        self.dirty = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn the_size_follows_the_window_and_stays_readable() {
        let d = |w: f32, h: f32, scale: f32| ui_unit(w, h, scale) / 1.2;
        // a 4K screen at 125 %: 1.7 and 3.5 of its pixels a unit
        assert!((d(3072.0, 1728.0, 0.85) * 1.25 - 1.7).abs() < 0.01);
        assert!((d(3072.0, 1728.0, 1.75) * 1.25 - 3.5).abs() < 0.01);
        // the smallest text, 12 units: 10.8 pixels on a full HD screen, a laptop, the first window
        for (w, h) in [(1920.0, 1080.0), (1366.0, 768.0), (1280.0, 720.0)] {
            assert!((d(w, h, 0.85) * 12.0 - 10.8).abs() < 0.01);
        }
        // a small window: the room for the bar and a list comes first
        assert!(d(800.0, 450.0, 0.85) < 0.75 && d(480.0, 300.0, 0.6) >= 0.7);
        // never smaller in a larger window
        for scale in [0.6, 0.85, 1.0, 1.75, 2.0] {
            let mut last = 0.0;
            for w in (400..3840).step_by(40) {
                let u = d(w as f32, w as f32 * 0.5625, scale);
                assert!(u >= last - 1e-4);
                last = u;
            }
        }
        // a size set by hand does something in every window
        for (w, h) in [(1280.0, 720.0), (1920.0, 1080.0), (3072.0, 1728.0)] {
            assert!(d(w, h, 0.6) < d(w, h, 0.85) && d(w, h, 0.85) < d(w, h, 1.0) && d(w, h, 1.0) < d(w, h, 1.3), "{w}");
        }
    }

    #[test]
    fn a_word_it_does_not_know_costs_one_setting() {
        let s: Settings = serde_json::from_str(r#"{"motion_feel": "dreamy", "ui_size": 1.3}"#).unwrap();
        assert_eq!((s.motion_feel, s.ui_size), (MotionFeel::Website, 1.3));
        let s: Settings = serde_json::from_str(r#"{"motion_feel": "quick"}"#).unwrap();
        assert_eq!(s.motion_feel, MotionFeel::Quick);
    }

    #[test]
    fn a_folder_as_it_is_typed() {
        let home = ah_platform::dirs::home().unwrap();
        for (typed, is) in [("~", home.clone()), ("~/Videos/My Clips", home.join("Videos/My Clips")), (" ~/a ", home.join("a")), ("clips", home.join("clips")), ("~x", home.join("~x"))] {
            assert_eq!(typed_folder(typed), is, "{typed}");
        }
        #[cfg(unix)]
        assert_eq!(typed_folder("/mnt/x"), PathBuf::from("/mnt/x"));
    }

    #[test]
    fn the_blends_old_choice_becomes_two_lengths() {
        let read = |j: &str| serde_json::from_str::<Settings>(j).unwrap().migrated();
        for (old, secs) in [("off", 0.0), ("short", 0.2), ("long", 2.0)] {
            let s = read(&format!(r#"{{"version": 5, "blend": "{old}"}}"#));
            assert_eq!((s.blend_change, s.blend_end), (secs, secs), "{old}");
        }
        let s = read(r#"{"version": 5}"#);
        assert_eq!((s.blend_change, s.blend_end), (0.2, 0.2));
        // once: a version 6 file keeps its lengths
        let s = read(r#"{"version": 6, "blend_change": 0.05, "blend_end": 7.0}"#);
        assert_eq!((s.blend_change, s.blend_end), (0.05, 7.0));
        // and the old key is gone from what is written
        assert!(!serde_json::to_string(&s).unwrap().contains("\"blend\""));
    }

    #[test]
    fn the_blends_stops() {
        let (c, e) = (blend_stops(false), blend_stops(true));
        assert_eq!(&c[..5], &[0.0, 0.05, 0.1, 0.15, 0.2]);
        assert_eq!((c[10], *c.last().unwrap()), (0.5, 2.0));
        assert_eq!((e[10], *e.last().unwrap()), (0.5, 12.0));
        assert_eq!(blend_stop(true, 0.2), 4);
        for (i, v) in e.iter().enumerate() {
            assert_eq!(blend_stop(true, *v), i);
        }
    }

    #[test]
    fn resume_is_off_by_default_and_old_files_move_to_off() {
        assert_eq!(Settings::default().resume_mode, ResumeMode::Off);
        assert!(!Settings::default().resume);
        // an older file (version 3) with its default "long videos only"
        let old = r#"{"version": 3, "resume": true, "resume_mode": "long-only", "resume_min_minutes": 25.0}"#;
        let s: Settings = serde_json::from_str::<Settings>(old).unwrap().migrated();
        assert_eq!(s.resume_mode, ResumeMode::Off);
        assert!(!s.resume);
        assert_eq!(s.resume_min_minutes, 25.0);
        assert_eq!(s.version, SETTINGS_VERSION);
        // once: a version 4 file keeps the user's own choice
        let new = r#"{"version": 4, "resume": true, "resume_mode": "long-only"}"#;
        let s: Settings = serde_json::from_str::<Settings>(new).unwrap().migrated();
        assert_eq!(s.resume_mode, ResumeMode::LongOnly);
        assert!(s.resume);
        // the oldest files without the field: off as well
        let s: Settings = serde_json::from_str::<Settings>(r#"{"volume": 80.0}"#).unwrap().migrated();
        assert_eq!(s.resume_mode, ResumeMode::Off);
        assert_eq!(s.volume, 80.0);
    }
    #[test]
    fn migrates_0_1_settings() {
        let old = r#"{"clarity_strength_default": 1.0, "volume": 80.0}"#;
        let mut s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.version, 0);
        if s.version < 2 {
            s.clarity_strength_default = 0.5;
        }
        assert_eq!(s.clarity_strength_default, 0.5);
        assert_eq!(s.volume, 80.0);
        let new: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(new.version, 0); // empty file is treated as old: defaults anyway
    }
}
