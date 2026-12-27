// SPDX-License-Identifier: GPL-3.0-or-later
//! The player's state and every action the UI, the keyboard, the mouse and
//! the test script can trigger. One struct on the UI thread, behind
//! Rc<RefCell<..>>.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant, SystemTime};

use ah_motion::{Motion, omega};
use ah_video::mpv::BlendEngine;
use ah_video::{AudioPath, Chapter, EngineEvent, Seek, SeekPrecision, TrackKind, VideoEngine};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};

use crate::clarity;
use crate::compositor::Compositor;
use crate::playlist::Playlist;
use crate::switchprobe::SwitchProbe;
use crate::settings::{PlaylistMode, ClarityPreset, ClickAction, InfoCard, PlayOrder, Settings, Store, ThemeChoice, pictures_dir};
use crate::thumbs::Thumbnailer;
use crate::trace::trace;
use crate::{Btn, InfoRow, MenuEntry, PlayerWindow, PlaylistRow, RecentItem, SettingsWindow, Tok};

// The bar: previous, play, next, volume on the left; clarity, subtitles,
// audio, more, fullscreen on the right. The playlist lives on the right edge
// (ghost) and settings in "more".
pub const BTN_PREV: usize = 0;
pub const BTN_PLAY: usize = 1;
pub const BTN_NEXT: usize = 2;
pub const BTN_VOL: usize = 3;
pub const BTN_CLARITY: usize = 4;
pub const BTN_SUBS: usize = 5;
pub const BTN_AUDIO: usize = 6;
pub const BTN_MORE: usize = 7;
pub const BTN_FULL: usize = 8;
/// After Next; their numbers come last so no other number moved.
pub const BTN_SHUFFLE: usize = 9;
pub const BTN_REPEAT: usize = 10;
/// The playlist's button, left of Picture.
pub const BTN_LIST: usize = 11;
/// Only for a file with chapters (chapters.rs), left of the playlist's.
pub const BTN_CHAPTERS: usize = 12;
pub const BTN_COUNT: usize = 13;

/// Where a bar button starts (window points); None while the window is too
/// small for it. The drawing's own answer (`btn-x`, `btn-shown`).
pub fn btn_x(ui: &PlayerWindow, i: usize) -> Option<f32> {
    ui.invoke_btn_shown(i as i32).then(|| ui.invoke_btn_x(i as i32))
}
/// A file opens in about this long: one that follows another to its end is
/// asked for this much before the overlap.
const BLEND_OPENS_S: f64 = 0.15;
/// Hover this long on a bar button before its name shows.
const TIP_DWELL: Duration = Duration::from_millis(450);
const TOAST_S: f32 = 1.4;
/// A longer one stays for as long as it takes to read.
const TOAST_LETTERS: usize = 32;
const TOAST_LETTER_S: f32 = 0.05;
const TOAST_MOST_S: f32 = 7.0;

/// The size of the screen the player is on, in the window's points, and
/// whether it is that one for certain. (A Wayland desktop says which one only
/// some moments after the window is there; until then the smallest: what fits
/// there fits anywhere.)
pub fn screen(ui: &PlayerWindow) -> Option<((f32, f32), bool)> {
    use slint::winit_030::{winit::monitor::MonitorHandle, WinitWindowAccessor};
    let scale = ui.window().scale_factor();
    let size = |m: MonitorHandle| (m.size().width as f32 / scale, m.size().height as f32 / scale);
    ui.window()
        .with_winit_window(|w| {
            let known = |s: &(f32, f32)| s.0 > 0.0 && s.1 > 0.0;
            if let Some(s) = w.current_monitor().map(size).filter(known) {
                return Some((s, true));
            }
            let all: Vec<_> = w.available_monitors().map(size).filter(known).collect();
            let smallest = all.iter().copied().min_by(|a, b| (a.0 * a.1).total_cmp(&(b.0 * b.1)))?;
            Some((smallest, all.len() == 1))
        })
        .flatten()
}

/// How long a second click may come to make a double-click: the desktop's
/// own setting (KDE's, else GTK's), else 240 ms. A single click pauses only
/// after it.
pub fn double_click_interval() -> Duration {
    ah_platform::prefs::double_click_time().unwrap_or(Duration::from_millis(240)).clamp(Duration::from_millis(150), Duration::from_millis(700))
}

/// A video's frame rate in words: 24, 23.976.
fn fps_text(f: f64) -> String {
    if (f - f.round()).abs() < 0.005 { format!("{f:.0}") } else { format!("{f:.3}") }
}

pub const FALL_S: f32 = 0.28;
/// The zones: an overlay wakes when the pointer comes within this many design
/// units of its rectangle (uosc's proximity)...
pub const ZONE_WAKE_D: f32 = 40.0;
/// ...stays while the pointer is within this many...
pub const ZONE_KEEP_D: f32 = 120.0;
/// ...and leaves this long after the pointer went farther.
pub const ZONE_LEAVE: Duration = Duration::from_millis(300);

/// Distance (logical px) from a point to a rectangle (x, y, w, h); 0 inside.
pub fn dist_to_rect(p: (f32, f32), r: (f32, f32, f32, f32)) -> f32 {
    let dx = (r.0 - p.0).max(p.0 - (r.0 + r.2)).max(0.0);
    let dy = (r.1 - p.1).max(p.1 - (r.1 + r.3)).max(0.0);
    dx.hypot(dy)
}

/// What one zone sees this tick.
#[derive(Clone, Copy, Debug)]
pub struct ZoneInput {
    /// always shown (a pin)
    pub pinned: bool,
    /// never shown (the card's Off)
    pub off: bool,
    /// kept by something that is not the pointer (an open panel, a drag)
    pub held: bool,
    /// the pointer rests on the element itself
    pub on: bool,
    /// the pointer is close enough to wake it
    pub wake: bool,
    /// the pointer is close enough to keep it
    pub keep: bool,
}

/// One zone's clock.
#[derive(Clone, Copy, Debug)]
pub struct ZoneClock {
    /// when a reason last held it
    pub woken: Instant,
    /// when the pointer left its zone (it leaves ZONE_LEAVE later)
    pub out_since: Option<Instant>,
    /// woken by a key or an event, not the pointer: the idle time rules
    /// until the pointer moves
    pub by_key: bool,
}

impl ZoneClock {
    pub fn new(now: Instant) -> Self {
        Self { woken: now, out_since: None, by_key: false }
    }

    pub fn wake_by_key(&mut self) {
        self.woken = Instant::now();
        self.out_since = None;
        self.by_key = true;
    }

    /// The pointer left the window: a zone shown by a key goes with it, as
    /// any other; a key pressed while it is out still shows its zone the idle
    /// time.
    pub fn pointer_left(&mut self) {
        self.by_key = false;
    }

    pub fn wake_by_pointer(&mut self) {
        self.woken = Instant::now();
        self.out_since = None;
        self.by_key = false;
    }

    /// One step of the zone's rules; `m` is its reveal (spring in, fall out).
    #[allow(clippy::too_many_arguments)]
    pub fn step(&mut self, m: &mut Motion, z: ZoneInput, moved: bool, inside: bool, idle: Duration, now: Instant, name: &str) {
        let fall = |m: &mut Motion, why: &str| {
            m.fall_to(0.0, FALL_S);
            trace(&format!("{name} hides ({why})"));
        };
        if z.off {
            if m.target() > 0.5 {
                fall(m, "off");
            }
            return;
        }
        if z.pinned {
            if m.target() < 0.5 {
                m.spring_to(1.0, omega::REVEAL);
            }
            self.wake_by_pointer();
            return;
        }
        if moved {
            self.by_key = false;
            if z.wake {
                if m.target() < 0.5 {
                    m.spring_to(1.0, omega::REVEAL);
                    trace(&format!("{name} shows (pointer near)"));
                }
                self.wake_by_pointer();
            }
        }
        if m.target() < 0.5 {
            return;
        }
        if z.held || z.on {
            self.woken = now;
            self.out_since = None;
            return;
        }
        if self.by_key {
            if now - self.woken > idle {
                fall(m, "idle");
            }
            return;
        }
        if !inside {
            fall(m, "the pointer left the window");
            return;
        }
        if z.keep {
            self.out_since = None;
            if moved {
                self.woken = now;
            }
            if now - self.woken > idle {
                fall(m, "idle");
            }
            return;
        }
        let since = *self.out_since.get_or_insert(now);
        if now - since >= ZONE_LEAVE {
            self.out_since = None;
            fall(m, "the pointer left its zone");
        }
    }
}
/// Pointer travel (logical px) that turns a press on the video into a window move.
const DRAG_START_PX: f32 = 6.0;

pub fn fmt_time(seconds: f64) -> String {
    let s = seconds.max(0.0) as u64;
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

fn chars(text: &str) -> Vec<SharedString> {
    text.chars().map(|c| SharedString::from(c.to_string())).collect()
}

/// The volume law is mpv's (measured 2026-12-03 through ao=pcm: 50 % =
/// -18.06 dB, 150 % = +10.57 dB): cubic, gain = (v/100)^3. We keep it and
/// apply the gain ourselves in 64-bit (see AudioPath::Precision).
pub fn volume_gain(v: f64) -> f64 {
    (v.max(0.0) / 100.0).powi(3)
}

/// The slider's notch at 100 %: a drag from 96 to 106 lands on exactly 100, so
/// 100 is easy to hit and boost has to be pushed into on purpose.
pub fn volume_detent(raw: f64) -> f64 {
    if (96.0..=106.0).contains(&raw) { 100.0 } else { raw.round() }
}

pub fn volume_db(v: f64) -> f64 {
    if v <= 0.0 { f64::NEG_INFINITY } else { 60.0 * (v / 100.0).log10() }
}

fn fmt_db(db: f64) -> String {
    if db.is_infinite() { "−∞ dB".into() } else if db.abs() < 0.05 { "0.0 dB".into() } else { format!("{:+.1} dB", db).replace('-', "−") }
}

/// Things a handler asks for that need more than `&mut App` (they open
/// windows or threads, or call back into Slint).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Action {
    None,
    OpenDialog,
    Paste,
    Settings,
    AddSubtitle,
    Quit,
}

/// What a menu row does.
#[derive(Debug, Clone, PartialEq)]
pub enum MenuAct {
    None,
    /// Settings, on the page with News
    News,
    /// the website, in the default browser
    Website,
    Sub(SubMenu),
    Open,
    /// the file now playing, selected in the file manager
    ShowInFolder,
    Recent(PathBuf),
    Playlist,
    Order(PlayOrder),
    AudioTrack(i64),
    AudioDevice(String),
    BitPerfect,
    SubTrack(Option<i64>),
    Clarity(ClarityPreset),
    /// a visualizer, by its place in vis::params::KINDS
    Vis(usize),
    /// a covered song shows its cover (and covered music from now on)
    VisCover,
    /// the Delay rows (delay.rs): − and + step, the value resets
    AudioDelay,
    SubDelay,
    VisOn,
    VisSettings,
    Aspect(Option<f64>),
    Zoom(f64),
    Rotate(i32),
    /// what is done with an interlaced video, and which field comes first
    Comb(crate::comb::Choice, Option<bool>),
    OnTop,
    Mini,
    Fullscreen,
    Screenshot,
    Settings,
    Fill,
    Smooth,
    Ahve,
    AddSub,
    SubScale(f64),
    /// the part that plays over and over (part.rs)
    PartFrom,
    PartTo,
    PartOff,
    /// that part as a clip, a series of screenshots (keep.rs)
    Clip,
    Series,
    /// a chapter in the Chapters panel, by its place in the list
    Chapter(usize),
    /// a look in the Subtitles panel, by its place in subs::STYLES (also
    /// the Style row's own act, which says the row's segments are looks)
    SubStyle(usize),
    Pin,
    Repeat,
    Quit,
    /// a playlist row's menu (right-click): by path, so a reorder while the
    /// menu is open still acts on the row that was clicked
    PlayPath(PathBuf),
    ForgetPath(PathBuf),
    PlaylistMode(PlaylistMode),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SubMenu {
    Recent,
    Order,
    Audio,
    Subtitles,
    Clarity,
    Comb,
    Visualizer,
    Aspect,
    Zoom,
    Rotate,
    Part,
    Window,
    Heaven,
}

/// Outputs worth showing: the system default, PipeWire/Pulse sinks and
/// real ALSA cards; not ALSA's plugin entries (rate converters, jack, oss).
fn real_outputs(all: Vec<(String, String)>) -> Vec<(String, String)> {
    let noise = ["plugin", "rate converter", "jack", "open sound system", "oss", "upmix", "vdownmix", "null"];
    let mut v: Vec<(String, String)> = all
        .into_iter()
        .filter(|(id, desc)| {
            let d = desc.to_lowercase();
            // mpv's driver fall-backs ("alsa", "openal", "sdl", …) repeat the default
            id == "auto" || (id.contains('/') && !noise.iter().any(|n| d.contains(n) || id.to_lowercase().contains(n)))
        })
        .map(|(id, desc)| {
            let label = if id == "auto" { "System default".to_string() } else { desc.clone() };
            (id, label)
        })
        .collect();
    // PipeWire sinks first after the default
    v.sort_by_key(|(id, _)| if id == "auto" { 0 } else if id.starts_with("pipewire") { 1 } else { 2 });
    v.truncate(9);
    v
}

/// A file's name as shown: no extension, no quality tag such as
/// "(1080p_24fps_H264-128kbit_AAC)", no trailing YouTube id "[abcdefghijk]".
/// The format is in the information card.
pub fn display_name(p: &Path) -> String {
    let mut s = p.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    // "(2160p_24fps_AV1-128kbit_AAC)" or "(audio …)" at the end
    if let Some(open) = s.rfind(" (") {
        let tag = &s[open + 2..];
        let q = tag.split(['p', '_']).next().unwrap_or("");
        if tag.ends_with(')') && ((q.len() >= 3 && q.len() <= 4 && q.chars().all(|c| c.is_ascii_digit()) && tag.contains("fps")) || tag.starts_with("audio")) {
            s.truncate(open);
        }
    }
    // " [11-character YouTube id]" at the end
    if s.ends_with(']') {
        if let Some(open) = s.rfind(" [") {
            let id = &s[open + 2..s.len() - 1];
            if id.len() == 11 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                s.truncate(open);
            }
        }
    }
    s.trim_end().to_string()
}

/// mpv's sample formats in words: "floatp" -> "floating-point".
pub fn fmt_words(f: &str) -> String {
    match f.trim_end_matches('p') {
        "float" => "floating-point".into(),
        "double" => "64-bit floating-point".into(),
        "s16" => "16-bit".into(),
        "s24" => "24-bit".into(),
        "s32" => "32-bit".into(),
        "s64" => "64-bit".into(),
        "u8" => "8-bit".into(),
        "" => "unknown".into(),
        other => other.to_string(),
    }
}

/// A codec as people write it: "AAC", "Opus", "E-AC-3".
pub fn codec_name(c: &str) -> String {
    match c.to_lowercase().as_str() {
        "aac" => "AAC".to_string(),
        "opus" => "Opus".into(),
        "vorbis" => "Vorbis".into(),
        "flac" => "FLAC".into(),
        "mp3" => "MP3".into(),
        "ac3" => "AC-3".into(),
        "eac3" => "E-AC-3".into(),
        "truehd" => "TrueHD".into(),
        "dts" => "DTS".into(),
        "alac" => "ALAC".into(),
        "ass" | "ssa" => "ASS".into(),
        "subrip" | "srt" => "SRT".into(),
        "webvtt" => "WebVTT".into(),
        "mov_text" => "Text".into(),
        "hdmv_pgs_subtitle" | "pgs" => "PGS".into(),
        "dvd_subtitle" => "DVD".into(),
        c if c.starts_with("pcm") => "PCM".into(),
        c => c.to_uppercase(),
    }
}

/// A track as shown: "English · AAC", "Japanese · ASS", its own title when it
/// has one.
pub fn track_name(t: &ah_video::Track) -> String {
    let code = t.lang.to_lowercase();
    let lang = match code.as_str() {
        "en" | "eng" => "English",
        "ja" | "jpn" => "Japanese",
        "de" | "ger" | "deu" => "German",
        "fr" | "fre" | "fra" => "French",
        "es" | "spa" => "Spanish",
        "it" | "ita" => "Italian",
        "pt" | "por" => "Portuguese",
        "ru" | "rus" => "Russian",
        "zh" | "chi" | "zho" => "Chinese",
        "ko" | "kor" => "Korean",
        "nl" | "dut" | "nld" => "Dutch",
        "pl" | "pol" => "Polish",
        "sv" | "swe" => "Swedish",
        "tr" | "tur" => "Turkish",
        "ar" | "ara" => "Arabic",
        "" | "und" => "",
        other => other,
    };
    let codec = codec_name(&t.codec);
    let mut parts: Vec<String> = Vec::new();
    if !t.title.is_empty() {
        parts.push(t.title.clone());
    } else if !lang.is_empty() {
        parts.push(sentence(lang));
    } else {
        parts.push(format!("Track {}", t.id));
    }
    if !codec.is_empty() {
        parts.push(codec);
    }
    parts.join(" · ")
}

/// A subtitle track's name in the panel: a subtitle file by its file's name
/// (mpv names a file beside the video after what its name adds to the video's,
/// "srt" for film.srt), with its language when known; one in the file as
/// `track_name` says.
pub fn sub_track_name(t: &ah_video::Track) -> String {
    let file = std::path::Path::new(&t.external_file).file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default();
    if t.external && !file.is_empty() {
        let lang = track_name(&ah_video::Track { title: String::new(), codec: String::new(), id: -1, ..t.clone() });
        return if lang.is_empty() || lang.starts_with("Track ") { file } else { format!("{lang} · {file}") };
    }
    track_name(&ah_video::Track { codec: String::new(), ..t.clone() })
}

/// Seen to its end: its last 20 seconds reached, or ended near it (a length
/// is not always told exactly). A film that ended long before was cut off (a
/// network folder gone, a download not whole): its place is kept. If it was
/// taken up there (`from`) and ended again at once, that is all there is of it:
/// the next time it starts at its beginning.
fn watched(at: f64, length: f64, ended: bool, from: Option<f64>) -> bool {
    at >= length - 20.0 || (ended && (at >= length * 0.9 || from.is_some_and(|f| (at - f).abs() < 15.0)))
}

/// "640 KB", "186 MB", "3.1 GB" (decimal, as file managers show).
pub fn fmt_size(bytes_gb: f64) -> String {
    let mb = bytes_gb * 1000.0;
    match mb {
        m if m >= 1000.0 => format!("{bytes_gb:.1} GB"),
        m if m >= 0.9995 => format!("{m:.0} MB"),
        m => format!("{:.0} KB", (m * 1000.0).ceil()),
    }
}

/// The website's casing: sentence case for labels, buttons and messages; Title
/// Case for headings and names. Never all caps, never all lowercase.
pub fn sentence(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}


/// Key names as printed on keys: "ctrl+o · q" -> "Ctrl+O · Q", "space ·
/// click the video" -> "Space · click the video", "c cycles" -> "C cycles".
pub fn keys(s: &str) -> String {
    const NAMED: [&str; 10] = ["space", "esc", "enter", "backspace", "home", "menu", "tab", "shift", "ctrl", "alt"];
    let key = |t: &str| -> Option<String> {
        let parts: Vec<&str> = t.split('+').collect();
        let ok = parts.iter().all(|p| p.chars().count() == 1 || NAMED.contains(p) || p.starts_with('f') && p[1..].parse::<u8>().is_ok());
        ok.then(|| parts.iter().map(|p| if p.chars().count() == 1 { p.to_uppercase() } else { sentence(p) }).collect::<Vec<_>>().join("+"))
    };
    s.split(" · ")
        .enumerate()
        .map(|(i, seg)| {
            let (first, rest) = seg.split_once(' ').map(|(a, b)| (a, Some(b))).unwrap_or((seg, None));
            match key(first) {
                Some(k) => match rest {
                    Some(r) => format!("{k} {r}"),
                    None => k,
                },
                None if i == 0 => sentence(seg),
                None => seg.to_string(),
            }
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

fn entry(label: &str, hint: &str) -> MenuEntry {
    MenuEntry {
        label: sentence(label).into(),
        hint: keys(hint).into(),
        checked: false,
        radio: false,
        toggle: false,
        sub: false,
        header: false,
        enabled: true,
        kind: 0,
        y: 0.0,
        h: 0.0,
        gold: false,
        ruled: false,
        segs: ModelRc::default(),
        seg_on: -1,
    }
}
/// A panel row with a plain second line (not a key).
fn line(label: &str, hint: &str, on: bool) -> MenuEntry {
    MenuEntry { radio: true, checked: on, hint: hint.into(), ..entry(label, "") }
}
pub(crate) fn kinded(kind: i32, label: &str, hint: &str) -> MenuEntry {
    MenuEntry { kind, enabled: kind == 0 || kind == 3, label: label.into(), hint: hint.into(), ..entry("", "") }
}
/// A delay: its value between − and + on a choice track (clicked, the value
/// goes back to 0), the hint on a second line.
fn stepper(label: &str, hint: &str, ms: f64) -> MenuEntry {
    MenuEntry {
        segs: ModelRc::new(VecModel::from(vec![SharedString::from("−"), crate::delay::fmt_ms(ms).into(), SharedString::from("+")])),
        seg_on: 1,
        toggle: true,
        ruled: true,
        ..kinded(3, label, hint)
    }
}
fn sep() -> MenuEntry {
    kinded(4, "", "")
}

/// Place the rows of a menu or panel (design units): Rust knows every row's
/// height, so the glass underneath has exactly the panel's size. Returns the
/// total height.
pub(crate) fn layout(entries: &mut [MenuEntry], menu: bool) -> f32 {
    let mut y = if menu { 6.0 } else { 10.0 };
    for (i, e) in entries.iter_mut().enumerate() {
        if e.header && e.kind == 0 {
            e.kind = 1;
        }
        let h = match e.kind {
            4 => 9.0,
            5 => 44.0,
            1 => if e.ruled && i > 0 { 36.0 } else { 30.0 },
            // (room for two lines always: its words change while it is seen,
            // and what stands above must not move with them)
            2 => 46.0 + 20.0 * ((e.hint.chars().count() as f32 / 58.0).ceil().max(2.0)) + 8.0,
            3 => if e.hint.is_empty() { 52.0 } else { 78.0 },
            7 => 44.0,
            _ if menu => 36.0,
            _ => if e.hint.is_empty() { 44.0 } else { 62.0 },
        };
        e.y = y;
        e.h = h;
        y += h;
    }
    y + if menu { 6.0 } else { 10.0 }
}
/// A measured time with three digits (0.72, 9.87, 15.1): always as wide, so
/// the words after it stay where they are.
fn three(ms: f64) -> String {
    let places = if ms < 9.995 { 2 } else if ms < 99.95 { 1 } else { 0 };
    format!("{:>4}", format!("{ms:.places$}"))
}
fn radio(label: &str, hint: &str, on: bool) -> MenuEntry {
    MenuEntry { radio: true, checked: on, ..entry(label, hint) }
}
fn toggle(label: &str, hint: &str, on: bool) -> MenuEntry {
    MenuEntry { checked: on, toggle: true, ..entry(label, hint) }
}
fn header(label: &str) -> MenuEntry {
    MenuEntry { header: true, enabled: false, kind: 1, label: sentence(label).into(), ..entry(label, "") }
}
fn sub(label: &str) -> MenuEntry {
    MenuEntry { sub: true, ..entry(label, "") }
}

// ------------------------------------------------------------ the playlist's list

/// Wheel: rows a notch (a notch is 60 logical px in Slint's winit backend).
const PL_WHEEL_ROWS: f32 = 3.0;
/// The list scrolls on a critically damped spring: it starts from rest and
/// settles on a whole row, with no overshoot.
const PL_SCROLL_OMEGA: f32 = omega::REVEAL;
/// Rows gliding out of a dragged row's way, and the dragged row moving to
/// the slot it will land in: they follow the pointer.
const PL_GLIDE_OMEGA: f32 = omega::FOLLOW;
/// A drag near the list's top or bottom scrolls it slowly: this deep a zone
/// (design units), from this many rows a second at its start to that many
/// at the edge and beyond.
const PL_EDGE_ZONE: f32 = 48.0;
const PL_EDGE_SLOW: f32 = 1.5;
const PL_EDGE_FAST: f32 = 6.0;
/// New file lengths refresh the rows in view at most this often (a timer
/// between frames: input.rs).
pub const PL_LENGTHS_EVERY: Duration = Duration::from_millis(250);

/// One file's size and dates for its row, read once per path (the rows used
/// to read every file's metadata on the UI thread whenever lengths arrived).
#[derive(Clone, Copy)]
struct RowMeta {
    size: u64,
    modified: Option<SystemTime>,
    created: Option<SystemTime>,
}

fn read_meta(p: &Path) -> RowMeta {
    let m = std::fs::metadata(p).ok();
    RowMeta {
        size: m.as_ref().map(|m| m.len()).unwrap_or(0),
        modified: m.as_ref().and_then(|m| m.modified().ok()),
        created: m.as_ref().and_then(|m| m.created().ok()),
    }
}

/// A civil date from a file time, "2026-01-24" (no extra crate).
fn fmt_date(t: Option<SystemTime>) -> String {
    t.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| {
            let days = d.as_secs() / 86400;
            let z = days as i64 + 719468;
            let era = z.div_euclid(146097);
            let doe = z - era * 146097;
            let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
            let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
            let mp = (5 * doy + 2) / 153;
            let dd = doy - (153 * mp + 2) / 5 + 1;
            let mm = if mp < 10 { mp + 3 } else { mp - 9 };
            let yy = yoe + era * 400 + if mm <= 2 { 1 } else { 0 };
            format!("{yy}-{mm:02}-{dd:02}")
        })
        .unwrap_or_default()
}

/// A left press on a row that has not become a drag yet.
struct PlPress {
    row: usize,
    y0: f32,
    /// where in the row it was taken, in rows from its top (0..1)
    grab: f32,
}

/// A row being dragged.
pub struct PlDrag {
    pub from: usize,
    path: PathBuf,
    /// the slot it lands in if released now (its index after the move)
    pub slot: usize,
    grab: f32,
}

/// A desktop that leaves the title bar to the app (GNOME) gets a dark one on
/// the player, and the theme's on the settings. Asked of the window once it
/// is there: Slint sets its own when it makes it. True: it was there.
pub fn title_bar(w: &slint::Window, dark: bool) -> bool {
    use slint::winit_030::{winit::window::Theme, WinitWindowAccessor};
    w.with_winit_window(|w| {
        // (Windows: the program's own, packaging/windows; elsewhere the
        // desktop takes it from the menu entry)
        #[cfg(windows)]
        {
            use slint::winit_030::winit::{platform::windows::IconExtWindows, window::Icon};
            w.set_window_icon(Icon::from_resource(1, None).ok());
        }
        w.set_theme(Some(if dark { Theme::Dark } else { Theme::Light }))
    })
    .is_some()
}

/// Slint sets it to the desktop's again when that changes, or tells late what
/// it is: looked at once a second, and put right.
pub fn title_bar_again(w: &slint::Window, dark: bool) {
    use slint::winit_030::{winit::window::Theme, WinitWindowAccessor};
    let want = if dark { Theme::Dark } else { Theme::Light };
    if w.with_winit_window(|w| w.theme()).flatten().is_some_and(|t| t != want) {
        title_bar(w, dark);
    }
}

/// What a pointer event on the list asks of input.rs.
pub enum PlTap {
    None,
    Play(usize),
    /// a dragged row is released: (its index, the slot it lands in)
    Move(usize, usize),
    /// right-click: the row (None below the last one), window x and y
    Menu(Option<usize>, f32, f32),
}

/// The playlist's list. Only the rows in view are in the model, since folders
/// hold thousands of files, and the position is kept in rows, so a new design
/// unit (a resize, fullscreen) shows the same rows.
pub struct PlList {
    /// the row at the list's top, a float on a spring
    pub first: Motion,
    /// where the wheel and the edges take `first`, unrounded; the spring's
    /// target is this on a whole row
    want: f32,
    model: Rc<VecModel<PlaylistRow>>,
    bound: bool,
    /// the rows [start, end) in the model
    window: (usize, usize),
    /// rebuild the rows in view (lengths, marks, order, the playing file)
    dirty: bool,
    /// built rows by index (cleared when dirty), so scrolling and gliding
    /// rebuild nothing
    built: HashMap<usize, PlaylistRow>,
    meta: HashMap<PathBuf, RowMeta>,
    press: Option<PlPress>,
    pub drag: Option<PlDrag>,
    /// the pointer inside the list while pressed (logical px from its top)
    pointer_y: f32,
    /// rows gliding out of a dragged row's way, by index, in rows
    shifts: HashMap<usize, Motion>,
    /// the dragged row's raised surface 0..1 and where it floats (rows)
    lift: Motion,
    lift_y: Motion,
    lifted: PlaylistRow,
    /// after a release: the row whose lifted copy is still settling in
    landing: Option<usize>,
    /// rows a second while a drag rests near an edge (signed)
    edge: f32,
    /// the search (find.rs)
    pub find: crate::find::Find,
    /// the rows' pictures (pictures.rs)
    pictures: crate::pictures::Pictures,
    /// the row menu is open (the unpinned playlist stays meanwhile)
    pub menu_open: bool,
    lengths_at: Instant,
    /// polls new file lengths between frames (set up by input.rs)
    pub lengths_timer: Option<slint::Timer>,
    /// what was pushed last: first, max, lift, lift-y, dragging, lifting
    sent: (f32, f32, f32, f32, bool, bool),
}

impl PlList {
    fn new() -> Self {
        Self {
            first: Motion::new(0.0),
            want: 0.0,
            model: Rc::new(VecModel::default()),
            bound: false,
            window: (0, 0),
            dirty: true,
            built: HashMap::new(),
            meta: HashMap::new(),
            press: None,
            drag: None,
            pointer_y: 0.0,
            shifts: HashMap::new(),
            lift: Motion::new(0.0),
            lift_y: Motion::new(0.0),
            lifted: PlaylistRow::default(),
            landing: None,
            edge: 0.0,
            find: Default::default(),
            pictures: Default::default(),
            menu_open: false,
            lengths_at: Instant::now(),
            lengths_timer: None,
            sent: (-1.0, -1.0, -1.0, -1.0, false, false),
        }
    }

    pub fn animating(&self) -> bool {
        !self.first.is_settled()
            || !self.lift.is_settled()
            || !self.lift_y.is_settled()
            || self.landing.is_some()
            || (self.drag.is_some() && self.edge != 0.0)
            || self.shifts.values().any(|m| !m.is_settled())
    }
}

#[derive(Default)]
pub struct Options {
    pub files: Vec<PathBuf>,
    pub shots: Vec<(f64, PathBuf)>,
    pub quit_after: Option<f64>,
    pub test_script: Option<PathBuf>,
    pub metrics: Option<PathBuf>,
    pub motion_log: Option<PathBuf>,
    pub scripts: Vec<PathBuf>,
    pub mpv: Vec<(String, String)>,
    pub show_controls: bool,
    pub bench_ui: bool,
    pub clarity: Option<ClarityPreset>,
    pub no_prefetch: bool,
    /// Tests: a scripted run takes later starts' files too (one window),
    /// as a normal run does.
    pub listen: bool,
}

/// How far ahead of the sound mpv hands our motion engine its frames
/// (seconds): three film frames at 24p, so the next drawing on anime on
/// threes is known in time; the sound is delayed by the same amount.
pub const LOOKAHEAD: f64 = 0.125;

/// The lookahead in use: [`LOOKAHEAD`], or `AH_LOOKAHEAD` (seconds, 0 to
/// 0.5) for measurements.
pub fn lookahead() -> f64 {
    static X: std::sync::OnceLock<f64> = std::sync::OnceLock::new();
    *X.get_or_init(|| {
        std::env::var("AH_LOOKAHEAD").ok().and_then(|v| v.parse::<f64>().ok()).filter(|v| (0.0..=0.5).contains(v)).unwrap_or(LOOKAHEAD)
    })
}

pub struct App {
    pub engine: BlendEngine,
    pub thumbs: Option<Thumbnailer>,
    pub comp: Option<Compositor>,
    pub settings: Settings,
    pub store: Store,
    pub playlist: Playlist,
    pub opts: Options,
    pub shader_dir: Option<PathBuf>,
    pub settings_win: Option<SettingsWindow>,
    #[cfg(target_os = "linux")]
    pub drops: Option<crate::dnd::WaylandDrops>,
    /// Wayland: xdg_activation_v1 for "bring to the front" (raise.rs).
    #[cfg(target_os = "linux")]
    pub raise_wl: Option<crate::raise::WaylandActivation>,

    pub current: Option<PathBuf>,
    pub clarity: ClarityPreset,
    pub strength: f32,
    pub strength_shown: f32,
    pub chapters: Vec<Chapter>,
    /// Since when there have been none, while a file loads.
    pub chapters_gone: Option<Instant>,
    /// where the last step to a chapter goes, and when it was asked for
    /// (chapters.rs)
    pub seek_goal: Option<(f64, Instant)>,
    pub part: crate::part::Part,
    /// sound to a receiver (receiver.rs)
    pub sending: crate::receiver::Sending,
    pub wave: crate::wave::Wave,
    /// subtitles by language (sublang.rs)
    pub sub_language: crate::sublang::ByLanguage,
    pub saving: Option<crate::keep::Saving>,
    pub aspect: Option<f64>,
    pub zoom: f64,
    pub rotation: i32,
    pub mini_from: Option<(f32, f32)>,
    pub deblock_on: bool,
    /// what apply_clarity last handed to mpv
    pub applied: Option<(ClarityPreset, i32, bool, bool, bool, crate::slowcard::Draws)>,

    pub reveal_bottom: Motion,
    /// The title (top left) and the information card (top right): each on
    /// its own.
    pub reveal_title: Motion,
    pub reveal_card: Motion,
    pub seek_hover: Motion,
    pub seek_pos: Motion,
    pub progress: Motion,
    pub thumb_show: Motion,
    pub toast: Motion,
    /// The visualizers (vis/): made at the first file with no picture.
    pub vis: Option<crate::vis::Vis>,
    /// Its picture still moves: draw again.
    pub vis_moving: bool,
    /// A setting changed while paused: one more picture.
    pub vis_dirty: bool,
    /// Its shaders would not build: none is shown.
    pub vis_failed: bool,
    /// The visualizer showed last refresh (`vis_decides` holds it while a
    /// new file opens; a change crossfades).
    pub vis_was_shown: bool,
    /// The pick on a song with a cover, from C or the menu: a visualizer
    /// (true) or the cover, for that song and the ones after it while the
    /// player stays open. Never saved: every start opens as Settings says, the
    /// cover unless chosen otherwise there.
    pub vis_session: Option<bool>,
    /// The file's cover never came (1.5 s): a song with no picture.
    pub cover_missing: bool,
    /// The next visualizer picture comes at full (a crossfade over the
    /// picture before).
    pub vis_full: bool,
    /// The visualizer went this refresh: the file's own picture is drawn
    /// anew (our ring's output, mpv's redraw).
    pub vis_gone: bool,
    pub vis_active: usize,
    pub vis_values: Vec<crate::vis::params::Values>,
    /// The panel's page: 0 the choice, 1 all of one's settings.
    pub vis_page: i32,
    /// ffmpeg's absence has been told.
    pub vis_told: bool,
    /// The stream the visualizer last said it rests on (told once a stream).
    pub vis_stream_told: PathBuf,
    /// The song the visualizers show, held through moments mpv gives no answer.
    pub vis_hold: crate::vis::Hold,
    pub clarity_panel: Motion,
    pub audio_panel: Motion,
    pub playlist_panel: Motion,
    pub menu: Motion,
    pub submenu: Motion,
    /// the menu rises into its place, 0..1
    pub start_show: Motion,
    pub theme: Motion,
    pub volume: Motion,
    pub btn_hover: Vec<Motion>,
    pub btn_press: Vec<Motion>,
    pub buttons: std::rc::Rc<VecModel<Btn>>,

    pub menu_acts: Vec<MenuAct>,
    pub sub_acts: Vec<MenuAct>,
    pub audio_acts: Vec<MenuAct>,
    pub open_sub: i32,

    pub btn_hovered: Vec<bool>,
    pub bar_hovered: bool,
    pub seek_hovered: bool,
    pub seek_hover_since: Instant,
    /// This hover over the seek bar met a menu or a panel: no thumbnail
    /// until the pointer leaves the bar and comes back.
    pub thumb_blocked: bool,
    /// The player window's frame check (stall.rs): since when it tripped.
    pub stall_check: Option<crate::stall::FrameCheck>,
    /// The playlist was open when the open bar panel opened.
    pub panel_pl: bool,
    /// The window's size changed since the pointer's last move: its stored
    /// position no longer says where it is over the window. Nothing is woken
    /// or hovered from it until the next move.
    pub pointer_stale: bool,
    pub dragging: bool,
    /// Where the seek drag is (a fraction), for ending it without Slint.
    pub drag_at: f32,
    /// The left button is down (the real one, or the script's).
    pub button_down: bool,
    /// when the title bar was last seen to be dark
    pub titled_at: Option<Instant>,
    /// the window has the desktop's keys
    pub focused: bool,
    /// The playlist was closed by hand: its zone waits for the pointer to
    /// leave.
    pub pl_dismissed: bool,
    /// when the list last went
    pl_out_at: Instant,
    /// the picture is a song's cover (kept while the next file's is not known)
    pub cover_shown: bool,
    /// The button came up during a seek drag: if Slint's release does not
    /// follow (the leave came first: X11's order), the drag ends anyway.
    pub drag_release_at: Option<Instant>,
    pub last_drag_seek: Instant,
    pub pending_drag: Option<f32>,
    pub last_move: Instant,
    /// Each zone's clock: when a reason last held it, when the pointer left
    /// its zone.
    pub bar_zone: ZoneClock,
    pub title_zone: ZoneClock,
    pub card_zone: ZoneClock,
    /// the ghost playlist's zone: the right edge below the card (with a
    /// narrower one the list had to be searched for)
    pub pl_zone: ZoneClock,
    /// The left button went down on the bar (a volume drag may leave the
    /// bar's zone without letting the bar go)
    pub press_on_bar: bool,
    pub cursor_hidden: bool,
    /// What the window was last told (Slint alone applies a pointer change
    /// only on a pointer event, so a resting pointer never hid).
    pub cursor_applied: bool,
    pub pointer: (f32, f32),
    /// The pointer is in the window (winit: a move puts it in, leaving the
    /// window takes it out). Every overlay's reason needs it.
    pub pointer_inside: bool,
    /// The bar button under the pointer by geometry (-1: none): the
    /// tooltip's reason (Slint's flags only light the glyphs).
    pub btn_at: i32,
    pub over_geom: bool,
    pub script_pointer: Option<(f32, f32)>,
    pub toast_until: Instant,
    pub system_dark: Option<bool>,
    pub pending_drops: Vec<PathBuf>,
    pub last_drop: Instant,
    pub pending_nav: Vec<bool>,
    // clicks on the video
    pub press_at: Option<(f32, f32)>,
    pub window_dragged: bool,
    /// A single click on the video: it pauses once the double-click time
    /// has passed without a second click
    pub click_pending: Option<Instant>,
    pub dbl_click_at: Option<Instant>,
    pub dbl_interval: Duration,
    /// The pause asked for, shown at once (mpv's reply comes later)
    pub pause_wish: Option<(bool, Instant)>,
    /// The next file loaded is one the viewer opened or picked: it plays
    /// (load_current)
    pub open_plays: bool,
    /// MPRIS: Plasma's media controls and the media keys (mpris.rs)
    pub mpris: Option<crate::mpris::Mpris>,
    /// which of the recent files are still there (recent.rs)
    pub recent: crate::recent::Recent,
    /// one clicked whose disk has not answered yet: opened when it does
    recent_due: Option<PathBuf>,
    /// When to say that the disk is being waited for (it mostly answers at once).
    recent_word: Option<Instant>,
    /// the screen and the computer kept awake while something plays
    pub inhibit: crate::inhibit::Inhibit,
    /// the subtitles' distance from the bottom last given to mpv (subs.rs)
    pub sub_margin_set: i64,
    /// their lift over the control bar last given to mpv (`sub-pos`)
    pub sub_pos_set: f64,
    /// the Sound / Subtitles panel's scroll when its rows are more than the
    /// window holds (design units), and where the wheel wants it
    pub panel_scroll: Motion,
    pub panel_want: f32,
    /// the last settled place traced (units, the bar away 0 / in 1)
    pub sub_margin_traced: (i64, i8),
    /// what the chosen subtitle track is (subs.rs; the track list is parsed
    /// at most every 300 ms)
    pub sub_checked: Option<(Instant, crate::subs::Shown)>,
    /// the subtitle track chosen, as the open panel shows it
    pub sub_chosen: Option<i64>,
    /// just picked in the panel: shown as chosen before mpv says so
    pub sub_picked: Option<(Instant, Option<i64>)>,
    /// the subtitles' own rise over the control bar (subs.rs), and its last step
    pub sub_rise: Motion,
    pub sub_rise_at: Option<Instant>,
    /// "System default" resolved to the desktop's default output (delay.rs)
    pub default_output: std::sync::Arc<std::sync::Mutex<(u64, Option<String>)>>,
    pub default_asked: u64,
    pub default_asked_at: Option<Instant>,
    /// the output list as last seen, and the output whose delay is applied
    pub outputs_seen: String,
    pub delay_key_applied: String,
    pub delay_checked: Option<Instant>,
    pub paused_shown: Option<bool>,
    pub paused_seen: Option<bool>,
    /// The Picture panel's Vision Engine rows as last sent (on, anime, hold,
    /// smoothness): a new model only when one of them changes
    pub engine_sets_seen: Option<(bool, u8, bool, u8)>,

    pub t_main: Instant,
    pub t_loop: Instant,
    pub last_tick: Instant,
    pub first_frame: Option<Instant>,
    pub video_frames: u64,
    /// An arrow seek being timed: key -> mpv at the new time -> its picture
    /// drawn (traced).
    pub seek_probe: Option<SeekProbe>,
    /// An arrow's toast, while it may still show where its seek lands.
    pub arrow_toast: Option<ArrowToast>,
    /// The last seek, when it was to a keyframe.
    pub key_seek_at: Option<Instant>,
    /// mpv's last playback restart (the picture after a seek or a load).
    pub restart_at: Option<Instant>,
    /// A frame step waiting for a keyframe seek to settle.
    pub step_when_settled: i32,
    pub ui_frames: u64,
    pub intervals_ms: Vec<f64>,
    pub last_frame_end: Option<Instant>,
    pub shots_done: Vec<bool>,
    pub last_store: Instant,
    pub last_pos_save: Instant,
    pub motion_log: Option<std::fs::File>,
    pub write_queue: Vec<std::thread::JoinHandle<()>>,
    // frame log (CPU times of the last frame, ms)
    pub f_before_ms: f64,
    pub f_mpv_ms: f64,
    pub f_thumb_ms: f64,
    pub f_compose_ms: f64,
    pub f_before_end: Option<Instant>,
    pub f_video_frame: bool,
    /// Frames left in the warm-up pass: every panel is drawn once, invisibly,
    /// so glyph rasterising and shader setup never land on a real reveal.
    pub warm_frames: u32,
    /// mpv's dropped-frame count when the file settled (start-up drops).
    pub drops_at_start: Option<(Instant, f64)>,
    /// timing of the file change in progress
    pub switch: Option<SwitchProbe>,
    pub switch_log: Vec<serde_json::Value>,
    pub prefetch: crate::prefetch::Prefetcher,
    pub prefetch_due: Option<Instant>,
    /// interlaced videos (comb.rs)
    pub comb: crate::comb::Watch,
    // tooltip
    pub pending_video_shot: Option<PathBuf>,
    /// where the current file resumed (None = from the start)
    pub resumed_at: Option<f64>,
    /// "Resumed at …" shows until this moment
    pub resume_until: Option<Instant>,
    pub resume_show: Motion,
    /// the menu rows' tops (design units), to place a submenu level with its row
    pub menu_rows_y: Vec<f32>,
    /// rows (y, h) of the menu and the submenu, for the hover highlight
    pub menu_rows: Vec<(f32, f32)>,
    pub sub_rows: Vec<(f32, f32)>,
    /// the hover highlights: y, h, opacity for the menu, then the submenu
    pub menu_hi: [Motion; 6],
    /// file lengths for the playlist (ffprobe in the background, cached)
    pub durations: crate::durations::Durations,
    /// clarity changed: snapshot the picture before mpv's next frame
    pub pending_snapshot: bool,
    /// the old look over the new one, 1 -> 0 once the new chain draws
    pub fade: Motion,
    pub fade_armed: bool,
    /// the new file's name at the top left for a moment after each change
    pub title_flash: Motion,
    pub title_flash_until: Instant,
    pub display_kind: &'static str,
    /// the monitor's refresh rate (Hz), for smooth motion
    pub display_hz: f64,
    /// Our motion engine, made on the render thread when chosen.
    pub live: Option<ah_interp::live::Live>,
    pub live_clock: ah_interp::live::DisplayClock,
    /// Why the engine could not start ("" = it can); shown in the card.
    pub live_error: String,
    /// The Vision Engine's frame slots did not fit in the free video
    /// memory: (MB short, the output size and source rate it was for). It
    /// stays off (its fallback runs) until one of those changes or it is
    /// switched on again.
    pub live_no_room: Option<(u64, (i32, i32), u32)>,
    /// The Vision Engine is made ready beside the film: in how many parts so
    /// far, and the longest of them (ms), for the trace.
    pub engine_parts: (u32, f64),
    /// The open menu belongs to a bar button: it holds the bar.
    menu_on_bar: bool,
    /// When the video memory was last looked at (the blend's room).
    pub blend_room_at: Option<Instant>,
    swaps_seen: u64,
    /// Frames lost to a full video memory, and whether the user was told.
    pub frames_lost: u32,
    pub frame_lost_at: Option<Instant>,
    pub no_room_told: bool,
    /// The video memory's shortage: when it last showed (None: there is
    /// none), how many so far, how many frames this one cost, and whether
    /// the player's next frame should let go of some.
    pub short_at: Option<Instant>,
    pub shortages: u32,
    pub short_lost: u32,
    pub room_wanted: bool,
    /// A message for the toast from the render path (no window there).
    pub pending_toast: Option<String>,
    /// the window was held against its screen (`fit_the_screen`)
    fitted: bool,
    /// the card against the picture (slowcard.rs)
    pub slow: crate::slowcard::Guard,
    pub screen_profile: crate::screen_profile::ScreenProfile,
    /// The information card's lines as last set (a new model redraws).
    pub last_info: Vec<(String, String)>,
    /// The window is covered or minimised (X11 says so; on Wayland the
    /// compositor simply stops asking for frames): no redraws are asked.
    pub occluded: bool,
    /// Seconds every picture is held back (mpv delays the sound as much).
    pub live_lookahead: f64,
    /// The playback speed the ring's frame times were set at.
    pub live_speed: f64,
    /// Forget the engine's frames before the next one: Some(new file).
    pub live_flush: Option<bool>,
    /// when that was asked: a restart after it is the new picture's own
    pub live_flush_at: Option<Instant>,
    /// A window size waiting to hold still before the engine is rebuilt.
    pub live_resize: Option<((i32, i32), Instant)>,
    pub live_drops_seen: i64,
    /// The engine drew this refresh's picture.
    pub live_on: bool,
    pub motion_report_at: Option<Instant>,
    /// Plain path: mpv's next frame is waiting for its time (engine clock, us).
    pub plain_due_us: Option<i64>,
    /// Plain path: the waiting frame is mpv's redraw of the one shown.
    pub plain_redraw: bool,
    /// Media times of the frames mpv queued, not yet handed to the engine.
    pub labels: crate::labels::Labels,
    /// Paused with the engine: mpv was put back on the frame shown.
    pub live_synced: bool,
    /// Where our own seek put it (that frame's time) and when: for a still,
    /// a resync, a step.
    pub live_sent: Option<(f64, Instant)>,
    /// Another job on the graphics card (NVML, sampled only when wanted).
    pub gpu_load: Option<crate::gpuload::GpuLoad>,
    pub live_late_seen: u64,
    /// A frame step waiting for the resync seek to land (forward?).
    pub live_step_after_seek: Option<bool>,
    /// A resize while paused sent mpv to the frame shown: no frame from it
    /// is the still until that seek has landed.
    pub live_still_wait: Option<Instant>,
    /// That seek landed: the next refresh draws mpv's frame as the still.
    pub live_still_due: bool,
    /// A paused resize: when the size last changed (the still is asked for
    /// once it has settled).
    pub live_still_at: Option<Instant>,
    /// Our seek for that still is on its way: its seek event keeps the
    /// stand-in (a flush there left nothing for the next resize: black).
    pub live_still_seek: bool,
    /// This pause met a frame mpv had let go as late (it offers it again,
    /// then): mpv stands on one that never came into the ring.
    pub live_unseen: bool,
    /// A seek since the pause began: mpv's frames show what was asked for.
    pub live_seek_since_pause: bool,
    /// When the current pause began (None while playing).
    pub live_pause_began: Option<Instant>,
    /// A resume seen in mpv's frames before its pause property changed.
    pub live_resume_early: Option<Instant>,
    /// The media time of the frame our step asked for (its label).
    pub live_step_label: Option<f64>,
    /// a file loaded and its first frame not drawn yet (stale-frame guard)
    pub video_wait: Option<Instant>,
    /// the last decoder complaint from mpv (why hardware decoding fell back)
    pub hwdec_note: String,
    pub hwdec_trying: String,
    pub interop_notes: std::collections::HashMap<String, String>,
    /// which panel the audio panel slot shows: "audio" or "subs"
    pub panel_kind: &'static str,
    pub gain_sent: f32,
    pub peak_hold: (f64, Instant),
    pub tip: Motion,
    pub tip_index: i32,
    pub tip_since: Instant,
    pub tip_seen: Instant,
    // ghost playlist
    pub playlist_pinned: bool,
    pub pl_hovered: bool,
    /// its list: the rows in view, scroll, drag
    pub pl: PlList,
    /// News from Audiophile Heaven and the announcement card
    pub news: crate::news_view::NewsView,
    pub ui_u: f32,
    chapters_key: (u64, u64),
    /// The start page's rows as they are shown, and whether the disks have
    /// said something new since.
    recent_rows: Vec<PathBuf>,
    recent_stale: bool,
    last_title: String,
    /// A file was opened that the engine does not know yet. Once it does, its
    /// title comes with all that stands beside it; its name and number then at
    /// the latest.
    title_due: Option<Instant>,
    last_time_key: String,
    last_dur_key: String,
    was_ended: bool,
}

impl App {
    pub fn new(engine: BlendEngine, settings: Settings, store: Store, opts: Options) -> Self {
        let now = Instant::now();
        let buttons = std::rc::Rc::new(VecModel::from(
            (0..BTN_COUNT).map(|_| Btn { kind: 0, hover: 0.0, press: 0.0, on: false, open: false, toggle: false }).collect::<Vec<_>>(),
        ));
        let show = opts.show_controls;
        let vol = if settings.bit_perfect { 100.0 } else { settings.volume };
        let motion_log = opts.motion_log.as_ref().and_then(|p| std::fs::File::create(p).ok());
        let mut me = Self {
            engine,
            thumbs: None,
            comp: None,
            playlist: Playlist::default(),
            shader_dir: clarity::shader_dir(),
            settings_win: None,
            #[cfg(target_os = "linux")]
            drops: None,
            #[cfg(target_os = "linux")]
            raise_wl: None,
            current: None,
            clarity: settings.clarity_default.current(),
            strength: settings.clarity_strengths.get(&settings.clarity_default).copied().unwrap_or(
                if settings.clarity_default == ClarityPreset::LiveClassic { 1.0 } else { settings.clarity_strength_default },
            ),
            strength_shown: 0.0,
            applied: None,
            chapters: Vec::new(),
            chapters_gone: None,
            seek_goal: None,
            part: Default::default(),
            sending: Default::default(),
            wave: Default::default(),
            sub_language: Default::default(),
            saving: None,
            aspect: None,
            zoom: 0.0,
            rotation: 0,
            mini_from: None,
            deblock_on: false,
            reveal_bottom: Motion::new(if show { 1.0 } else { 0.0 }),
            reveal_title: Motion::new(if show { 1.0 } else { 0.0 }),
            reveal_card: Motion::new(if show { 1.0 } else { 0.0 }),
            seek_hover: Motion::new(0.0),
            seek_pos: Motion::new(0.0),
            progress: Motion::new(0.0),
            thumb_show: Motion::new(0.0),
            toast: Motion::new(0.0),
            vis: None,
            vis_moving: false,
            vis_dirty: false,
            vis_failed: false,
            vis_was_shown: false,
            vis_session: None,
            cover_missing: false,
            vis_full: false,
            vis_gone: false,
            vis_active: crate::vis::params::index_of(&settings.vis.active).unwrap_or(crate::vis::params::BARS),
            vis_values: crate::vis::params::KINDS
                .iter()
                .map(|k| crate::vis::params::Values::from_saved(k, settings.vis.values.get(k.id)))
                .collect(),
            vis_page: 0,
            vis_told: false,
            vis_stream_told: PathBuf::new(),
            vis_hold: Default::default(),
            clarity_panel: Motion::new(0.0),
            audio_panel: Motion::new(0.0),
            playlist_panel: Motion::new(0.0),
            menu: Motion::new(0.0),
            submenu: Motion::new(0.0),
            start_show: Motion::new(0.0),
            theme: Motion::new(0.0),
            volume: Motion::new(vol as f32),
            btn_hover: vec![Motion::new(0.0); BTN_COUNT],
            btn_press: vec![Motion::new(0.0); BTN_COUNT],
            buttons,
            menu_acts: Vec::new(),
            sub_acts: Vec::new(),
            audio_acts: Vec::new(),
            open_sub: -1,
            btn_hovered: vec![false; BTN_COUNT],
            bar_hovered: false,
            seek_hovered: false,
            seek_hover_since: now,
            thumb_blocked: false,
            stall_check: None,
            panel_pl: false,
            pointer_stale: false,
            dragging: false,
            drag_at: 0.0,
            button_down: false,
            titled_at: None,
            focused: true,
            pl_dismissed: false,
            pl_out_at: Instant::now(),
            cover_shown: false,
            drag_release_at: None,
            last_drag_seek: now,
            pending_drag: None,
            last_move: now,
            bar_zone: ZoneClock::new(now),
            title_zone: ZoneClock::new(now),
            card_zone: ZoneClock::new(now),
            pl_zone: ZoneClock::new(now),
            press_on_bar: false,
            cursor_hidden: false,
            cursor_applied: false,
            pointer: (-1.0, -1.0),
            pointer_inside: false,
            btn_at: -1,
            over_geom: false,
            script_pointer: None,
            toast_until: now,
            system_dark: None,
            pending_drops: Vec::new(),
            last_drop: now,
            pending_nav: Vec::new(),
            press_at: None,
            window_dragged: false,
            click_pending: None,
            open_plays: false,
            mpris: None,
            recent: crate::recent::Recent::new(),
            recent_due: None,
            recent_word: None,
            inhibit: crate::inhibit::Inhibit::new(opts.test_script.is_some()),
            sub_margin_set: crate::subs::BASE_UNITS as i64,
            sub_pos_set: 100.0,
            panel_scroll: Motion::new(0.0),
            panel_want: 0.0,
            sub_margin_traced: (-1, -1),
            sub_checked: None,
            sub_chosen: None,
            sub_picked: None,
            sub_rise: Motion::new(0.0),
            sub_rise_at: None,
            default_output: Default::default(),
            default_asked: 0,
            default_asked_at: None,
            outputs_seen: String::new(),
            delay_key_applied: String::new(),
            delay_checked: None,
            engine_sets_seen: None,
            dbl_click_at: None,
            dbl_interval: double_click_interval(),
            pause_wish: None,
            paused_shown: None,
            paused_seen: None,
            t_main: now,
            t_loop: now,
            last_tick: now,
            first_frame: None,
            video_frames: 0,
            plain_redraw: false,
            seek_probe: None,
            arrow_toast: None,
            key_seek_at: None,
            restart_at: None,
            step_when_settled: 0,
            ui_frames: 0,
            intervals_ms: Vec::new(),
            last_frame_end: None,
            shots_done: vec![false; opts.shots.len()],
            last_store: now,
            last_pos_save: now,
            motion_log,
            write_queue: Vec::new(),
            f_before_ms: 0.0,
            f_mpv_ms: 0.0,
            f_thumb_ms: 0.0,
            f_compose_ms: 0.0,
            f_before_end: None,
            f_video_frame: false,
            warm_frames: 4,
            drops_at_start: None,
            switch: None,
            switch_log: Vec::new(),
            prefetch: crate::prefetch::Prefetcher::new(),
            prefetch_due: None,
            comb: crate::comb::Watch::new(),
            pending_video_shot: None,
            resumed_at: None,
            resume_until: None,
            resume_show: Motion::new(0.0),
            menu_rows_y: Vec::new(),
            menu_rows: Vec::new(),
            sub_rows: Vec::new(),
            menu_hi: std::array::from_fn(|_| Motion::new(0.0)),
            durations: crate::durations::Durations::new(),
            pending_snapshot: false,
            fade: Motion::new(0.0),
            fade_armed: false,
            title_flash: Motion::new(0.0),
            title_flash_until: now,
            display_kind: "",
            display_hz: 0.0,
            live: None,
            live_clock: Default::default(),
            live_error: String::new(),
            live_no_room: None,
            engine_parts: (0, 0.0),
            menu_on_bar: false,
            blend_room_at: None,
            swaps_seen: 0,
            frames_lost: 0,
            frame_lost_at: None,
            no_room_told: false,
            short_at: None,
            shortages: 0,
            short_lost: 0,
            room_wanted: false,
            pending_toast: None,
            fitted: false,
            slow: Default::default(),
            screen_profile: Default::default(),
            last_info: Vec::new(),
            occluded: false,
            live_lookahead: 0.0,
            live_speed: 0.0,
            live_flush: None,
            live_flush_at: None,
            live_resize: None,
            live_drops_seen: 0,
            live_on: false,
            motion_report_at: None,
            plain_due_us: None,
            labels: Default::default(),
            live_synced: false,
            live_sent: None,
            live_step_after_seek: None,
            live_still_wait: None,
            live_still_due: false,
            live_still_at: None,
            live_still_seek: false,
            gpu_load: crate::gpuload::GpuLoad::start(),
            live_late_seen: 0,
            live_unseen: false,
            live_seek_since_pause: false,
            live_pause_began: None,
            live_resume_early: None,
            live_step_label: None,
            video_wait: None,
            hwdec_note: String::new(),
            hwdec_trying: String::new(),
            interop_notes: Default::default(),
            panel_kind: "audio",
            gain_sent: -1.0,
            peak_hold: (f64::NEG_INFINITY, now),
            tip: Motion::new(0.0),
            tip_index: -1,
            tip_since: now,
            tip_seen: now - Duration::from_secs(10),
            playlist_pinned: false,
            pl_hovered: false,
            pl: PlList::new(),
            news: crate::news_view::NewsView::new(),
            ui_u: 0.0,
            chapters_key: (0, 0),
            recent_rows: Vec::new(),
            recent_stale: false,
            last_title: String::new(),
            title_due: None,
            last_time_key: String::new(),
            last_dur_key: String::new(),
            was_ended: false,
            settings,
            store,
            opts,
        };
        me.strength_shown = me.strength;
        if me.opts.no_prefetch {
            me.settings.prefetch = false;
        }
        me
    }

    // ------------------------------------------------------------ files

    pub fn open_paths(&mut self, ui: &PlayerWindow, paths: Vec<PathBuf>) {
        self.recent_due = None;
        // the window is not there yet (a file sent by another start, or by the
        // desktop, right after this one): mpv has nowhere to draw and would
        // drop the picture for good. Opened as soon as it can, instead of what
        // came before: the last wish counts
        if self.comp.is_none() {
            trace(&format!("{} path(s) before the first picture: opened with it", paths.len()));
            if !paths.is_empty() {
                self.opts.files = paths;
            }
            return;
        }
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| p.exists()).collect();
        trace(&format!("open {} path(s)", paths.len()));
        if paths.is_empty() {
            return;
        }
        let mut pl = Playlist::from_paths(&paths, self.settings.folder_playlist);
        if pl.items.is_empty() {
            self.show_toast(ui, "no videos or music there".into());
            return;
        }
        if let Some(dir) = pl.folder.clone() {
            let order = self.store.folder_order(&dir);
            let mut sort = |o: PlayOrder| match o {
                PlayOrder::Custom => pl.apply_custom(&self.store.folder_custom(&dir)),
                PlayOrder::Natural => {}
                o => pl.sort(o),
            };
            if order == PlayOrder::Shuffle {
                // what shuffle goes back to when it is switched off
                sort(self.store.folder_sort(&dir));
            }
            sort(order);
        }
        self.save_position();
        // (another list: the search was for the last one)
        self.end_find(ui);
        self.playlist = pl;
        // a new list: its rows' sizes and dates are read as they come into view
        self.pl.meta.clear();
        self.pl_cancel();
        self.pl.landing = None;
        self.pl.shifts.clear();
        self.open_plays = true;
        self.load_current(ui);
    }

    /// Start timing a file change (finished by the render hooks).
    pub fn begin_switch(&mut self, why: &'static str) {
        let file = self
            .playlist
            .current()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_default();
        let drops = self.engine.state().drops as f64;
        self.switch = Some(SwitchProbe::new(why, file, drops));
    }

    pub fn mark(&mut self, stage: &'static str) {
        if let Some(p) = self.switch.as_mut() {
            p.mark(stage);
        }
    }

    pub fn load_current(&mut self, ui: &PlayerWindow) {
        self.sub_picked = None;
        if self.slow.another_file() {
            self.apply_clarity();
        }
        let opened = std::mem::take(&mut self.open_plays);
        let Some(path) = self.playlist.current().cloned() else { return };
        if self.switch.is_none() {
            self.begin_switch("open");
        }
        if let Some(p) = self.switch.as_mut() {
            p.file = path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        }
        let key = path.to_string_lossy().to_string();
        let mem = self.store.get(&key).cloned().unwrap_or_default();
        // clarity is global and sticky: a file change keeps the preset and
        // its strength (and mpv keeps its compiled shaders); only the command
        // line overrides it, for tests
        if let Some(c) = self.opts.clarity.take() {
            self.clarity = c;
            self.strength = self.default_strength(c);
            self.strength_shown = self.strength;
        }
        self.mark("memory read");
        self.apply_clarity();
        self.mark("clarity applied");
        // resume: off, long videos only (default, 20 min), or always; never
        // in the first 10 s or the last 20 s
        let long_enough = mem.duration >= self.settings.resume_min_minutes * 60.0;
        let allowed = match self.settings.resume_mode {
            crate::settings::ResumeMode::Off => false,
            crate::settings::ResumeMode::LongOnly => long_enough,
            crate::settings::ResumeMode::Always => true,
        };
        let start = (allowed && mem.position > 10.0 && (mem.duration <= 0.0 || mem.position < mem.duration - 20.0))
            .then_some(mem.position);
        self.resumed_at = start;
        self.resume_until = None;
        // (the next one before that has come up: names and numbers count along)
        self.title_due = Some(Instant::now() + Duration::from_secs(if self.title_due.is_some() { 0 } else { 2 }));
        // A file the viewer opens (a double-click in the file manager, the
        // open dialog, a drop, a paste, a playlist row) plays, and so does
        // any file after one that reached its end: mpv's pause there
        // (keep-open) carried over to the next file, which started stopped
        // instead of playing. Next and previous keep a pause the viewer chose
        // (a paused file dragged to its very end counts as ended: the next one
        // plays).
        let (paused, ended) = (self.paused_now() || self.engine.state().paused, self.engine.state().ended);
        let why = self.engine.why_not();
        trace(&format!("the change {}: {}", if why.is_empty() { "blends".into() } else { format!("happens in place ({why})") }, path.display()));
        self.comb_before(&path, start.unwrap_or(0.0));
        // (a picture of the last film that still waits for its moment)
        self.plain_due_us = None;
        if let Err(e) = self.engine.load(&path, start) {
            self.show_toast(ui, format!("cannot open: {e}"));
            self.switch = None;
            return;
        }
        // the pause is lifted after the load is asked for: sent first, mpv
        // could run its loop in between and keep-open would pause the ended
        // file again (in tests up to 20 of 20 opens stopped). mpv keeps the
        // pause across a load, so the new file plays; the change still happens
        // in place, as from any pause.
        if (opened || ended) && paused {
            self.engine.set_paused(false);
            self.pause_wish = Some((false, Instant::now()));
            trace(&format!("the new file plays (it was {})", if ended { "at its end" } else { "paused" }));
        }
        self.mark("loadfile sent");
        self.current = Some(path.clone());
        // the sound's delay for this output, the subtitles' for this video
        self.apply_delays();
        self.part_of_another_file(ui);
        self.sub_language.another_file();
        self.sending.another_file();
        self.chapters.clear();
        self.seek_goal = None;
        ui.set_chapter_marks(ModelRc::new(VecModel::from(Vec::<f32>::new())));
        self.was_ended = false;
        self.store.touch_recent(&key, self.settings.recent_max);
        self.recent.plays(&key);
        self.recent.ask(&self.store.recent);
        let plan = self.comb_plan(&path);
        if let Some(t) = self.thumbs.as_mut() {
            t.engine.set_comb(&path, plan);
            t.open(&path);
        }
        self.mark("thumbnailer told");
        ui.set_has_file(true);
        self.refresh_playlist(ui);
        // the playing file comes into view (it glides while the list shows)
        self.pl_reveal(ui, self.playlist.index, false);
        self.mark("playlist rows");
        self.refresh_recent(ui);
        // warm the neighbours once this file is playing (never compete with it)
        self.prefetch_due = Some(Instant::now() + Duration::from_millis(1200));
        self.mark("our code done");
    }


    /// A file that plays to its end: the next one opens a little before it,
    /// so that their sounds overlap.
    pub fn blend_at_the_end(&mut self, ui: &PlayerWindow) {
        let st = self.engine.state();
        // (a short file: a quarter of it at most)
        let secs = self.settings.blend_end.min(st.duration * 0.25);
        if secs < 0.04 || !self.settings.auto_next || self.part.both().is_some() || st.seeking || self.dragging || self.engine.changing() {
            return;
        }
        let left = (st.duration - st.position) / st.speed.max(0.01);
        if left <= 0.0 || left > secs + BLEND_OPENS_S || !self.engine.why_not().is_empty() {
            return;
        }
        let next = self.playlist.peek(true, self.settings.repeat_playlist);
        if next.is_some_and(|i| self.engine.in_turn(&self.playlist.items[i])) {
            return;
        }
        if self.playlist.has_next() || (self.settings.repeat_playlist && self.playlist.items.len() > 1) {
            trace(&format!("{left:.2} s before its end: the next file opens"));
            // (after a seek there may be less left than the blend is long)
            self.engine.set_next_blend(Some(secs.min((left - BLEND_OPENS_S).max(0.05))));
            self.next(ui, true);
            self.engine.set_next_blend(None);
        }
    }

    /// The files next/previous would open (in the current order, wrapping
    /// when repeat is on), with where each would resume.
    pub fn likely_next(&self) -> Vec<crate::prefetch::Want> {
        let repeat = self.settings.repeat_playlist;
        let mut out: Vec<crate::prefetch::Want> = Vec::new();
        for forward in [true, false] {
            if let Some(i) = self.playlist.peek(forward, repeat) {
                let path = self.playlist.items[i].clone();
                if out.iter().any(|w| w.path == path) || Some(&path) == self.current.as_ref() {
                    continue;
                }
                let m = self.store.get(&path.to_string_lossy());
                let resume_fraction = m
                    .filter(|m| {
                        let long = m.duration >= self.settings.resume_min_minutes * 60.0;
                        let mode = self.settings.resume_mode;
                        (mode == crate::settings::ResumeMode::Always || (mode == crate::settings::ResumeMode::LongOnly && long))
                            && m.duration > 0.0
                            && m.position > 10.0
                    })
                    .map(|m| m.position / m.duration);
                out.push(crate::prefetch::Want { path, resume_fraction });
            }
        }
        out
    }

    /// Tests: drop the neighbours from the page cache (cold start), then
    /// let the prefetcher warm them again if it is on.
    pub fn evict_neighbours(&mut self) {
        for w in self.likely_next() {
            crate::prefetch::evict(&w.path);
        }
        self.prefetch.forget();
        self.prefetch_due = Some(Instant::now() + Duration::from_millis(200));
    }

    pub fn pump_prefetch(&mut self) {
        if self.prefetch_due.is_some_and(|t| Instant::now() >= t) {
            self.prefetch_due = None;
            if self.settings.prefetch {
                self.comb_neighbours();
                let wants = self.likely_next();
                trace(&format!("prefetch {}", wants.len()));
                self.prefetch.want(wants);
            }
        }
    }

    pub fn next(&mut self, ui: &PlayerWindow, forward: bool) {
        let repeat = self.settings.repeat_playlist;
        let wraps = if forward { !self.playlist.has_next() } else { !self.playlist.has_prev() };
        let can = self.playlist.items.len() > 1 && (repeat || !wraps);
        if !can {
            self.show_toast(ui, if forward { "last file in the list".into() } else { "first file in the list".into() });
            return;
        }
        self.begin_switch(if forward { "next" } else { "previous" });
        self.save_position();
        self.mark("position saved");
        self.playlist.advance(forward, repeat);
        if wraps {
            self.show_toast(ui, if forward { "from the top".into() } else { "to the end".into() });
        }
        trace(&format!("{} -> {} / {}", if forward { "next" } else { "previous" }, self.playlist.index + 1, self.playlist.items.len()));
        self.load_current(ui);
    }

    pub fn play_index(&mut self, ui: &PlayerWindow, i: usize) {
        if i < self.playlist.items.len() && Some(&self.playlist.items[i]) != self.current.as_ref() {
            self.begin_switch("playlist row");
            self.save_position();
            self.playlist.index = i;
            self.open_plays = true;
            self.load_current(ui);
        }
    }

    pub fn set_order(&mut self, ui: &PlayerWindow, order: PlayOrder) {
        if order == PlayOrder::Custom {
            // "yours" comes back from the remembered order, if there is one
            let names = self.playlist.folder.as_ref().map(|d| self.store.folder_custom(d)).unwrap_or_default();
            if names.is_empty() {
                return;
            }
            self.playlist.apply_custom(&names);
        } else {
            let again = order == PlayOrder::Shuffle && self.playlist.order == order;
            self.playlist.sort(order);
            if order == PlayOrder::Shuffle {
                self.order_changed(ui, if again { "shuffled again" } else { "shuffle on" }.into());
                return;
            }
        }
        self.order_changed(ui, format!("Order: {}", sentence(order.label())));
    }

    /// Shuffle on, or off again: the list as it was before it.
    pub fn toggle_shuffle(&mut self, ui: &PlayerWindow) {
        if self.playlist.order != PlayOrder::Shuffle {
            self.set_order(ui, PlayOrder::Shuffle);
            return;
        }
        let back = self.playlist.unshuffle();
        self.order_changed(ui, format!("shuffle off · order: {}", back.label()));
    }

    /// The list is in a new order: remembered for its folder, shown from the
    /// playing file, its next file read ahead.
    fn order_changed(&mut self, ui: &PlayerWindow, toast: String) {
        let order = self.playlist.order;
        trace(&format!("playlist order {}", order.label()));
        if let Some(dir) = self.playlist.folder.clone() {
            self.store.set_folder_order(&dir, order);
        }
        self.prefetch_due = Some(Instant::now() + Duration::from_millis(300));
        self.pl_cancel();
        self.pl.landing = None;
        self.pl.shifts.clear();
        self.refresh_playlist(ui);
        self.pl_reveal(ui, self.playlist.index, true);
        self.show_toast(ui, toast);
    }

    /// A row dragged to a new place: the order becomes the user's own and is
    /// remembered for the folder. `to` is the insertion point in the old
    /// list (input.rs turns the landing slot into it).
    pub fn playlist_move(&mut self, ui: &PlayerWindow, from: usize, to: usize) {
        if !self.playlist.move_item(from, to) {
            return;
        }
        trace(&format!("playlist move {from} -> {to}"));
        // where each row went; rows still gliding keep their place on screen
        // and glide on from there (nothing jumps when the order changes)
        let new_of = |i: usize| {
            if i == from {
                if to > from { to - 1 } else { to }
            } else if from < i && i < to {
                i - 1
            } else if to <= i && i < from {
                i + 1
            } else {
                i
            }
        };
        let old: Vec<(usize, Motion)> = self.pl.shifts.drain().collect();
        for (i, mut m) in old {
            let j = new_of(i);
            m.value += i as f32 - j as f32;
            m.spring_to(0.0, PL_GLIDE_OMEGA);
            self.pl.shifts.insert(j, m);
        }
        self.pl.landing = self.pl.landing.map(new_of);
        if self.playlist.order == PlayOrder::Custom {
            if let Some(dir) = self.playlist.folder.clone() {
                self.store.set_folder_custom(&dir, self.playlist.names());
            }
        }
        self.refresh_playlist(ui);
        // the lifted copy shows its new number with the others, at once
        if let Some(l) = self.pl.landing {
            self.pl.lifted = self.pl_row(l);
            self.pl.lift_y.spring_to(l as f32, PL_GLIDE_OMEGA);
        }
        self.prefetch_due = Some(Instant::now() + Duration::from_millis(300));
    }

    pub fn toggle_repeat(&mut self, ui: &PlayerWindow) {
        self.settings.repeat_playlist = !self.settings.repeat_playlist;
        self.save_settings();
        ui.set_repeat_on(self.settings.repeat_playlist);
        self.show_toast(ui, if self.settings.repeat_playlist { "repeat the playlist".into() } else { "stop at the last file".into() });
        self.prefetch_due = Some(Instant::now() + Duration::from_millis(300));
    }

    /// The ghost playlist: slides in from the right edge.
    pub fn open_ghost(&mut self, ui: &PlayerWindow) {
        self.pl_dismissed = false;
        if self.playlist_panel.target() < 0.5 {
            self.refresh_playlist(ui);
            self.pl_reveal(ui, self.playlist.index, false);
            self.playlist_panel.spring_to(1.0, omega::REVEAL);
            // (what it needs is asked for again)
            self.pl_dirty();
            trace("ghost playlist in");
        }
    }

    /// The Sort control: the order's menu under it, inside the list.
    pub fn open_sort_menu(&mut self, ui: &PlayerWindow) {
        let (mut e, mut acts) = (Vec::new(), Vec::new());
        for o in PlayOrder::ALL {
            // (shuffle is the bar's; "Yours" once a row was moved)
            if o == PlayOrder::Shuffle || o == PlayOrder::Custom && self.playlist.order != o {
                continue;
            }
            e.push(radio(o.label(), "", self.playlist.order == o));
            acts.push(MenuAct::Order(o));
        }
        let d = ui.get_d();
        let right = ui.get_pl_x() + ui.get_pl_w() - 10.0 * d;
        self.show_menu(ui, e, acts, right - ui.get_menu_w(), ui.get_pl_y() + 108.0 * d);
        // (its width is known now: a long menu before it was drawn smaller)
        ui.set_menu_at_x(right - ui.get_menu_w());
        // (it stands over the list, not beside it: on a ground of its own,
        // the glass lies under the list's words)
        ui.set_menu_pl(false);
        ui.set_menu_solid(true);
        self.pl.menu_open = true;
    }

    pub fn close_ghost(&mut self) {
        self.playlist_pinned = false;
        // a hidden list takes no more pointer events: a drag ends here
        self.pl_cancel();
        if self.playlist_panel.target() > 0.5 {
            self.pl_dismissed = true;
            self.playlist_panel.fall_to(0.0, 0.22);
            trace("ghost playlist out");
            self.pl_out_at = Instant::now();
        }
    }

    /// The playlist's header, and the rows in view rebuilt from the list as
    /// it is now (a new file, order, move or mark). Cheap: only the rows in
    /// view are built, from sizes and dates cached per path.
    pub fn refresh_playlist(&mut self, ui: &PlayerWindow) {
        self.durations.want(&self.playlist.items, self.playlist.index);
        self.pl_check_drag();
        self.find_again(ui);
        self.pl_dirty();
        ui.set_playlist_order(self.playlist.order.index());
        // (shuffled: said beside the count; here the order that comes back)
        let order = self.playlist.order_beside_shuffle();
        ui.set_playlist_order_name(sentence(order.label()).into());
        let folder = self
            .playlist
            .folder
            .as_ref()
            .and_then(|f| f.file_name())
            .map(|s| s.to_string_lossy().to_string())
            .unwrap_or_else(|| "opened files".into());
        ui.set_playlist_head(folder.into());
        let n = self.playlist.items.len();
        // in shuffle, what the list shows is said beside its name
        let how = if self.playlist.order == PlayOrder::Shuffle { " · in shuffled order" } else { "" };
        // what the list holds: an album's songs, videos, or both (opened together)
        let kinds: Vec<_> = self.playlist.items.iter().map(|p| crate::playlist::kind_of(p)).collect();
        let what = if kinds.iter().all(|k| *k == Some(crate::playlist::Kind::Song)) {
            ("song", "songs")
        } else if kinds.iter().all(|k| *k != Some(crate::playlist::Kind::Song)) {
            ("video", "videos")
        } else {
            ("file", "files")
        };
        ui.set_playlist_count(format!("{n} {}{how}", if n == 1 { what.0 } else { what.1 }).into());
        self.refresh_title(ui);
        if self.pl_shown() {
            self.pl_push(ui);
        }
    }

    fn pl_shown(&self) -> bool {
        self.playlist_panel.value > 0.001 || self.playlist_panel.target() > 0.5
    }

    /// The rows' content is stale: rebuild the rows in view on the next push.
    fn pl_dirty(&mut self) {
        self.pl.dirty = true;
        self.pl.built.clear();
    }

    /// Saved positions changed (a row's "Forget this position", or the
    /// settings window's resume mode or "Forget all positions"): the marks
    /// in view follow.
    pub fn playlist_marks_changed(&mut self, ui: &PlayerWindow) {
        self.pl_dirty();
        if self.pl_shown() {
            self.pl_push(ui);
        }
    }

    /// "Forget this position" on a row: only that, it never plays the row.
    pub fn forget_row(&mut self, ui: &PlayerWindow, path: &Path) {
        trace(&format!("playlist forget {}", path.display()));
        self.store.forget_position(&path.to_string_lossy());
        self.playlist_marks_changed(ui);
    }

    /// A saved position: how far you got (0..1), only on files that will
    /// resume (the same test as load_current); else -1.
    fn row_mark(&self, p: &Path) -> f32 {
        let Some(m) = self.store.get(&p.to_string_lossy()) else { return -1.0 };
        let resumes = match self.settings.resume_mode {
            crate::settings::ResumeMode::Off => false,
            crate::settings::ResumeMode::LongOnly => m.duration >= self.settings.resume_min_minutes * 60.0,
            crate::settings::ResumeMode::Always => true,
        };
        if resumes && m.position > 10.0 && m.duration > 0.0 { (m.position / m.duration) as f32 } else { -1.0 }
    }

    /// One row's content (without drag state), built once until the rows go
    /// stale. Size and date come from the per-path cache.
    fn pl_row(&mut self, i: usize) -> PlaylistRow {
        if let Some(r) = self.pl.built.get(&i) {
            return r.clone();
        }
        let Some(p) = self.playlist.items.get(i).cloned() else { return PlaylistRow::default() };
        let meta = *self.pl.meta.entry(p.clone()).or_insert_with(|| read_meta(&p));
        let date = fmt_date(if self.playlist.order == PlayOrder::Added { meta.created.or(meta.modified) } else { meta.modified });
        let known = self.store.get(&p.to_string_lossy()).map(|m| m.duration).filter(|d| *d > 0.0);
        let length = self.durations.get(&p).or(known);
        let title = display_name(&p);
        let (hit_after, hit) = self.pl.find.mark(&title);
        let r = PlaylistRow {
            index: i as i32,
            hit_after: hit_after.into(),
            hit: hit.into(),
            title: title.into(),
            sub: format!("{}   {date}   {}", i + 1, fmt_size(meta.size as f64 / 1e9)).into(),
            length: length.map(fmt_time).unwrap_or_default().into(),
            current: i == self.playlist.index,
            mark: self.row_mark(&p),
            ..PlaylistRow::default()
        };
        self.pl.built.insert(i, r.clone());
        r
    }

    /// The list's row height, height and bottom fade (logical px).
    fn pl_geom(ui: &PlayerWindow) -> (f32, f32, f32) {
        (ui.get_pl_row().max(1.0), ui.get_pl_list_h().max(1.0), ui.get_pl_fade())
    }

    /// How many rows there are: the files, or those the search found.
    fn pl_len(&self) -> usize {
        self.pl.find.len(self.playlist.items.len())
    }

    /// Rows that fit clear of the bottom fade.
    fn pl_fit(ui: &PlayerWindow) -> f32 {
        let (row, h, fade) = Self::pl_geom(ui);
        ((h - fade) / row).max(1.0)
    }

    /// The last `first` there is: the last row rests clear of the fade.
    fn pl_max_first(&self, ui: &PlayerWindow) -> f32 {
        (self.pl_len() as f32 - Self::pl_fit(ui)).ceil().max(0.0)
    }

    /// The rows [start, end) in view, one more on each side (a dragged
    /// row's neighbours glide in from there).
    fn pl_window(&self, ui: &PlayerWindow) -> (usize, usize) {
        let (row, h, _) = Self::pl_geom(ui);
        let n = self.pl_len();
        let f = self.pl.first.value;
        let start = (f.floor() - 1.0).max(0.0) as usize;
        let end = ((f + h / row).ceil() + 1.0).max(0.0) as usize;
        (start.min(n), end.min(n))
    }

    /// Scroll so `target` (rows) is the top row: on a whole row, glide or
    /// (while the list is hidden) jump.
    fn pl_scroll_to(&mut self, ui: &PlayerWindow, target: f32, glide: bool) {
        let t = target.round().clamp(0.0, self.pl_max_first(ui));
        self.pl.want = t;
        if glide {
            self.pl.first.spring_to(t, PL_SCROLL_OMEGA);
        } else {
            self.pl.first.snap(t);
        }
    }

    /// Bring a row into view (the playing file): nothing when it is in view
    /// already, else centred (`centre`: always). Never during a drag.
    pub fn pl_reveal(&mut self, ui: &PlayerWindow, index: usize, centre: bool) {
        if let Some(row) = self.pl.find.row(index) {
            self.pl_show_row(ui, row, centre);
        }
    }

    pub fn pl_reveal_row(&mut self, ui: &PlayerWindow, row: usize) {
        self.pl_show_row(ui, row, false);
    }

    /// The first row at the top, at once.
    pub fn pl_top(&mut self, ui: &PlayerWindow) {
        self.pl_scroll_to(ui, 0.0, false);
        ui.window().request_redraw();
    }

    fn pl_show_row(&mut self, ui: &PlayerWindow, index: usize, centre: bool) {
        if self.pl.drag.is_some() {
            return;
        }
        let fit = Self::pl_fit(ui);
        let t = self.pl.first.target();
        let i = index as f32;
        if !centre && i >= t && i + 1.0 <= t + fit {
            return;
        }
        let glide = self.playlist_panel.value > 0.01;
        self.pl_scroll_to(ui, i + 0.5 - fit / 2.0, glide);
    }

    /// The wheel over the list: three rows a notch, on the spring, resting
    /// on a whole row (a touchpad's small steps add up first).
    pub fn pl_wheel(&mut self, ui: &PlayerWindow, dy: f32) {
        let max = self.pl_max_first(ui);
        self.pl.want = (self.pl.want - dy / 60.0 * PL_WHEEL_ROWS).clamp(0.0, max);
        self.pl.first.spring_to(self.pl.want.round(), PL_SCROLL_OMEGA);
        ui.window().request_redraw();
    }

    /// The list's one touch area: 0 left down, 1 move while pressed, 2 left
    /// up, 3 cancel, 4 right down; x and y inside the list (logical px).
    /// A press becomes a drag after DRAG_START_PX of travel, at once (no
    /// hold, no scroll gesture in the way); a release without one plays.
    pub fn pl_pointer(&mut self, ui: &PlayerWindow, kind: i32, x: f32, y: f32) -> PlTap {
        let (row, _, _) = Self::pl_geom(ui);
        let n = self.pl_len();
        let at = self.pl.first.value + y / row;
        let index = (at >= 0.0 && (at as usize) < n).then(|| self.pl.find.file(at as usize));
        // (a search shows a part of the list: no row can be moved in it)
        let moves = n > 1 && !self.pl.find.filters();
        match kind {
            0 => {
                self.pl.pointer_y = y;
                // a click beside an open menu only closes it
                if self.menu.target() > 0.5 {
                    self.close_panels();
                    self.pl.press = None;
                    return PlTap::None;
                }
                self.pl.press = index.map(|r| PlPress { row: r, y0: y, grab: at.fract() });
                PlTap::None
            }
            1 => {
                self.pl.pointer_y = y;
                let start = self.pl.drag.is_none()
                    && moves
                    && self.pl.press.as_ref().is_some_and(|p| (y - p.y0).abs() >= DRAG_START_PX);
                if start {
                    self.pl_start_drag();
                } else if !moves && self.pl.press.as_ref().is_some_and(|p| (y - p.y0).abs() >= DRAG_START_PX) {
                    // (a drag that can't be: it is no click either)
                    self.pl.press = None;
                }
                if self.pl.drag.is_some() {
                    self.pl_drag_follow(ui);
                }
                PlTap::None
            }
            2 => {
                self.pl.pointer_y = y;
                let press = self.pl.press.take();
                if self.pl.drag.is_some() {
                    self.pl_drag_follow(ui);
                    let Some(d) = self.pl.drag.take() else { return PlTap::None };
                    trace(&format!("playlist drag {} lands in slot {}", d.from, d.slot));
                    self.pl_land(d.from, d.slot);
                    return PlTap::Move(d.from, d.slot);
                }
                match press {
                    Some(p) => PlTap::Play(p.row),
                    None => PlTap::None,
                }
            }
            3 => {
                self.pl_cancel();
                PlTap::None
            }
            _ => {
                if self.pl.drag.is_some() {
                    return PlTap::None;
                }
                self.pl.press = None;
                let d = ui.get_d();
                PlTap::Menu(index, ui.get_pl_x() + 10.0 * d + x, ui.get_pl_y() + ui.get_pl_rows_y() + y)
            }
        }
    }

    /// The press becomes a drag: the row lifts onto the raised surface where
    /// it was and floats from there to the slot it will land in.
    fn pl_start_drag(&mut self) {
        let Some(p) = self.pl.press.take() else { return };
        let Some(path) = self.playlist.items.get(p.row).cloned() else { return };
        trace(&format!("playlist drag starts on row {}", p.row));
        // a previous row still settling lands now
        self.pl.landing = None;
        self.pl.lifted = self.pl_row(p.row);
        self.pl.lift_y.snap(p.row as f32);
        self.pl.lift.spring_to(1.0, omega::TAP);
        self.pl.drag = Some(PlDrag { from: p.row, path, slot: p.row, grab: p.grab });
        self.pl.dirty = true;
    }

    /// The slot under the pointer, and the edge scroll near the top or bottom.
    fn pl_drag_follow(&mut self, ui: &PlayerWindow) {
        let (row, h, _) = Self::pl_geom(ui);
        let n = self.playlist.items.len();
        let y = self.pl.pointer_y;
        let first = self.pl.first.value;
        let fit = Self::pl_fit(ui);
        let Some(d) = self.pl.drag.as_mut() else { return };
        // the slot stays among the rows in view (past an edge the list
        // scrolls instead), so the lifted row is always seen
        let lo = first.ceil();
        let hi = ((first + fit).floor() - 1.0).max(lo);
        let slot = (first + y / row - d.grab).round().clamp(lo, hi).clamp(0.0, n.saturating_sub(1) as f32) as usize;
        if slot != d.slot {
            d.slot = slot;
            self.pl.lift_y.spring_to(slot as f32, PL_GLIDE_OMEGA);
            self.pl.dirty = true;
        }
        let zone = PL_EDGE_ZONE * ui.get_d();
        let top = (zone - y) / zone;
        let bottom = (y - (h - zone)) / zone;
        let mut speed = if top > 0.0 {
            -(PL_EDGE_SLOW + (PL_EDGE_FAST - PL_EDGE_SLOW) * top.min(1.0))
        } else if bottom > 0.0 {
            PL_EDGE_SLOW + (PL_EDGE_FAST - PL_EDGE_SLOW) * bottom.min(1.0)
        } else {
            0.0
        };
        let max = self.pl_max_first(ui);
        if (speed < 0.0 && self.pl.want <= 0.0) || (speed > 0.0 && self.pl.want >= max) {
            speed = 0.0;
        }
        self.pl_set_edge(speed);
    }

    /// Start, change or end the edge scroll; it ends on a whole row, onward.
    fn pl_set_edge(&mut self, speed: f32) {
        if speed == 0.0 && self.pl.edge != 0.0 {
            let w = if self.pl.edge > 0.0 { self.pl.want.ceil() } else { self.pl.want.floor() };
            self.pl.want = w;
            self.pl.first.spring_to(w, PL_SCROLL_OMEGA);
        }
        self.pl.edge = speed;
    }

    /// A drag ends: the raised surface fades while the row settles into
    /// `slot` (playlist_move follows the row to its new index).
    fn pl_land(&mut self, from: usize, slot: usize) {
        self.pl_set_edge(0.0);
        self.pl.landing = Some(from);
        self.pl.lift.spring_to(0.0, omega::REVEAL);
        self.pl.lift_y.spring_to(slot as f32, PL_GLIDE_OMEGA);
        self.pl.dirty = true;
    }

    /// A press or a drag ends without a move: the row settles back.
    pub fn pl_cancel(&mut self) {
        self.pl.press = None;
        if let Some(d) = self.pl.drag.take() {
            trace("playlist drag cancelled");
            self.pl_land(d.from, d.from);
        }
    }

    /// The list changed under a drag (another file opened, another order):
    /// the drag keeps its row, found by path, or ends.
    fn pl_check_drag(&mut self) {
        let n = self.playlist.items.len();
        let Some(d) = self.pl.drag.as_mut() else { return };
        if self.playlist.items.get(d.from) == Some(&d.path) {
            return;
        }
        match self.playlist.items.iter().position(|p| *p == d.path) {
            Some(i) => {
                d.from = i;
                d.slot = d.slot.min(n.saturating_sub(1));
                self.pl.lift_y.spring_to(d.slot as f32, PL_GLIDE_OMEGA);
            }
            None => {
                self.pl.drag = None;
                self.pl.lift.snap(0.0);
                self.pl_set_edge(0.0);
            }
        }
        self.pl.shifts.clear();
    }

    /// New file lengths: only the rows in view, at most every 250 ms, from
    /// a timer between frames (the length cache saves itself to disk now
    /// and then while polled; that never lands inside a frame).
    pub fn pl_lengths(&mut self, ui: &PlayerWindow) {
        if self.pl.lengths_at.elapsed() < PL_LENGTHS_EVERY - Duration::from_millis(20) {
            return;
        }
        self.pl.lengths_at = Instant::now();
        let pictures = self.pl.pictures.poll();
        if self.durations.poll() || pictures {
            self.pl_dirty();
            if self.pl_shown() {
                self.pl_push(ui);
            }
        }
    }

    /// Per frame (from tick): the scroll and glide springs, a drag resting
    /// near an edge, new lengths; then the rows in view.
    fn pl_tick(&mut self, ui: &PlayerWindow, dt: f32) {
        let max = self.pl_max_first(ui);
        if self.pl.drag.is_some() {
            // the list may move under a resting pointer: the slot follows
            self.pl_drag_follow(ui);
            if self.pl.edge != 0.0 {
                self.pl.want = (self.pl.want + self.pl.edge * dt.min(0.05)).clamp(0.0, max);
                self.pl.first.spring_to(self.pl.want, PL_SCROLL_OMEGA);
            }
        }
        // a resize keeps the same rows; only past the new end does it move
        if self.pl.want > max {
            self.pl.want = max;
        }
        if self.pl.first.target() > max + 1e-3 {
            self.pl.first.spring_to(max, PL_SCROLL_OMEGA);
        }
        self.pl.first.step(dt);
        self.pl.lift.step(dt);
        self.pl.lift_y.step(dt);
        // rows glide out of the dragged row's way, and back after it
        let (start, end) = self.pl_window(ui);
        let seen = self.pl.window;
        let drag = self.pl.drag.as_ref().map(|d| (d.from, d.slot));
        for i in start..end {
            let t = match drag {
                Some((from, slot)) if from < i && i <= slot => -1.0,
                Some((from, slot)) if slot <= i && i < from => 1.0,
                _ => 0.0,
            };
            match self.pl.shifts.get_mut(&i) {
                Some(m) => {
                    if m.target() != t {
                        m.spring_to(t, PL_GLIDE_OMEGA);
                    }
                }
                None if t != 0.0 => {
                    // a row coming into view is out of the way already
                    let was_shown = i >= seen.0 && i < seen.1;
                    let mut m = Motion::new(if was_shown { 0.0 } else { t });
                    m.spring_to(t, PL_GLIDE_OMEGA);
                    self.pl.shifts.insert(i, m);
                }
                None => {}
            }
        }
        if self.pl.shifts.values().any(|m| !m.is_settled()) {
            self.pl.dirty = true;
        }
        for m in self.pl.shifts.values_mut() {
            m.step(dt);
        }
        // rows out of view rest (they are placed again on the way in)
        self.pl.shifts.retain(|i, m| *i >= start && *i < end && !(m.is_settled() && m.target() == 0.0));
        // the lifted copy has landed: its row shows again
        if self.pl.landing.is_some() && self.pl.lift.target() == 0.0 && self.pl.lift.is_settled() && self.pl.lift_y.is_settled() {
            self.pl.landing = None;
            self.pl.dirty = true;
        }
        if self.pl_shown() {
            self.pl_push(ui);
        }
    }

    /// Send the rows in view and the list's springs to the UI (only what
    /// changed; rows already shown keep their element, only data changes).
    fn pl_push(&mut self, ui: &PlayerWindow) {
        if !self.pl.bound {
            ui.set_playlist_rows(ModelRc::from(self.pl.model.clone()));
            self.pl.bound = true;
        }
        let (start, end) = self.pl_window(ui);
        if self.pl.dirty || (start, end) != self.pl.window {
            let hidden = self.pl.drag.as_ref().map(|d| d.from).or(self.pl.landing);
            let pictures = self.settings.list_pictures;
            let mut rows = Vec::with_capacity(end - start);
            for row in start..end {
                let i = self.pl.find.file(row);
                let mut r = self.pl_row(i);
                r.place = row as i32;
                if pictures {
                    let p = self.pl.pictures.get(&self.playlist.items[i]);
                    r.has_pic = p.is_some();
                    r.pic = p.unwrap_or_default();
                }
                r.chosen = self.pl.find.is_chosen(row);
                r.shift = self.pl.shifts.get(&row).map(|m| m.value).unwrap_or(0.0);
                r.hidden = hidden == Some(i);
                rows.push(r);
            }
            let m = &self.pl.model;
            if m.row_count() == rows.len() {
                for (k, r) in rows.into_iter().enumerate() {
                    if m.row_data(k).as_ref() != Some(&r) {
                        m.set_row_data(k, r);
                    }
                }
            } else {
                m.set_vec(rows);
            }
            self.pl.window = (start, end);
            self.pl.dirty = false;
            if pictures {
                self.want_pictures(ui, start, end);
            }
            let find = &self.pl.find;
            self.pl.built.retain(|i, _| find.row(*i).is_some_and(|r| r >= start && r < end));
        }
        // the lifted copy shows exactly while its row is hidden (one push)
        let lifting = self.pl.drag.is_some() || self.pl.landing.is_some();
        let s = (
            self.pl.first.value,
            self.pl_max_first(ui),
            self.pl.lift.value.clamp(0.0, 1.0),
            self.pl.lift_y.value,
            self.pl.drag.is_some(),
            lifting,
        );
        if s != self.pl.sent {
            ui.set_playlist_first(s.0);
            ui.set_playlist_max_first(s.1);
            ui.set_playlist_lift(s.2);
            ui.set_playlist_lift_y(s.3);
            ui.set_playlist_dragging(s.4);
            ui.set_playlist_lifting(s.5);
            self.pl.sent = s;
        }
        if lifting && ui.get_playlist_lifted() != self.pl.lifted {
            ui.set_playlist_lifted(self.pl.lifted.clone());
        }
    }

    /// The pictures of the rows in view, for the pixels they have there.
    fn want_pictures(&mut self, ui: &PlayerWindow, start: usize, end: usize) {
        if self.playlist_panel.target() < 0.5 {
            return;
        }
        let k = ui.get_d() * ui.window().scale_factor();
        let size = ((104.0 * k).round().max(2.0) as u32, (58.0 * k).round().max(2.0) as u32);
        let rows: Vec<_> = (start..end)
            .filter_map(|row| self.playlist.items.get(self.pl.find.file(row)))
            .filter(|p| crate::vis::feed::local(p))
            .map(|p| {
                let known = self.durations.get(p).or(self.store.get(&p.to_string_lossy()).map(|m| m.duration).filter(|d| *d > 0.0));
                (p.clone(), known, crate::playlist::kind_of(p) == Some(crate::playlist::Kind::Song))
            })
            .collect();
        self.pl.pictures.want(rows.into_iter(), size);
    }

    /// The list is away: no more pictures are made.
    pub fn pl_rest(&mut self) {
        self.pl.pictures.rest();
    }

    /// The header's button: pictures in the list, or names alone.
    pub fn toggle_list_pictures(&mut self, ui: &PlayerWindow) {
        self.settings.list_pictures = !self.settings.list_pictures;
        self.save_settings();
        crate::settings_ui::refresh_open(self);
        self.list_pictures_changed(ui);
    }

    pub fn list_pictures_changed(&mut self, ui: &PlayerWindow) {
        ui.set_list_pictures(self.settings.list_pictures);
        if !self.settings.list_pictures {
            // (none is made any more)
            self.pl.pictures.rest();
        }
        self.playlist_marks_changed(ui);
    }

    pub fn save_position(&mut self) {
        // (a file on its way, or one that never played: `state` still tells
        // of the one before it, and a place kept for it earlier stays)
        if self.engine.changing() || !self.engine.played() {
            return;
        }
        let Some(path) = self.current.as_ref() else { return };
        let st = self.engine.state();
        if st.duration <= 0.0 {
            return;
        }
        // reaching the end (or its last 20 s) clears the saved position
        let done = watched(st.position, st.duration, st.ended, self.resumed_at);
        let (pos, dur) = (if done { 0.0 } else { st.position }, st.duration);
        self.store.update(&path.to_string_lossy(), |m| {
            m.position = pos;
            m.duration = dur;
        });
    }

    /// The start screen's list, in its first picture: disks that answer at
    /// once are waited for (a file that is gone is not in it), one that
    /// sleeps is not.
    pub fn recent_at_start(&mut self, ui: &PlayerWindow) {
        self.recent.ask(&self.store.recent);
        self.recent.wait(Duration::from_millis(50));
        self.refresh_recent(ui);
    }

    pub fn refresh_recent(&mut self, ui: &PlayerWindow) {
        self.recent_stale = false;
        self.recent_rows = self.recent.shown(&self.store.recent).take(8).map(PathBuf::from).collect();
        let items: Vec<RecentItem> = self
            .recent_rows
            .iter()
            .map(|pb| {
                RecentItem {
                    title: display_name(pb).into(),
                    folder: pb.parent().map(|s| s.to_string_lossy().to_string()).unwrap_or_default().into(),
                }
            })
            .collect();
        ui.set_recent(ModelRc::new(VecModel::from(items)));
    }

    /// Every housekeeping tick: what the disks answered.
    pub fn recent_tick(&mut self, ui: &PlayerWindow) {
        // (a page that is seen stays as it is: a file that is gone keeps its
        // row, and says so when it is clicked. Its answer often comes just
        // after a right-click, which asks the disks again: the page would
        // jump behind the opening menu)
        self.recent_stale |= self.recent.hear();
        if self.recent_stale && self.start_show.value < 0.02 {
            self.refresh_recent(ui);
        }
        if let Some(p) = self.recent_due.take_if(|p| !self.recent.waits(p)) {
            self.recent_word = None;
            if self.recent.gone(&p) {
                self.show_toast(ui, "This file is not there any more".into());
            } else {
                self.open_paths(ui, vec![p]);
            }
        } else if self.recent_due.is_none() {
            self.recent_word = None;
        } else if self.recent_word.take_if(|t| Instant::now() >= *t).is_some() {
            self.show_toast(ui, "Waiting for the disk…".into());
        }
    }

    /// Open a file from the list. Its disk may still be starting, or its
    /// server be gone: the window does not wait for it.
    pub fn open_recent(&mut self, ui: &PlayerWindow, p: PathBuf) {
        if self.recent.waits(&p) {
            self.show_toast(ui, "Waiting for the disk…".into());
            self.recent_due = Some(p);
        } else if self.recent.gone(&p) {
            // (its row stays while the page is seen: it may be back)
            self.recent.ask(&[p.to_string_lossy().to_string()]);
            self.recent_due = Some(p);
            self.recent_word = Some(Instant::now() + Duration::from_millis(300));
        } else {
            self.open_paths(ui, vec![p]);
        }
    }

    pub fn recent_path(&self, i: usize) -> Option<PathBuf> {
        self.recent_rows.get(i).cloned()
    }

    // ------------------------------------------------------------ picture

    /// Strength a preset comes back with: the last one chosen for it, else
    /// classic FSRCNNX at full and the CNNs at the settings' fallback (50 %).
    pub fn default_strength(&self, p: ClarityPreset) -> f32 {
        if let Some(s) = self.settings.clarity_strengths.get(&p) {
            return *s;
        }
        if p == ClarityPreset::LiveClassic { p.default_strength() } else { self.settings.clarity_strength_default }
    }

    /// Hand the picture chain to mpv, but only when it changed: re-sending
    /// the same shaders makes mpv rebuild its passes (a hitch per file).
    /// Paused with our engine, mpv's own frame is a lookahead (about five
    /// frames) ahead of the picture: before a frame step or a new look, put
    /// mpv exactly on the frame shown, so the step or the redraw starts there.
    /// Returns true when a seek was sent (it is still landing).
    pub fn live_resync(&mut self) -> bool {
        if !self.live_on || !self.engine.state().paused || self.live_synced || self.landing_unsettled() {
            return false;
        }
        // a song's cover: mpv's redraw of it is the still; a seek to its
        // label would be one to the song's start
        if self.file_picture() == crate::vis_ui::FilePicture::Cover {
            self.live_synced = true;
            trace("paused on a cover: its redraws are the still");
            return true;
        }
        if let Some(p) = self.shown_frame_time() {
            let from = self.engine.state().position;
            trace(&format!("motion resync: mpv at {from:.4}, picture at {p:.4}"));
            self.seek_to_frame(p);
            return true;
        }
        false
    }

    /// The media time of the frame shown, paused (None: no film's picture).
    pub fn shown_frame_time(&self) -> Option<f64> {
        if self.live_on { self.still_time().map(|x| x.0) } else { None }
    }

    /// The same, and how far that frame's label was off. mpv stands some
    /// frames past the picture: counted back from its position
    /// (Live::still_target). Once it was sent somewhere since the pause, the
    /// picture is there too, or will be when that seek lands.
    pub fn still_time(&self) -> Option<(f64, f64)> {
        use crate::vis_ui::FilePicture;
        if matches!(self.file_picture(), FilePicture::Cover | FilePicture::Nothing) {
            return None;
        }
        let st = self.engine.state();
        let live = self.live.as_ref()?;
        if self.live_synced || self.live_seek_since_pause {
            // (our own time while the seek is under way, and for a moment
            // more, while mpv may tell of the one before it; landed, mpv's is
            // that frame's own, but on some files the time asked for. It can
            // land elsewhere: at a film's ends, or where its rate varies)
            let Some((t, at)) = self.live_sent else { return Some((st.position, 0.0)) };
            let landed = self.restart_at.filter(|r| *r > at);
            let t = if landed.is_some() && (st.position - t).abs() * st.video.fps < 0.6 {
                t.max(st.position)
            } else if landed.is_some_and(|r| r.elapsed() > Duration::from_millis(250)) || (st.ended && at.elapsed() > Duration::from_secs(1)) {
                st.position
            } else {
                t
            };
            return Some((t, 0.0));
        }
        // (at the end of a file the position is the sound's)
        if st.ended || self.live_unseen {
            return live.shown_pts().map(|p| (p, 0.0));
        }
        let frame = if st.video.fps > 0.0 { 1.0 / st.video.fps } else { 0.0 };
        live.still_target(st.position, frame, self.live_speed)
    }

    /// Paused: mpv to exactly this frame. An exact seek shows the first
    /// frame at or after its target, so it aims a little before it.
    pub fn seek_to_frame(&mut self, t: f64) {
        let fps = self.engine.state().video.fps;
        let early = if fps > 100.0 { 0.001 } else if fps > 0.0 { 0.25 / fps } else { 0.002 };
        self.engine.seek(ah_video::Seek::Absolute((t - early).max(0.0)), ah_video::SeekPrecision::Exact);
        self.live_sent = Some((t, Instant::now()));
        self.live_synced = true;
        self.key_seek_at = None; // (an exact one: its landing is the frame)
    }

    pub fn frame_step(&mut self, forward: bool) {
        self.frame_steps(if forward { 1 } else { -1 });
    }

    /// So many frames on (or back), paused.
    fn frame_steps(&mut self, n: i32) {
        let forward = n > 0;
        // with our engine, paused: an exact seek to the frame shown plus or
        // minus one frame. mpv's own frame step plays one frame and pauses
        // again, and that brief play broke our paused state (every second
        // step did nothing); a seek keeps mpv paused and lands exactly
        if self.engine.changing() || matches!(self.file_picture(), crate::vis_ui::FilePicture::Cover) {
            return; // (one picture: a step would send the song to its start)
        }
        let st = self.engine.state();
        if self.live_on && st.paused && self.landing_unsettled() {
            trace("motion step: waits for the keyframe seek to settle");
            self.step_when_settled += n;
            return;
        }
        if self.live_on && st.paused && st.video.fps > 0.0 {
            if let Some(p) = self.shown_frame_time() {
                // (back from where the last step was sent, if that is before
                // the frame it met: the way out of a long one)
                let p = if n < 0 { self.live_sent.map_or(p, |(t, _)| t.min(p)) } else { p };
                let n = n + std::mem::take(&mut self.step_when_settled);
                let to = (p + n as f64 / st.video.fps).max(0.0);
                trace(&format!("motion step: picture at {p:.4}, to {to:.4}"));
                self.note_seek(SeekPrecision::Exact);
                self.seek_to_frame(to);
                self.live_step_label = Some(to);
                return;
            }
        }
        self.engine.frame_step(forward);
    }

    pub fn apply_clarity(&mut self) {
        let draws = self.slow.draws;
        let key = (self.clarity, (self.strength * 1000.0).round() as i32, self.settings.deband, self.settings.thumb_clarity, self.thumbs.is_some(), draws);
        if self.applied == Some(key) {
            return;
        }
        self.live_resync();
        // fade the old look out over the new one (only while a picture shows)
        if self.applied.is_some_and(|k| k.0 != key.0 || k.1 != key.1 || k.2 != key.2 || k.5 != key.5) && self.first_frame.is_some() {
            self.pending_snapshot = true;
        }
        self.applied = Some(key);
        // (a card too slow for it draws less: slowcard.rs)
        let chosen = clarity::chain(self.clarity, self.strength, self.shader_dir.as_deref());
        let chain = if draws == crate::slowcard::Draws::Chosen { chosen } else { vec![] };
        if draws == crate::slowcard::Draws::Chosen && self.clarity.has_strength() && chain.is_empty() {
            eprintln!("ah-player: shaders not found (set AH_SHADER_DIR)");
        }
        // deband (every preset unless switched off; strong for heavy blocks)
        let simply = draws == crate::slowcard::Draws::Simply;
        self.engine.set_deband(if simply { None } else { clarity::deband(self.clarity, self.settings.deband) });
        self.engine.set_scaler(if simply { "bilinear" } else { clarity::scaler(self.clarity) });
        self.engine.set_simple_scaling(simply);
        // CPU deblock only for heavy blocks; switch only on a change (it
        // re-creates the filter chain and the decoder)
        let want_deblock = clarity::deblock(self.clarity);
        if want_deblock.is_some() != self.deblock_on {
            // a CPU filter needs the frames in memory: the copy-back variant
            let hw = crate::hwdec::mpv_value(&self.settings.hwdec, want_deblock.is_some());
            let _ = self.engine.expert_option("hwdec", &hw);
            self.engine.set_deblock(want_deblock);
            self.deblock_on = want_deblock.is_some();
            trace(&format!("deblock {} (hwdec {hw})", self.deblock_on));
        }
        if let Err(e) = self.engine.set_shader_chain(&chain) {
            eprintln!("ah-player: {e}");
        }
        if let Some(t) = self.thumbs.as_mut() {
            let tc = if self.settings.thumb_clarity { chain } else { vec![] };
            let _ = t.engine.set_shader_chain(&tc);
        }
    }

    pub fn set_clarity(&mut self, ui: &PlayerWindow, p: ClarityPreset) {
        if p != self.clarity {
            // a new preset starts at its own default strength
            self.strength = self.default_strength(p);
            self.strength_shown = self.strength;
        }
        self.clarity = p;
        self.slow.again();
        self.apply_clarity();
        // the choice is global: it stays for the next file and the next start
        self.settings.clarity_default = p;
        if p.has_strength() {
            self.settings.clarity_strengths.insert(p, self.strength);
        }
        self.save_settings();
        // a settings window showing clarity follows the bar's choice
        if let Some(w) = self.settings_win.as_ref() {
            w.set_clarity_default(p.index());
            w.set_clarity_strength(self.strength);
        }
        self.show_toast(ui, format!("Picture: {}", clarity::name(p)));
    }

    pub fn set_strength(&mut self, ui: &PlayerWindow, s: f32, final_: bool) {
        self.strength_shown = s.clamp(0.0, 1.0);
        if final_ {
            self.strength = (self.strength_shown * 100.0).round() / 100.0;
            let p = self.clarity;
            self.set_clarity(ui, p);
        }
    }

    /// Write settings now (not in scripted test runs, which must leave the
    /// user's files alone).
    pub fn save_settings(&self) {
        if self.opts.test_script.is_none() && self.opts.quit_after.is_none() {
            self.settings.save();
        }
    }

    // ------------------------------------------------------------ playback

    pub fn precision(&self) -> SeekPrecision {
        if self.settings.exact_seek { SeekPrecision::Exact } else { SeekPrecision::Keyframe }
    }

    /// The arrow keys: always to a keyframe, whatever the step and the
    /// "Exact seeking" switch: a step lands on the nearest keyframe rather
    /// than on the precise time. An exact landing decodes from the keyframe
    /// before it: up to 0.8 s on 4K files, against one refresh for a keyframe.
    /// mpv's relative keyframe seek: forward the first keyframe at or after
    /// the step, back the first at or before it (as mpv's and Haruna's
    /// arrows). Near the end there may be no keyframe left ahead: mpv would
    /// run off the end (the picture frozen, or the next file), so a step
    /// landing in the last `ARROW_END_S` seconds is exact instead.
    pub fn seek_relative(&mut self, ui: &PlayerWindow, secs: f64) {
        let st = self.engine.state();
        let (from, dur) = (st.position, st.duration.max(0.0));
        let to = from + secs;
        let p = if secs > 0.0 && dur > 0.0 && to > dur - ARROW_END_S {
            SeekPrecision::Exact
        } else {
            SeekPrecision::Keyframe
        };
        if crate::trace::enabled() {
            self.seek_probe = Some(SeekProbe { t0: Instant::now(), from, step: secs, restart_ms: None });
        }
        let from = self.goes_to();
        self.note_seek(p);
        self.seek_goal = Some((from + secs, Instant::now()));
        self.engine.seek(Seek::Relative(secs), p);
        self.show_toast(ui, Self::arrow_text(secs, to.clamp(0.0, dur.max(0.0))));
        self.arrow_toast =
            Some(ArrowToast { secs, sent: Instant::now(), landed: None, path: self.current.clone() });
    }

    fn arrow_text(secs: f64, at: f64) -> String {
        format!("{}{} s · {}", if secs >= 0.0 { "+" } else { "−" }, secs.abs(), fmt_time(at))
    }

    /// A seek the user made (an arrow, the seek bar, a frame step, Home): an
    /// arrow's toast no longer follows mpv's position, and a landing on a
    /// keyframe is remembered (`landing_unsettled`).
    pub(crate) fn note_seek(&mut self, p: SeekPrecision) {
        self.step_when_settled = 0;
        self.arrow_toast = None;
        self.seek_goal = None;
        self.live_sent = None;
        self.key_seek_at = matches!(p, SeekPrecision::Keyframe).then(Instant::now);
    }

    /// After a seek to a keyframe, for a moment: mpv's position is still the
    /// one asked for, not the keyframe's, and the paused picture's time is
    /// taken from it (right again about 150 ms after mpv's restart).
    pub(crate) fn landing_unsettled(&self) -> bool {
        let Some(at) = self.key_seek_at else { return false };
        match self.restart_at {
            Some(r) if r >= at => r.elapsed() < Duration::from_millis(250),
            _ => at.elapsed() < Duration::from_secs(2),
        }
    }

    /// An arrow's toast, once its seek has landed: the time it landed on
    /// (a keyframe, not exactly the step), for a moment. mpv's position can
    /// follow its restart by an event or two.
    fn arrow_toast_tick(&mut self, ui: &PlayerWindow) {
        let Some(t) = self.arrow_toast.as_ref() else { return };
        let done = t.path != self.current
            || t.sent.elapsed() > Duration::from_secs(2)
            || t.landed.is_some_and(|l| l.elapsed() > Duration::from_millis(300));
        if done {
            self.arrow_toast = None;
            return;
        }
        let st = self.engine.state();
        if t.landed.is_none() || st.seeking {
            return;
        }
        let text = sentence(&Self::arrow_text(t.secs, st.position.clamp(0.0, st.duration.max(0.0))));
        if ui.get_toast_text() != text.as_str() {
            trace(&format!("arrow toast {text}"));
            Self::toast_words(ui, &text, true);
        }
    }

    /// A frame step asked for right after a seek to a keyframe, paused: done
    /// once the picture's time is settled (it would step from the time the
    /// seek asked for, seconds away).
    fn step_when_settled_tick(&mut self) {
        if !self.engine.state().paused {
            self.step_when_settled = 0;
        } else if self.step_when_settled != 0 && !self.landing_unsettled() {
            let n = std::mem::take(&mut self.step_when_settled);
            self.frame_steps(n);
        }
    }

    /// Dragging: exact seeks too, but at most one in flight (mpv coalesces);
    /// the release always lands where the pointer is.
    pub fn seek_drag(&mut self, f: f32) {
        self.dragging = true;
        self.drag_at = f;
        self.pending_drag = Some(f);
        self.pump_drag();
    }

    pub fn pump_drag(&mut self) {
        let Some(f) = self.pending_drag else { return };
        if self.engine.state().seeking && self.last_drag_seek.elapsed().as_millis() < 250 {
            return;
        }
        let p = self.precision();
        self.note_seek(p);
        self.seek_goal = Some((f as f64 * self.engine.state().duration, Instant::now()));
        self.engine.seek(Seek::Fraction(f as f64), p);
        self.progress.snap(f);
        self.pending_drag = None;
        self.last_drag_seek = Instant::now();
    }

    pub fn seek_release(&mut self, f: f32) {
        self.dragging = false;
        self.drag_release_at = None;
        self.pending_drag = None;
        let p = self.precision();
        self.note_seek(p);
        self.seek_goal = Some((f as f64 * self.engine.state().duration, Instant::now()));
        self.engine.seek(Seek::Fraction(f as f64), p);
        self.progress.snap(f);
    }

    /// The pause the screen shows: the one asked for until mpv agrees (it
    /// answers a few ms later), then mpv's own.
    pub fn paused_now(&self) -> bool {
        let st = self.engine.state().paused;
        match self.pause_wish {
            Some((p, t)) if p != st && t.elapsed() < Duration::from_millis(1000) => p,
            _ => st,
        }
    }

    pub fn toggle_pause(&mut self) {
        let p = self.paused_now();
        self.engine.set_paused(!p);
        // the glyph changes on this frame, not when mpv replies: every
        // interaction shows at once
        self.pause_wish = Some((!p, Instant::now()));
        trace(&format!("pause -> {}", !p));
    }

    pub fn change_volume(&mut self, ui: &PlayerWindow, delta: f64) {
        if self.level_elsewhere() {
            self.show_toast(ui, self.level_words().into());
            return;
        }
        let max = self.settings.volume_cap();
        let cur = self.volume.target() as f64;
        let mut t = (cur + delta).clamp(0.0, max);
        // keys and the wheel never step over 100 % (98 -> 100, not 103)
        if (cur < 100.0 && t > 100.0) || (cur > 100.0 && t < 100.0) {
            t = 100.0;
        }
        self.set_volume_target(ui, t);
    }

    pub fn set_volume_target(&mut self, ui: &PlayerWindow, v: f64) {
        if self.level_elsewhere() {
            return;
        }
        trace(&format!("volume target {v:.1}"));
        self.volume.spring_to(v as f32, omega::FOLLOW);
        self.settings.volume = v;
        if self.engine.state().muted {
            self.engine.set_mute(false);
        }
        let note = if v > 100.0 { " · clean while the track has headroom" } else { "" };
        self.show_toast(ui, format!("volume {:.0} % · {}{note}", v, fmt_db(volume_db(v))));
    }

    pub fn toggle_mute(&mut self, ui: &PlayerWindow) {
        let m = !self.engine.state().muted;
        self.engine.set_mute(m);
        self.show_toast(ui, if m { "muted".into() } else { "sound on".into() });
    }

    pub fn change_speed(&mut self, ui: &PlayerWindow, factor: Option<f64>) {
        if self.settings.bit_perfect {
            self.show_toast(ui, "bit-perfect: speed stays 1×".into());
            return;
        }
        let s = match factor {
            Some(f) => (self.engine.state().speed.max(0.01) * f).clamp(0.25, 4.0),
            None => 1.0,
        };
        self.engine.set_speed(s);
        self.show_toast(ui, format!("speed {s:.2}×"));
    }

    pub fn cycle(&mut self, ui: &PlayerWindow, kind: TrackKind) {
        // (paused: mpv onto the frame shown first, then the change)
        if kind == TrackKind::Subtitle {
            self.redraw_paused_subs();
        }
        let t = self.engine.cycle_track(kind);
        if kind == TrackKind::Subtitle {
            self.sub_picked = None;
            self.sub_language.by_hand(self.current.as_deref());
            self.subs_now(t.as_ref());
        }
        let what = if kind == TrackKind::Audio { "Sound" } else { "Subtitles" };
        let n = self.engine.tracks().iter().filter(|x| x.kind == kind).count();
        let msg = match t {
            Some(t) if kind == TrackKind::Subtitle => format!("{what}: {}", sub_track_name(&t)),
            Some(t) => format!("{what}: {}", track_name(&t)),
            None if n == 0 => format!("{what}: no tracks in this file"),
            None => format!("{what}: off"),
        };
        self.show_toast(ui, msg);
    }

    pub fn screenshot_dir(&self) -> PathBuf {
        if self.settings.screenshot_dir.trim().is_empty() {
            let dir = pictures_dir().join(crate::brand::SHOTS_DIR);
            if !dir.exists() {
                // the folder's earlier name: its screenshots move to the new one
                for old in crate::brand::OLD_SHOTS_DIRS {
                    let o = pictures_dir().join(old);
                    if o.is_dir() && std::fs::rename(&o, &dir).is_ok() {
                        break;
                    }
                }
            }
            dir
        } else {
            crate::settings::typed_folder(&self.settings.screenshot_dir)
        }
    }

    /// Raw frame (mpv, at the video's size, in the chosen format) or, with
    /// "screenshot with clarity", what is on screen without the controls
    /// (the shaders and scaling as drawn, png).
    pub fn screenshot(&mut self, ui: &PlayerWindow) {
        let dir = self.screenshot_dir();
        if self.settings.screenshot_clarity {
            let _ = std::fs::create_dir_all(&dir);
            let stem = self
                .current
                .as_ref()
                .and_then(|p| p.file_stem())
                .map(|s| s.to_string_lossy().to_string())
                .unwrap_or_else(|| "frame".into());
            let t = fmt_time(self.engine.state().position).replace(':', ".");
            let mut path = dir.join(format!("{stem} {t} {}.png", self.clarity.label().replace([',', '&'], "").replace("  ", " ")));
            let mut n = 2;
            while path.exists() {
                path = dir.join(format!("{stem} {t} ({n}).png"));
                n += 1;
            }
            self.show_toast(ui, format!("screenshot with clarity · {}", dir.display()));
            self.pending_video_shot = Some(path);
            ui.window().request_redraw();
            return;
        }
        if self.save_own_picture(ui) {
            return;
        }
        let _ = self.engine.expert_option("screenshot-format", &self.settings.screenshot_format);
        let _ = self.engine.expert_option("screenshot-template", &self.settings.screenshot_template);
        match self.engine.screenshot(&dir) {
            Ok(()) => self.show_toast(ui, format!("screenshot saved to {}", dir.display())),
            Err(e) => self.show_toast(ui, format!("screenshot failed: {e}")),
        }
    }

    pub fn add_subtitle(&mut self, ui: &PlayerWindow, path: &Path) {
        self.redraw_paused_subs();
        self.engine.add_subtitle(path);
        trace(&format!("subtitle added {}", path.display()));
        self.show_toast(ui, format!("Subtitles: {}", path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()));
        self.sub_checked = None;
    }

    pub fn toggle_fullscreen(&mut self, ui: &PlayerWindow) {
        let f = !ui.window().is_fullscreen();
        trace(&format!("fullscreen -> {f}"));
        ui.window().set_fullscreen(f);
    }

    /// Fill the window edge to edge (MPC-HC's "touch window from outside",
    /// mpv's panscan): crop the picture, never stretch it.
    pub fn toggle_fill(&mut self, ui: &PlayerWindow) {
        self.settings.fill_window = !self.settings.fill_window;
        let _ = self.engine.expert_option("panscan", if self.settings.fill_window { "1.0" } else { "0.0" });
        self.save_settings();
        self.show_toast(ui, if self.settings.fill_window { "Fill the window · cropped, never stretched".into() } else { "Whole picture".into() });
    }

    /// Once, at the start: a window bigger than its screen (the usual size on
    /// a small laptop, or one kept from a bigger screen) is made to fit.
    pub fn fit_the_screen(&mut self, ui: &PlayerWindow) {
        if self.fitted {
            return;
        }
        // (asked again until the desktop has said which one it is on)
        let Some(((sw, sh), true)) = screen(ui) else { return };
        self.fitted = true;
        let w = ui.window();
        let now = w.size().to_logical(w.scale_factor());
        if !w.is_fullscreen() && !w.is_maximized() && (now.width > sw || now.height > sh) {
            let (x, y) = (now.width.min(sw * 0.9), now.height.min(sh * 0.86));
            trace(&format!("the window ({:.0}×{:.0}) is bigger than the screen ({sw:.0}×{sh:.0}): {x:.0}×{y:.0}", now.width, now.height));
            w.set_size(slint::LogicalSize::new(x, y));
        }
    }

    /// The window's monitor refresh, read again when the window moves to
    /// another screen; smooth motion follows it.
    pub fn refresh_display_hz(&mut self, ui: &PlayerWindow) {
        self.fit_the_screen(ui);
        use slint::winit_030::WinitWindowAccessor;
        let hz = ui
            .window()
            .with_winit_window(|w| w.current_monitor().and_then(|m| m.refresh_rate_millihertz()))
            .flatten()
            .map(|mhz| mhz as f64 / 1000.0)
            .unwrap_or(0.0);
        if hz > 1.0 && (hz - self.display_hz).abs() > 0.01 {
            self.display_hz = hz;
            trace(&format!("display refresh {hz:.3} Hz"));
            self.apply_smooth_motion();
        }
    }

    pub fn apply_smooth_motion(&mut self) {
        let hz = if self.display_hz > 1.0 { self.display_hz } else { 60.0 };
        let ts = self.settings.smooth_tscale.clone();
        // every mode runs in our own path on mpv's plain audio-synced
        // timing: mpv's display-resample (which resampled the sound) is
        // never used any more
        self.engine.set_smooth_motion(false, hz, &ts);
        // one lookahead for every video, whatever the motion setting or
        // the engine's state, so nothing ever moves the sound (set once;
        // the plain path holds its frames by it too)
        let x = lookahead();
        if (x - self.live_lookahead).abs() > 1e-9 {
            self.engine.set_video_lookahead(x);
            self.live_lookahead = x;
            self.live_flush = Some(self.live_flush.unwrap_or(false));
            self.live_flush_at = Some(Instant::now());
        }
        let ls = self.live_settings();
        if let Some(l) = self.live.as_mut() {
            l.configure(ls);
        }
    }

    /// The driver refuses the Vision Engine's programs (all else is drawn).
    fn engine_cannot(&self) -> bool {
        self.live.as_ref().is_some_and(|l| l.cannot())
    }

    /// The user's engine settings, as the engine takes them.
    pub fn live_settings(&self) -> ah_interp::live::LiveSettings {
        let s = &self.settings;
        // the Vision Engine for sources up to 60 fps (above, its fallback)
        let fps = self.engine.state().video.fps;
        let mode = if s.interp && fps <= 61.0 && self.live_no_room.is_none() && !self.engine_cannot() {
            2
        } else if s.smooth_motion || s.interp {
            1
        } else {
            0
        };
        ah_interp::live::LiveSettings {
            mode,
            smoothness: s.interp_smoothness.min(2),
            // "Every second refresh" is the engine's own setting: Off and
            // Smooth motion show a picture every refresh
            every: if mode == 2 { s.interp_every.clamp(1, 2) as u32 } else { 1 },
            cuts: s.interp_cuts.min(2),
            hold_unsure: s.interp_hold,
            anime: s.interp_anime,
            anime_move: s.interp_anime_move,
            may_stop: s.draw_less,
        }
    }

    /// Smooth motion on or off (even frame times, no new frames).
    pub fn toggle_smooth(&mut self, ui: &PlayerWindow) {
        self.settings.smooth_motion = !self.settings.smooth_motion;
        // (switched on again: a fresh try after it turned itself off)
        if let Some(l) = self.live.as_mut().filter(|_| self.settings.smooth_motion) {
            l.rearm();
        }
        self.apply_smooth_motion();
        self.save_settings();
        crate::settings_ui::refresh_open(self);
        self.show_toast(
            ui,
            if self.settings.smooth_motion {
                "Smooth motion on · even frame times, no new frames".into()
            } else {
                "Smooth motion off · each frame as the file has it".into()
            },
        );
    }

    /// The Vision Engine on or off (new frames between the video's own).
    pub fn toggle_ahve(&mut self, ui: &PlayerWindow) {
        if !self.settings.interp && self.live_error == crate::slowcard::TOO_OLD {
            self.show_toast(ui, "This graphics card can't make new frames: it needs OpenGL 4.5".into());
            return;
        }
        if !self.settings.interp && self.engine_cannot() {
            self.show_toast(ui, "This graphics driver can't make new frames".into());
            return;
        }
        self.settings.interp = !self.settings.interp;
        // switched on again: a fresh try after a fall-back
        if self.settings.interp {
            if let Some(l) = self.live.as_mut() {
                l.rearm();
            }
            self.live_error.clear();
            self.live_no_room = None;
        }
        self.apply_smooth_motion();
        self.save_settings();
        crate::settings_ui::refresh_open(self);
        let name = crate::brand::ENGINE_SHORT;
        self.show_toast(ui, if self.settings.interp { format!("{name} on · new frames") } else { format!("{name} off") });
    }

    /// The Vision Engine's everyday choices in the Picture panel, under its
    /// switch, for quick access: the ones that change from one video to the
    /// next. Frame rate and cut detection stay in Settings (set once for the
    /// screen and taste). The same words and choices as Settings > Picture >
    /// Vision Engine.
    fn engine_sets(&mut self, ui: &PlayerWindow) {
        let s = &self.settings;
        // Anime mode: 0 off, 1 balanced, 2 strict
        let level = if !s.interp_anime { 0 } else if s.interp_anime_move { 1 } else { 2 };
        let now = (s.interp, level, s.interp_hold, s.interp_smoothness.min(2));
        if self.engine_sets_seen == Some(now) {
            return;
        }
        self.engine_sets_seen = Some(now);
        let (on, level, hold, smooth) = now;
        let anime = level > 0;
        let row = |name: &str, options: &[&str], chosen: usize| crate::VisSet {
            name: name.into(),
            help: SharedString::new(),
            value: 0.0,
            mark: 0.0,
            text: SharedString::new(),
            kind: 1,
            options: ModelRc::new(VecModel::from(options.iter().map(|o| SharedString::from(*o)).collect::<Vec<_>>())),
            on: chosen as i32,
            swatches: ModelRc::default(),
            y: 0.0,
            h: 0.0,
        };
        let sets = vec![
            row("Anime mode", &["Off", "Balanced", "Strict"], level as usize),
            row("When a frame is unsure", &["Blend", "Hold"], hold as usize),
            row("Smoothness", &["Full", "Medium", "Light"], smooth as usize),
        ];
        // greyed where they decide nothing: all of them while the engine is
        // off; "When a frame is unsure" in both anime levels (Strict shows
        // the nearest drawing there, Balanced softens it), as in Settings
        let enabled = vec![on, on && !anime, on];
        // rows changed in place: a new model rebuilds the rows, and a pick's
        // highlight and the greying would jump instead of easing; the choices'
        // own model is kept (same pointer)
        let (old, old_on) = (ui.get_engine_sets(), ui.get_engine_sets_on());
        if old.row_count() == sets.len() && old_on.row_count() == enabled.len() {
            for (i, row) in sets.into_iter().enumerate() {
                let prev = old.row_data(i).unwrap();
                old.set_row_data(i, crate::VisSet { options: prev.options.clone(), ..row });
            }
            for (i, e) in enabled.into_iter().enumerate() {
                if old_on.row_data(i) != Some(e) {
                    old_on.set_row_data(i, e);
                }
            }
        } else {
            ui.set_engine_sets(ModelRc::new(VecModel::from(sets)));
            ui.set_engine_sets_on(ModelRc::new(VecModel::from(enabled)));
        }
    }

    /// A choice picked in the Picture panel's Vision Engine rows: the same
    /// settings as Settings > Picture > Vision Engine, applied the same way.
    pub fn engine_option(&mut self, ui: &PlayerWindow, row: i32, choice: i32) {
        let s = &mut self.settings;
        let c = choice.max(0) as usize;
        match row {
            _ if !s.interp => return,
            0 => {
                s.interp_anime = c >= 1;
                s.interp_anime_move = c == 1;
            }
            1 if !s.interp_anime => s.interp_hold = c == 1,
            2 => s.interp_smoothness = c.min(2) as u8,
            _ => return,
        }
        trace(&format!("picture panel: vision engine row {row} -> {c}"));
        self.apply_smooth_motion();
        self.save_settings();
        crate::settings_ui::refresh_open(self);
        self.engine_sets(ui);
    }

    /// What the Vision Engine is doing, in one line (the Picture panel).
    fn engine_state_line(&self) -> String {
        let st = self.engine.state();
        if !self.settings.interp {
            return "Off · it adds new frames between the video's own".into();
        }
        if !self.live_error.is_empty() || self.engine_cannot() {
            return "It could not start here; the video plays without it".into();
        }
        if let Some((mb, ..)) = self.live_no_room {
            return format!("Needs {mb} MB more video memory");
        }
        if self.live_settings().mode != 2 {
            return format!("Not for {} fps; smooth motion instead", fps_text(st.video.fps));
        }
        match self.live.as_ref().filter(|_| self.live_on).map(|l| &l.stats) {
            None => "Starting".into(),
            Some(_) if st.paused => "On · paused".into(),
            Some(s) if s.level >= 3 => crate::slowcard::TOO_SLOW.into(),
            Some(s) if s.level >= 2 => format!("Smooth motion instead: {}", s.reason),
            Some(s) if s.out_fps < 1.0 => "Starting".into(),
            // (whole numbers: the rate's tenths would flicker here)
            Some(s) => {
                let fast = if s.level == 1 { " · fast mode" } else { "" };
                format!("Playing {} fps as {:.0}{fast}", fps_text(st.video.fps), s.out_fps)
            }
        }
    }

    /// Home: start the file over (and forget where it was stopped).
    pub fn start_over(&mut self, ui: &PlayerWindow) {
        let p = self.precision();
        self.note_seek(p);
        self.seek_goal = Some((0.0, Instant::now()));
        self.engine.seek(ah_video::Seek::Absolute(0.0), p);
        if let Some(path) = self.current.as_ref() {
            self.store.forget_position(&path.to_string_lossy());
        }
        self.resume_until = None;
        if self.resumed_at.take().is_some() {
            self.show_toast(ui, "From the start".into());
        }
        self.refresh_playlist(ui);
    }

    pub fn toggle_mini(&mut self, ui: &PlayerWindow) {
        let w = ui.window();
        if w.is_fullscreen() {
            w.set_fullscreen(false);
        }
        match self.mini_from.take() {
            Some((x, y)) => {
                w.set_size(slint::LogicalSize::new(x, y));
                self.settings.always_on_top = false;
            }
            None => {
                let s = w.size().to_logical(w.scale_factor());
                self.mini_from = Some((s.width, s.height));
                let vw = self.engine.state().video.width.max(16) as f32;
                let vh = self.engine.state().video.height.max(9) as f32;
                w.set_size(slint::LogicalSize::new(480.0, (480.0 * vh / vw).round()));
                self.settings.always_on_top = true;
            }
        }
        ui.set_on_top(self.settings.always_on_top);
    }

    pub fn toggle_bit_perfect(&mut self, ui: &PlayerWindow) {
        self.settings.bit_perfect = !self.settings.bit_perfect;
        self.set_audio_path_from_settings(ui);
        self.settings.save();
        let on = self.settings.bit_perfect;
        self.show_toast(
            ui,
            if on { "Volume on your DAC · bit-perfect".into() } else { "Volume in the player".into() },
        );
        if let Some(w) = self.settings_win.as_ref() {
            w.set_bit_perfect(on);
        }
    }

    pub fn set_audio_path_from_settings(&mut self, ui: &PlayerWindow) {
        let path = if self.settings.bit_perfect { AudioPath::BitPerfect } else { AudioPath::Precision };
        if self.settings.bit_perfect {
            self.volume.snap(100.0);
        } else {
            let v = self.settings.volume as f32;
            self.volume.snap(v);
            self.engine.set_gain(volume_gain(v as f64));
            self.gain_sent = v;
        }
        // set_gain first: the precision chain is built with the gain it has
        if let Err(e) = self.engine.set_audio_path(path) {
            eprintln!("ah-player: audio path: {e}");
        }
        ui.set_volume_locked(self.level_elsewhere());
    }

    // ------------------------------------------------------------ panels and menus

    pub fn panels_open(&self) -> bool {
        // (a list that is always shown is not "open": Esc goes past it)
        self.overlays_open() || (self.playlist_panel.target() > 0.5 && !self.playlist_always())
    }

    /// A panel or the menu (not the playlist, which may stay pinned while
    /// clicks on the video still pause).
    pub fn overlays_open(&self) -> bool {
        [&self.clarity_panel, &self.audio_panel, &self.menu].iter().any(|m| m.target() > 0.5)
    }

    /// A menu, a submenu or the Picture, Sound or Subtitles panel is open
    /// or still fading out: no seek thumbnail rises under it (the two would
    /// clash). The playlist is not one of them: the thumbnail keeps clear of
    /// it (player.slint, thumb-x).
    pub fn thumb_covered(&self) -> bool {
        [&self.clarity_panel, &self.audio_panel, &self.menu, &self.submenu].iter().any(|m| m.target() > 0.5 || m.value > 0.005)
    }

    /// The pointer came onto a bar button, or left it.
    pub fn hover_button(&mut self, i: usize, on: bool) {
        let t = self.settings.motion_times();
        self.btn_hovered[i] = on;
        self.btn_hover[i].glide_to(if on { 1.0 } else { 0.0 }, if on { t.light } else { t.back });
        if on {
            // nothing trails the pointer (a light that trails behind makes the
            // player feel unresponsive): the button it came from is dark again
            // before anyone has looked
            for (_, m) in self.btn_hover.iter_mut().enumerate().filter(|(j, m)| *j != i && m.value > 0.0) {
                m.fall_to(0.0, t.back.min(0.09));
            }
        }
    }

    /// For the tests: how far each bar button is lit, and the menu.
    pub fn motion_line(&self) -> String {
        let lit: Vec<String> = self.btn_hover.iter().enumerate().filter(|(_, m)| m.value > 0.0).map(|(i, m)| format!("{i}={:.3}", m.value)).collect();
        format!("motion: lit [{}] menu {:.3}", lit.join(" "), self.menu.value)
    }

    /// The motion setting, told to a window's own animations.
    pub fn tell_motion(&self, tok: Tok<'_>) {
        let t = self.settings.motion_times();
        tok.set_hover_in((t.light * 1000.0) as i64);
        tok.set_hover_out((t.back * 1000.0) as i64);
    }

    pub fn close_panels(&mut self) {
        for m in [&mut self.clarity_panel, &mut self.audio_panel, &mut self.menu, &mut self.submenu] {
            if m.target() > 0.5 {
                m.fall_to(0.0, 0.18);
            }
        }
        self.open_sub = -1;
    }

    pub fn close_all(&mut self) {
        self.close_panels();
        // (Esc is for the moment: a list that is always shown stays)
        if !self.playlist_always() {
            self.close_ghost();
        }
    }

    pub(crate) fn open_only(&mut self, which: &str) {
        let target_open = match which {
            "clarity" => self.clarity_panel.target() < 0.5,
            "audio" => self.audio_panel.target() < 0.5,
            _ => true,
        };
        self.close_panels();
        if target_open {
            // the playlist as it is now places the panel until it closes:
            // its coming or going never moves an open panel, and a closed
            // playlist leaves the panel over its button
            self.panel_pl = self.playlist_panel.target() > 0.5;
            match which {
                "clarity" => self.clarity_panel.spring_to(1.0, omega::TAP),
                "audio" => self.audio_panel.spring_to(1.0, omega::TAP),
                _ => {}
            }
        }
    }

    pub fn toggle_clarity_panel(&mut self) {
        self.open_only("clarity");
    }

    pub fn toggle_audio_panel(&mut self, ui: &PlayerWindow) {
        // the panel slot is shared with subtitles: switching kind keeps it open
        let other = self.panel_kind != "audio" && self.audio_panel.target() > 0.5;
        self.panel_kind = "audio";
        ui.set_audio_anchor(BTN_AUDIO as i32);
        self.build_audio_panel(ui);
        if other || self.audio_panel.target() < 0.5 {
            self.panel_open_at(ui, None);
        }
        if !other {
            self.open_only("audio");
        }
    }

    pub fn toggle_subs_panel(&mut self, ui: &PlayerWindow) {
        let other = self.panel_kind != "subs" && self.audio_panel.target() > 0.5;
        self.panel_kind = "subs";
        ui.set_audio_anchor(BTN_SUBS as i32);
        self.build_subs_panel(ui);
        // (only as it opens: closing, the rows stay where they are)
        if other || self.audio_panel.target() < 0.5 {
            let rows = ui.get_audio_entries();
            self.panel_open_at(ui, (0..rows.row_count()).find(|i| rows.row_data(*i).is_some_and(|e| e.checked)));
        }
        if !other {
            self.open_only("audio");
        }
    }

    /// How far the panel's rows go beyond what the window shows of them.
    fn panel_max_scroll(&self, ui: &PlayerWindow) -> f32 {
        (ui.get_audio_h() - ui.get_ap_h() / ui.get_d().max(0.01)).max(0.0)
    }

    /// The wheel over a panel taller than its room: three rows a notch, on
    /// the playlist's own spring. False when all its rows show (the wheel is
    /// then the volume's, as over the picture).
    pub fn panel_wheel(&mut self, ui: &PlayerWindow, dy: f32) -> bool {
        let max = self.panel_max_scroll(ui);
        if max < 0.5 {
            return false;
        }
        self.panel_want = (self.panel_want - dy / 60.0 * PL_WHEEL_ROWS * 44.0).clamp(0.0, max);
        self.panel_scroll.spring_to(self.panel_want, PL_SCROLL_OMEGA);
        trace(&format!("panel scroll to {:.0} of {max:.0}", self.panel_want));
        ui.window().request_redraw();
        true
    }

    /// A panel opens with `row` in view (Subtitles: the track chosen), or
    /// from its top (Sound: its status comes first).
    pub fn panel_open_at(&mut self, ui: &PlayerWindow, row: Option<usize>) {
        let max = self.panel_max_scroll(ui);
        let seen = ui.get_ap_h() / ui.get_d().max(0.01);
        let at = row.and_then(|i| ui.get_audio_entries().row_data(i)).map(|e| e.y + e.h / 2.0 - seen / 2.0).unwrap_or(0.0);
        self.panel_want = at.clamp(0.0, max);
        self.panel_scroll.snap(self.panel_want);
    }

    /// Rebuild whichever panel the slot shows (after a row was used).
    pub fn rebuild_panel(&mut self, ui: &PlayerWindow) {
        match self.panel_kind {
            "subs" => self.build_subs_panel(ui),
            "chapters" => self.build_chapters_panel(ui),
            _ => self.build_audio_panel(ui),
        }
    }

    /// The Sound or Subtitles panel, if open, shows a new value.
    pub fn refresh_sound_panels(&mut self, ui: &PlayerWindow) {
        if self.audio_panel.target() > 0.5 {
            self.rebuild_panel(ui);
        }
    }

    /// The output the sound goes to, in the panel's words.
    pub fn output_label(&self) -> String {
        let id = self.engine.audio_device();
        let outs = real_outputs(self.engine.audio_devices());
        if id == "auto" {
            // the output behind "System default", whose delay this is
            let key = self.output_key();
            return match outs.iter().find(|(i, _)| *i == key && key != "auto") {
                Some((_, l)) => format!("System default ({l})"),
                None => "System default".into(),
            };
        }
        outs.into_iter().find(|(i, _)| *i == id).map(|(_, l)| l).unwrap_or_else(|| "System default".into())
    }

    /// L, its button, the menu: open the playlist and keep it open until
    /// closed.
    pub fn toggle_playlist(&mut self, ui: &PlayerWindow) {
        // an open menu or panel would lie in the list's place
        self.close_panels();
        if self.playlist_panel.target() > 0.5 {
            self.shut_playlist(ui);
        } else {
            self.open_ghost(ui);
            self.playlist_pinned = true;
            if std::mem::take(&mut self.settings.playlist_closed) {
                self.save_settings();
            }
        }
    }

    /// The list closed by hand (its X, L, its button): it stays away, also
    /// after a restart, until it is opened again; a closed list must not
    /// appear by itself. Said the first time only.
    pub fn shut_playlist(&mut self, ui: &PlayerWindow) {
        self.end_find(ui);
        self.close_ghost();
        if !std::mem::replace(&mut self.settings.playlist_closed, true) {
            if self.settings.playlist_mode != PlaylistMode::Button && !self.settings.playlist_closed_told {
                self.settings.playlist_closed_told = true;
                self.show_toast(ui, "playlist closed · its button or L brings it back".into());
            }
            self.save_settings();
        }
    }

    pub fn playlist_always(&self) -> bool {
        self.settings.playlist_mode == PlaylistMode::Always && !self.settings.playlist_closed
    }

    /// When the list shows: chosen anew, so whatever was closed or pinned is
    /// over.
    pub fn set_playlist_mode(&mut self, mode: PlaylistMode) {
        trace(&format!("playlist mode {mode:?}"));
        self.settings.playlist_mode = mode;
        self.settings.playlist_closed = false;
        self.playlist_pinned = false;
        self.pl_dismissed = false;
        self.save_settings();
        crate::settings_ui::refresh_open(self);
    }

    /// The list's button, right-clicked: when the list shows.
    pub fn open_playlist_mode_menu(&mut self, ui: &PlayerWindow) {
        let on = self.settings.playlist_mode;
        let e = vec![
            header("playlist"),
            radio("always shown", "", on == PlaylistMode::Always),
            radio("when you point at the edge", "", on == PlaylistMode::Edge),
            radio("only with the button", "", on == PlaylistMode::Button),
        ];
        let mut acts = vec![MenuAct::None];
        acts.extend(crate::settings::PLAYLIST_MODES.map(MenuAct::PlaylistMode));
        let x = btn_x(ui, BTN_LIST).unwrap_or(0.0) + ui.get_bs() / 2.0 - ui.get_menu_w() / 2.0;
        self.show_menu(ui, e, acts, x, 0.0);
        self.menu_on_bar = true;
        ui.set_menu_at_y(ui.get_bar_y() - (ui.get_menu_h_d() + 12.0) * ui.get_menu_d());
    }

    /// The audio path in plain words: what happens to the samples, at what
    /// precision, and whether the limiter works. Returns (path, limiter or
    /// level line, whether the limiter is acting).
    pub fn audio_path_words(&self) -> (String, String, bool) {
        let st = self.engine.state();
        let a = &st.audio;
        let khz = |r: i64| if r % 1000 == 0 { format!("{}", r / 1000) } else { format!("{:.1}", r as f64 / 1000.0) };
        if let Some(n) = self.to_receiver() {
            return (format!("{n} · to the receiver as it is"), "volume: on the receiver".into(), false);
        }
        if self.settings.bit_perfect {
            let same = a.format == a.out_format && a.rate == a.out_rate;
            let path = if a.codec.is_empty() {
                "bit-perfect · samples untouched".to_string()
            } else if same {
                format!("bit-perfect · {} {} kHz untouched, exclusive", a.format, khz(a.rate))
            } else {
                format!("not bit-perfect yet · {} {} kHz → {} {} kHz", a.format, khz(a.rate), a.out_format, khz(a.out_rate))
            };
            return (path, "volume: on your DAC (player at unity)".into(), false);
        }
        let v = self.volume.value as f64;
        let path = format!("precision volume · 64-bit float gain {} → 32-bit float to {}", fmt_db(volume_db(v)), if a.output.is_empty() { "the sound server" } else { a.output.as_str() });
        let ceil = if volume_gain(v) > 1.0 { -1.0 } else { 0.0 };
        let peak = self.peak_hold.0;
        let (line, acting) = if !peak.is_finite() {
            (format!("limiter idle · ceiling {} dBFS", if ceil < 0.0 { "−1" } else { "0" }), false)
        } else if peak > ceil {
            (format!("limiter touching peaks · {:.1} dB over the ceiling", peak - ceil), true)
        } else {
            (format!("limiter idle · {:.1} dB headroom", ceil - peak), false)
        };
        (path, line, acting)
    }

    /// The subtitles button's panel: off, the tracks, add a file, size.
    pub fn build_subs_panel(&mut self, ui: &PlayerWindow) {
        let mut e = Vec::new();
        let mut acts = Vec::new();
        e.push(kinded(5, "Subtitles", ""));
        acts.push(MenuAct::None);
        let mut subs: Vec<_> = self.engine.tracks().into_iter().filter(|t| t.kind == TrackKind::Subtitle).collect();
        // (mpv's list follows a pick a moment later: the row picked is lit
        // at once)
        if let Some((_, id)) = self.sub_picked.filter(|(t, _)| t.elapsed() < Duration::from_secs(1)) {
            for t in subs.iter_mut() {
                t.selected = Some(t.id) == id;
            }
        }
        let any = subs.iter().any(|t| t.selected);
        e.push(line("Off", "", !any));
        acts.push(MenuAct::SubTrack(None));
        for t in subs {
            let codec = codec_name(&t.codec);
            let hint = match (t.external, codec.is_empty()) {
                (true, true) => "From a subtitle file".to_string(),
                (true, false) => format!("From a subtitle file ({codec})"),
                (false, true) => "In the file".to_string(),
                (false, false) => format!("In the file ({codec})"),
            };
            let name = sub_track_name(&t);
            crate::trace::trace(&format!("subtitles panel: {name} · {hint}{}", if t.selected { " · chosen" } else { "" }));
            // (a file's name as it is: never sentence-cased)
            let row = line(&name, &hint, t.selected);
            e.push(if t.external { MenuEntry { label: name.clone().into(), ..row } } else { row });
            acts.push(MenuAct::SubTrack(Some(t.id)));
        }
        e.push(MenuEntry { radio: false, ..line("Add a subtitle file…", "Or drop one on the video", false) });
        acts.push(MenuAct::AddSub);
        let sizes = [0.85, 1.0, 1.2, 1.4];
        let on = sizes.iter().position(|v| (self.settings.sub_scale - v).abs() < 0.01).map(|i| i as i32).unwrap_or(-1);
        e.push(MenuEntry {
            segs: ModelRc::new(VecModel::from(["Smaller", "Normal", "Larger", "Largest"].map(SharedString::from).to_vec())),
            seg_on: on,
            ruled: true,
            ..kinded(3, "Size", "")
        });
        acts.push(MenuAct::None);
        let style = crate::subs::STYLES.iter().position(|(n, _)| *n == self.settings.sub_style).unwrap_or(0);
        e.push(MenuEntry {
            segs: ModelRc::new(VecModel::from(crate::subs::STYLES.iter().map(|(_, l)| SharedString::from(*l)).collect::<Vec<_>>())),
            seg_on: style as i32,
            ruled: true,
            ..kinded(3, "Style", "")
        });
        acts.push(MenuAct::SubStyle(style));
        // their timing, for this video (delay.rs)
        e.push(stepper("Delay", &self.sub_delay_hint(), self.sub_delay_ms()));
        acts.push(MenuAct::SubDelay);
        let h = layout(&mut e, false);
        ui.set_audio_entries(ModelRc::new(VecModel::from(e)));
        ui.set_audio_h(h);
        self.audio_acts = acts;
    }

    /// The Sound panel's status line: what happens to the sound right now, in
    /// plain words. (title, body, gold while the peak guard acts)
    pub fn sound_status(&self) -> (String, String, bool) {
        let st = self.engine.state();
        let a = &st.audio;
        let khz = |r: i64| if r % 1000 == 0 { format!("{}", r / 1000) } else { format!("{:.1}", r as f64 / 1000.0) };
        if let Some(n) = self.to_receiver() {
            return (format!("{n} to the receiver"), "As it is in the file, not decoded here. Set the level on the receiver.".into(), false);
        }
        if self.settings.bit_perfect {
            let same = a.format == a.out_format && a.rate == a.out_rate;
            return if a.codec.is_empty() || same {
                (
                    format!("Bit-perfect{}", if a.rate > 0 { format!(" · {} kHz to the DAC", khz(a.rate)) } else { String::new() }),
                    "The file's samples go out untouched. Set the level on your DAC.".into(),
                    false,
                )
            } else {
                if a.out_format.is_empty() {
                    ("On your DAC · no output open".into(), "The sound starts when an output device opens.".into(), false)
                } else {
                    (
                        "On your DAC · one conversion left".into(),
                        format!(
                            "No volume or filter touches the sound; the decoder's {} samples are converted once to {} for the DAC.",
                            fmt_words(&a.format),
                            fmt_words(&a.out_format)
                        ),
                        false,
                    )
                }
            };
        }
        let v = self.volume.value as f64;
        let ceil = if volume_gain(v) > 1.0 { -1.0 } else { 0.0 };
        let peak = self.peak_hold.0;
        if peak.is_finite() && peak > ceil {
            (
                "Peak guard · catching peaks".into(),
                format!(
                    "This song is too loud for {v:.0} %: its loudest peaks are softened by up to {:.1} dB. Lower the volume to hear it untouched.",
                    peak - ceil
                ),
                true,
            )
        } else if peak.is_finite() {
            (
                "Peak guard · resting".into(),
                format!("{:.1} dB to spare at {v:.0} %. It acts only on a peak that would distort.", ceil - peak),
                false,
            )
        } else {
            ("Peak guard · resting".into(), "It acts only on a peak that would distort.".into(), false)
        }
    }

    /// The Sound panel: track, where the volume is set with its status,
    /// output. A single track or output is a plain fact, not a choice.
    pub fn build_audio_panel(&mut self, ui: &PlayerWindow) {
        let mut e = Vec::new();
        let mut acts = Vec::new();
        e.push(kinded(5, "Sound", ""));
        acts.push(MenuAct::None);
        e.push(header("Track"));
        acts.push(MenuAct::None);
        let tracks: Vec<_> = self.engine.tracks().into_iter().filter(|t| t.kind == TrackKind::Audio).collect();
        if tracks.is_empty() {
            e.push(kinded(6, "No sound in this file", ""));
            acts.push(MenuAct::None);
        } else if tracks.len() == 1 {
            e.push(kinded(6, &track_name(&tracks[0]), ""));
            acts.push(MenuAct::None);
        } else {
            for t in tracks {
                e.push(line(&track_name(&t), "", t.selected));
                acts.push(MenuAct::AudioTrack(t.id));
            }
        }
        e.push(MenuEntry { ruled: true, ..header("Volume") });
        acts.push(MenuAct::None);
        let bp = self.settings.bit_perfect;
        e.push(line("Volume in the player", "Exact 64-bit volume; nothing lost below 100 %", !bp));
        acts.push(if bp { MenuAct::BitPerfect } else { MenuAct::None });
        e.push(line("Volume on your DAC", "Bit-perfect: no volume or filter in the way", bp));
        acts.push(if bp { MenuAct::None } else { MenuAct::BitPerfect });
        let (title, body, gold) = self.sound_status();
        e.push(MenuEntry { gold, ruled: true, enabled: false, ..kinded(2, &title, &body) });
        acts.push(MenuAct::None);
        e.push(MenuEntry { ruled: true, ..header("Output") });
        acts.push(MenuAct::None);
        let current = self.engine.audio_device();
        let outs = real_outputs(self.engine.audio_devices());
        if outs.len() <= 1 {
            let label = outs.first().map(|(_, l)| l.clone()).unwrap_or_else(|| "System default".into());
            e.push(kinded(6, &label, ""));
            acts.push(MenuAct::None);
        } else {
            for (id, label) in outs {
                e.push(line(&label, "", id == current));
                acts.push(MenuAct::AudioDevice(id));
            }
        }
        // its delay, for this output (delay.rs)
        e.push(stepper("Delay", &self.audio_delay_hint(), self.audio_delay_ms()));
        acts.push(MenuAct::AudioDelay);
        let h = layout(&mut e, false);
        ui.set_audio_entries(ModelRc::new(VecModel::from(e)));
        ui.set_audio_h(h);
        self.audio_acts = acts;
    }

    pub fn open_menu(&mut self, ui: &PlayerWindow, x: f32, y: f32) {
        // (looked for now, answered before the pointer is on "recent")
        self.recent.ask(&self.store.recent);
        let has = self.current.is_some();
        let mut e = Vec::new();
        let mut acts = Vec::new();
        let mut add = |m: MenuEntry, a: MenuAct| {
            e.push(m);
            acts.push(a);
        };
        add(entry("open file…", "ctrl+o"), MenuAct::Open);
        // (a file on this computer: not a stream)
        if self.current.as_ref().is_some_and(|p| crate::vis::feed::local(p)) {
            add(entry("show in folder", ""), MenuAct::ShowInFolder);
        }
        add(sub("recent"), MenuAct::Sub(SubMenu::Recent));
        add(sep(), MenuAct::None);
        if has {
            // a submenu of choices shows the current one
            let val = |label: &str, v: String| MenuEntry { hint: sentence(&v).into(), ..sub(label) };
            add(toggle("playlist", "l", self.playlist_panel.target() > 0.5), MenuAct::Playlist);
            add(val("play order", self.playlist.order.label().to_string()), MenuAct::Sub(SubMenu::Order));
            add(sub("sound"), MenuAct::Sub(SubMenu::Audio));
            let subs = self.engine.tracks().into_iter().find(|t| t.kind == TrackKind::Subtitle && t.selected);
            // (a subtitle file's name as it is)
            let subs = subs.map(|t| if t.external { sub_track_name(&t) } else { sentence(&sub_track_name(&t)) }).unwrap_or_else(|| "Off".into());
            add(MenuEntry { hint: subs.into(), ..sub("subtitles") }, MenuAct::Sub(SubMenu::Subtitles));
            // a song (with a cover or none): the visualizers; the file's own
            // picture showing (a video, a cover): its picture choice
            let pictureless = self.vis_mode();
            if self.audio_only() {
                let k = &crate::vis::params::KINDS[self.vis_active];
                let now = if !pictureless {
                    "cover".to_string()
                } else if self.settings.vis.on {
                    k.title.to_string()
                } else {
                    "off".into()
                };
                add(val("visualizer", now), MenuAct::Sub(SubMenu::Visualizer));
            }
            if !pictureless {
                add(val("picture", clarity::name(self.clarity).to_string()), MenuAct::Sub(SubMenu::Clarity));
            }
            let aspect = match self.aspect {
                None => "from the file".to_string(),
                Some(v) => [("16:9", 16.0 / 9.0), ("4:3", 4.0 / 3.0), ("21:9", 2.39), ("1.85", 1.85), ("1:1", 1.0)]
                    .iter()
                    .find(|(_, x)| (v - x).abs() < 1e-3)
                    .map(|(l, _)| l.to_string())
                    .unwrap_or_else(|| format!("{v:.2}")),
            };
            if !pictureless && !self.audio_only() {
                add(val("deinterlacing", self.comb_choice().name().to_string()), MenuAct::Sub(SubMenu::Comb));
            }
            if !pictureless {
                add(val("aspect", aspect), MenuAct::Sub(SubMenu::Aspect));
                let zoom = if self.zoom == 0.0 { "fit".to_string() } else { format!("{:.0} %", 2f64.powf(self.zoom) * 100.0) };
                add(val("zoom", zoom), MenuAct::Sub(SubMenu::Zoom));
                add(val("rotate", format!("{}°", self.rotation)), MenuAct::Sub(SubMenu::Rotate));
            }
            add(val("loop a part", self.part_words()), MenuAct::Sub(SubMenu::Part));
        }
        add(sub("window"), MenuAct::Sub(SubMenu::Window));
        add(sep(), MenuAct::None);
        if has {
            add(entry("screenshot", "s"), MenuAct::Screenshot);
            if !self.audio_only() {
                add(entry("screenshot series", "shift+s"), MenuAct::Series);
            }
        }
        add(toggle("pin controls", "", self.settings.pin_controls), MenuAct::Pin);
        add(entry("settings", "ctrl+,"), MenuAct::Settings);
        add(sub("Audiophile Heaven"), MenuAct::Sub(SubMenu::Heaven));
        add(entry("quit", "ctrl+w · q"), MenuAct::Quit);
        self.show_menu(ui, e, acts, x, y);
        self.pl.menu_open = false;
    }

    /// A playlist row's menu (right-click): Play, and Forget this position on
    /// a row that has one. Placed by the menus' rule: while the playlist is
    /// open, it ends 20 px before it. Below the last row, the usual menu.
    pub fn open_row_menu(&mut self, ui: &PlayerWindow, row: Option<usize>, x: f32, y: f32) {
        let Some(path) = row.and_then(|i| self.playlist.items.get(i)).cloned() else {
            self.open_menu(ui, x, y);
            return;
        };
        let mut e = vec![entry("play", "")];
        let mut acts = vec![MenuAct::PlayPath(path.clone())];
        if self.row_mark(&path) >= 0.0 {
            e.push(entry("forget this position", ""));
            acts.push(MenuAct::ForgetPath(path));
        }
        self.show_menu(ui, e, acts, x, y);
        self.pl.menu_open = true;
    }

    fn show_menu(&mut self, ui: &PlayerWindow, mut e: Vec<MenuEntry>, acts: Vec<MenuAct>, x: f32, y: f32) {
        let h = layout(&mut e, true);
        self.menu_rows_y = e.iter().map(|m| m.y).collect();
        self.menu_rows = e.iter().map(|m| (m.y, m.h)).collect();
        self.menu_hi[2].snap(0.0);
        ui.set_menu_h_d(h);
        ui.set_menu_entries(ModelRc::new(VecModel::from(e)));
        self.menu_acts = acts;
        ui.set_menu_at_x(x);
        ui.set_menu_at_y(y);
        ui.set_menu_above(false);
        ui.set_menu_solid(false);
        self.menu_on_bar = false;
        // placed against the playlist as it is now; its coming or going
        // later never moves the open menu
        ui.set_menu_pl(self.playlist_panel.target() > 0.5);
        ui.set_menu_tall(self.playlist_panel.target() > 0.5 && ui.get_pl_tall());
        self.close_panels();
        self.open_sub = -1;
        ui.set_menu_open_sub(-1);
        // (it fades in where it stays. Text is drawn on whole pixels: a menu
        // that rises into its place, as the website's, has each of its words
        // hop at its own moment, long after it can be read)
        self.menu.glide_to(1.0, self.settings.motion_times().menu);
        trace(&format!("menu open at {x:.0},{y:.0}"));
    }

    pub fn open_submenu(&mut self, ui: &PlayerWindow, row: i32) {
        let Some(MenuAct::Sub(kind)) = self.menu_acts.get(row as usize).cloned() else {
            if self.submenu.target() > 0.5 {
                self.submenu.fall_to(0.0, 0.15);
            }
            self.open_sub = -1;
            ui.set_menu_open_sub(-1);
            return;
        };
        if self.open_sub == row && self.submenu.target() > 0.5 {
            return;
        }
        let mut e = Vec::new();
        let mut acts = Vec::new();
        let mut add = |m: MenuEntry, a: MenuAct| {
            e.push(m);
            acts.push(a);
        };
        match kind {
            SubMenu::Recent => {
                let list: Vec<PathBuf> = self.recent.shown(&self.store.recent).take(10).map(PathBuf::from).collect();
                if list.is_empty() {
                    add(MenuEntry { enabled: false, ..entry("nothing yet", "") }, MenuAct::None);
                }
                for p in list {
                    add(entry(&display_name(&p), ""), MenuAct::Recent(p));
                }
            }
            SubMenu::Order => {
                for o in PlayOrder::ALL {
                    if o == PlayOrder::Custom && self.playlist.order != o {
                        continue;
                    }
                    add(radio(o.label(), "", self.playlist.order == o), MenuAct::Order(o));
                }
                if self.playlist.order == PlayOrder::Shuffle {
                    add(entry("reshuffle", ""), MenuAct::Order(PlayOrder::Shuffle));
                }
                add(toggle("repeat the playlist", "", self.settings.repeat_playlist), MenuAct::Repeat);
            }
            SubMenu::Audio => {
                for t in self.engine.tracks().into_iter().filter(|t| t.kind == TrackKind::Audio) {
                    add(radio(&track_name(&t), "", t.selected), MenuAct::AudioTrack(t.id));
                }
                add(toggle("volume on your DAC (bit-perfect)", "b", self.settings.bit_perfect), MenuAct::BitPerfect);
                add(header("output"), MenuAct::None);
                let current = self.engine.audio_device();
                for (id, label) in real_outputs(self.engine.audio_devices()) {
                    add(radio(&label, "", id == current), MenuAct::AudioDevice(id));
                }
            }
            SubMenu::Subtitles => {
                let subs: Vec<_> = self.engine.tracks().into_iter().filter(|t| t.kind == TrackKind::Subtitle).collect();
                let none = !subs.iter().any(|t| t.selected);
                add(radio("off", "j", none), MenuAct::SubTrack(None));
                for t in subs {
                    let n = sub_track_name(&t);
                    let row = radio(&n, "", t.selected);
                    add(if t.external { MenuEntry { label: n.clone().into(), ..row } } else { row }, MenuAct::SubTrack(Some(t.id)));
                }
            }
            SubMenu::Clarity => {
                for p in ClarityPreset::ALL {
                    add(radio(clarity::name(p), "", self.clarity == p), MenuAct::Clarity(p));
                }
                // motion is a picture setting: two kinds, each its own on/off;
                // Smooth motion is the engine's fallback while it runs
                add(sep(), MenuAct::None);
                add(header("motion"), MenuAct::None);
                let ahve = self.settings.interp;
                add(
                    MenuEntry { enabled: !ahve, ..toggle("smooth motion", "", self.settings.smooth_motion) },
                    if ahve { MenuAct::None } else { MenuAct::Smooth },
                );
                add(toggle(crate::brand::ENGINE_SHORT, "", ahve), MenuAct::Ahve);
            }
            SubMenu::Comb => {
                use crate::comb::Choice;
                let (now, order) = (self.comb_choice(), self.comb_order());
                for c in Choice::ALL {
                    add(radio(c.line(), if c == Choice::Automatic { "d" } else { "" }, c == now), MenuAct::Comb(c, order));
                }
                // (by hand only: found by itself, the order is known)
                if matches!(now, Choice::Television | Choice::Film) {
                    add(sep(), MenuAct::None);
                    add(header("which lines are shown first"), MenuAct::None);
                    for (l, o) in [("found by itself", None), ("the upper ones", Some(true)), ("the lower ones", Some(false))] {
                        add(radio(l, "", order == o), MenuAct::Comb(now, o));
                    }
                }
            }
            SubMenu::Visualizer => {
                // a covered song: its cover first, then the five
                let covered = self.file_picture() == crate::vis_ui::FilePicture::Cover;
                let showing = if covered { self.covers_vis() } else { self.settings.vis.on };
                if covered {
                    add(radio("cover", "", !showing), MenuAct::VisCover);
                }
                // (names, Title Case as the site's)
                for (i, k) in crate::vis::params::KINDS.iter().enumerate() {
                    add(MenuEntry { label: k.title.into(), ..radio(k.title, "", showing && self.vis_active == i) }, MenuAct::Vis(i));
                }
                add(sep(), MenuAct::None);
                add(toggle("visualizer when there is no picture", "", self.settings.vis.on), MenuAct::VisOn);
                add(entry("visualizer settings", ""), MenuAct::VisSettings);
            }
            SubMenu::Aspect => {
                let a = self.aspect;
                let same = |x: f64| a.map(|v| (v - x).abs() < 1e-3).unwrap_or(false);
                add(radio("from the file", "", a.is_none()), MenuAct::Aspect(None));
                for (l, v) in [("16:9", 16.0 / 9.0), ("4:3", 4.0 / 3.0), ("21:9 (2.39)", 2.39), ("1.85", 1.85), ("1:1", 1.0)] {
                    add(radio(l, "", same(v)), MenuAct::Aspect(Some(v)));
                }
            }
            SubMenu::Zoom => {
                add(radio("fit", "", self.zoom == 0.0), MenuAct::Zoom(0.0));
                for (l, v) in [("110 %", 0.1375), ("125 %", 0.3219), ("150 %", 0.585), ("90 %", -0.152)] {
                    add(radio(l, "", (self.zoom - v).abs() < 1e-3), MenuAct::Zoom(v));
                }
            }
            SubMenu::Rotate => {
                for d in [0, 90, 180, 270] {
                    add(radio(&format!("{d}°"), "", self.rotation == d), MenuAct::Rotate(d));
                }
            }
            SubMenu::Part => {
                let (a, b) = (self.part.a.is_some(), self.part.b.is_some());
                // (the key does whichever comes next)
                add(entry("it starts here", if a { "" } else { "a" }), MenuAct::PartFrom);
                add(entry("it ends here", if a && !b { "a" } else { "" }), MenuAct::PartTo);
                add(MenuEntry { enabled: a, ..entry("stop looping", if b { "a" } else { "" }) }, MenuAct::PartOff);
                add(sep(), MenuAct::None);
                add(MenuEntry { enabled: a && b, ..entry("save it as a clip", "") }, MenuAct::Clip);
            }
            SubMenu::Heaven => {
                add(entry("news", ""), MenuAct::News);
                add(entry("open the website", ""), MenuAct::Website);
            }
            SubMenu::Window => {
                add(toggle("always on top", "shift+t", self.settings.always_on_top), MenuAct::OnTop);
                add(toggle("mini window", "", self.mini_from.is_some()), MenuAct::Mini);
                add(toggle("fullscreen", "f", ui.window().is_fullscreen()), MenuAct::Fullscreen);
                add(toggle("fill the window (crops, never stretches)", "", self.settings.fill_window), MenuAct::Fill);
            }
        }
        let h = layout(&mut e, true);
        self.sub_rows = e.iter().map(|m| (m.y, m.h)).collect();
        self.menu_hi[5].snap(0.0);
        ui.set_sub_h_d(h);
        // as wide as its longest row (about 7.6 units a character at 14.5)
        let widest = e
            .iter()
            .map(|m| {
                let on = if m.toggle && m.checked { if m.hint.is_empty() { 80.0 } else { 64.0 } } else { 0.0 };
                38.0 + m.label.chars().count() as f32 * 7.6 + if m.hint.is_empty() && !m.sub { 16.0 } else { 96.0 } + on
            })
            .fold(0.0f32, f32::max);
        ui.set_sub_w_d(widest.clamp(240.0, 440.0));
        ui.set_sub_entries(ModelRc::new(VecModel::from(e)));
        self.sub_acts = acts;
        self.open_sub = row;
        ui.set_menu_open_sub(row);
        ui.set_menu_open_y(self.menu_rows_y.get(row as usize).copied().unwrap_or(0.0));
        self.submenu.spring_to(1.0, omega::TAP);
    }

    /// Run a menu or panel action. Returns an Action for main.rs when it
    /// needs a window or a thread.
    pub fn run_menu(&mut self, ui: &PlayerWindow, act: MenuAct, keep: bool) -> Action {
        trace(&format!("menu act {act:?}"));
        let mut keep_open = keep;
        let out = match act {
            MenuAct::None | MenuAct::Sub(_) | MenuAct::AudioDelay | MenuAct::SubDelay => {
                keep_open = true;
                Action::None
            }
            MenuAct::Open => Action::OpenDialog,
            MenuAct::ShowInFolder => {
                if let Some(p) = self.current.clone().filter(|p| crate::vis::feed::local(p)) {
                    crate::portal::show_in_folder(&p);
                }
                Action::None
            }
            MenuAct::Recent(p) => {
                self.open_recent(ui, p);
                Action::None
            }
            MenuAct::Playlist => {
                self.toggle_playlist(ui);
                Action::None
            }
            MenuAct::Order(o) => {
                self.set_order(ui, o);
                Action::None
            }
            MenuAct::AudioTrack(id) => {
                self.engine.settle_gain();
                let _ = self.engine.expert_option("aid", &id.to_string());
                let name = self.engine.tracks().into_iter().find(|t| t.kind == TrackKind::Audio && t.id == id).map(|t| track_name(&t));
                self.show_toast(ui, format!("Sound: {}", name.unwrap_or_else(|| format!("track {id}"))));
                Action::None
            }
            MenuAct::AudioDevice(id) => {
                self.engine.set_audio_device(&id);
                self.receiver_changed();
                // (the delay remembered for that output)
                self.apply_delays();
                let label = real_outputs(self.engine.audio_devices()).into_iter().find(|(i, _)| *i == id).map(|(_, l)| l);
                self.show_toast(ui, format!("Output: {}", label.unwrap_or_else(|| "System default".into())));
                Action::None
            }
            MenuAct::BitPerfect => {
                self.toggle_bit_perfect(ui);
                Action::None
            }
            MenuAct::SubTrack(id) => {
                self.redraw_paused_subs();
                let picked = id.and_then(|i| self.engine.tracks().into_iter().find(|t| t.kind == TrackKind::Subtitle && t.id == i));
                self.engine.set_subtitle(id);
                self.subs_now(picked.as_ref());
                self.sub_picked = Some((Instant::now(), id));
                self.sub_language.by_hand(self.current.as_deref());
                let name = id.and_then(|i| self.engine.tracks().into_iter().find(|t| t.kind == TrackKind::Subtitle && t.id == i)).map(|t| sub_track_name(&t));
                self.show_toast(ui, match (id, name) {
                    (None, _) => "Subtitles: off".into(),
                    (Some(_), Some(n)) => format!("Subtitles: {n}"),
                    (Some(i), None) => format!("Subtitles: track {i}"),
                });
                Action::None
            }
            MenuAct::Clarity(p) => {
                self.set_clarity(ui, p);
                Action::None
            }
            MenuAct::Vis(i) => {
                if !self.settings.vis.on {
                    self.vis_set_on(true);
                    self.settings.save();
                }
                // (picked on a covered song: covered songs show it while the
                // player stays open)
                if self.file_picture() == crate::vis_ui::FilePicture::Cover {
                    self.vis_set_session(ui, true);
                }
                self.vis_pick(ui, i);
                Action::None
            }
            MenuAct::VisCover => {
                self.vis_set_session(ui, false);
                Action::None
            }
            MenuAct::VisOn => {
                let on = !self.settings.vis.on;
                self.vis_set_on(on);
                self.settings.save();
                crate::settings_ui::refresh_open(self);
                Action::None
            }
            MenuAct::VisSettings => {
                // the panel, on the page with every setting
                self.close_panels();
                self.vis_page = 1;
                self.vis_ui(ui);
                self.toggle_clarity_panel();
                return Action::None;
            }
            MenuAct::Aspect(a) => {
                self.aspect = a;
                self.engine.set_aspect(a);
                self.show_toast(ui, a.map(|v| format!("aspect {v:.2}")).unwrap_or_else(|| "aspect from the file".into()));
                Action::None
            }
            MenuAct::Zoom(z) => {
                self.zoom = z;
                self.engine.set_zoom(z);
                self.show_toast(ui, format!("zoom {:.0} %", 2f64.powf(z) * 100.0));
                Action::None
            }
            MenuAct::Comb(c, order) => {
                self.set_comb_choice(ui, c, order);
                Action::None
            }
            MenuAct::Rotate(d) => {
                self.rotation = d;
                self.engine.set_rotation(d);
                self.show_toast(ui, format!("rotate {d}°"));
                Action::None
            }
            MenuAct::OnTop => {
                self.settings.always_on_top = !self.settings.always_on_top;
                ui.set_on_top(self.settings.always_on_top);
                self.settings.save();
                Action::None
            }
            MenuAct::Mini => {
                self.toggle_mini(ui);
                Action::None
            }
            MenuAct::Fill => {
                self.toggle_fill(ui);
                Action::None
            }
            MenuAct::Smooth => {
                self.toggle_smooth(ui);
                Action::None
            }
            MenuAct::Ahve => {
                self.toggle_ahve(ui);
                Action::None
            }
            MenuAct::Fullscreen => {
                self.toggle_fullscreen(ui);
                Action::None
            }
            MenuAct::Screenshot => {
                self.screenshot(ui);
                Action::None
            }
            MenuAct::Settings => Action::Settings,
            MenuAct::News => {
                crate::settings_ui::start_on_news();
                Action::Settings
            }
            MenuAct::Website => {
                crate::news::open_link(crate::brand::WEBSITE);
                Action::None
            }
            MenuAct::AddSub => Action::AddSubtitle,
            MenuAct::PartFrom => {
                self.part_from(ui);
                Action::None
            }
            MenuAct::PartTo => {
                self.part_to(ui);
                Action::None
            }
            MenuAct::Clip => {
                self.save_clip(ui);
                Action::None
            }
            MenuAct::Series => {
                self.save_series(ui);
                Action::None
            }
            MenuAct::PartOff => {
                self.part_off(ui);
                Action::None
            }
            MenuAct::Chapter(i) => {
                self.go_to_chapter(ui, i);
                Action::None
            }
            MenuAct::SubStyle(k) => {
                if let Some((n, _)) = crate::subs::STYLES.get(k) {
                    self.set_sub_style(n);
                }
                if keep {
                    self.build_subs_panel(ui);
                }
                Action::None
            }
            MenuAct::SubScale(v) => {
                self.redraw_paused_subs();
                self.settings.sub_scale = v;
                self.engine.set_sub_scale(v);
                self.save_settings();
                if keep {
                    self.build_subs_panel(ui);
                }
                Action::None
            }
            MenuAct::Pin => {
                // the bar only
                self.settings.pin_controls = !self.settings.pin_controls;
                self.save_settings();
                crate::settings_ui::refresh_open(self);
                self.wake_bottom();
                self.show_toast(ui, if self.settings.pin_controls { "controls pinned".into() } else { "controls hide when idle".into() });
                Action::None
            }
            MenuAct::Repeat => {
                self.toggle_repeat(ui);
                Action::None
            }
            MenuAct::Quit => Action::Quit,
            MenuAct::PlayPath(p) => {
                if Some(&p) == self.current.as_ref() {
                    let st = self.engine.state();
                    if st.ended {
                        // at its end mpv pauses again at once (keep-open):
                        // the file starts over, playing
                        self.open_plays = true;
                        self.load_current(ui);
                    } else if st.paused {
                        self.toggle_pause();
                    }
                } else if let Some(i) = self.playlist.items.iter().position(|x| *x == p) {
                    self.play_index(ui, i);
                }
                Action::None
            }
            MenuAct::PlaylistMode(m) => {
                self.set_playlist_mode(m);
                Action::None
            }
            MenuAct::ForgetPath(p) => {
                self.forget_row(ui, &p);
                Action::None
            }
        };
        if !keep_open {
            self.close_panels();
        }
        out
    }

    // ------------------------------------------------------------ pointer, zones, clicks

    /// Pointer inside a visible control (by geometry, so it holds over every
    /// child element, not only where Slint's own hover areas reach).
    pub fn pointer_over_controls(&self, ui: &PlayerWindow) -> bool {
        if !self.pointer_inside || self.pointer_stale {
            return false;
        }
        let (x, y) = self.pointer;
        let inside = |rx: f32, ry: f32, rw: f32, rh: f32, m: f32| x >= rx - m && x <= rx + rw + m && y >= ry - m && y <= ry + rh + m;
        (self.reveal_bottom.value > 0.05 && inside(ui.get_bar_x(), ui.get_bar_y(), ui.get_bar_w(), ui.get_bar_h(), 6.0))
            || (self.clarity_panel.value > 0.05 && inside(ui.get_cp_x(), ui.get_cp_y(), ui.get_cp_w(), ui.get_cp_h(), 6.0))
            || (self.audio_panel.value > 0.05 && inside(ui.get_ap_x(), ui.get_ap_y(), ui.get_ap_w(), ui.get_ap_h(), 6.0))
            || (self.playlist_panel.value > 0.05 && inside(ui.get_pl_x(), ui.get_pl_y(), ui.get_pl_w(), ui.get_pl_h(), 6.0))
            || (self.menu.value > 0.05 && inside(ui.get_menu_x(), ui.get_menu_y(), ui.get_menu_w(), ui.get_menu_h(), 4.0))
            || (self.submenu.value > 0.05 && inside(ui.get_sub_x(), ui.get_sub_y(), ui.get_sub_w(), ui.get_sub_h(), 4.0))
            // the title (with its resume chip) and the information card:
            // the pointer resting on one keeps both it and itself (else the
            // overlay stayed while the pointer hid)
            || (self.reveal_title.value.max(self.title_flash.value) > 0.05
                && inside(ui.get_title_x(), ui.get_title_y(), ui.get_title_w(), ui.get_title_h(), 0.0))
            || (self.resume_show.value > 0.05 && inside(ui.get_rs_x(), ui.get_rs_y(), ui.get_rs_w(), ui.get_rs_h(), 0.0))
            || (self.reveal_card.value * ui.get_card_stays() > 0.05 && inside(ui.get_chip_x(), ui.get_chip_y(), ui.get_chip_w(), ui.get_chip_h(), 0.0))
    }

    /// What keeps the controls: the pointer on them by geometry, a seek
    /// drag, an open panel. Slint's own hover flags only light things up:
    /// one missed leave kept the bar and the seek thumbnail up for good.
    pub fn over_controls(&self) -> bool {
        // (the list by geometry only: one that stays, pinned or always
        // shown, must not keep the pointer on the picture)
        self.over_geom || self.dragging || self.overlays_open()
    }

    /// Every hover reason from where the pointer really is, against each
    /// element's rectangle: from each pointer move and from every
    /// housekeeping tick.
    pub fn hover_tick(&mut self, ui: &PlayerWindow) {
        self.over_geom = self.pointer_over_controls(ui);
        let (x, y) = self.pointer;
        let bar_up = self.pointer_inside && !self.pointer_stale && self.reveal_bottom.value > 0.05 && ui.get_bar_behind_menu() > 0.001;
        let inside_bar = dist_to_rect((x, y), (ui.get_bar_x(), ui.get_bar_y(), ui.get_bar_w(), ui.get_bar_h())) <= 0.0;
        // the bar button under the pointer (the tooltip's reason)
        self.btn_at = -1;
        if bar_up && inside_bar {
            let bs = ui.get_bs();
            for i in 0..BTN_COUNT {
                let Some(bx) = btn_x(ui, i) else { continue };
                let (w, top) = (ui.invoke_btn_w(i as i32), ui.invoke_btn_top(i as i32));
                if x >= bx && x < bx + w && y >= top && y < top + bs {
                    self.btn_at = i as i32;
                    break;
                }
            }
        }
        // the seek bar: its hit strip, or a drag that started on it. While a
        // press that began elsewhere on the bar is held (the volume, dragged
        // upwards) a press would not seek, so it does not light up either
        let (sx, sy, sw, sh) = (ui.get_seek_x(), ui.get_seek_y(), ui.get_seek_w(), ui.get_seek_h());
        let on_seek = bar_up && self.btn_at < 0 && !(self.press_on_bar && !self.dragging) && x >= sx && x <= sx + sw && y >= sy && y <= sy + sh;
        let h = on_seek || (self.dragging && self.pointer_inside);
        let f = if sw > 0.0 { ((x - sx) / sw).clamp(0.0, 1.0) } else { 0.0 };
        if h && !self.seek_hovered {
            self.seek_hover_since = Instant::now();
            if self.seek_hover.value < 0.01 {
                self.seek_pos.snap(f);
            }
        }
        if h != self.seek_hovered {
            trace(&format!("seek hover {h} at {x:.0},{y:.0}"));
            self.seek_hovered = h;
            self.seek_hover.spring_to(if h { 1.0 } else { 0.0 }, omega::HOVER);
        }
        if h {
            self.seek_pos.spring_to(f, omega::FOLLOW);
        }
    }

    /// Every overlay's value and target, for the test scripts' `state`.
    pub fn state_line(&self) -> String {
        let m = |m: &Motion| format!("{:.2}/{:.0}", m.value, m.target());
        format!(
            "state bar={} title={} card={} flash={} thumb={} seek={} tip={} btn={} playlist={} sound={} inside={} cursor={} pos={} pointer={:.0},{:.0}",
            m(&self.reveal_bottom),
            m(&self.reveal_title),
            m(&self.reveal_card),
            m(&self.title_flash),
            m(&self.thumb_show),
            self.seek_hovered,
            m(&self.tip),
            self.btn_at,
            m(&self.playlist_panel),
            m(&self.audio_panel),
            self.pointer_inside,
            if self.cursor_hidden { "hidden" } else { "shown" },
            if self.pointer_stale { "stale" } else { "known" },
            self.pointer.0,
            self.pointer.1
        )
    }

    /// The pointer on the open playlist, by geometry.
    pub fn pointer_on_playlist(&self, ui: &PlayerWindow) -> bool {
        let (x, y) = self.pointer;
        self.pointer_inside
            && self.playlist_panel.value > 0.05
            && x >= ui.get_pl_x()
            && x <= ui.get_pl_x() + ui.get_pl_w()
            && y >= ui.get_pl_y()
            && y <= ui.get_pl_y() + ui.get_pl_h()
    }

    /// The pointer left the window: the stored pointer and every hover flag
    /// go with it (winit's leave cleared neither). A seek drag Slint never
    /// ended (its release came after the leave, or never): it lands where it
    /// was (it used to stay stuck, holding the bar, for good).
    pub fn end_drag(&mut self, why: &str) {
        if self.dragging {
            trace(&format!("seek drag ended: {why}"));
            self.seek_release(self.drag_at);
        }
    }

    pub fn pointer_left(&mut self, ui: &PlayerWindow) {
        trace("pointer left the window");
        self.pointer_inside = false;
        self.pointer_stale = false;
        if !self.button_down {
            self.end_drag("the pointer left with the button up");
        }
        self.press_on_bar = false;
        self.over_geom = false;
        self.bar_hovered = false;
        self.btn_at = -1;
        for (i, h) in self.btn_hovered.iter_mut().enumerate() {
            if *h {
                *h = false;
                self.btn_hover[i].glide_to(0.0, self.settings.motion_times().back);
            }
        }
        if self.seek_hovered {
            self.seek_hovered = false;
            self.seek_hover.spring_to(0.0, omega::HOVER);
        }
        self.pl_hovered = false;
        // the bar, the title and the card leave at once, also when a key
        // showed them
        self.bar_zone.pointer_left();
        self.title_zone.pointer_left();
        self.card_zone.pointer_left();
        self.pl_zone.pointer_left();
        self.zones(ui, false);
    }

    /// The bar for a reason that is not the pointer (a key, the end of the
    /// list, the pin): it stays the idle time, then leaves.
    pub fn wake_bottom(&mut self) {
        self.bar_zone.wake_by_key();
        if self.reveal_bottom.target() < 1.0 {
            self.reveal_bottom.spring_to(1.0, omega::REVEAL);
        }
    }

    /// The information card for a reason that is not the pointer (the I
    /// key), unless it is off.
    pub fn wake_card(&mut self) {
        if self.settings.info_card == InfoCard::Off {
            return;
        }
        self.card_zone.wake_by_key();
        if self.reveal_card.target() < 1.0 {
            self.reveal_card.spring_to(1.0, omega::REVEAL);
        }
    }

    /// The card's pin was clicked: not by a second click where a tall list
    /// had its X a moment ago (the pin comes to stand under it).
    pub fn click_card_pin(&mut self, ui: &PlayerWindow) {
        let list_there = ui.get_pl_tall() && (self.playlist_panel.target() > 0.5 || self.pl_out_at.elapsed() < Duration::from_millis(600));
        if !list_there {
            self.toggle_card_pin(ui);
        }
    }

    /// The card's pin: pinned <-> in its corner (the setting itself).
    pub fn toggle_card_pin(&mut self, ui: &PlayerWindow) {
        self.settings.info_card = if self.settings.info_card == InfoCard::Pinned { InfoCard::Corner } else { InfoCard::Pinned };
        self.save_settings();
        crate::settings_ui::refresh_open(self);
        trace(&format!("info card {:?}", self.settings.info_card));
        if self.settings.info_card == InfoCard::Corner {
            // it stays while the pointer is on it, as any woken card
            self.card_zone.wake_by_pointer();
        }
        ui.window().request_redraw();
    }

    /// The left button went down (true) or up: a press that starts on the
    /// bar holds it until the release (a volume drag may leave its zone).
    pub fn mouse_button(&mut self, ui: &PlayerWindow, down: bool) {
        self.button_down = down;
        if down {
            self.find_pressed(ui);
        }
        // Slint's own release ends a drag a moment later; when it does not
        // come (the leave came first), the housekeeping ends it
        self.drag_release_at = (!down && self.dragging).then(Instant::now);
        // (with the strip over its top edge, where a press does nothing)
        let (bx, by, bw, bh, strip) = (ui.get_bar_x(), ui.get_bar_y(), ui.get_bar_w(), ui.get_bar_h(), ui.get_bar_strip());
        self.press_on_bar = down
            && self.pointer_inside
            && self.reveal_bottom.target() > 0.5
            && ui.get_bar_behind_menu() > 0.001
            && dist_to_rect(self.pointer, (bx, by, bw, bh)).min(dist_to_rect(self.pointer, (bx, by - strip, bw, bh)) + 6.0) <= 6.0;
    }

    /// Four zones, each on its own: the bar at the bottom, the title at the
    /// top left, the information card at the top right, the ghost playlist on
    /// the right edge below the card (it wakes from its edge strip, not from
    /// its whole rectangle, which would open it on any move over the right
    /// third of the picture; its edge used to be 1.2 % of the width). Each
    /// wakes when the pointer comes within 40 d of its own rectangle (the bar
    /// also from the bottom zone, the list from a share of the window's
    /// width), stays while the pointer is on it or where it wakes, leaves
    /// `ZONE_LEAVE` after the pointer goes, and at once when the pointer
    /// leaves the window (every card on the picture, like the bar). The bar
    /// alone rests the idle time while the pointer is near it but not on it
    /// (120 d). `moved`: called from a pointer move (only a move wakes
    /// anything).
    pub fn zones(&mut self, ui: &PlayerWindow, moved: bool) {
        let now = Instant::now();
        let d = ui.get_d();
        let (wake, keep) = (ZONE_WAKE_D * d, ZONE_KEEP_D * d);
        let inside = self.pointer_inside;
        let p = self.pointer;
        // a position from before a resize says nothing: no wake from it,
        // and what shows rests as if the pointer rested near it
        let stale = inside && self.pointer_stale;
        let dist = |r: (f32, f32, f32, f32)| if inside && !stale { dist_to_rect(p, r) } else { f32::INFINITY };
        let s = ui.window().size().to_logical(ui.window().scale_factor());
        let db = dist((ui.get_bar_x(), ui.get_bar_y(), ui.get_bar_w(), ui.get_bar_h()));
        let dt = dist((ui.get_title_x(), ui.get_title_y(), ui.get_title_w(), ui.get_title_h()));
        // a card set Off has no corner: the top is the title's alone
        let card_off = self.settings.info_card == InfoCard::Off;
        // (while a tall list has the column, the card waits)
        // (nor does it come up under a pointer that just closed the list)
        let waits = ui.get_pl_tall() && (self.playlist_panel.target() > 0.5 || (self.pl_dismissed && self.reveal_card.target() < 0.5));
        let dc = if card_off || waits { f32::INFINITY } else { dist((ui.get_chip_x(), ui.get_chip_y(), ui.get_chip_w(), ui.get_chip_h())) };
        // the resume chip beside the title belongs to the title
        let on_rs = self.resume_show.value > 0.05 && dist((ui.get_rs_x(), ui.get_rs_y(), ui.get_rs_w(), ui.get_rs_h())) <= 0.0;
        let band = inside && !stale && p.1 >= s.height * (1.0 - self.settings.bottom_zone);
        // the title and the card share the top: the nearer one wakes, and a
        // pointer that wakes one lets the other go
        // the ghost playlist: the strip between its outer edge and the
        // window's; it shares the right side with the card, nearer wins
        let (plx, ply, plw, plh) = (ui.get_pl_x(), ui.get_pl_y(), ui.get_pl_w(), ui.get_pl_h());
        let pl_edge = (s.width - (plx + plw)).max(1.0);
        // a share of the window's width (a narrow area), never less than 40 d
        // past the strip; the bottom of the window is the bar's: only the
        // strip there
        let strip = pl_edge + wake;
        let pl_zone_w = if band { strip } else { (s.width * self.settings.playlist_zone).max(strip) };
        // (a tall list wakes from below the card's place, which stays its own)
        let below = if ui.get_pl_tall() && !card_off && self.playlist_panel.target() < 0.5 { ui.get_chip_y() + ui.get_chip_h() + 20.0 * d - ply } else { 0.0 };
        let de = dist((s.width - (pl_zone_w - wake), ply + below, pl_zone_w - wake, (plh - below).max(1.0)));
        let dp = dist((plx, ply, plw, plh));
        // "always shown": as if pinned
        let always = self.playlist_always() && self.current.is_some();
        if always && self.playlist_panel.target() < 0.5 && !self.overlays_open() {
            self.open_ghost(ui);
        }
        let pl_open = self.playlist_panel.target() > 0.5;
        // a list closed by hand (its X, L, Esc) stays closed until the pointer
        // has left it and its zone (the X lies inside the zone)
        if self.pl_dismissed && !stale && dp > 0.0 && de >= wake {
            self.pl_dismissed = false;
        }
        // a drag of the seek bar or the volume that wanders there opens
        // nothing (not `button_down`: KWin keeps the release of a window
        // drag to itself), nor does a use of an open panel or menu
        let pl_can = self.settings.playlist_mode == PlaylistMode::Edge
            && !self.settings.playlist_closed
            && self.current.is_some()
            && self.menu.target() < 0.5
            && self.clarity_panel.target() < 0.5
            && self.audio_panel.target() < 0.5
            && !self.dragging
            && !self.press_on_bar
            && !self.pl_dismissed;
        // in its edge zone (nearer to it than to the card)
        let pl_here = de < wake && !(dc < wake && dc < de);
        let pl_wake = pl_can && pl_here;
        // on the list while it shows, also while it is on its way out
        let pl_over = dp <= 0.0 && self.playlist_panel.value > 0.05;
        let title_wake = dt < wake && !(dc < wake && dc < dt);
        let card_wake = dc < wake && !title_wake && !pl_wake;
        let shown_all = self.opts.show_controls;
        let idle = Duration::from_secs_f32(self.settings.idle_seconds);
        let bar_held = self.dragging
            || self.press_on_bar
            || self.clarity_panel.target() > 0.5
            || self.audio_panel.target() > 0.5
            || (self.menu.target() > 0.5 && (ui.get_menu_above() || self.menu_on_bar));
        let bar = ZoneInput {
            pinned: shown_all || (self.settings.pin_controls && self.current.is_some()),
            off: false,
            held: bar_held,
            on: db <= 6.0,
            wake: band || db < wake,
            keep: band || db < keep || stale,
        };
        let title = ZoneInput {
            pinned: shown_all,
            off: false,
            held: false,
            // over it or in its zone it never leaves: resting there used to
            // let it go after the idle time and the hand's next twitch
            // brought it back (the playlist's flicker)
            on: dt <= 0.0 || on_rs || title_wake,
            wake: title_wake,
            // off it, it goes `ZONE_LEAVE` later, however the pointer moves
            // around it (every card on the picture is timed like this)
            keep: stale,
        };
        let card = ZoneInput {
            pinned: shown_all || (self.settings.info_card == InfoCard::Pinned && self.current.is_some()),
            off: card_off,
            held: false,
            on: dc <= 0.0 || card_wake,
            wake: card_wake,
            keep: stale,
        };
        self.bar_zone.step(&mut self.reveal_bottom, bar, moved, inside, idle, now, "bar");
        self.title_zone.step(&mut self.reveal_title, title, moved, inside, idle, now, "title");
        self.card_zone.step(&mut self.reveal_card, card, moved, inside, idle, now, "card");
        // the playlist opens through open_ghost (its rows, the current one
        // in view) and closes through close_ghost (a row drag ends). Over
        // it or in its edge zone it never leaves (resting right of it with the
        // wheel, it fell after the idle time and came back on the next twitch,
        // its rows back at the playing file: it seemed to pop in and out of
        // existence); elsewhere it goes `ZONE_LEAVE` later, like the bar, with
        // no idle time around it
        let pl = ZoneInput {
            pinned: (self.playlist_pinned || always) && pl_open,
            off: false,
            held: self.pl.find.on || self.pl.drag.is_some() || (self.pl.menu_open && self.menu.target() > 0.5),
            on: pl_over || pl_here,
            wake: pl_wake || (pl_can && pl_over),
            keep: stale,
        };
        if moved && pl.wake && !pl_open {
            if self.playlist_panel.value > 0.05 {
                // caught on its way out: it comes back as it was, rows and
                // all, not reopened at the playing file
                self.playlist_panel.spring_to(1.0, omega::REVEAL);
                trace("playlist caught before it went");
            } else {
                self.open_ghost(ui);
            }
        }
        self.pl_zone.step(&mut self.playlist_panel, pl, moved, inside, idle, now, "playlist");
        if pl_open && self.playlist_panel.target() < 0.5 {
            // the zone let it go: what close_ghost does besides the fall
            self.playlist_pinned = false;
            self.pl_cancel();
        }
    }

    pub fn pointer_moved(&mut self, ui: &PlayerWindow, x: f32, y: f32) {
        let moved = !self.pointer_inside || (x - self.pointer.0).abs() + (y - self.pointer.1).abs() > 0.5;
        let was_stale = std::mem::take(&mut self.pointer_stale);
        self.pointer = (x, y);
        self.pointer_inside = true;
        if was_stale {
            trace(&format!("pointer at {x:.0},{y:.0} again after a resize"));
        }
        if !self.button_down {
            self.end_drag("a move with the button up");
        }
        if !moved {
            return;
        }
        self.last_move = Instant::now();
        self.cursor_hidden = false;
        // before Slint handles this move, so it applies the normal pointer
        ui.set_cursor_hidden(false);
        self.hover_tick(ui);
        self.zones(ui, true);
    }

    pub fn video_press(&mut self, x: f32, y: f32) {
        self.press_at = Some((x, y));
        self.window_dragged = false;
    }

    /// Returns true when the window should start moving now.
    pub fn video_moved(&mut self, x: f32, y: f32, fullscreen: bool) -> bool {
        let Some((px, py)) = self.press_at else { return false };
        if fullscreen || self.window_dragged {
            return false;
        }
        if (x - px).hypot(y - py) >= DRAG_START_PX {
            self.window_dragged = true;
            trace("video drag -> move window");
            return true;
        }
        false
    }

    pub fn video_release(&mut self) {
        self.press_at = None;
    }

    pub fn video_clicked(&mut self, ui: &PlayerWindow) {
        if self.window_dragged {
            self.window_dragged = false;
            return;
        }
        if self.overlays_open() {
            self.close_panels();
            return;
        }
        // a double-click is ours to tell, with one interval: it never pauses
        // and never stops the sound (an instant pause on click would)
        if self.dbl_click_at.is_some_and(|t| t.elapsed() < self.dbl_interval) {
            return;
        }
        if self.click_pending.is_some_and(|t| t.elapsed() < self.dbl_interval) {
            self.click_pending = None;
            self.double_click(ui);
            return;
        }
        if self.settings.click_action == ClickAction::Pause && self.current.is_some() {
            self.click_pending = Some(Instant::now());
        }
    }

    /// Slint's own double-click: the same, unless our clicks saw it first.
    pub fn video_double_clicked(&mut self, ui: &PlayerWindow) {
        if self.dbl_click_at.is_some_and(|t| t.elapsed() < self.dbl_interval) {
            return;
        }
        self.click_pending = None;
        self.double_click(ui);
    }

    fn double_click(&mut self, ui: &PlayerWindow) {
        self.dbl_click_at = Some(Instant::now());
        trace("double-click -> fullscreen (no pause)");
        self.toggle_fullscreen(ui);
    }

    /// From the housekeeping timer: a single click's pause, once no second
    /// click came.
    pub fn click_pause_due(&mut self) {
        if self.click_pending.is_some_and(|t| t.elapsed() >= self.dbl_interval) {
            self.click_pending = None;
            if self.current.is_some() {
                self.toggle_pause();
            }
        }
    }

    pub fn toggle_remaining(&mut self, ui: &PlayerWindow) {
        self.settings.show_remaining = !self.settings.show_remaining;
        self.settings.save();
        self.last_time_key.clear();
        self.last_dur_key.clear();
        self.refresh_text(ui);
        trace(&format!("time display remaining={}", self.settings.show_remaining));
    }

    // ------------------------------------------------------------ toasts and theme

    /// The message's words. The same thing `again` with another value (a volume
    /// step, a seek) stays where it is, and at least as wide, so that its words
    /// do not move; another thing, or a much longer or shorter one, comes in
    /// the middle.
    fn toast_words(ui: &PlayerWindow, text: &str, again: bool) {
        let (x, w) = (ui.get_toast_x(), ui.get_toast_w());
        Self::toast_free(ui);
        ui.set_toast_text(text.into());
        let (now, u) = (ui.get_toast_w(), ui.get_toast_h() / 50.0);
        let window = ui.window().size().to_logical(ui.window().scale_factor()).width;
        if again && (now - w).abs() <= 40.0 * u && x + now.max(w) <= window - 8.0 {
            ui.set_toast_hold_x(x);
            ui.set_toast_hold_w(w);
        }
    }

    /// It stands in the middle again (a window of another size).
    pub fn toast_free(ui: &PlayerWindow) {
        ui.set_toast_hold_x(-1.0);
        ui.set_toast_hold_w(0.0);
    }

    pub fn show_toast(&mut self, ui: &PlayerWindow, text: String) {
        trace(&format!("toast: {text}"));
        self.arrow_toast = None;
        let text = sentence(&text);
        let word = |t: &str| t.split([' ', ':']).next().unwrap_or("").to_string();
        let again = self.toast.value > 0.02 && word(&ui.get_toast_text()) == word(&text);
        Self::toast_words(ui, &text, again);
        let more = text.chars().count().saturating_sub(TOAST_LETTERS) as f32 * TOAST_LETTER_S;
        self.toast_until = Instant::now() + Duration::from_secs_f32((TOAST_S + more).min(TOAST_MOST_S));
        if self.toast.target() < 1.0 {
            self.toast.spring_to(1.0, omega::REVEAL);
        }
    }

    pub fn is_dark(&self) -> bool {
        match self.settings.theme {
            ThemeChoice::Dark => true,
            ThemeChoice::Light => false,
            ThemeChoice::System => self.system_dark.unwrap_or(true),
        }
    }

    pub fn apply_theme(&mut self) {
        let target = if self.is_dark() { 0.0 } else { 1.0 };
        if (self.theme.target() - target).abs() > 0.001 {
            // themes dissolve over about 0.3 s
            self.theme.spring_to(target, 22.0);
        }
        if let Some(w) = self.settings_win.as_ref() {
            w.set_dark(self.is_dark());
            title_bar(w.window(), self.is_dark());
        }
    }

    // ------------------------------------------------------------ per frame

    fn motions(&self) -> [&Motion; 17] {
        [
            &self.reveal_bottom,
            &self.reveal_title,
            &self.reveal_card,
            &self.seek_hover,
            &self.seek_pos,
            &self.progress,
            &self.thumb_show,
            &self.toast,
            &self.clarity_panel,
            &self.audio_panel,
            &self.playlist_panel,
            &self.menu,
            &self.submenu,
            &self.start_show,
            &self.theme,
            &self.volume,
            &self.panel_scroll,
        ]
    }

    /// The pointer is on row `i` of menu `which` (0 the menu, 1 the
    /// submenu), or on none (-1): one highlight glides there on the spring,
    /// and fades in where none showed.
    pub fn menu_highlight(&mut self, which: usize, i: i32) {
        let rows = if which == 0 { &self.menu_rows } else { &self.sub_rows };
        let row = usize::try_from(i).ok().and_then(|i| rows.get(i)).copied();
        let b = which.min(1) * 3;
        match row {
            Some((y, h)) => {
                if self.menu_hi[b + 2].value < 0.05 {
                    self.menu_hi[b].snap(y);
                    self.menu_hi[b + 1].snap(h);
                } else {
                    self.menu_hi[b].spring_to(y, omega::FOLLOW);
                    self.menu_hi[b + 1].spring_to(h, omega::FOLLOW);
                }
                self.menu_hi[b + 2].spring_to(1.0, omega::TAP);
            }
            None => self.menu_hi[b + 2].spring_to(0.0, omega::HOVER),
        }
    }

    pub fn animating(&self) -> bool {
        self.motions().iter().any(|m| !m.is_settled())
            || self.menu_hi.iter().any(|m| !m.is_settled())
            || !self.tip.is_settled()
            || !self.fade.is_settled()
            || !self.title_flash.is_settled()
            || self.title_flash.target() > 0.5
            || self.btn_hover.iter().any(|m| !m.is_settled())
            || self.btn_press.iter().any(|m| !m.is_settled())
            || self.pl.animating()
            || self.news_animating()
    }

    fn panels_closed_for_tip(&self) -> bool {
        self.clarity_panel.target() < 0.5 && self.audio_panel.target() < 0.5 && self.menu.target() < 0.5
    }

    /// A bar button's tooltip: its name, its key, and a few words
    /// (sentence case, the key drawn bolder).
    pub fn tip_text(&self, i: usize, st: &ah_video::PlaybackState, full: bool) -> (String, String, String) {
        let (n, k, w): (&str, &str, &str) = match i {
            BTN_PREV => ("Previous file", "P", "or the mouse's back button"),
            BTN_PLAY => (if self.paused_now() || st.ended { "Play" } else { "Pause" }, "Space", ", or click the video"),
            BTN_NEXT => ("Next file", "N", "or the mouse's forward button"),
            BTN_VOL => (if st.muted { "Unmute" } else { "Mute" }, "M", "· the wheel or ↑ ↓ set the volume"),
            BTN_CLARITY if self.vis_mode() => ("Visualizer", "C", "next one"),
            BTN_CLARITY if self.audio_only() => ("Picture", "C", "a visualizer in the cover's place"),
            BTN_CLARITY => ("Picture", "C", "next choice"),
            BTN_SUBS => ("Subtitles", "J", "next track"),
            BTN_AUDIO => ("Sound", "B", "volume on your DAC or in the player · tracks and output"),
            BTN_MORE => ("More", "", "Also a right-click on the video"),
            BTN_SHUFFLE if self.playlist.order == PlayOrder::Shuffle => ("Shuffle is on", "", "Reshuffle at the top of the playlist"),
            BTN_SHUFFLE => ("Shuffle", "", "every file once, in a random order"),
            BTN_REPEAT if self.settings.repeat_playlist => ("Repeat is on", "", "after the last file, the first"),
            BTN_REPEAT => ("Repeat", "", "the list stops at its last file now"),
            BTN_LIST => ("Playlist", "L", "· right-click: when it shows"),
            BTN_CHAPTERS => ("Chapters", "Shift+PgDn", "next · Shift+PgUp previous"),
            _ => (if full { "Leave fullscreen" } else { "Fullscreen" }, "F", "or double-click the video"),
        };
        let w = if w.is_empty() || w.starts_with(',') || k.is_empty() { w.to_string() } else { format!(" {w}") };
        (n.into(), k.into(), w)
    }

    /// Advance every spring and push values to the UI (BeforeRendering).
    pub fn tick(&mut self, ui: &PlayerWindow) {
        self.arrow_toast_tick(ui);
        self.step_when_settled_tick();
        let now = Instant::now();
        let dt = (now - self.last_tick).as_secs_f32();
        self.last_tick = now;

        let st = self.engine.state().clone();
        if !self.dragging {
            let target = if st.duration > 0.0 { (st.position / st.duration) as f32 } else { 0.0 };
            if (target - self.progress.value).abs() > 0.01 || !self.progress.is_settled() {
                self.progress.spring_to(target, omega::FOLLOW);
            } else {
                self.progress.snap(target);
            }
        }
        let has_file = self.current.is_some();
        self.start_show.spring_to(if has_file { 0.0 } else { 1.0 }, omega::REVEAL);

        for m in [
            &mut self.reveal_bottom,
            &mut self.reveal_title,
            &mut self.reveal_card,
            &mut self.seek_hover,
            &mut self.seek_pos,
            &mut self.progress,
            &mut self.thumb_show,
            &mut self.toast,
            &mut self.clarity_panel,
            &mut self.audio_panel,
            &mut self.playlist_panel,
            &mut self.menu,
            &mut self.submenu,
            &mut self.start_show,
            &mut self.theme,
            &mut self.volume,
            &mut self.panel_scroll,
        ] {
            m.step(dt);
        }
        for m in self.btn_hover.iter_mut().chain(self.btn_press.iter_mut()).chain(self.menu_hi.iter_mut()) {
            m.step(dt);
        }
        // the volume itself moves on its spring (no clicks, no jumps); the
        // gain goes to our 64-bit filter, not mpv's volume
        if !self.settings.bit_perfect {
            let v = self.volume.value;
            if (v - self.gain_sent).abs() > 0.01 {
                self.gain_sent = v;
                self.engine.set_gain(volume_gain(v as f64));
            }
        }
        // limiter meter: hold the highest peak for 0.6 s
        if let Some(p) = st.audio.peak_db {
            if p >= self.peak_hold.0 || self.peak_hold.1.elapsed() > Duration::from_millis(600) {
                self.peak_hold = (p, now);
            }
        } else if self.peak_hold.1.elapsed() > Duration::from_millis(600) {
            self.peak_hold = (f64::NEG_INFINITY, now);
        }

        // Touch the theme only while it moves: setting a property on the
        // settings window every frame makes it redraw (and vsync-swap) every
        // frame too.
        // the player stays dark in every theme; the settings window follows
        // the system
        let light = self.theme.value.clamp(0.0, 1.0);
        if let Some(w) = self.settings_win.as_ref() {
            if (w.global::<Tok>().get_light() - light).abs() > 1e-4 {
                w.global::<Tok>().set_light(light);
            }
        }
        let c = |m: &Motion| m.value.clamp(0.0, 1.0);
        // warm-up: draw everything once at an invisible opacity
        let warm = if self.warm_frames > 0 && self.first_frame.is_some() { 0.004 } else { 0.0 };
        let w = |m: &Motion| c(m).max(warm);
        ui.set_reveal_bottom(w(&self.reveal_bottom));
        ui.set_reveal_title(w(&self.reveal_title));
        ui.set_reveal_card(w(&self.reveal_card));
        ui.set_card_pinned(self.settings.info_card == InfoCard::Pinned);
        ui.set_panel_pl(self.panel_pl);
        ui.set_card_off(self.settings.info_card == InfoCard::Off);
        ui.set_seek_hover(c(&self.seek_hover));
        ui.set_seek_hover_pos(c(&self.seek_pos));
        ui.set_progress(c(&self.progress));
        ui.set_thumb_show(c(&self.thumb_show));
        ui.set_toast(c(&self.toast));
        ui.set_clarity_panel(w(&self.clarity_panel));
        ui.set_audio_panel(c(&self.audio_panel));
        // (rows gone, a taller window: never past the last row)
        let max = self.panel_max_scroll(ui);
        if self.panel_want > max {
            self.panel_want = max;
            self.panel_scroll.spring_to(max, PL_SCROLL_OMEGA);
        }
        ui.set_audio_scroll(self.panel_scroll.value);
        ui.set_playlist_panel(w(&self.playlist_panel));
        ui.set_menu(c(&self.menu));
        ui.set_submenu(c(&self.submenu));
        let hi: Vec<f32> = self.menu_hi.iter().map(|m| m.value).collect();
        ui.set_menu_hi_y(hi[0]);
        ui.set_menu_hi_h(hi[1]);
        ui.set_menu_hi_a(hi[2].clamp(0.0, 1.0));
        ui.set_sub_hi_y(hi[3]);
        ui.set_sub_hi_h(hi[4]);
        ui.set_sub_hi_a(hi[5].clamp(0.0, 1.0));
        ui.set_start_show(c(&self.start_show));
        let shown = self.paused_now();
        if self.paused_seen != Some(st.paused) {
            self.paused_seen = Some(st.paused);
            trace(&format!("mpv paused={}", st.paused));
        }
        if self.paused_shown != Some(shown) {
            self.paused_shown = Some(shown);
            trace(&format!("screen paused={shown}"));
        }
        ui.set_paused(shown || st.ended);
        ui.set_cursor_hidden(self.cursor_hidden);
        // Slint applies a pointer shape only while handling a pointer event,
        // so hiding a resting pointer never reached the screen and it never
        // hid. Tell the window directly on a change.
        if self.cursor_applied != self.cursor_hidden {
            use slint::winit_030::WinitWindowAccessor;
            let hidden = self.cursor_hidden;
            self.cursor_applied = hidden;
            let _ = ui.window().with_winit_window(|w| w.set_cursor_visible(!hidden));
            trace(&format!("pointer hidden={hidden}"));
        }
        ui.set_clarity_index(self.clarity.index());
        ui.set_clarity_strength(self.strength_shown);
        ui.set_clarity_strength_on(self.clarity.has_strength());
        let picture = self.engine.state().video.width > 0;
        ui.set_has_picture(picture);
        let pictureless = self.vis_mode();
        if pictureless != ui.get_vis_mode() {
            ui.set_vis_mode(pictureless);
            if pictureless {
                self.vis_ui(ui);
            }
        }
        if pictureless {
            self.vis_check_ffmpeg(ui);
        }
        ui.set_engine_on(self.settings.interp);
        self.engine_sets(ui);
        if picture && self.clarity_panel.value > 0.001 {
            let now = self.engine_state_line();
            if ui.get_engine_state().as_str() != now {
                ui.set_engine_state(now.into());
            }
        }
        let vmax = self.settings.volume_cap() as f32;
        if self.level_elsewhere() {
            // (the line and the number stay as they were while they leave)
            ui.set_volume_word(if self.to_receiver().is_some() { "Receiver" } else { "Bit-perfect" }.into());
        } else {
            ui.set_volume_frac((self.volume.value / vmax).clamp(0.0, 1.0));
            // the notch only where there is room above it
            ui.set_volume_mark(if vmax > 100.5 { 100.0 / vmax } else { -1.0 });
            ui.set_volume_home(!st.muted && (self.volume.value - 100.0).abs() < 0.5);
            ui.set_volume_text(if st.muted { "Muted".into() } else { format!("{:.0} %", self.volume.value).into() });
        }
        let t_hover = self.seek_pos.value as f64 * st.duration;
        ui.set_thumb_time(if self.settings.thumb_show_time { fmt_time(t_hover).into() } else { "".into() });
        ui.set_thumb_chapter(if self.settings.thumb_show_chapter {
            self.chapters.iter().rev().find(|c| c.time <= t_hover).map(|c| c.title.clone()).unwrap_or_default().into()
        } else {
            "".into()
        });

        let full = ui.window().is_fullscreen();
        for i in 0..BTN_COUNT {
            let kind = match i {
                BTN_PLAY => if self.paused_now() || st.ended { 0 } else { 1 },
                BTN_PREV => 8,
                BTN_NEXT => 9,
                // (no waves where nothing comes out: at 0 %, as the number says it)
                BTN_VOL => match st.muted {
                    true => 10,
                    false if self.volume.value < 0.5 && !self.level_elsewhere() => 30,
                    false => 4,
                },
                BTN_SUBS => 5,
                BTN_AUDIO => 11,
                BTN_CLARITY => 6,
                BTN_MORE => 16,
                BTN_SHUFFLE => 22,
                BTN_REPEAT => 23,
                BTN_LIST => 25,
                BTN_CHAPTERS => 26,
                _ => if full { 13 } else { 12 },
            };
            let b = Btn {
                kind,
                hover: self.btn_hover[i].value.clamp(0.0, 1.0),
                press: self.btn_press[i].value.clamp(0.0, 1.0),
                on: (i == BTN_CLARITY && self.clarity.has_strength())
                    || (i == BTN_AUDIO && self.settings.bit_perfect)
                    || (i == BTN_SHUFFLE && self.playlist.order == PlayOrder::Shuffle)
                    || (i == BTN_REPEAT && self.settings.repeat_playlist),
                toggle: i == BTN_SHUFFLE || i == BTN_REPEAT,
                open: (i == BTN_CLARITY && self.clarity_panel.target() > 0.5)
                    || (i == BTN_AUDIO && self.audio_panel.target() > 0.5 && self.panel_kind == "audio")
                    || (i == BTN_CHAPTERS && self.audio_panel.target() > 0.5 && self.panel_kind == "chapters")
                    || (i == BTN_SUBS && self.audio_panel.target() > 0.5 && self.panel_kind == "subs")
                    || (i == BTN_LIST && self.playlist_panel.target() > 0.5)
                    || (i == BTN_MORE && self.menu.target() > 0.5 && ui.get_menu_above()),
            };
            if self.buttons.row_data(i).as_ref() != Some(&b) {
                self.buttons.set_row_data(i, b);
            }
        }

        // tooltip: the hovered button's name after a short dwell (at once
        // when another one was just showing), springs in, falls out
        let hovered = self.btn_at;
        let pressed = self.btn_press.iter().any(|m| m.target() > 0.5);
        if hovered != self.tip_index {
            if hovered >= 0 {
                self.tip_since = now;
                if self.tip.value > 0.05 || self.tip_seen.elapsed().as_millis() < 600 {
                    // moving along the bar: the tip follows without a new dwell
                    self.tip_since = now - TIP_DWELL;
                }
                self.tip_index = hovered;
            } else if self.tip.target() > 0.5 {
                self.tip.fall_to(0.0, 0.16);
            }
        }
        if hovered < 0 && self.tip.value < 0.01 {
            self.tip_index = -1;
        }
        let want_tip = hovered >= 0 && !pressed && self.panels_closed_for_tip() && now - self.tip_since >= TIP_DWELL;
        if want_tip && self.tip.target() < 0.5 {
            self.tip.spring_to(1.0, omega::HOVER);
        } else if !want_tip && self.tip.target() > 0.5 {
            self.tip.fall_to(0.0, 0.16);
        }
        if self.tip.value > 0.05 {
            self.tip_seen = now;
        }
        self.tip.step(dt);
        self.fade.step(dt);
        if self.title_flash.target() > 0.5 && now >= self.title_flash_until {
            self.title_flash.fall_to(0.0, FALL_S);
        }
        self.title_flash.step(dt);
        ui.set_title_flash(c(&self.title_flash));
        if self.tip_index >= 0 {
            let (name, key, words) = self.tip_text(self.tip_index as usize, &st, full);
            if ui.get_tip_name() != name {
                let other = match name.as_str() {
                    "Play" => "Pause",
                    "Pause" => "Play",
                    "Mute" => "Unmute",
                    "Unmute" => "Mute",
                    _ => "",
                };
                ui.set_tip_other(other.into());
                ui.set_tip_name(name.into());
                ui.set_tip_keys(key.into());
                ui.set_tip_hint(words.into());
            }
        }
        ui.set_tip_index(self.tip_index);
        ui.set_tip(c(&self.tip) * c(&self.reveal_bottom));
        ui.set_repeat_on(self.settings.repeat_playlist);
        ui.set_shuffle_on(self.playlist.order == PlayOrder::Shuffle);
        ui.set_playlist_pinned(self.playlist_pinned || self.playlist_always());
        // "Resumed at …" next to the title for a few seconds after a resume
        let resumed = self.resumed_at.is_some() && self.resume_until.map(|t| now < t).unwrap_or(false);
        if resumed && self.resume_show.target() < 0.5 {
            self.resume_show.spring_to(1.0, omega::REVEAL);
        } else if !resumed && self.resume_show.target() > 0.5 {
            self.resume_show.fall_to(0.0, FALL_S);
        }
        self.resume_show.step(dt);
        ui.set_resume_show(c(&self.resume_show));

        // interface size: the window's logical size, times the user's choice
        let ls = ui.window().size().to_logical(ui.window().scale_factor());
        // proportional to the window (the bar keeps its share of a 16:9
        // screen from 1080p to 4K), never so small that nobody can read it
        let u = crate::settings::ui_unit(ls.width, ls.height, self.settings.ui_scale());
        if (u - self.ui_u).abs() > 0.002 {
            self.ui_u = u;
            ui.global::<Tok>().set_u(u);
        }
        // the Picture panel's fit: the design units it needs from top to
        // bottom, in the window's height (8 px kept at each end); its unit
        // shrinks below the window's in a short window
        let units = 54.0 + ui.get_clarity_items().row_count() as f32 * 81.0 + 68.0
            + if ui.get_has_picture() { 70.0 + ui.get_engine_sets().row_count() as f32 * 44.0 + 14.0 } else { -8.0 };
        let fit = ((ls.height - 16.0) / units).max(0.4);
        if (fit - ui.get_cp_fit()).abs() > 0.002 {
            ui.set_cp_fit(fit);
        }
        // the playlist's list (its geometry follows `u`, its place does not)
        self.pl_tick(ui, dt);
        // the news half of the start card and the announcement card
        self.news_tick(ui, dt);

        if let Some(f) = self.motion_log.as_mut() {
            use std::io::Write;
            let _ = writeln!(
                f,
                "{:.2},{:.5},{:.5},{:.5},{:.5},{:.5},{:.5}",
                self.t_loop.elapsed().as_secs_f64() * 1000.0,
                self.reveal_bottom.value,
                self.reveal_title.value,
                self.reveal_card.value,
                self.seek_hover.value,
                self.thumb_show.value,
                self.toast.value
            );
        }
    }

    /// The title, its place in the list and "Resumed at" with its room, all at
    /// once: while a file is on its way they stay the last one's (each would
    /// else change at its own moment and move the others).
    fn refresh_title(&mut self, ui: &PlayerWindow) {
        let known = !self.engine.changing() && self.engine.tracks_known();
        if let Some(due) = self.title_due {
            if known {
                self.title_due = None;
                // the title keeps the chip's room for this whole file
                ui.set_resume_room(self.resumed_at.is_some());
                if let Some(t) = self.resumed_at {
                    ui.set_resume_at(fmt_time(t).into());
                    self.resume_until = Some(Instant::now() + Duration::from_secs(6));
                }
            } else if !self.last_title.is_empty() && Instant::now() < due {
                return;
            }
        }
        // the same shown name as the playlist (no quality tag, extension or
        // YouTube id), unless the file carries a real title of its own
        let st = self.engine.state();
        let shown = self.current.as_deref().map(display_name).unwrap_or_default();
        let file = self.current.as_deref().and_then(|p| p.file_name()).map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
        let title = if !known || st.title.is_empty() || st.title == file || file.starts_with(&st.title) { shown } else { st.title.clone() };
        let n = self.playlist.items.len();
        let pos = if n > 1 { format!("{} / {n}", self.playlist.index + 1) } else { String::new() };
        if ui.get_playlist_pos() != pos.as_str() {
            ui.set_playlist_pos(pos.into());
        }
        if title != self.last_title {
            ui.set_media_title(title.clone().into());
            self.last_title = title;
        }
    }

    /// Text that changes with playback (engine wake, half-second refresh).
    pub fn refresh_text(&mut self, ui: &PlayerWindow) {
        // the card is shown: keep the graphics card's load sampled (not
        // during plain watching, where sampling cost late refreshes)
        if self.reveal_card.value > 0.1 {
            if let Some(g) = self.gpu_load.as_ref() {
                g.want_for(Duration::from_secs(4));
            }
        }
        // new file lengths reach the rows in view through pl_lengths (a
        // 250 ms timer); rebuilding every row here read each file's size
        // on this thread
        self.refresh_title(ui);
        let st = self.engine.state().clone();
        let rem = self.settings.show_remaining;
        let left = if rem { format!("−{}", fmt_time(st.duration - st.position)) } else { fmt_time(st.position) };
        if left != self.last_time_key {
            ui.set_time_chars(ModelRc::new(VecModel::from(chars(&left))));
            self.last_time_key = left;
        }
        let right = fmt_time(st.duration);
        ui.set_length_known(st.duration > 0.0);
        if right != self.last_dur_key {
            ui.set_duration_chars(ModelRc::new(VecModel::from(chars(&right))));
            self.last_dur_key = right;
        }
        let v = &st.video;
        let size = ui.window().size();
        let hw = !(v.hwdec.is_empty() || v.hwdec == "no");
        let fps = fps_text;
        let video = if v.width <= 0 && self.audio_only() { "No picture in this file".to_string() } else if v.width <= 0 { "Opening…".to_string() } else { format!(
            "{} {}×{} → {}×{}, {} fps, {}",
            v.codec.to_uppercase(),
            v.width,
            v.height,
            size.width,
            size.height,
            // (the file's own: what is shown of it is on the next line)
            fps(v.fps / self.engine.comb().pictures()),
            if hw {
                v.hwdec.trim_end_matches("-copy").to_uppercase() + if v.hwdec.ends_with("-copy") { " (copy)" } else { "" }
            } else if self.settings.hwdec != "no" && !self.hwdec_note.is_empty() {
                format!("CPU ({})", self.hwdec_note)
            } else if self.settings.hwdec == "no" {
                "CPU (chosen)".into()
            } else {
                "CPU".into()
            }
        ) };
        // the picture's on-screen height over its own (the restore shaders
        // only run above 1.3×)
        let scale = if v.height > 0 { size.height as f32 / v.height as f32 } else { 0.0 };
        let picture = match self.slow.draws {
            crate::slowcard::Draws::Chosen => clarity::describe(self.clarity, self.strength, self.settings.deband, scale),
            _ if self.slow.shared => format!("{}: drawn more simply, the card is busy", clarity::name(self.clarity)),
            _ => format!("{}: drawn more simply, the card can't keep up", clarity::name(self.clarity)),
        };
        let live = self.live.as_ref().filter(|_| self.live_on).map(|l| l.stats.clone());
        let hz = if self.display_hz > 1.0 { self.display_hz } else { 60.0 };
        let mode = self.live_settings().mode;
        let motion = if self.live_error == crate::slowcard::TOO_OLD {
            "Off: the card is too old for it (OpenGL 4.5)".into()
        } else if !self.live_error.is_empty() {
            format!("Plain path (ours could not start): {}", self.live_error.chars().take(22).collect::<String>())
        } else if mode == 2 {
            match &live {
                // paused: no rate to report (the numbers are for playing)
                Some(_) if st.paused => "Vision Engine (paused)".into(),
                Some(s) if s.level >= 3 => crate::slowcard::TOO_SLOW.into(),
                Some(s) if s.level == 2 => format!("Smooth motion (fallback: {})", s.reason),
                // the measured output rate (the source's is on the Video
                // line); this line must fit the card
                Some(s) if s.level == 1 => format!("Vision Engine fast ({}): {:.1} fps", s.reason, s.out_fps),
                Some(s) => format!(
                    "Vision Engine, {:.1} fps: flow {:.0} %, held {:.0} %",
                    s.out_fps,
                    s.share_made * 100.0,
                    s.share_held * 100.0
                ),
                None => "Vision Engine: starting".into(),
            }
        } else if mode == 1 && !st.paused && live.as_ref().is_some_and(|s| s.level >= 3) {
            crate::slowcard::TOO_SLOW.into()
        } else if mode == 1 && self.settings.interp && self.live_no_room.is_some() {
            // the engine's frames did not fit: it never stalls, it says so
            let mb = self.live_no_room.map(|x| x.0).unwrap_or(0);
            format!("Smooth motion (the engine needs {mb} MB more video memory)")
        } else if mode == 1 && self.settings.interp && self.engine_cannot() {
            "Smooth motion (the driver can't run the engine)".into()
        } else if mode == 1 && self.settings.interp {
            format!("Smooth motion (no engine at {} fps)", fps(st.video.fps))
        } else if mode == 1 {
            format!("Smooth motion: even frame times at {hz:.1} Hz")
        } else {
            "Off: each frame as the file has it".into()
        };
        let a = &st.audio;
        let khz = |r: i64| if r % 1000 == 0 { format!("{}", r / 1000) } else { format!("{:.1}", r as f64 / 1000.0) };
        let chans = |n: i64| match n {
            1 => " mono".to_string(),
            2 => " stereo".to_string(),
            n if n > 2 => format!(" {n} channels"),
            _ => String::new(),
        };
        let same = a.format == a.out_format && a.rate == a.out_rate;
        // the decoder's codec, else the selected track's (no output device yet)
        let track_codec = self
            .engine
            .tracks()
            .into_iter()
            .find(|t| t.kind == TrackKind::Audio && t.selected)
            .map(|t| t.codec)
            .unwrap_or_default();
        // never claim "no sound" while the track is still opening: only a
        // loaded file whose track list has no audio has none
        let loaded = st.duration > 0.0;
        let any_audio = self.engine.tracks().iter().any(|t| t.kind == TrackKind::Audio);
        let sound = if a.codec.is_empty() && loaded && !any_audio {
            "No sound in this file".to_string()
        } else if a.codec.is_empty() && st.position > 2.0 && !track_codec.is_empty() {
            format!("{}, no sound output open", codec_name(&track_codec))
        } else if a.codec.is_empty() {
            if track_codec.is_empty() { "Opening…".to_string() } else { format!("{}, opening…", codec_name(&track_codec)) }
        } else if let Some(n) = self.to_receiver() {
            format!("{n}, to the receiver as it is")
        } else if self.settings.bit_perfect {
            format!(
                "{}{}{}, bit-perfect to the DAC{}",
                codec_name(&a.codec),
                if a.rate > 0 { format!(" {} kHz", khz(a.rate)) } else { String::new() },
                chans(a.channels),
                if same { String::new() } else { format!(", converted to {}", a.out_format) }
            )
        } else {
            format!(
                "{}{}{}, volume in the player {}",
                codec_name(&a.codec),
                if a.rate > 0 { format!(" {} kHz", khz(a.rate)) } else { String::new() },
                chans(a.channels),
                fmt_db(volume_db(self.volume.value as f64))
            )
        };
        let (video_ms, _glass, _uims) =
            self.comp.as_ref().map(|c| (c.video_timer_ms, c.glass_timer_ms, c.ui_timer_ms)).unwrap_or_default();
        // drops while playing, apart from the start-up ones (first 2 s of a file)
        let drops = self.engine.state().drops as f64;
        if let Some((t, d)) = self.drops_at_start.as_mut() {
            if t.elapsed() < Duration::from_secs(2) {
                *d = drops;
            }
        }
        let start = self.drops_at_start.map(|(_, d)| d).unwrap_or(drops);
        let render = if let Some(l) = &live {
            let what = match mode {
                2 => "engine",
                1 => "blend",
                _ => "copy",
            };
            // another job on the card says so here, so the engine is not
            // blamed for it
            // (no way to read the load here: said once a refresh came late)
            let unknown = self.gpu_load.as_ref().is_none_or(|g| !g.readable());
            // a busy card's line keeps the late count (the engine's ms is
            // on the normal line) and fits the card's ~52 characters: a
            // long process name is cut first
            let fit = |head: String| {
                let tail = format!(" · {} late", l.late);
                let room = 52usize.saturating_sub(tail.chars().count());
                let head = if head.chars().count() > room {
                    head.chars().take(room.saturating_sub(1)).collect::<String>() + "…"
                } else {
                    head
                };
                head + &tail
            };
            match self.gpu_load.as_ref().and_then(|g| g.get()).filter(|g| g.busy()) {
                // a job no process list shows (another container), when it
                // is the bigger load: what it holds, not a share we cannot
                // attribute
                Some(g) if g.unseen_mb >= 2048 && g.named_share() < 40 && g.others_util.unwrap_or(0) < 40 => {
                    fit(format!("Another job on the GPU ({:.1} GB)", g.unseen_mb as f64 / 1024.0))
                }
                // a verified process by name, with its own share
                Some(g) if !g.who().is_empty() => {
                    let share = format!(" ({} %)", g.named_share());
                    let who = g.who();
                    let tail = format!(" · {} late", l.late).chars().count();
                    let room = 52usize.saturating_sub(tail + "GPU shared with ".len() + share.len());
                    let who = if who.chars().count() > room { who.chars().take(room.saturating_sub(1)).collect::<String>() + "…" } else { who };
                    fit(format!("GPU shared with {who}{share}"))
                }
                Some(g) => fit(format!("GPU busy elsewhere ({} %)", g.shown())),
                None if unknown && l.late > 0 => format!("GPU load unknown · {} ms {what}, {} late", three(l.gpu_ms as f64), l.late),
                None => format!("{} ms {what} + {} ms picture, {} dropped, {} late", three(l.gpu_ms as f64), three(video_ms as f64), l.dropped, l.late),
            }
        } else { format!(
            "{} ms a frame, {:.0} dropped, {}×{} at {:.2}×, {}",
            three(video_ms as f64),
            (drops - start).max(0.0),
            size.width,
            size.height,
            ui.window().scale_factor(),
            match self.display_kind {
                "wayland" => "Wayland",
                "x11" => "X11",
                k => k,
            }
        ) };
        let colour = v.dolby.map(|d| format!("Dolby Vision, profile {}{}", d.profile, if d.own_colours { "" } else { ": not in its own colours here" }));
        let rows: Vec<InfoRow> = [("Video", Some(video)), ("Deinterlacing", self.comb_line()), ("Colour", colour), ("Picture", Some(picture)), ("Motion", Some(motion)), ("Sound", Some(sound)), ("Render", Some(render))]
            .into_iter()
            .filter_map(|(l, v)| Some((l, v?)))
            .map(|(l, v)| InfoRow { label: l.into(), value: v.into(), lit: false })
            .collect();
        // a new model only when a line changed (a new model redraws)
        let key: Vec<(String, String)> = rows.iter().map(|r| (r.label.to_string(), r.value.to_string())).collect();
        if key != self.last_info {
            self.last_info = key;
            ui.set_info(ModelRc::new(VecModel::from(rows)));
        }
    }

    /// Why hardware decoding fell back, in plain words, from mpv's decoder
    /// lines ("[vd] Looking at hwdec vp9-vaapi...", "[vd] Could not create
    /// device.") and the render API's interop lines ("[libmpv_render/vaapi]
    /// VAAPI hwdec only works with OpenGL or Vulkan backends.").
    pub fn read_decoder_line(&mut self, text: &str) {
        let Some(rest) = text.strip_prefix('[') else { return };
        let Some((prefix, msg)) = rest.split_once("] ") else { return };
        let msg = msg.trim();
        if let Some(api) = prefix.strip_prefix("libmpv_render/") {
            let m = msg.to_lowercase();
            let plain = if m.contains("only works with opengl or vulkan backends") {
                // mpv's VA-API interop needs an EGL context; X11 windows get GLX
                "it needs an EGL window, and this one is GLX (X11)".to_string()
            } else if m.contains("not a libplacebo vulkan") {
                "it needs a Vulkan renderer, and ours is OpenGL".to_string()
            } else {
                m.trim_end_matches('.').to_string()
            };
            self.interop_notes.insert(api.to_string(), plain);
            return;
        }
        if prefix != "vd" {
            return;
        }
        if let Some(name) = msg.strip_prefix("Looking at hwdec ") {
            // "vp9-vaapi..." -> "vaapi"
            let api = name.trim_end_matches('.').rsplit('-').next().unwrap_or("").to_string();
            self.hwdec_trying = api;
        } else if msg.starts_with("Could not create device") || msg.contains("hwaccel initialisation returned error") {
            let api = self.hwdec_trying.clone();
            let why = self.interop_notes.get(&api).cloned().unwrap_or_else(|| "could not open the device".into());
            self.hwdec_note = format!("{api}: {why}");
        } else if msg.starts_with("Not trying to use hardware decoding") || msg.starts_with("No hardware decoding available") {
            self.hwdec_note = msg.to_lowercase().trim_end_matches('.').chars().take(70).collect();
        }
    }

    pub fn handle_events(&mut self, ui: &PlayerWindow) {
        let mut any = false;
        let events = self.engine.poll();
        // the players changed places (blend.rs): what the screen shows is
        // the new file's from here on, its events among these
        if self.engine.swaps() != self.swaps_seen {
            self.swaps_seen = self.engine.swaps();
            self.plain_due_us = None;
            trace(&format!("the players changed places ({})", self.swaps_seen));
        }
        for ev in events {
            any = true;
            match ev {
                EngineEvent::Log { level, text } => {
                    self.read_decoder_line(&text);
                    // (no sound server, no card, or another program holds it)
                    if text.starts_with("[ah] command screenshot ") {
                        self.pending_toast = Some("The screenshot could not be saved".into());
                    }
                    if text.contains("audio device -> no sound") {
                        self.pending_toast = Some("No sound: no output could be opened".into());
                    }
                    if let Some(p) = self.switch.as_ref().filter(|_| crate::switchprobe::verbose()) {
                        eprintln!("switch {:8.1} ms  mpv {level}: {text}", p.ms());
                    } else if level != "v" && level != "debug" && level != "trace" {
                        eprintln!("mpv {level}: {text}");
                    }
                }
                EngineEvent::VideoReconfig => self.mark("video reconfig"),
                // the engine's frames from before a seek or the last file go
                EngineEvent::Seek => {
                    if std::mem::take(&mut self.live_still_seek) {
                        // ours, for a paused resize's still: the stand-in
                        // stays until the still lands
                        trace("mpv seek (the still's; the stand-in stays)");
                    } else {
                        trace("mpv seek");
                        self.live_flush = Some(self.live_flush.unwrap_or(false));
                        self.live_flush_at = Some(Instant::now());
                        // mpv's own frame is now the one to show (paused too)
                        self.live_seek_since_pause = true;
                    }
                }

                EngineEvent::PlaybackRestart => {
                    trace("mpv playback restart");
                    // (the file has a picture to save as its cover)
                    if let Some(m) = self.mpris.as_mut() {
                        m.drawn = true;
                    }
                    if let Some(p) = self.seek_probe.as_mut() {
                        p.restart_ms.get_or_insert(p.t0.elapsed().as_secs_f64() * 1000.0);
                    }
                    self.restart_at = Some(Instant::now());
                    if let Some(t) = self.arrow_toast.as_mut() {
                        t.landed.get_or_insert_with(Instant::now);
                    }
                    if self.live_still_wait.take().is_some() {
                        // the still's seek landed: the stand-ins go in the
                        // refresh that draws it (played meanwhile, mpv
                        // restarts from the frame shown, behind them)
                        self.live_still_due = true;
                        self.live_flush = Some(self.live_flush.unwrap_or(false));
                        self.live_flush_at = Some(Instant::now());
                    }
                    if let Some(fwd) = self.live_step_after_seek.take() {
                        self.engine.frame_step(fwd);
                    }
                    if let Some(p) = self.switch.as_mut() {
                        if p.loaded && !p.restarted {
                            p.restarted = true;
                            p.mark("playback restart");
                        }
                    }
                }
                EngineEvent::FileLoaded => {
                    self.seek_probe = None;
                    self.key_seek_at = None;
                    // (the last film's paused picture)
                    self.live_sent = None;
                    self.live_step_label = None;
                    self.live_unseen = false;
                    self.live_still_at = None;
                    self.live_still_wait = None;
                    self.live_still_due = false;
                    self.live_still_seek = false;
                    self.step_when_settled = 0;
                    self.live_flush = Some(true);
                    self.live_flush_at = Some(Instant::now());
                    self.live_drops_seen = self.engine.state().drops;
                    self.hwdec_note.clear();
                    if let Some(d) = self.engine.state().video.dolby {
                        if !d.own_colours {
                            self.pending_toast = Some(format!("This film cannot be shown in its own colours here (Dolby Vision, profile {})", d.profile));
                        }
                        if let Some(p) = self.current.clone().filter(|p| self.settings.list_pictures && crate::vis::feed::local(p)) {
                            self.pl.pictures.own_colours(&p, self.engine.state().duration);
                        }
                    }
                    // the new file's name, briefly
                    self.title_flash.spring_to(1.0, omega::REVEAL);
                    self.title_flash_until = Instant::now() + Duration::from_millis(2600);
                    self.video_wait = Some(Instant::now());
                    self.cover_missing = false;
                    if let Some(p) = self.switch.as_mut() {
                        if !p.loaded {
                            p.loaded = true;
                            p.mark("file loaded");
                        }
                    }
                    self.drops_at_start = Some((Instant::now(), self.engine.state().drops as f64));
                    // keep picture adjustments across files
                    self.engine.set_aspect(self.aspect);
                    self.engine.set_zoom(self.zoom);
                    self.engine.set_rotation(self.rotation);
                }
                _ => {}
            }
        }
        // chapter marks follow the observed chapter list and duration
        let key = (self.engine.chapters_rev(), self.engine.state().duration.to_bits());
        if key != self.chapters_key {
            self.chapters_key = key;
            self.chapters = self.engine.chapters();
            let d = self.engine.state().duration;
            let marks: Vec<f32> = if d > 0.0 {
                self.chapters.iter().filter(|c| c.time > 0.5).map(|c| (c.time / d) as f32).collect()
            } else {
                vec![]
            };
            ui.set_chapter_marks(ModelRc::new(VecModel::from(marks)));
        }
        self.chapters_tick(ui);
        if let Some(t) = self.thumbs.as_mut() {
            t.poll();
        }
        self.pump_drag();
        // (a file on its way: `state` still tells of the last one)
        let ended = self.engine.state().ended && !self.engine.changing();
        let ended_changed = ended != self.was_ended;
        if ended && !self.was_ended {
            self.save_position();
            let st = self.engine.state();
            if st.video.width > 0 && !watched(st.position, st.duration, true, self.resumed_at) {
                self.pending_toast = Some(format!("It broke off at {} of {}: the file is cut short or out of reach", fmt_time(st.position), fmt_time(st.duration)));
            }
            let more = self.playlist.has_next() || (self.settings.repeat_playlist && self.playlist.items.len() > 1);
            if self.settings.auto_next && more {
                self.next(ui, true);
            } else {
                self.wake_bottom();
            }
        }
        self.was_ended = ended;
        // only after something happened: this runs before every refresh on
        // our ring path, and a new text model each time made the window
        // redraw for ever (a paused picture was presented 165 times a second).
        // The 500 ms tick does the rest.
        if any || ended_changed {
            self.refresh_text(ui);
        }
    }
}

#[cfg(test)]
mod volume_tests {
    #[test]
    fn a_measured_time_is_always_as_wide() {
        use super::three;
        for (ms, as_shown) in [(0.0, "0.00"), (0.724, "0.72"), (9.994, "9.99"), (9.996, "10.0"), (15.11, "15.1"), (99.94, "99.9"), (99.96, " 100"), (250.0, " 250")] {
            assert_eq!(three(ms), as_shown);
        }
    }

    #[test]
    fn the_notch_at_100() {
        use super::volume_detent as d;
        assert_eq!(d(95.4), 95.0);
        assert_eq!(d(96.0), 100.0);
        assert_eq!(d(99.2), 100.0);
        assert_eq!(d(105.9), 100.0);
        assert_eq!(d(106.4), 106.0);
        assert_eq!(d(150.0), 150.0);
        assert_eq!(d(0.3), 0.0);
    }
}

#[cfg(test)]
mod zone_tests {
    use super::*;

    #[test]
    fn a_film_cut_off_is_not_watched() {
        for (at, length, ended, from, seen) in [
            (117.5, 240.0, true, None, false), // the network folder went away
            (2700.0, 5400.0, true, None, false),
            (2700.0, 5400.0, true, Some(900.0), false),
            (2701.0, 5400.0, true, Some(2700.0), true),   // half a download, seen to where it goes
            (2701.0, 5400.0, false, Some(2700.0), false), // just taken up
            (117.5, 240.0, false, None, false),           // left in the middle
            (5385.0, 5400.0, false, None, true),          // the credits
            (5400.0, 5400.0, true, None, true),
            (228.0, 252.0, true, None, true), // a song told longer than it is
            (15.0, 15.0, true, None, true),
        ] {
            assert_eq!(watched(at, length, ended, from), seen, "{at} of {length}, ended {ended}, from {from:?}");
        }
    }

    fn input(wake: bool, keep: bool, on: bool) -> ZoneInput {
        ZoneInput { pinned: false, off: false, held: false, on, wake, keep }
    }

    // a zone woken by the pointer, then the rules tick by tick
    fn woken(t0: Instant) -> (ZoneClock, Motion) {
        let mut z = ZoneClock::new(t0);
        let mut m = Motion::new(0.0);
        z.step(&mut m, input(true, true, false), true, true, Duration::from_millis(1500), t0, "t");
        assert_eq!(m.target(), 1.0);
        (z, m)
    }

    #[test]
    fn leaves_soon_after_the_pointer_left_its_zone() {
        let t0 = Instant::now();
        let (mut z, mut m) = woken(t0);
        let away = input(false, false, false);
        z.step(&mut m, away, true, true, Duration::from_millis(1500), t0 + Duration::from_millis(10), "t");
        z.step(&mut m, away, false, true, Duration::from_millis(1500), t0 + Duration::from_millis(10) + ZONE_LEAVE - Duration::from_millis(1), "t");
        assert_eq!(m.target(), 1.0, "still there just before ZONE_LEAVE");
        z.step(&mut m, away, false, true, Duration::from_millis(1500), t0 + Duration::from_millis(10) + ZONE_LEAVE, "t");
        assert_eq!(m.target(), 0.0, "gone ZONE_LEAVE after");
    }

    #[test]
    fn shown_by_a_key_it_still_leaves_with_the_pointer() {
        let t0 = Instant::now();
        let idle = Duration::from_millis(1500);
        let mut z = ZoneClock::new(t0);
        let mut m = Motion::new(0.0);
        z.wake_by_key();
        m.spring_to(1.0, omega::REVEAL);
        z.step(&mut m, input(false, false, false), false, true, idle, Instant::now(), "t");
        assert_eq!(m.target(), 1.0, "a key shows it the idle time");
        z.pointer_left();
        z.step(&mut m, input(false, false, false), false, false, idle, Instant::now(), "t");
        assert_eq!(m.target(), 0.0, "the pointer's leave takes it");
        // a key while the pointer is out: shown the idle time
        z.wake_by_key();
        m.spring_to(1.0, omega::REVEAL);
        z.step(&mut m, input(false, false, false), false, false, idle, Instant::now(), "t");
        assert_eq!(m.target(), 1.0, "a key with the pointer out still shows it");
    }

    #[test]
    fn leaves_at_once_when_the_pointer_leaves_the_window() {
        let t0 = Instant::now();
        let (mut z, mut m) = woken(t0);
        z.step(&mut m, input(false, false, false), false, false, Duration::from_millis(1500), t0 + Duration::from_millis(10), "t");
        assert_eq!(m.target(), 0.0);
    }

    #[test]
    fn resting_on_it_keeps_it_resting_near_it_lets_it_go_after_idle() {
        let t0 = Instant::now();
        let idle = Duration::from_millis(1500);
        let (mut z, mut m) = woken(t0);
        z.step(&mut m, input(true, true, true), false, true, idle, t0 + Duration::from_secs(5), "t");
        assert_eq!(m.target(), 1.0, "on it: stays");
        let near = input(false, true, false);
        z.step(&mut m, near, false, true, idle, t0 + Duration::from_millis(6400), "t");
        assert_eq!(m.target(), 1.0, "near it, under the idle time");
        z.step(&mut m, near, false, true, idle, t0 + Duration::from_millis(6600), "t");
        assert_eq!(m.target(), 0.0, "near it, past the idle time");
    }

    #[test]
    fn pinned_stays_and_off_never_shows() {
        let t0 = Instant::now();
        let mut z = ZoneClock::new(t0);
        let mut m = Motion::new(0.0);
        let pinned = ZoneInput { pinned: true, ..input(false, false, false) };
        z.step(&mut m, pinned, false, false, Duration::from_millis(1500), t0 + Duration::from_secs(9), "t");
        assert_eq!(m.target(), 1.0);
        let off = ZoneInput { off: true, ..input(true, true, true) };
        z.step(&mut m, off, true, true, Duration::from_millis(1500), t0 + Duration::from_secs(10), "t");
        assert_eq!(m.target(), 0.0);
    }

    #[test]
    fn distance_to_a_rectangle() {
        let r = (10.0, 10.0, 100.0, 50.0);
        assert_eq!(dist_to_rect((50.0, 30.0), r), 0.0);
        assert_eq!(dist_to_rect((0.0, 30.0), r), 10.0);
        assert_eq!(dist_to_rect((113.0, 64.0), r), 5.0);
    }
}

/// A step landing this close to the end is exact (there may be no keyframe
/// left to land on).
const ARROW_END_S: f64 = 20.0;

/// An arrow's toast following its seek to where it landed.
#[derive(Clone, Debug)]
pub struct ArrowToast {
    pub secs: f64,
    pub sent: Instant,
    /// When mpv said playback restarted (the seek landed).
    pub landed: Option<Instant>,
    /// The file it was for.
    pub path: Option<PathBuf>,
}

/// An arrow seek being timed (see `App::seek_probe`).
#[derive(Clone, Copy, Debug)]
pub struct SeekProbe {
    pub t0: Instant,
    pub from: f64,
    pub step: f64,
    /// When mpv said playback restarted (the seek done, sound and picture
    /// ready).
    pub restart_ms: Option<f64>,
}
