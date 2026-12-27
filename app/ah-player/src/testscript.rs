// SPDX-License-Identifier: GPL-3.0-or-later
//! Scripted input for headless tests (never used in normal runs).
//!
//! One step per line, `SECONDS ACTION [ARGS]`, seconds from the start of the
//! event loop:
//!
//! ```text
//! 1.0 zone bottom          # move the pointer into the bottom zone
//! 1.5 button 0             # move onto a bar button (0 play .. 8 fullscreen)
//! 1.6 click                # press + release where the pointer is
//! 2.0 seek 0.4             # move onto the seek bar at 40 %
//! 2.1 drag 0.6             # press at the pointer, move to 60 %, release
//! 2.5 key right shift      # keys: space left right up down esc enter pgup pgdn home backspace, or a character
//! 3.0 wheel 120
//! 3.2 clarity-row 1        # a row of the clarity panel
//! 3.4 strength 0.5         # the strength track
//! 3.6 volume 0.5           # the volume track
//! 4.0 shot build/x.png
//! 5.0 open /path/to/file-or-folder
//! 6.0 settings
//! 6.5 settings-page 2      # the settings window (settings_ui::script):
//! 6.6 settings-search vol  #   settings-page N|name, settings-search TEXT,
//! 6.7 settings-shot b/s.png #  settings-help ROW-ID, settings-theme dark|light,
//!                          #   settings-scroll PX, settings-click X Y,
//!                          #   settings-type TEXT, settings-size [W H],
//!                          #   settings-shot PATH
//! 7.0 playlist-row c+2     # onto a playlist row: an index, or c, c+N, c-N
//!                          #   from the playing file's row
//! 7.2 row-drag c+3 c+1     # the row lands in slot c+1, all in one frame
//! 7.6 row-drag-real c+3 c+1 # the same with a real mouse's timing: press,
//!                          #   ten moves 20 ms apart, then release
//! 8.0 row-press-real c+3 c+1 # the same without the release (a shot can
//!                          #   show the drag; `release` ends it)
//! 8.6 size 1280 720        # the window's size (logical px)
//! 8.8 news-row 0           # onto a review on the start screen
//! 8.9 news-why             # click the "?" beside "Latest Reviews"
//! 9.0 news-site            # onto the site's name in the news half
//! 9.1 ann-button 2          # click the announcement card's button: 0 and 1
//!                          #   its links, 2 "Not now"
//! 9.2 news off             # News from Audiophile Heaven off (or on), as
//!                          #   the settings switch does
//! 9.25 engine on           # the Vision Engine on or off, by its switch
//! 9.3 close-settings       # the Settings window's close request
//! 9.4 close-player         # the player window's close request: the path
//!                          #   its title bar's close button takes (winit's
//!                          #   CloseRequested through Slint)
//! 9.45 block 3            # the window thread sleeps 3 s (the stall
//!                          #   watchdog's own test, stall.rs)
//! 9.46 leave               # the pointer leaves the window (our winit
//!                          #   handler, then Slint's own exit event)
//! 9.47 leave-quiet         # the same, but Slint is never told: a leave
//!                          #   Slint missed, its hover flags stale
//! 9.48 state               # trace every overlay's value and target
//! 9.49 card-pin            # onto the information card's pin
//! 9.50 menu-pick pin con   # onto the menu row whose label starts so
//! 9.51 info-card off       # the information card: off, corner, pinned
//! 9.52 mpv KEY VALUE       # an option of mpv's, as it runs
//!                          # zones: bottom, top, middle, top-left, top-right
//! 9.5 quit
//! ```

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use slint::platform::{Key, PointerEventButton, WindowEvent};
use ah_video::VideoEngine;
use slint::{ComponentHandle, LogicalPosition, Model, SharedString};

use crate::app::{btn_x, Action, App};
use crate::trace::trace;
use crate::PlayerWindow;

#[derive(Clone, Debug)]
enum Act {
    Move(f32, f32),
    Zone(String),
    Button(usize),
    Seek(f32),
    Drag(f32),
    Press,
    Release,
    Click,
    DoubleClick,
    Key(String, bool, bool),
    Wheel(f32),
    ClarityRow(usize),
    Strength(f32),
    Volume(f32),
    Shot(PathBuf),
    /// Every frame drawn from here on, so many seconds of a part of the window
    /// (left, top, width, height, each a share of it), brightness only.
    Record([f32; 4], f32, PathBuf),
    Open(PathBuf),
    Settings,
    SettingsCmd(String, String),
    CloseSettings,
    ClosePlayer,
    Block(f32),
    Leave(bool),
    /// The real pointer path (input.rs, what winit's CursorMoved and
    /// CursorLeft run), not the script's own.
    RealMove(f32, f32),
    RealLeave,
    State,
    /// letters typed
    Type(String),
    SortMenu,
    SortClick,
    Motion,
    ListPictures,
    /// what the sound output takes
    Output,
    Sync,
    CardPin,
    MenuPick(String),
    InfoCard(String),
    Mpv(String, String),
    RightClick,
    MenuRow(usize),
    SubRow(usize),
    AudioRow(usize),
    /// a segment of a row in the sound or subtitles panel (Size, Style, a
    /// Delay row's −, value, +), as a press on it would choose it
    AudioSeg(i32, i32),
    /// the window thread blocked for so many seconds (a dead network folder)
    Hang(f32),
    PlaylistRow(RowRef),
    Order(i32),
    Time,
    Nav(bool),
    Drop(PathBuf),
    Evict,
    Edge,
    RowDrag(RowRef, RowRef),
    /// press, moves spread over frames 20 ms apart, then (if true) release
    RowDragReal(RowRef, RowRef, bool),
    Size(f32, f32),
    NewsRow(usize),
    NewsWhy,
    NewsSite,
    AnnButton(usize),
    News(bool),
    /// the Vision Engine on or off, as its switch does
    Engine(bool),
    Quit,
    /// The visualizers: `vis-page 1`, `vis-pick 2`, `vis-set high 200`,
    /// `vis-log` (what it holds and draws, in the trace).
    Vis(String, Vec<String>),
}

/// A playlist row: an index, or relative to the playing file's row.
#[derive(Clone, Copy, Debug)]
enum RowRef {
    Abs(usize),
    Cur(i64),
}

impl RowRef {
    fn parse(s: &str) -> Self {
        match s.strip_prefix('c') {
            Some("") => RowRef::Cur(0),
            Some(rest) => RowRef::Cur(rest.trim_start_matches('+').parse().unwrap_or(0)),
            None => RowRef::Abs(s.parse().unwrap_or(0)),
        }
    }
    fn at(self, cur: usize) -> usize {
        match self {
            RowRef::Abs(i) => i,
            RowRef::Cur(d) => (cur as i64 + d).max(0) as usize,
        }
    }
}

#[derive(Default)]
pub struct Script {
    steps: Vec<(f64, Act)>,
    next: usize,
    /// a line "from-picture": the clock starts (at 1.0 s) with the first
    /// picture, not with the process. A busy machine opens a file in 6 s
    /// instead of 1, and steps timed from the start ran before there was
    /// anything to press
    from_picture: bool,
    picture_at: Option<std::time::Instant>,
}

/// What `record` takes: the frames as they are drawn, written when the time is
/// up: "AHREC", width, height, frames (32 bits each), the frames' times in
/// milliseconds (32-bit floats), then for each frame how many of its rows are
/// not as in the one before, which, and those rows.
struct Record {
    part: [f32; 4],
    long: f32,
    path: PathBuf,
    /// left, top, width, height in pixels, from the first frame on
    size: Option<[i32; 4]>,
    begun: std::time::Instant,
    times: Vec<f32>,
    last: Vec<u8>,
    data: Vec<u8>,
}

/// A frame is finished: `read` gives a part of it. True while more are wanted.
pub fn record(w: i32, h: i32, read: impl FnOnce([i32; 4]) -> Vec<u8>) -> bool {
    RECORD.with(|r| {
        let mut r = r.borrow_mut();
        let Some(rec) = r.as_mut() else { return false };
        let t = rec.begun.elapsed().as_secs_f32();
        if t < rec.long {
            let [x, y, pw, ph] = rec.part;
            let size = *rec.size.get_or_insert_with(|| {
                let (x, y) = ((x * w as f32) as i32, (y * h as f32) as i32);
                [x, y, ((pw * w as f32) as i32).min(w - x), ((ph * h as f32) as i32).min(h - y)]
            });
            let now = read(size);
            let w = size[2].max(1) as usize;
            let new: Vec<usize> = (0..now.len() / w).filter(|r| rec.last.get(r * w..(r + 1) * w) != Some(&now[r * w..(r + 1) * w])).collect();
            rec.data.extend((new.len() as u32).to_le_bytes());
            rec.data.extend(new.iter().flat_map(|r| (*r as u32).to_le_bytes()));
            for r in new {
                rec.data.extend(&now[r * w..(r + 1) * w]);
            }
            rec.last = now;
            rec.times.push(t * 1e3);
            return true;
        }
        let rec = r.take().expect("just seen");
        let [_, _, pw, ph] = rec.size.unwrap_or_default();
        let mut out = b"AHREC".to_vec();
        out.extend([pw as u32, ph as u32, rec.times.len() as u32].iter().flat_map(|v| v.to_le_bytes()));
        out.extend(rec.times.iter().flat_map(|v| v.to_le_bytes()));
        out.extend(rec.data);
        trace(&format!("recorded {} frames of {pw}x{ph}: {}", rec.times.len(), rec.path.display()));
        if let Err(e) = std::fs::write(&rec.path, out) {
            eprintln!("record: {e}");
        }
        false
    })
}

thread_local! {
    static RECORD: RefCell<Option<Record>> = const { RefCell::new(None) };
    static SHOTS: RefCell<Vec<PathBuf>> = const { RefCell::new(Vec::new()) };
}

/// Screenshots the script asked for, taken by the next AfterRendering.
pub fn take_due_shots() -> Vec<PathBuf> {
    SHOTS.with(|s| std::mem::take(&mut *s.borrow_mut()))
}

pub fn load(path: &std::path::Path) -> Script {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("test script {}: {e}", path.display()));
    let mut steps = Vec::new();
    let mut from_picture = false;
    for (n, line) in text.lines().enumerate() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line == "from-picture" {
            from_picture = true;
            continue;
        }
        let mut w = line.split_whitespace();
        let t: f64 = w.next().and_then(|x| x.parse().ok()).unwrap_or_else(|| panic!("line {}: time", n + 1));
        let cmd = w.next().unwrap_or("");
        let rest: Vec<&str> = w.collect();
        let f = |i: usize| rest.get(i).and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0);
        let act = match cmd {
            "move" => Act::Move(f(0), f(1)),
            "real-move" => Act::RealMove(f(0), f(1)),
            "real-leave" => Act::RealLeave,
            "zone" => Act::Zone(rest.first().unwrap_or(&"middle").to_string()),
            "button" => Act::Button(f(0) as usize),
            "seek" => Act::Seek(f(0)),
            "drag" => Act::Drag(f(0)),
            "press" => Act::Press,
            "release" => Act::Release,
            "click" => Act::Click,
            "dclick" => Act::DoubleClick,
            "key" => Act::Key(
                rest.first().unwrap_or(&"").to_string(),
                rest.contains(&"shift"),
                rest.contains(&"ctrl"),
            ),
            // letters as from the keyboard, to whatever has the keys
            // the playlist's Sort control
            "sort-menu" => Act::SortMenu,
            // the same with the mouse
            "sort-click" => Act::SortClick,
            // how far the buttons are lit and the menu is in
            "motion" => Act::Motion,
            "list-pictures" => Act::ListPictures,
            "type" => Act::Type(rest.join(" ")),
            "wheel" => Act::Wheel(f(0)),
            "clarity-row" => Act::ClarityRow(f(0) as usize),
            "strength" => Act::Strength(f(0)),
            "volume" => Act::Volume(f(0)),
            "shot" => Act::Shot(rest.first().map(PathBuf::from).unwrap_or_default()),
            "record" => Act::Record([f(0), f(1), f(2), f(3)], f(4), rest.get(5).map(PathBuf::from).unwrap_or_default()),
            "open" => Act::Open(PathBuf::from(rest.join(" "))),
            "settings" => Act::Settings,
            "close-settings" => Act::CloseSettings,
            "close-player" => Act::ClosePlayer,
            "block" => Act::Block(f(0)),
            "leave" => Act::Leave(true),
            "leave-quiet" => Act::Leave(false),
            "state" => Act::State,
            "output" => Act::Output,
            "sync" => Act::Sync,
            "card-pin" => Act::CardPin,
            "menu-pick" => Act::MenuPick(rest.join(" ").to_lowercase()),
            "mpv" => Act::Mpv(rest.first().unwrap_or(&"").to_string(), rest.get(1..).unwrap_or_default().join(" ")),
            "info-card" => Act::InfoCard(rest.first().unwrap_or(&"corner").to_string()),
            c if c.starts_with("settings-") => Act::SettingsCmd(c.to_string(), rest.join(" ")),
            "rightclick" => Act::RightClick,
            "menu-row" => Act::MenuRow(f(0) as usize),
            "sub-row" => Act::SubRow(f(0) as usize),
            "audio-row" => Act::AudioRow(f(0) as usize),
            "audio-seg" => Act::AudioSeg(f(0) as i32, f(1) as i32),
            "hang" => Act::Hang(f(0)),
            "playlist-row" => Act::PlaylistRow(RowRef::parse(rest.first().unwrap_or(&"c"))),
            "order" => Act::Order(f(0) as i32),
            "time" => Act::Time,
            "mouse-back" => Act::Nav(false),
            "mouse-forward" => Act::Nav(true),
            "drop" => Act::Drop(PathBuf::from(rest.join(" "))),
            "quit" => Act::Quit,
            c if c.starts_with("vis-") => Act::Vis(c.to_string(), rest.iter().map(|x| x.to_string()).collect()),
            "evict" => Act::Evict,
            "edge" => Act::Edge,
            "row-drag" | "row-drag-real" | "row-press-real" => {
                let a = RowRef::parse(rest.first().unwrap_or(&"c"));
                let b = RowRef::parse(rest.get(1).unwrap_or(&"c"));
                match cmd {
                    "row-drag" => Act::RowDrag(a, b),
                    c => Act::RowDragReal(a, b, c == "row-drag-real"),
                }
            }
            "size" => Act::Size(f(0), f(1)),
            "news-row" => Act::NewsRow(f(0) as usize),
            "news-why" => Act::NewsWhy,
            "news-site" => Act::NewsSite,
            "ann-button" => Act::AnnButton(f(0) as usize),
            "news" => Act::News(rest.first() != Some(&"off")),
            "engine" => Act::Engine(rest.first() != Some(&"off")),
            other => panic!("line {}: unknown action {other}", n + 1),
        };
        steps.push((t, act));
    }
    Script { steps, next: 0, from_picture, picture_at: None }
}

fn key_text(name: &str) -> SharedString {
    let k = match name {
        "space" => return " ".into(),
        // ('#' starts a comment in a script)
        "hash" => return "#".into(),
        "left" => Key::LeftArrow,
        "right" => Key::RightArrow,
        "up" => Key::UpArrow,
        "down" => Key::DownArrow,
        "esc" => Key::Escape,
        "enter" => Key::Return,
        "pgup" => Key::PageUp,
        "pgdn" => Key::PageDown,
        "home" => Key::Home,
        "backspace" => Key::Backspace,
        "tab" => Key::Tab,
        other => return other.into(),
    };
    k.into()
}

/// The row a file stands on, when it is among those in view.
fn find_row(ui: &PlayerWindow, file: usize) -> usize {
    let rows = ui.get_playlist_rows();
    (0..rows.row_count()).filter_map(|k| rows.row_data(k)).find(|r| r.index as usize == file).map_or(file, |r| r.place as usize)
}

/// A playlist row's middle (logical px), from the list's own `first`.
fn row_xy(ui: &PlayerWindow, i: usize) -> (f32, f32) {
    let row = ui.get_pl_row();
    (ui.get_pl_x() + 120.0 * ui.get_d(), ui.get_pl_y() + ui.get_pl_rows_y() + (i as f32 - ui.get_playlist_first() + 0.5) * row)
}

fn target(ui: &PlayerWindow, act: &Act, pointer: (f32, f32), cur: usize) -> (f32, f32) {
    let s = ui.window().size().to_logical(ui.window().scale_factor());
    match act {
        Act::Move(x, y) | Act::RealMove(x, y) => (*x, *y),
        Act::Zone(z) => match z.as_str() {
            "bottom" => (s.width / 2.0, s.height * 0.97),
            "top" => (s.width / 2.0, s.height * 0.03),
            "top-left" => (12.0, 12.0),
            "top-right" => (s.width - 12.0, 12.0),
            _ => (s.width / 2.0, s.height * 0.5),
        },
        Act::Button(i) => {
            let x = btn_x(ui, *i).unwrap_or(-100.0);
            (x + ui.invoke_btn_w(*i as i32) / 2.0, ui.invoke_btn_top(*i as i32) + ui.get_bs() / 2.0)
        }
        Act::Seek(f) | Act::Drag(f) => (ui.get_seek_x() + ui.get_seek_w() * f, ui.get_line_y()),
        Act::Edge => (s.width - 2.0, s.height * 0.4),
        Act::SortClick => (ui.get_pl_x() + ui.get_pl_w() - 60.0 * ui.get_d(), ui.get_pl_y() + 83.0 * ui.get_d()),
        Act::CardPin => {
            let d = ui.get_d();
            (ui.get_chip_x() + ui.get_chip_w() - 27.0 * d, ui.get_chip_y() + 27.5 * d)
        }
        Act::MenuPick(label) => {
            let d = ui.get_d();
            let rows = ui.get_menu_entries();
            let e = (0..rows.row_count())
                .filter_map(|i| rows.row_data(i))
                .find(|e| e.label.to_lowercase().starts_with(label.as_str()))
                .map(|e| e.y + e.h / 2.0)
                .unwrap_or(0.0);
            (ui.get_menu_x() + 120.0 * d, ui.get_menu_y() + e * ui.get_menu_d())
        }
        Act::ClarityRow(i) => {
            let d = ui.get_cpd();
            (ui.get_cp_x() + 120.0 * d, ui.get_cp_y() + (54.0 + *i as f32 * 81.0 + 40.0) * d)
        }
        Act::Strength(f) => {
            let d = ui.get_cpd();
            (ui.get_cp_x() + 118.0 * d + (ui.get_cp_w() - 200.0 * d) * f, ui.get_cp_y() + ui.get_cp_strength_y() + 19.0 * d)
        }
        Act::Volume(f) => (ui.get_vol_x() + ui.get_vol_w() * f, ui.get_line_y()),
        Act::MenuRow(i) => {
            let d = ui.get_d();
            let e = ui.get_menu_entries().row_data(*i).map(|e| e.y + e.h / 2.0).unwrap_or(0.0);
            (ui.get_menu_x() + 120.0 * d, ui.get_menu_y() + e * ui.get_menu_d())
        }
        Act::SubRow(i) => {
            let d = ui.get_d();
            let e = ui.get_sub_entries().row_data(*i).map(|e| e.y + e.h / 2.0).unwrap_or(0.0);
            (ui.get_sub_x() + 120.0 * d, ui.get_sub_y() + e * ui.get_sub_d())
        }
        Act::AudioRow(i) => {
            let d = ui.get_d();
            let e = ui.get_audio_entries().row_data(*i).map(|e| e.y + e.h / 2.0).unwrap_or(0.0);
            (ui.get_ap_x() + 120.0 * d, ui.get_ap_y() + (e - ui.get_audio_scroll()) * d)
        }
        // (a file's row: among those the search found, when there is one)
        Act::PlaylistRow(i) => row_xy(ui, find_row(ui, i.at(cur))),
        Act::RowDrag(i, _) | Act::RowDragReal(i, _, _) => row_xy(ui, i.at(cur)),
        Act::Time => (ui.get_bar_x() + 40.0 * ui.get_d() + 18.0, ui.get_line_y()),
        // a review's middle, the why's "?", the site's name
        Act::NewsRow(i) => {
            let d = ui.get_d();
            (ui.get_news_x() + 248.0 * d, ui.get_start_y() + (82.0 + 80.0 * *i as f32) * d)
        }
        Act::NewsWhy => (ui.get_why_cx(), ui.get_why_cy()),
        Act::NewsSite => (ui.get_site_cx(), ui.get_why_cy()),
        Act::AnnButton(i) => (
            match i {
                0 => ui.get_ann_b0_cx(),
                1 => ui.get_ann_b1_cx(),
                _ => ui.get_ann_later_cx(),
            },
            ui.get_ann_btn_cy(),
        ),
        _ => pointer,
    }
}

/// Run the steps that are due; returns actions for the caller to run.
pub fn due(script: &mut Script, app: &Rc<RefCell<App>>, ui: &PlayerWindow) -> Vec<Action> {
    let mut out = Vec::new();
    if script.steps.is_empty() {
        return out;
    }
    let start = app.borrow().t_loop.elapsed().as_secs_f64();
    let t = if script.from_picture {
        // (no picture in 25 s: on with it, the checks say what is missing)
        if script.picture_at.is_none() && (app.borrow().restart_at.is_some() || start > 25.0) {
            script.picture_at = Some(std::time::Instant::now());
            trace(&format!("script: the picture is there after {start:.2} s, its clock starts"));
        }
        match script.picture_at {
            Some(p) => 1.0 + p.elapsed().as_secs_f64(),
            None => return out,
        }
    } else {
        start
    };
    while script.next < script.steps.len() && t >= script.steps[script.next].0 {
        let act = script.steps[script.next].1.clone();
        script.next += 1;
        let (pointer, cur) = {
            let a = app.borrow();
            (a.pointer, a.playlist.index)
        };
        let (x, y) = target(ui, &act, pointer, cur);
        trace(&format!("script {t:.3} {act:?} at {x:.0},{y:.0}"));
        let pos = LogicalPosition::new(x, y);
        let mv = |ui: &PlayerWindow, x: f32, y: f32| {
            {
                let mut a = app.borrow_mut();
                a.script_pointer = Some((x, y));
                a.pointer_moved(ui, x, y);
            }
            ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
        };
        let press = |ui: &PlayerWindow, p| {
            app.borrow_mut().mouse_button(ui, true);
            ui.window().dispatch_event(WindowEvent::PointerPressed { position: p, button: PointerEventButton::Left })
        };
        let release = |ui: &PlayerWindow, p| {
            app.borrow_mut().mouse_button(ui, false);
            ui.window().dispatch_event(WindowEvent::PointerReleased { position: p, button: PointerEventButton::Left })
        };
        match act {
            Act::Move(..)
            | Act::Zone(_)
            | Act::Button(_)
            | Act::Seek(_)
            | Act::ClarityRow(_)
            | Act::MenuRow(_)
            | Act::SubRow(_)
            | Act::AudioRow(_)
            | Act::PlaylistRow(_)
            | Act::CardPin
            | Act::MenuPick(_)
            | Act::Edge
            | Act::NewsRow(_)
            | Act::NewsSite
            | Act::Time => mv(ui, x, y),
            Act::NewsWhy | Act::AnnButton(_) => {
                mv(ui, x, y);
                press(ui, pos);
                release(ui, pos);
            }
            Act::Engine(on) => {
                let mut a = app.borrow_mut();
                if a.settings.interp != on {
                    a.toggle_ahve(ui);
                }
            }
            Act::News(on) => {
                let mut a = app.borrow_mut();
                a.settings.news = on;
                a.news_set_enabled(ui);
            }
            Act::RowDrag(from, slot) => {
                // press in the middle of row `from`, move until it lands in
                // `slot`, release: every event in this one frame
                let dy = (slot.at(cur) as f32 - from.at(cur) as f32) * ui.get_pl_row();
                mv(ui, x, y);
                press(ui, pos);
                for k in 1..=10 {
                    let f = k as f32 / 10.0;
                    mv(ui, x, y + dy * f);
                }
                release(ui, LogicalPosition::new(x, y + dy));
            }
            Act::RowDragReal(from, slot, and_release) => {
                // a real mouse: the press now, then ten moves 20 ms apart
                // (each its own frame), then the release
                let dy = (slot.at(cur) as f32 - from.at(cur) as f32) * ui.get_pl_row();
                mv(ui, x, y);
                press(ui, pos);
                let mut later: Vec<(f64, Act)> =
                    (1..=10).map(|k| (t + 0.020 * k as f64, Act::Move(x, y + dy * k as f32 / 10.0))).collect();
                if and_release {
                    later.push((t + 0.020 * 11.0, Act::Release));
                }
                let at = script.next;
                script.steps.splice(at..at, later);
                script.steps[at..].sort_by(|a, b| a.0.total_cmp(&b.0));
            }
            Act::Size(w, h) => ui.window().set_size(slint::LogicalSize::new(w, h)),
            Act::RightClick => {
                ui.window().dispatch_event(WindowEvent::PointerPressed { position: pos, button: PointerEventButton::Right });
                ui.window().dispatch_event(WindowEvent::PointerReleased { position: pos, button: PointerEventButton::Right });
            }
            Act::Order(i) => ui.invoke_playlist_order_set(i),
            Act::AudioSeg(i, j) => ui.invoke_audio_seg(i, j),
            Act::Hang(s) => std::thread::sleep(std::time::Duration::from_secs_f32(s)),
            Act::Nav(fwd) => app.borrow_mut().pending_nav.push(fwd),
            Act::Drop(p) => {
                let mut a = app.borrow_mut();
                a.pending_drops.push(p);
                a.last_drop = std::time::Instant::now() - std::time::Duration::from_millis(100);
            }
            Act::CloseSettings => {
                let w = app.borrow().settings_win.as_ref().map(|w| w.clone_strong());
                if let Some(w) = w {
                    w.window().dispatch_event(WindowEvent::CloseRequested);
                }
            }
            // the window's close request as winit hands it to Slint
            // (WinitWindowEvent::CloseRequested -> WindowEvent::CloseRequested)
            Act::ClosePlayer => ui.window().dispatch_event(WindowEvent::CloseRequested),
            Act::Block(s) => std::thread::sleep(std::time::Duration::from_secs_f32(s.clamp(0.0, 30.0))),
            Act::RealMove(..) => {
                {
                    let mut a = app.borrow_mut();
                    a.script_pointer = Some((x, y));
                    crate::input::cursor_moved(&mut a, ui, x, y);
                }
                ui.window().dispatch_event(WindowEvent::PointerMoved { position: LogicalPosition::new(x, y) });
            }
            Act::RealLeave => {
                crate::input::cursor_left(&mut app.borrow_mut(), ui);
                ui.window().dispatch_event(WindowEvent::PointerExited);
            }
            Act::Leave(tell_slint) => {
                app.borrow_mut().pointer_left(ui);
                if tell_slint {
                    ui.window().dispatch_event(WindowEvent::PointerExited);
                }
            }
            Act::Mpv(key, value) => {
                let said = app.borrow_mut().engine.expert_option(&key, &value);
                trace(&format!("script: mpv {key}={value}: {said:?}"));
            }
            Act::InfoCard(mode) => {
                let mut a = app.borrow_mut();
                a.settings.info_card = match mode.as_str() {
                    "off" => crate::settings::InfoCard::Off,
                    "pinned" => crate::settings::InfoCard::Pinned,
                    _ => crate::settings::InfoCard::Corner,
                };
            }
            // picture against sound, and what the player on screen has been
            // told (blocking reads: tests only)
            Act::Output => {
                let a = app.borrow();
                let f = &a.engine.state().audio.out_format;
                crate::trace::trace(&format!("output format {}", if f.is_empty() { "none" } else { f }));
            }
            Act::Sync => {
                let a = app.borrow();
                let st = a.engine.state();
                let pic = a.live.as_ref().and_then(|l| l.shown_pts());
                let sound = a.engine.get_f64("audio-pts");
                trace(&format!(
                    "sync at {:.3}, picture {:.3}: picture - sound {:.0} ms, avsync {:.0} ms, drops {}, swaps {}, volume {:.0}, gain-filter {}, speed {}, mute {}, paused {}, file {}",
                    st.position,
                    pic.unwrap_or(f64::NAN),
                    pic.zip(sound).map_or(f64::NAN, |(p, s)| (p - s) * 1000.0),
                    st.avsync * 1000.0,
                    st.drops,
                    a.engine.swaps(),
                    st.volume,
                    st.audio.out_format,
                    st.speed,
                    st.muted,
                    st.paused,
                    st.path.rsplit('/').next().unwrap_or("").chars().take(24).collect::<String>()
                ));
            }
            Act::State => {
                // the overlays, then where the menu, the panels and the
                // title are (nothing moves when others come)
                let line = app.borrow().state_line();
                // each bar panel against its place over its button inside
                // the bar's width (0 = there), and whether the More menu spans
                // its button
                let (bx, bw) = (ui.get_bar_x(), ui.get_bar_w());
                let off = |x: f32, w: f32, b: f32| (x - (b - w / 2.0).clamp(bx, bx + bw - w)).round() + 0.0;
                let (mx, mw, b7, bs) = (ui.get_menu_x(), ui.get_menu_w(), ui.get_anchor_more(), ui.get_bs());
                trace(&format!(
                    "{line} menu={:.0},{:.0} ap={:.0},{:.0} cp={:.0},{:.0} title_w={:.0} title_r={:.0} chip_x={:.0} cp_off={} ap_off={} more_over={} inside_window={} pl={:.0},{:.0},{:.0},{:.0} unit={:.3} tall={} card_stays={:.3} bar_at={:.1},{:.1},{:.1},{:.1} line_y={:.1} row_y={:.1} seek_at={:.1},{:.1} vol_at={:.1},{:.1} btns={} picks_at={:.1},{:.1},{:.1} cp_on={:.2}",
                    ui.get_menu_x(),
                    ui.get_menu_y(),
                    ui.get_ap_x(),
                    ui.get_ap_y(),
                    ui.get_cp_x(),
                    ui.get_cp_y(),
                    ui.get_title_w(),
                    ui.get_title_x() + ui.get_title_w(),
                    ui.get_chip_x(),
                    off(ui.get_cp_x(), ui.get_cp_w(), ui.get_anchor_cp()),
                    off(ui.get_ap_x(), ui.get_ap_w(), ui.get_anchor_ap()),
                    mx <= b7 - bs / 2.0 + 0.5 && mx + mw >= b7 + bs / 2.0 - 0.5,
                    // the menu and the bar's panels lie wholly inside the
                    // window
                    {
                        let wh = ui.window().size().to_logical(ui.window().scale_factor()).height;
                        let fits = |y: f32, h: f32| y >= 0.0 && y + h <= wh + 0.5;
                        let ww = ui.window().size().to_logical(ui.window().scale_factor()).width;
                        let within = |x: f32, w: f32| x >= 0.0 && x + w <= ww + 0.5;
                        within(ui.get_menu_x(), ui.get_menu_w()) && within(ui.get_sub_x(), ui.get_sub_w()) && fits(ui.get_menu_y(), ui.get_menu_h()) && fits(ui.get_cp_y(), ui.get_cp_h()) && fits(ui.get_ap_y(), ui.get_ap_h()) && fits(ui.get_sub_y(), ui.get_sub_h()) && fits(ui.get_pl_y(), ui.get_pl_h())
                    },
                    // the playlist's place (its zone)
                    ui.get_pl_x(),
                    ui.get_pl_y(),
                    ui.get_pl_w(),
                    ui.get_pl_h(),
                    ui.get_d(),
                    ui.get_pl_tall(),
                    ui.get_card_stays(),
                    // the bar's own places, for the tests that press all over it
                    ui.get_bar_x(),
                    ui.get_bar_y(),
                    ui.get_bar_w(),
                    ui.get_bar_h(),
                    ui.get_line_y(),
                    ui.get_row_y(),
                    ui.get_seek_x(),
                    ui.get_seek_w(),
                    ui.get_vol_x(),
                    ui.get_vol_w(),
                    // each button there is: number:left:width
                    (0..crate::app::BTN_COUNT)
                        .filter_map(|i| btn_x(ui, i).map(|x| format!("{i}:{x:.1}:{:.1}", ui.invoke_btn_w(i as i32))))
                        .collect::<Vec<_>>()
                        .join(";"),
                    // the last choice of the Vision Engine's first row in the
                    // Picture panel, and how far it is to the next row
                    ui.get_cp_x() + ui.get_cp_w() - 44.0 * ui.get_cpd(),
                    ui.get_cp_y() + ui.get_cp_engine_sets_y() + 22.0 * ui.get_cpd(),
                    44.0 * ui.get_cpd(),
                    ui.get_clarity_panel()
                ));
            }
            Act::Strength(_) | Act::Volume(_) => {
                mv(ui, x, y);
                press(ui, pos);
                release(ui, pos);
            }
            Act::Drag(_) => {
                let start = pointer;
                press(ui, LogicalPosition::new(start.0, start.1));
                for k in 1..=8 {
                    let f = k as f32 / 8.0;
                    mv(ui, start.0 + (x - start.0) * f, start.1 + (y - start.1) * f);
                }
                release(ui, pos);
            }
            Act::Press => press(ui, pos),
            Act::Release => release(ui, pos),
            Act::SortClick => {
                mv(ui, x, y);
                press(ui, pos);
                release(ui, pos);
            }
            Act::Click => {
                press(ui, pos);
                release(ui, pos);
            }
            Act::DoubleClick => {
                for _ in 0..2 {
                    press(ui, pos);
                    release(ui, pos);
                }
            }
            Act::SortMenu => ui.invoke_playlist_sort(),
            Act::Motion => trace(&app.borrow().motion_line()),
            Act::ListPictures => ui.invoke_playlist_pictures(),
            Act::Type(text) => {
                for c in text.chars() {
                    let text = slint::SharedString::from(c.to_string());
                    ui.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                    ui.window().dispatch_event(WindowEvent::KeyReleased { text });
                }
            }
            Act::Key(name, shift, ctrl) => {
                let w = ui.window();
                if shift {
                    w.dispatch_event(WindowEvent::KeyPressed { text: Key::Shift.into() });
                }
                if ctrl {
                    w.dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
                }
                let text = key_text(&name);
                w.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                w.dispatch_event(WindowEvent::KeyReleased { text });
                if ctrl {
                    w.dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
                }
                if shift {
                    w.dispatch_event(WindowEvent::KeyReleased { text: Key::Shift.into() });
                }
            }
            Act::Wheel(dy) => ui.window().dispatch_event(WindowEvent::PointerScrolled { position: pos, delta_x: 0.0, delta_y: dy }),
            Act::Shot(p) => {
                {
                    let a = app.borrow();
                    let top = a.pl.first.value.floor().max(0.0) as usize;
                    trace(&format!(
                        "shot {} · playlist first {:.3} (top row {} {:?}) · current {} · order {} · window {:?}",
                        p.display(),
                        a.pl.first.value,
                        top + 1,
                        a.playlist.items.get(top).map(|p| crate::app::display_name(p)).unwrap_or_default(),
                        a.playlist.index + 1,
                        a.playlist.order.label(),
                        ui.window().size().to_logical(ui.window().scale_factor()),
                    ));
                }
                SHOTS.with(|s| s.borrow_mut().push(p));
                ui.window().request_redraw();
            }
            Act::Record(part, long, p) => {
                RECORD.with(|r| *r.borrow_mut() = Some(Record { part, long, path: p, size: None, begun: std::time::Instant::now(), times: vec![], last: vec![], data: vec![] }));
                ui.window().request_redraw();
            }
            Act::Open(p) => app.borrow_mut().open_paths(ui, vec![p]),
            Act::Settings => out.push(Action::Settings),
            Act::SettingsCmd(cmd, arg) => crate::settings_ui::script(app, &cmd, &arg),
            Act::Quit => out.push(Action::Quit),
            Act::Evict => app.borrow_mut().evict_neighbours(),
            Act::Vis(cmd, args) => {
                let mut a = app.borrow_mut();
                let n = |i: usize| args.get(i).and_then(|x| x.parse::<f64>().ok()).unwrap_or(0.0);
                match cmd.as_str() {
                    "vis-page" => a.vis_set_page(ui, n(0) as i32),
                    "vis-pick" => {
                        a.vis_pick(ui, n(0) as usize);
                    }
                    "vis-set" => a.vis_set_value(ui, args.first().map(String::as_str).unwrap_or(""), n(1), true),
                    "vis-reset" => a.vis_reset(ui),
                    "vis-on" => a.vis_set_on(n(0) != 0.0),
                    _ => {}
                }
                let line = a.vis.as_ref().map_or("none".to_string(), |v| v.report());
                trace(&format!("{cmd} · {line}"));
            }
        }
    }
    out
}
