// SPDX-License-Identifier: GPL-3.0-or-later
//! The settings window.
//!
//! Every row of every page is built here from the settings, in one table
//! (`entries`): the window draws pages and search results from the same
//! rows, so search reaches every setting and a row looks the same in both.
//! Each change is saved and applied at once.
//!
//! The rows live in one model whose rows are updated in place, so a switch
//! glides, a field keeps its focus and an open help stays open while values
//! change. A page change swaps the groups (they dissolve in).
//!
//! A closed window is dropped and a fresh one is built each time: a closed
//! Slint window is only hidden, and showing the same one again failed on KDE
//! Wayland. No RefCell borrow is held while Slint shows it.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use ah_video::VideoEngine;
use slint::{ComponentHandle, Model, ModelRc, SharedString, StyledText, VecModel};

use crate::app::App;
use crate::settings::{PlaylistMode, PLAYLIST_MODES, ClarityPreset, ClickAction, INFO_CARDS, ResumeMode, ThemeChoice};
use crate::trace::trace;
use crate::{PlayerWindow, SetGroup, SetMarks, SetNav, SetRow, SettingsWindow, Tok};

// row kinds (settings.slint SetRow.kind)
const SWITCH: i32 = 0;
const SLIDER: i32 = 1;
const CHOICE: i32 = 2;
const FIELD: i32 = 3;
const BUTTON: i32 = 4;
const VALUE: i32 = 5;

/// The pages in the side list's order: title (Title Case) and icon.
const PAGES: [(&str, i32); 9] = [
    ("Playback", 0),
    ("Controls", 1),
    ("Picture", 2),
    ("Sound", 3),
    ("Subtitles", 4),
    ("Playlist", 5),
    ("Keys And Mouse", 6),
    ("Window And Files", 7),
    ("About", 8),
];
const PLAYBACK: usize = 0;
const CONTROLS: usize = 1;
const PICTURE: usize = 2;
const SOUND: usize = 3;
const SUBTITLES: usize = 4;
const PLAYLIST: usize = 5;
const KEYS: usize = 6;
const WINDOW: usize = 7;
const ABOUT: usize = 8;
const SEARCH_ICON: i32 = 9;

const RESUME_MODES: [ResumeMode; 3] = [ResumeMode::Off, ResumeMode::LongOnly, ResumeMode::Always];
const THUMB_SCALERS: [&str; 3] = ["bilinear", "lanczos", "ewa_lanczossharp"];
const SHOT_FORMATS: [&str; 3] = ["png", "jpg", "webp"];
const THEMES: [ThemeChoice; 3] = [ThemeChoice::System, ThemeChoice::Dark, ThemeChoice::Light];

/// One row with where it lives.
#[derive(Clone)]
struct Entry {
    id: &'static str,
    page: usize,
    group: &'static str,
    row: SetRow,
}

/// What the open window shows.
#[derive(Default)]
struct View {
    /// id, page and group of each row (same order as the rows model)
    entries: Vec<Entry>,
    rows: Rc<VecModel<SetRow>>,
    groups: Rc<VecModel<SetGroup>>,
    nav: Rc<VecModel<SetNav>>,
    /// the page shown while not searching
    page: usize,
    query: String,
    /// a page picked in the side list while searching (None = all results)
    filter: Option<usize>,
    /// the hardware decoders shown (ids), in the choice's order
    hw_ids: Vec<&'static str>,
    /// the pages in the side list now (None = "Results")
    nav_pages: Vec<Option<usize>>,
}

thread_local! {
    /// The page shown last, so the window opens where it was left.
    static LAST_PAGE: Cell<usize> = const { Cell::new(PLAYBACK) };
    /// Open on the Vision Engine's card (`start_on_engine`).
    static TO_ENGINE: Cell<bool> = const { Cell::new(false) };
    /// The open window's view (for the test script).
    static VIEW: RefCell<Option<Rc<RefCell<View>>>> = const { RefCell::new(None) };
}

// ------------------------------------------------------------ row builders

fn base(kind: i32, label: &str, hint: &str, help: &str) -> SetRow {
    SetRow {
        kind,
        label: label.into(),
        hint: hint.into(),
        help: help.into(),
        enabled: true,
        scale: 1.0,
        ..Default::default()
    }
}

fn switch(label: &str, hint: &str, help: &str, on: bool) -> SetRow {
    SetRow { on, ..base(SWITCH, label, hint, help) }
}

/// A slider: `value` in stored units, shown as value × scale + unit.
#[allow(clippy::too_many_arguments)]
fn slider(label: &str, hint: &str, help: &str, value: f64, min: f64, max: f64, step: f64, scale: f64, unit: &str) -> SetRow {
    SetRow {
        value: value as f32,
        min: min as f32,
        max: max as f32,
        step: step as f32,
        scale: scale as f32,
        // one decimal when the step shows one
        decimals: if (step * scale).fract().abs() > 1e-6 { 1 } else { 0 },
        unit: unit.into(),
        ..base(SLIDER, label, hint, help)
    }
}

/// A slider over stops named one by one ("Off", "0.05 s" ...): its value is
/// the stop's number.
fn stops(label: &str, hint: &str, help: &str, names: &[String], at: usize) -> SetRow {
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    SetRow { options: strings(&names), ..slider(label, hint, help, at as f64, 0.0, (names.len() - 1) as f64, 1.0, 1.0, "") }
}

fn blend_names(end: bool) -> Vec<String> {
    crate::settings::blend_stops(end).iter().map(|s| if *s == 0.0 { "Off".into() } else { format!("{s} s") }).collect()
}

fn choice(label: &str, hint: &str, help: &str, options: &[&str], index: usize) -> SetRow {
    SetRow {
        options: strings(options),
        disabled: ModelRc::new(VecModel::from(vec![false; options.len()])),
        index: index as i32,
        ..base(CHOICE, label, hint, help)
    }
}

/// A text field; `in_use` says the placeholder is the value in use (the
/// default folder), not an example.
fn field(label: &str, hint: &str, help: &str, text: &str, placeholder: &str, in_use: bool) -> SetRow {
    SetRow { text: text.into(), placeholder: placeholder.into(), on: in_use, ..base(FIELD, label, hint, help) }
}

fn button(label: &str, hint: &str, help: &str, text: &str) -> SetRow {
    SetRow { text: text.into(), ..base(BUTTON, label, hint, help) }
}

/// A read-only value (keys, mouse actions, about).
fn value(label: &str, hint: &str, text: &str) -> SetRow {
    SetRow { text: text.into(), ..base(VALUE, label, hint, "") }
}

fn strings(v: &[&str]) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.iter().map(|s| SharedString::from(*s)).collect::<Vec<_>>()))
}

fn trim_num(v: f64) -> String {
    let s = format!("{v:.2}");
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

pub fn tilde(p: &Path) -> String {
    // (nobody writes ~ on Windows)
    if cfg!(windows) {
        return p.display().to_string();
    }
    let home = ah_platform::dirs::home().unwrap_or_default();
    match p.strip_prefix(&home) {
        Ok(rest) if !home.as_os_str().is_empty() => format!("~/{}", rest.display()),
        _ => p.display().to_string(),
    }
}

// ------------------------------------------------------------ the table

const HELP_RESUME: &str = "Off (the default): every file starts from the beginning. Long videos only: films and long episodes start again where you stopped (never in the first 10 seconds or the last 20), and shorter videos such as music videos start from the beginning. Always: every file does. Home starts any file over, and reaching the end forgets the position.";
const HELP_PICTURE: &str = "Original shows the picture exactly as the file has it. Clean adds a sharp, clean scaler (EWA Lanczos sharp) and smooths stepped gradients. Detail restores fine detail in real footage (ArtCNN C4F16 DS). Crisp gives sharper edges with the classic upscaler look (FSRCNNX x2 8-0-4-1). The choice stays until you change it, so the picture never changes by surprise after a file change.";
const HELP_COMB: &str = "Old television, DVDs and camcorders keep two moments in every picture, one in the even lines and one in the odd ones. On a screen of today everything that moves then has comb lines at its edges. The player looks at the pictures themselves, not only at the file's mark, and does what fits.
Television: every half picture becomes a whole one, 50 or 60 a second, as it was filmed.
Film: a film shown on television had its pictures torn over several frames; they are put together again, 24 or 25 a second, and nothing is lost.
An ordinary video is not touched. For one video you can choose by hand: right-click, Deinterlacing, or the key D.";
const HELP_SMOOTH: &str = "A 24 fps film on a 60 to 165 Hz screen judders in slow pans: each film frame is held for an uneven number of screen refreshes. Smooth motion makes no new frames. It shows every frame for the same time and blends only the refresh where two frames meet, so pans run evenly without the video look. It runs on the graphics card in our own path and never touches the sound: bit-perfect stays bit-perfect. While the Vision Engine runs, Smooth motion is what it falls back to.";
const HELP_AHVE: &str = "The Audiophile Heaven Vision Engine (AHVE) makes new frames: it follows the motion between two of the video's frames (DIS optical flow on the graphics card) and draws the frames in between with an occlusion-aware warp, so pans run as smoothly as your screen allows. Where it cannot follow the motion (a cut, a big jump in animation) it blends or holds instead of guessing. If the graphics card cannot keep up (another job on it, a very large video), it first drops to a lighter flow and then glides to Smooth motion's even blend, and the information card says why. That happens whether Smooth motion's own switch is on or off: the switch counts only while the Vision Engine is off, and the engine falls back to the blend, not to judder. (With \"Draw less when the graphics card can't keep up\" on, a card too slow even for the blend shows each frame as the file has it.) For videos above 60 fps, Smooth motion's blend runs in its place. It never touches the sound. The four settings below are yours to tune for your screen and your eyes.";
const HELP_INTERP_SMOOTH: &str = "Full shows all of the in-between motion: the smoothest picture, and the strongest video look. Medium and Light keep each new frame closer to the nearest real one, so some of the film's own rhythm stays, like the judder settings on a TV.";
const HELP_INTERP_EVERY: &str = "Every refresh makes a new frame for each refresh of your screen: the video's own frames, and in between the ones the engine makes. Every second is lighter for weaker graphics cards: the screen still runs at its full rate, and each new frame is shown twice.";
const HELP_BLEND_CHANGE: &str = "How long the last song's sound runs into the new one's when you change songs: the one goes down while the other comes up, at equal power, so nothing pops. It begins when the new song is heard, about a tenth of a second after you press; the picture changes at once. Off hands over as fast as it can without a click. A second player opens the new file beside the first; when the video memory has no room for two, or with the volume on your DAC (bit-perfect), files change one after the other.";
const HELP_BLEND_END: &str = "How long a song's end runs into the next one's beginning. The next song starts that long before the end, with its picture: on a video, that much of the last picture is not seen. Off plays every file to its very end, and then opens the next. A short file blends a quarter of itself at most.";
const HELP_INTERP_CUTS: &str = "At a cut the old shot stays until the new one is due, so edits keep their exact timing. Careful also treats big, uncertain jumps as cuts: fewer warped frames, a little more judder in fast action. Bold follows more of the motion and risks more warping. Normal is the tested middle.";
const HELP_INTERP_ANIME: &str = "Drawn animation moves in drawings, often two or three frames apart, with sharp lines and flat colour, and a warped drawing shows bent lines. Strict moves only what follows the camera (a pan, a zoom, a shake over a painted background) and shows every character and effect on the nearest real drawing: pans glide, lines stay as drawn. Balanced also moves the characters wherever the engine is sure of their motion and keeps the rest on its nearest drawing: much smoother, with a few more slips; it suits 3D animation and clean drawings best. For live action leave it off: there the engine follows every motion.";
const HELP_INTERP_UNSURE: &str = "Where the engine cannot follow the motion (a big jump in animation, objects crossing), it does not guess. Blend mixes the two real frames: soft, never warped. Hold shows the nearest real frame: sharp, with a small step.";
const HELP_VIS: &str = "A song with no video and no cover would show black. The visualizer draws the music in its place: where each sound stands between your speakers, how loud each side is, the whole song as a record. It follows what you hear to the same refresh, and comes to rest when you pause. It reads the file a second time, quietly and a little ahead (with ffmpeg), so the sound itself is never touched: bit-perfect stays bit-perfect. The Picture button, the right-click menu and C pick another while it shows.";
const HELP_VIS_KIND: &str = "Soundstage Bars: each sound stands where it comes from, bass in front, treble at the back. Soundstage Spectrum: every pitch a string, lifted where you hear it. VU Pair: how loud left and right are, on two needles, with a lamp for overs. Silk: bass to treble as flowing cloth. Turntable: the song as a record, its loudness in the grooves, the needle where you are. Each keeps its own settings.";

const HELP_VIS_COVERS: &str = "Most music has its cover art. Cover shows it in the picture's place; Visualizer shows the visualizer chosen below instead, on every song with a cover, until you pick Cover again here. While the player is open, the right-click menu's Visualizer and C choose it too, for the songs that follow as well: C goes from the cover through the five and back to the cover. The next start opens as chosen here. Videos never show a visualizer.";

/// A visualizer setting's row id ("vis-3-7": visualizer 3, setting 7),
/// made once and kept (rows carry static ids).
fn vis_row_id(kind: usize, j: usize) -> &'static str {
    thread_local! {
        static IDS: RefCell<std::collections::HashMap<(usize, usize), &'static str>> = RefCell::new(Default::default());
    }
    IDS.with(|m| *m.borrow_mut().entry((kind, j)).or_insert_with(|| Box::leak(format!("vis-{kind}-{j}").into_boxed_str())))
}

/// About's review rows (the cached feed's first five).
const REVIEW_IDS: [&str; 5] = ["about-review-0", "about-review-1", "about-review-2", "about-review-3", "about-review-4"];

/// The News switch's hint (true about what any visit shows, never contradicting
/// the help or About).
fn news_hint(host: &str) -> String {
    format!(
        "Once a day at most: the newest reviews and their photos from {host}, sometimes an announcement. \
         Like any website visit, the site sees your internet address; nothing else is sent. Off: no connection for news."
    )
}

/// Its "?" help: the why first, then the details.
fn news_help(host: &str) -> String {
    format!(
        "{}\n\nThe start screen shows the newest reviews from {host}: photo, title, kind and date; a click opens the review in your browser. \
         To keep the list current, the player downloads one small file at most once a day, only while the start screen shows, never in the way of a playing video. \
         Photos load only when they are on screen and are kept on this computer, 20 MB at most. \
         It is a plain download, like opening a web page: the site, and Cloudflare, which delivers it, see your internet address and the time, as with any website visit; nothing else is sent. \
         No cookies, no ID, no account, nothing about your files or what you watch. \
         The same file can carry an announcement, such as a new version of the player, shown once. \
         Off: the player makes no connection for news, and the start screen shows only your files.",
        crate::news_view::WHY
    )
}

const HELP_VOLUME_PATH: &str = "In the player, the player sets the level: the gain is a 64-bit multiply (no steps, no added noise), and the peak guard catches a peak only when the gain would push it past full scale. On your DAC sends the samples untouched and in exclusive mode, so the level is set on your DAC, which is fed the bit-perfect signal. Pick it for hi-fi gear with its own volume control; in the player for everything else.";

fn entries(a: &App, hw_ids: &mut Vec<&'static str>) -> Vec<Entry> {
    let s = &a.settings;
    let mut out: Vec<Entry> = Vec::new();
    let mut e = |id: &'static str, page: usize, group: &'static str, row: SetRow| out.push(Entry { id, page, group, row });

    // ---------------------------------------------------------- Playback
    let resume = RESUME_MODES.iter().position(|m| *m == s.resume_mode).unwrap_or(0);
    let resume_hint = match s.resume_mode {
        ResumeMode::Off => "Every file starts from the beginning",
        ResumeMode::LongOnly => "Long videos start again where you stopped; shorter ones from the beginning",
        ResumeMode::Always => "Every file starts again where you stopped",
    };
    e("resume", PLAYBACK, "Resume", choice("Resume where you stopped", resume_hint, HELP_RESUME, &["Off", "Long videos only", "Always"], resume));
    e(
        "resume-min",
        PLAYBACK,
        "Resume",
        SetRow {
            enabled: s.resume_mode == ResumeMode::LongOnly,
            ..slider(
                "Long means at least",
                "Counted on the whole video's length",
                "With long videos only, a video at least this long starts again where you stopped and a shorter one from the beginning. 20 minutes keeps music videos and clips out and lets films and episodes resume.",
                s.resume_min_minutes,
                1.0,
                120.0,
                1.0,
                1.0,
                " min",
            )
        },
    );
    e("forget", PLAYBACK, "Resume", button("Forget all positions", "Every file starts from the beginning next time", "Forgets where every file was stopped. Nothing else changes; each file simply starts at 0:00 next time.", "Forget all"));
    e(
        "exact-seek",
        PLAYBACK,
        "Seeking",
        switch(
            "Exact seeking on the seek bar",
            "Clicks and drags land on the exact frame; a little slower",
            "On: a click or a drag on the seek bar lands on the exact frame you picked. Off: on the nearest keyframe, quicker but up to a few seconds away. The arrow keys always jump to a keyframe so the picture moves at once; , and . step one exact frame.",
            s.exact_seek,
        ),
    );
    // the arrows' own rule: a step always lands on the nearest keyframe;
    // searchable as skip, jump, arrow
    e(
        "seek-step",
        PLAYBACK,
        "Seeking",
        slider(
            "Arrow key step",
            "How far ← and → skip; each jump lands on a keyframe",
            "How far the left and right arrow keys jump back or forward. So that the picture moves at once, a jump lands on the nearest keyframe, which can be a few seconds from the exact step.",
            s.seek_step,
            1.0,
            60.0,
            1.0,
            1.0,
            " s",
        ),
    );
    e(
        "seek-step-small",
        PLAYBACK,
        "Seeking",
        slider(
            "Shift + arrow step",
            "A shorter skip with Shift held; it jumps to a keyframe too",
            "How far Shift with the left or right arrow key jumps. Like the arrow key step it lands on the nearest keyframe; for one exact frame use , and .",
            s.seek_step_small,
            1.0,
            30.0,
            1.0,
            1.0,
            " s",
        ),
    );
    let pv = "Seek-Bar Previews";
    e(
        "thumbs",
        PLAYBACK,
        pv,
        switch(
            "Show a thumbnail when hovering the seek bar",
            "",
            "A small picture of that moment appears above the seek bar while the pointer rests on it.",
            s.thumbs,
        ),
    );
    e("thumb-width", PLAYBACK, pv, slider("Size", "", "The width of the preview picture above the seek bar.", s.thumb_width as f64, 160.0, 560.0, 10.0, 1.0, " px"));
    e("thumb-delay", PLAYBACK, pv, slider("Delay before it appears", "", "How long the pointer rests on the seek bar before the preview shows. At 0 ms it shows at once.", s.thumb_delay_ms as f64, 0.0, 600.0, 10.0, 1.0, " ms"));
    e(
        "thumb-exact",
        PLAYBACK,
        pv,
        switch(
            "Exact frame",
            "Slower; the nearest keyframe is usually close enough",
            "On: the preview shows the exact frame under the pointer, which takes longer to find. Off: the nearest keyframe, usually a moment away and shown at once.",
            s.thumb_exact,
        ),
    );
    let scaler = THUMB_SCALERS.iter().position(|x| *x == s.thumb_scaler).unwrap_or(0);
    e("thumb-scaler", PLAYBACK, pv, choice("Scaler", "", "How the small preview is scaled. A big picture is always shrunk with a filter as wide as the step, in linear light, so thin lines stay whole (Bilinear shrinks with Hermite). Bilinear is the fastest; the others are sharper and cost a little more.", &["Bilinear", "Lanczos", "EWA Lanczos sharp"], scaler));
    e(
        "thumb-clarity",
        PLAYBACK,
        pv,
        switch(
            "Clarity on thumbnails",
            "",
            "The preview gets the picture choice too (Detail or Crisp), which costs a little graphics power each time it changes.",
            s.thumb_clarity,
        ),
    );
    e("thumb-time", PLAYBACK, pv, switch("Show the time", "", "The time under the preview picture.", s.thumb_show_time));
    e("thumb-chapter", PLAYBACK, pv, switch("Show the chapter name", "", "The chapter's name under the preview, when the file has chapters.", s.thumb_show_chapter));

    // ---------------------------------------------------------- Controls
    let bt = "Bar, Title And Information";
    e(
        "pin",
        CONTROLS,
        bt,
        switch(
            "Pin the controls",
            "The control bar stays visible",
            "Off (the default) lets the bar fade when the pointer rests or moves away, so nothing covers the picture. On keeps the bar in view; the title and the information card still come and go on their own.",
            s.pin_controls,
        ),
    );
    e(
        "info-card",
        CONTROLS,
        bt,
        choice(
            "Information card",
            "Top right: the video, picture, motion, sound and render lines",
            "In its corner (the default), the card shows when the pointer comes near the top right corner and leaves a moment after the pointer moves away. Pinned keeps it in view; its pin icon does the same. Off never shows it. The title at the top left shows on its own, near its corner and for a moment when a new file starts.",
            &["Off", "In its corner", "Pinned"],
            INFO_CARDS.iter().position(|c| *c == s.info_card).unwrap_or(1),
        ),
    );
    e(
        "seek-wave",
        CONTROLS,
        bt,
        switch(
            "A song's waveform as its seek line",
            "Songs only; videos keep the plain line",
            "The seek line of a song shows how loud it is from start to end, gold as far as you have heard. Read once as the song starts, quietly; the plain line where a song can't be read.",
            s.seek_wave,
        ),
    );
    e(
        "ui-mode",
        CONTROLS,
        bt,
        choice(
            "Interface size",
            "It also follows the window",
            "At the computer is for half a metre to a metre away, Movie watching for the couch, two to three metres away: about twice as large where the window has the room, and the playlist takes the whole column. The bar, menus and lists always grow with the window, and text stays readable in a small one (a very small window has one size). Custom takes the size below.",
            &["At the computer", "Movie watching", "Custom"],
            crate::settings::UI_SIZES.iter().position(|m| *m == s.ui_mode).unwrap_or(0),
        ),
    );
    let own = s.ui_mode == crate::settings::UiSize::Custom;
    e(
        "ui-size",
        CONTROLS,
        bt,
        SetRow {
            enabled: own,
            ..slider("Your own size", if own { "At the computer is 85 %, Movie watching 175 %" } else { "With Custom" }, "", s.ui_scale() as f64, 0.6, 2.0, 0.05, 100.0, " %")
        },
    );
    let mv = "Motion";
    e(
        "motion-feel",
        CONTROLS,
        mv,
        choice(
            "How buttons and menus move",
            "When the pointer comes onto them and goes",
            "Website is the motion of audiophile-heaven.com: a button lights up in 0.3 seconds and goes back in 0.45, a menu glides in and rises a little. Quick does the same in less than half the time. Custom takes the three times below. What a click does starts at once either way.",
            &["Website", "Quick", "Custom"],
            crate::settings::MOTION_FEELS.iter().position(|m| *m == s.motion_feel).unwrap_or(0),
        ),
    );
    let (custom, t) = (s.motion_feel == crate::settings::MotionFeel::Custom, s.motion_times());
    for (id, label, v) in [("motion-light", "A button lights up in", t.light), ("motion-back", "And goes back in", t.back), ("motion-menu", "A menu opens in", t.menu)] {
        e(
            id,
            CONTROLS,
            mv,
            SetRow { enabled: custom, ..slider(label, if custom { "" } else { "Yours with Custom" }, "", v as f64, 0.05, 0.8, 0.05, 1000.0, " ms") },
        );
    }
    let sh = "Showing And Hiding";
    e(
        "bottom-zone",
        CONTROLS,
        sh,
        slider("Bottom zone that wakes the control bar", "Share of the window height", "How close to the bottom of the window the pointer has to come to bring the control bar back.", s.bottom_zone as f64, 0.05, 0.6, 0.01, 100.0, " %"),
    );
    e("idle", CONTROLS, sh, slider("Hide controls after", "", "How long the bar stays while the pointer rests near it. The title, the information card and the playlist stay while the pointer is on them or where they appear, and leave a moment after it goes; out of the window, at once.", s.idle_seconds as f64, 0.5, 5.0, 0.1, 1.0, " s"));
    e("hide-cursor", CONTROLS, sh, switch("Hide the pointer with the controls", "", "The pointer disappears with the controls and comes back as soon as you move it.", s.hide_cursor));
    e(
        "click-pause",
        CONTROLS,
        "Clicks On The Video",
        switch(
            "A click on the video pauses",
            "A double-click still goes fullscreen; drag the video to move the window",
            "One click on the picture pauses or plays. Off, a click does nothing, which helps on a touch pad.",
            s.click_action == ClickAction::Pause,
        ),
    );

    // ---------------------------------------------------------- Picture
    let ds = "Detail And Smoothness";
    let names: Vec<&str> = ClarityPreset::ALL.iter().map(|p| p.short_label()).collect();
    e(
        "picture",
        PICTURE,
        ds,
        choice("Picture choice", "Stays for every file and the next start until you change it", HELP_PICTURE, &names, a.clarity.index().max(0) as usize),
    );
    e(
        "strength",
        PICTURE,
        ds,
        SetRow {
            enabled: a.clarity.has_strength(),
            ..slider(
                "Strength",
                "For Detail and Crisp; each keeps its own",
                "How much of the restored picture is mixed with the plain one. 50 % keeps faces and skies natural; 100 % shows everything the restore can do and can look drawn on some videos.",
                a.strength as f64,
                0.0,
                1.0,
                0.01,
                100.0,
                " %",
            )
        },
    );
    // motion: two kinds of smoothing, each with its own on/off. Smooth motion
    // (no new frames) here; the Vision Engine (new frames) has its own card
    // with its switch in the header
    let hz = if a.display_hz > 1.0 { a.display_hz } else { 60.0 };
    e(
        "smooth",
        PICTURE,
        ds,
        SetRow {
            enabled: !s.interp,
            ..switch(
                "Smooth motion",
                if s.interp {
                    "The Vision Engine's fallback while it runs"
                } else {
                    "Even frame times, the refresh between two frames blended; no new frames"
                },
                HELP_SMOOTH,
                s.smooth_motion,
            )
        },
    );
    e(
        "deband",
        PICTURE,
        ds,
        switch(
            "Deband",
            "Smooths stepped gradients in skies and dark scenes",
            "Compressed video turns smooth gradients into visible steps. Deband finds those steps and smooths them with a little grain, before any other processing.",
            s.deband,
        ),
    );
    e(
        "comb-lines",
        PICTURE,
        ds,
        switch(
            "Deinterlacing",
            "Finds interlaced videos by itself and takes the comb lines out",
            HELP_COMB,
            s.comb_lines,
        ),
    );
    let (says, can) = a.screen_profile.hint(s.screen_profile);
    e(
        "screen-profile",
        PICTURE,
        ds,
        SetRow {
            enabled: can,
            ..switch(
                "Use the screen's colour profile",
                &says,
                "A colour profile (ICC) says how this very screen shows colours: measured with a colorimeter, or from the maker. With it the video's colours are corrected for the screen; the picture's brightness stays as it is. The buttons and menus are not corrected. The player asks the system for the profile of the screen the window is on, and asks again when it moves to another. Where the desktop already corrects every window (KDE and other newer Wayland desktops, Windows with HDR or automatic colour management), the player leaves the colours alone: corrected twice, they would be wrong again.",
                s.screen_profile,
            )
        },
    );
    e(
        "draw-less",
        PICTURE,
        ds,
        switch(
            "Draw less when the graphics card can't keep up",
            "Off: always the picture you chose",
            "For a weak card. The picture first loses the restoring shaders of Detail and Crisp, then gets the simplest scaling, and motion turns itself off, one step at a time and only as far as it helps. The information card says so, and all of it is tried again after a calm minute. Off, nothing changes by itself; the player only tells you once.",
            s.draw_less,
        ),
    );
    // the engine's own card, its settings greyed in place while it is off
    let mo = crate::brand::ENGINE_NAME;
    let on = s.interp;
    let off_hint = "Only with the Vision Engine on";
    // its on/off sits in the card's header
    e(
        "ahve",
        PICTURE,
        mo,
        SetRow {
            header: true,
            ..switch(crate::brand::ENGINE_SHORT, "New frames between the video's own (AHVE: DIS optical flow, occlusion-aware warp)", HELP_AHVE, s.interp)
        },
    );
    e(
        "interp-smooth",
        PICTURE,
        mo,
        SetRow {
            enabled: on,
            ..choice(
                "Smoothness",
                if on { "How much of the in-between motion you see" } else { off_hint },
                HELP_INTERP_SMOOTH,
                &["Full", "Medium", "Light"],
                s.interp_smoothness.min(2) as usize,
            )
        },
    );
    // the screen's own numbers, one decimal like the information card
    let fps_n = |v: f64| format!("{v:.1}");
    let every_opts = [format!("Every refresh ({} fps)", fps_n(hz)), format!("Every second ({} fps)", fps_n(hz / 2.0))];
    let every_hint = "Frames a second on this screen, the video's own included".to_string();
    e(
        "interp-every",
        PICTURE,
        mo,
        SetRow {
            enabled: on,
            ..choice(
                "Frame rate",
                if on { &every_hint } else { off_hint },
                HELP_INTERP_EVERY,
                &[every_opts[0].as_str(), every_opts[1].as_str()],
                (s.interp_every.clamp(1, 2) - 1) as usize,
            )
        },
    );
    e(
        "interp-cuts",
        PICTURE,
        mo,
        SetRow {
            enabled: on,
            ..choice(
                "Cut detection",
                if on { "When to stop following the motion" } else { off_hint },
                HELP_INTERP_CUTS,
                &["Careful", "Normal", "Bold"],
                s.interp_cuts.min(2) as usize,
            )
        },
    );
    e(
        "interp-unsure",
        PICTURE,
        mo,
        SetRow {
            // anime mode shows what does not follow the camera on its
            // nearest real drawing: this choice has nothing to decide then
            enabled: on && !s.interp_anime,
            ..choice(
                "When a frame is unsure",
                if !on {
                    off_hint
                } else if s.interp_anime && s.interp_anime_move {
                    "Balanced softens what it cannot follow"
                } else if s.interp_anime {
                    "Strict shows the nearest real drawing"
                } else {
                    "What replaces a frame the engine cannot follow"
                },
                HELP_INTERP_UNSURE,
                &["Blend", "Hold"],
                s.interp_hold as usize,
            )
        },
    );
    e(
        "interp-anime",
        PICTURE,
        mo,
        SetRow {
            enabled: on,
            ..choice(
                "Anime mode",
                if !on {
                    off_hint
                } else if !s.interp_anime {
                    "For drawn animation: Balanced moves more, Strict holds more"
                } else if s.interp_anime_move {
                    "Characters move where the engine is sure; the rest as drawn"
                } else {
                    "Only pans and zooms glide; drawings stay as drawn"
                },
                HELP_INTERP_ANIME,
                &["Off", "Balanced", "Strict"],
                if !s.interp_anime { 0 } else if s.interp_anime_move { 1 } else { 2 },
            )
        },
    );
    // hardware decoding: the choices that exist on this system (Windows
    // ones on Windows, VA-API on Linux), greyed with the reason
    let mut choices = crate::hwdec::choices();
    for c in choices.iter_mut() {
        if let Some(why) = a.interop_notes.get(c.id).filter(|_| c.unavailable.is_empty()) {
            c.unavailable = why.clone();
        }
    }
    choices.retain(|c| !c.unavailable.ends_with(" only"));
    hw_ids.clear();
    hw_ids.extend(choices.iter().map(|c| c.id));
    // the name alone; whose it is stands in the help
    let short = |c: &crate::hwdec::Choice| match c.id {
        "auto" => "Auto",
        "nvdec" => "NVDEC",
        "vaapi" => "VA-API",
        "vulkan" => "Vulkan Video",
        "d3d11va" => "D3D11VA",
        "dxva2" => "DXVA2",
        "no" => "Off",
        _ => c.label,
    };
    let mut hint = String::from("Auto suits almost everyone");
    if a.current.is_some() {
        let h = &a.engine.state().video.hwdec;
        if h.is_empty() || h == "no" {
            hint.push_str("; now using the processor");
        } else {
            hint.push_str(&format!("; now using {}", h.to_uppercase().replace("-COPY", " (copy)")));
        }
    }
    hint.push('.');
    for c in choices.iter().filter(|c| !c.unavailable.is_empty()) {
        let mut why = c.unavailable.clone();
        if let Some(f) = why.get(..1) {
            if why.get(1..2).is_some_and(|x| x.chars().all(|ch| ch.is_lowercase())) {
                why = f.to_lowercase() + &why[1..];
            }
        }
        hint.push_str(&format!(" {} is greyed out: {why}.", short(c)));
    }
    // one sentence without a full stop, like every hint; several with them
    let hint = if hint.matches(". ").count() == 0 { hint.trim_end_matches('.').to_string() } else { hint };
    let hw_labels: Vec<&str> = choices.iter().map(short).collect();
    let hw_index = choices.iter().position(|c| c.id == s.hwdec).unwrap_or(0);
    e(
        "hwdec",
        PICTURE,
        "Decoding",
        SetRow {
            disabled: ModelRc::new(VecModel::from(choices.iter().map(|c| !c.unavailable.is_empty()).collect::<Vec<_>>())),
            ..choice(
                "Hardware decoding",
                &hint,
                "The graphics card decodes the video, which keeps the processor free and the fans quiet. Auto picks the right decoder for your card and falls back to the processor when a file needs it. The information at the top right shows the decoder in use and why a fallback happened. A change applies to the next file.",
                &hw_labels,
                hw_index,
            )
        },
    );
    let shots = "Screenshots And Clips";
    e(
        "shot-clarity",
        PICTURE,
        shots,
        switch(
            "With the picture choice",
            "What you see, as PNG; off saves the original frame",
            "Off saves the frame as it is in the file, at its own size. On saves the picture as the player draws it: the picture choice, deband and scaling to your window, without the controls. Handy to compare choices.",
            s.screenshot_clarity,
        ),
    );
    let fmt = SHOT_FORMATS.iter().position(|f| *f == s.screenshot_format).unwrap_or(0);
    e(
        "shot-format",
        PICTURE,
        shots,
        choice(
            "Format of original frames",
            "",
            "PNG is lossless; JPG and WebP are smaller. Screenshots with the picture choice are always PNG.",
            &["PNG", "JPG", "WebP"],
            fmt,
        ),
    );
    e(
        "shot-dir",
        PICTURE,
        shots,
        field("Folder", "", "Where screenshots go (S). The folder is created when needed. Empty uses the one shown.", &s.screenshot_dir, &tilde(&a.screenshot_dir()), true),
    );
    e(
        "shot-template",
        PICTURE,
        shots,
        field(
            "File name",
            "%F file name · %wH %wM %wS time · %n number",
            "The name pattern for original frames (mpv's screenshot-template). Screenshots with the picture choice are named after the file, the time and the choice.",
            &s.screenshot_template,
            "%F %wH.%wM.%wS",
            false,
        ),
    );
    e(
        "series-count",
        PICTURE,
        shots,
        slider(
            "Screenshots in a series",
            "Shift + S: spread evenly over the loop, or the whole video",
            "The original frames, in a folder with the video's name inside the screenshots' folder. With a loop set (A), they are spread over the loop; without one, over the whole video. What you watch plays on.",
            s.series_count as f64,
            2.0,
            60.0,
            1.0,
            1.0,
            "",
        ),
    );
    e(
        "clip-dir",
        PICTURE,
        shots,
        field(
            "Folder for clips",
            "",
            "Where a loop saved as a clip goes (More, Loop a part, Save it as a clip). It is copied, not encoded again, so nothing is lost; always a new file, never over another. Empty uses the one shown.",
            &s.clip_dir,
            &tilde(&a.clip_dir()),
            true,
        ),
    );
    // the visualizers: on/off, which, and the chosen one's every setting (the
    // panel's More page, the same values)
    {
        use crate::vis::params::{self as vp, KINDS};
        let g = "Visualizers";
        e("vis-on", PICTURE, g, switch("Visualizer", "For music with no video and no cover", HELP_VIS, s.vis.on));
        e(
            "vis-covers",
            PICTURE,
            g,
            SetRow { enabled: s.vis.on, ..choice("Music with a cover shows", "", HELP_VIS_COVERS, &["Cover", "Visualizer"], s.vis.covers_always as usize) },
        );
        let names: Vec<&str> = KINDS.iter().map(|k| k.short).collect();
        e("vis-kind", PICTURE, g, SetRow { enabled: s.vis.on, ..choice("Which one", KINDS[a.vis_active].hint, HELP_VIS_KIND, &names, a.vis_active) });
        let (k, v) = (&KINDS[a.vis_active], &a.vis_values[a.vis_active]);
        for (j, p) in k.params.iter().enumerate() {
            if !vp::shown(p, v) {
                continue;
            }
            let row = if p.options.is_empty() {
                let n = ((p.max - p.min) / p.step).round() as usize;
                let names: Vec<String> = (0..=n).map(|i| vp::format(p, p.min + i as f64 * p.step)).collect();
                let at = ((v.get(p.id) - p.min) / p.step).round().max(0.0) as usize;
                stops(p.label, "", p.help, &names, at.min(n))
            } else {
                choice(p.label, "", p.help, p.options, (v.get(p.id) - p.min).round().max(0.0) as usize)
            };
            e(vis_row_id(a.vis_active, j), PICTURE, g, SetRow { enabled: s.vis.on, ..row });
        }
        e(
            "vis-reset",
            PICTURE,
            g,
            SetRow { enabled: s.vis.on && *v != vp::Values::defaults(k), ..button("Reset to defaults", "", "Every setting of this visualizer back to its default.", "Reset") },
        );
    }

    // ---------------------------------------------------------- Sound
    e(
        "volume-path",
        SOUND,
        "Volume",
        choice(
            "Where the volume is set",
            "In the player (exact 64-bit) or on your DAC (bit-perfect)",
            HELP_VOLUME_PATH,
            &["In the player", "On your DAC"],
            s.bit_perfect as usize,
        ),
    );
    e(
        "volume-boost",
        SOUND,
        "Volume",
        switch(
            "Allow volume above 100 %",
            "Off: 100 % is the top, the file's own level (0 dB, nothing added)",
            "At 100 % the player adds nothing: the sound is the file's own level (0 dB). On: the volume can go higher, up to the highest volume below, for quiet films and old rips; a loud track then needs the peak guard.",
            s.volume_boost,
        ),
    );
    if s.volume_boost {
        e(
            "volume-max",
            SOUND,
            "Volume",
            slider(
                "Highest volume",
                "Above 100 % the peak guard keeps the loudest peaks from distorting",
                "Above 100 % the player raises the level (150 % is +10.6 dB). Quiet films and old rips gain from it. A loud track has no room left, so the peak guard then shaves its peaks: still no harsh clipping, but no longer untouched. The Sound panel says when that happens. At exactly 100 % the player adds no gain: the sound leaves it at the file's own level. The volume slider has a notch there: a drag near 100 lands on it, keys and the wheel never step over it, and a double-click on the slider or its value returns to it.",
                s.volume_max,
                100.0,
                150.0,
                1.0,
                1.0,
                " %",
            ),
        );
    }
    e(
        "volume-step",
        SOUND,
        "Volume",
        slider(
            "Volume step",
            "Per wheel notch or arrow key",
            "How much one notch of the mouse wheel or one press of ↑ ↓ changes the volume. Shift + arrow moves a quarter of it.",
            s.volume_step,
            0.5,
            10.0,
            0.5,
            1.0,
            " %",
        ),
    );
    e(
        "receiver",
        SOUND,
        "Receiver",
        choice(
            "Dolby and DTS to a receiver as they are",
            "For a receiver or soundbar that decodes them itself: how is it connected?",
            "The film's sound leaves the player undecoded, and the receiver does the rest; its level is then set there. Optical sends Dolby Digital and DTS, a TV's ARC also Dolby Digital Plus, HDMI straight to the receiver also TrueHD and DTS-HD. Everything else, and an output that does not take it, gets the decoded sound as ever. While you mute or change the speed the player decodes too.",
            &["Off", "Optical", "TV (ARC)", "HDMI"],
            crate::receiver::RECEIVERS.iter().position(|r| *r == s.receiver).unwrap_or(0),
        ),
    );
    for (id, end, label, hint, help, secs) in [
        (
            "blend-change",
            false,
            "Blend when you change songs",
            "A crossfade on Next, Previous and a click in the playlist, so nothing pops",
            HELP_BLEND_CHANGE,
            s.blend_change,
        ),
        (
            "blend-end",
            true,
            "Blend when a song ends",
            "A crossfade into the next song, so nothing pops. On a video it cuts that much of the last picture; Off plays to the very end",
            HELP_BLEND_END,
            s.blend_end,
        ),
    ] {
        let hint = if s.bit_perfect {
            "Not with the volume on your DAC: bit-perfect sound has the output to itself, so a crossfade cannot overlap and a change may pop"
        } else {
            hint
        };
        let row = stops(label, hint, help, &blend_names(end), crate::settings::blend_stop(end, secs));
        e(id, SOUND, "Changing Songs", SetRow { enabled: !s.bit_perfect, ..row });
    }
    e(
        "audio-lang",
        SOUND,
        "Language",
        field(
            "Preferred audio language",
            "Codes such as jpn,eng; empty = the file's own choice",
            "When a file has several audio tracks, the first language in this list that the file has is played. Use two or three letter codes separated by commas, such as jpn,eng or de,en.",
            &s.audio_lang,
            "jpn,eng",
            false,
        ),
    );

    // ---------------------------------------------------------- Subtitles
    let fs = "Files And Size";
    e(
        "auto-subs",
        SUBTITLES,
        fs,
        switch(
            "Load matching subtitles",
            "From the video's folder and its subs or subtitles folders",
            "Subtitle files whose name starts like the video's are loaded automatically, also from subfolders named subs or subtitles. Drop any .srt, .ass or .sup file onto the window to add it.",
            s.auto_load_subs,
        ),
    );
    e(
        "sub-scale",
        SUBTITLES,
        fs,
        slider(
            "Size",
            "Plain-text subtitles use the house style; styled .ass files keep theirs",
            "One size control is all most people need. Plain-text subtitles are set in Manrope Bold; Japanese in Noto Sans CJK when it is installed.",
            s.sub_scale,
            0.6,
            1.8,
            0.05,
            100.0,
            " %",
        ),
    );
    let style = crate::subs::STYLES.iter().position(|(n, _)| *n == s.sub_style).unwrap_or(0);
    e(
        "sub-style",
        SUBTITLES,
        fs,
        choice(
            "Style",
            "Also in the subtitles button's panel",
            "Shadow: a soft dark halo around the letters. Outline: a thin dark outline. Box: a dark box behind the lines, the easiest to read on busy pictures. Styled .ass files keep their own look.",
            &crate::subs::STYLES.map(|(_, l)| l),
            style,
        ),
    );

    let lg = "Languages";
    e(
        "sub-langs",
        SUBTITLES,
        lg,
        field(
            "Languages you read",
            "Codes such as en,ro, the best first; empty = the file's own choice",
            "A file whose sound is in another language starts with the full subtitles in the first of these that it has. A subtitle file beside the video, whose language is not said, always comes first. You can still change it with J or the subtitles button.",
            &s.sub_langs,
            "en,ro",
            false,
        ),
    );
    e(
        "sub-known",
        SUBTITLES,
        lg,
        SetRow {
            enabled: !s.sub_langs.trim().is_empty(),
            ..choice(
                "When the sound is in one of them",
                "A dub, or a film in your own language",
                "Signs and songs: only the track that translates what is written in the picture and sung, when the file has one; else none. None: no subtitles. All: the full ones, as with foreign sound.",
                &["Signs and songs", "None", "All"],
                crate::sublang::KNOWN.iter().position(|k| *k == s.sub_known).unwrap_or(0),
            )
        },
    );

    // ---------------------------------------------------------- Playlist
    let next = "What Plays Next";
    e(
        "folder-playlist",
        PLAYLIST,
        next,
        switch(
            "A file's folder becomes the playlist",
            "",
            "Opening one file lists every video in its folder, so next and previous (and the mouse's back and forward buttons) walk the folder.",
            s.folder_playlist,
        ),
    );
    e("auto-next", PLAYLIST, next, switch("Play the next file at the end", "", "When a file ends, the next one in the playlist starts. Off, the player stops at the end of each file.", s.auto_next));
    e(
        "repeat",
        PLAYLIST,
        next,
        switch(
            "Repeat the playlist",
            "After the last file, start again from the first",
            "With repeat on, the list never ends: the last file is followed by the first (in shuffle, by a new shuffle). Also in the control bar and on the playlist's top bar.",
            s.repeat_playlist,
        ),
    );
    e(
        "prefetch",
        PLAYLIST,
        next,
        switch(
            "Keep the next files ready",
            "Reads the start of the next and previous file in advance",
            "The start of the files you are likely to open next is read into the system's file cache (up to about 96 MB, which the system frees first when memory is needed). Switching is quicker from hard disks, USB drives and network shares.",
            s.prefetch,
        ),
    );
    e(
        "list-pictures",
        PLAYLIST,
        "Playlist Panel",
        switch(
            "Pictures in the list",
            "Also a button at the top of the list",
            "A frame of each video, or a song's cover. They come from the pictures your file manager already keeps; one that is missing is made when its row is first in view, and kept with the others.",
            s.list_pictures,
        ),
    );
    e(
        "playlist-mode",
        PLAYLIST,
        "Playlist Panel",
        choice(
            "Show the playlist",
            "Its button is in the control bar, left of Picture; L does the same",
            "Always: it stays on the picture. At the edge: it comes when the pointer is near the right edge, below the information card, and leaves with it. With its button: only when you open it. Closed with its X, L or the button, it stays away until you open it or choose here again; its pin, switched off, lets it come and go with the pointer. Drag a row to change the order.",
            &["Always", "At the edge", "With its button"],
            PLAYLIST_MODES.iter().position(|m| *m == s.playlist_mode).unwrap_or(1),
        ),
    );
    e(
        "playlist-zone",
        PLAYLIST,
        "Playlist Panel",
        slider("Right zone that brings the playlist", "Share of the window width", "How close to the right edge of the window the pointer has to come, below the information card, to bring the playlist in.", s.playlist_zone as f64, 0.03, 0.4, 0.01, 100.0, " %"),
    );

    // ---------------------------------------------------------- Keys And Mouse
    // read from input.rs (on_key and the mouse handlers); an editor comes later
    let pb = "Playback";
    let step = trim_num(s.seek_step);
    let small = trim_num(s.seek_step_small);
    e("key-play", KEYS, pb, value("Play or pause", "", "Space"));
    e("key-seek", KEYS, pb, value("Seek back or forward", &format!("By the arrow key step ({step} s); with Shift, {small} s"), "←  →"));
    e(
        "key-seek-steps",
        KEYS,
        pb,
        button("Arrow key steps", "How far each skip or jump goes, in Playback", "", "Change steps"),
    );
    e("key-prev", KEYS, pb, value("Previous file", "", "Page Up  ·  P  ·  <"));
    e("key-next", KEYS, pb, value("Next file", "", "Page Down  ·  N  ·  >"));
    e("key-chapter", KEYS, pb, value("Previous or next chapter", "In a file that has them", "Shift + Page Up  /  Page Down"));
    e("key-part", KEYS, pb, value("Loop a part", "Once where it starts, once where it ends, once to stop", "A"));
    e("key-home", KEYS, pb, value("Start over", "And forget the saved position", "Home"));
    e("key-frame", KEYS, pb, value("One frame back or forward", "", ",  ."));
    e("key-speed", KEYS, pb, value("Slower or faster", "10 % a press", "[  ]"));
    e("key-speed-reset", KEYS, pb, value("Normal speed", "", "Backspace"));
    let snd = "Sound";
    let vstep = trim_num(s.volume_step);
    e("key-volume", KEYS, snd, value("Volume up or down", &format!("By the volume step ({vstep} %); with Shift, a quarter of it"), "↑  ↓"));
    e("key-mute", KEYS, snd, value("Mute", "", "M"));
    e("key-audio", KEYS, snd, value("Next audio track", "", "#"));
    e("key-dac", KEYS, snd, value("Volume on your DAC or in the player", "", "B"));
    let ps = "Picture And Subtitles";
    e("key-picture", KEYS, ps, value("Next picture choice", "", "C"));
    e("key-subs", KEYS, ps, value("Next subtitle track", "", "J"));
    e("key-shot", KEYS, ps, value("Screenshot", "", "S"));
    e("key-series", KEYS, ps, value("Screenshot series", "Over the loop, or the whole video", "Shift + S"));
    let wf = "Window And Files";
    e("key-full", KEYS, wf, value("Fullscreen", "", "F  ·  Enter"));
    e("key-esc", KEYS, wf, value("Close a menu or leave fullscreen", "", "Esc"));
    e("key-playlist", KEYS, wf, value("Show or hide the playlist", "", "L"));
    e("key-find", KEYS, wf, value("Search the playlist", "Enter plays the first match, ↑ ↓ choose another", "Ctrl + F"));
    e("key-info", KEYS, wf, value("Show the information card", "Unless it is off in Controls", "I"));
    e("key-top", KEYS, wf, value("Always on top", "", "Shift + T"));
    e("key-menu", KEYS, wf, value("Open the menu", "", "Menu"));
    e("key-open", KEYS, wf, value("Open a file", "", "Ctrl + O"));
    e("key-paste", KEYS, wf, value("Play a copied file or folder", "", "Ctrl + V"));
    e("key-settings", KEYS, wf, value("Settings", "", "Ctrl + ,"));
    e("key-quit", KEYS, wf, value("Quit", "", "Q  ·  Ctrl + Q  ·  Ctrl + W"));
    let ms = "Mouse";
    e("mouse-wheel", KEYS, ms, value("Mouse wheel", "Over the video, one volume step a notch", "Volume"));
    let click = if s.click_action == ClickAction::Pause { "Play or pause" } else { "Nothing" };
    e("mouse-click", KEYS, ms, value("Click on the video", "Set in Controls", click));
    e("mouse-double", KEYS, ms, value("Double-click on the video", "", "Fullscreen"));
    e("mouse-drag", KEYS, ms, value("Drag the video", "", "Move the window"));
    e("mouse-right", KEYS, ms, value("Right-click", "", "Menu"));
    e("mouse-nav", KEYS, ms, value("Back and forward buttons", "", "Previous and next file"));
    e("mouse-time", KEYS, ms, value("Click the time", "", "Elapsed or remaining"));
    e("mouse-edge", KEYS, ms, value("Near the right edge", "", if s.playlist_mode == PlaylistMode::Edge { "Playlist" } else { "Nothing" }));

    // ---------------------------------------------------------- Window And Files
    e(
        "single-instance",
        WINDOW,
        "Files",
        switch(
            "One window",
            "Opening a file from the file manager plays it in the running player",
            "On: files opened from the file manager or a terminal go to the window that is already open. Off: each one opens its own window.",
            s.single_instance,
        ),
    );
    // a video opened by a double-click brings the player back on top (raise.rs)
    e(
        "raise-on-open",
        WINDOW,
        "Files",
        switch(
            "Bring the player to the front when a file is opened",
            "Opening a file from the file manager brings this window on top",
            "On: a file opened from the file manager brings the player to the front, with the permission the file manager gives with your double-click. Started from a terminal there is no such permission: KDE highlights the player in the task bar instead (some launchers give none either). Off: the new file plays wherever the window is, also behind other windows. With One window off, every file opens its own new window.",
            s.raise_on_open,
        ),
    );
    e("recent-max", WINDOW, "Files", slider("Recent files", "How many to remember (0 = none)", "The files the start screen and More, Recent offer again. At 0 nothing is remembered.", s.recent_max as f64, 0.0, 50.0, 1.0, 1.0, ""));
    // the start screen's other half. Only in a build that has the feed's
    // address: without one the player never fetches news, so no switch, hint or
    // why may describe it
    let news_here = crate::news::source().is_some();
    let ss = "Start Screen";
    let host = a.news_host();
    if news_here {
        e("news", WINDOW, ss, switch("News from Audiophile Heaven", &news_hint(&host), &news_help(&host), s.news));
        if s.news {
            e("news-checked", WINDOW, ss, value("Last checked", "", &a.news_last_checked()));
        }
    } else {
        // findable, and true about why nothing shows
        e(
            "news-later",
            WINDOW,
            ss,
            value(
                "News from Audiophile Heaven",
                "New reviews will show on the start screen once the website publishes its news feed. Until then the player makes no connection for news.",
                "Not yet",
            ),
        );
    }
    e(
        "remember-size",
        WINDOW,
        "Window",
        switch("Remember the window size", "And the position on X11; on Wayland the desktop places windows (KDE: window rules can pin one)", "The window opens at the size it had when you closed it.", s.remember_size),
    );
    e(
        "on-top",
        WINDOW,
        "Window",
        switch("Always on top", "On Wayland the desktop decides; KDE: right-click the title bar, more actions, keep above", "The player stays above other windows. Shift + T switches it from the keyboard.", s.always_on_top),
    );
    let theme = THEMES.iter().position(|t| *t == s.theme).unwrap_or(0);
    e("theme", WINDOW, "Look", choice("Theme", "Light changes this window; the player stays dark", "Light or dark for this settings window, or the same as the system. The player itself stays dark in every theme, so nothing bright sits over a film.", &["Follow the system", "Dark", "Light"], theme));

    // ---------------------------------------------------------- About
    let app = crate::brand::NAME;
    e("about-version", ABOUT, app, value("Version", "", env!("CARGO_PKG_VERSION")));
    e("about-licence", ABOUT, app, value("Licence", "Free software; the source comes with every copy", "GNU GPL, version 3"));
    e("about-engine", ABOUT, app, value("Video engine", "", "libmpv"));
    // the site, the why, the cached reviews and the announcement's links
    // (addresses only from brand.rs or the feed); opening About fetches nothing
    let ah = "Audiophile Heaven";
    let site = crate::news::parse_url(crate::brand::WEBSITE).map(|(o, _)| o.label()).unwrap_or_default();
    e("about-site", ABOUT, ah, SetRow { link: true, ..button("Website", "Reviews, buying guides and the Hall Of Fame", "", &site) });
    if news_here {
        e("about-why", ABOUT, ah, value("Why news from Audiophile Heaven", crate::news_view::WHY, ""));
    }
    let (reviews, ann) = a.news_about();
    for (id, it) in REVIEW_IDS.iter().zip(reviews.iter()) {
        e(id, ABOUT, ah, SetRow { link: true, ..button(&it.title, &it.meta(), "", "Read review") });
    }
    if let Some(an) = ann {
        let second = an.links.get(1).map(|l| l.label.clone()).unwrap_or_default();
        e(
            "about-eh",
            ABOUT,
            ah,
            SetRow { link: true, text2: second.into(), ..button(&an.title, &an.text, "", &an.links[0].label) },
        );
    }
    let kept = "Where Things Are Kept";
    e("about-settings", ABOUT, kept, value("Settings", "", &tilde(&crate::settings::Settings::path())));
    e("about-store", ABOUT, kept, value("Positions and recent files", "", &tilde(&crate::settings::Store::path())));
    e("about-cache", ABOUT, kept, value("Thumbnails and shader cache", "", &tilde(&crate::settings::cache_dir())));
    if news_here {
        e("about-news", ABOUT, kept, value("News and its photos", "20 MB at most", &tilde(&crate::news::cache_dir())));
    }
    out
}

// ------------------------------------------------------------ edits

enum Edit {
    Bool(bool),
    Float(f32),
    Index(i32),
    Text(String),
    Press,
    /// A row's second button (the announcement's second link).
    Press2,
}

/// The length at a blend slider's stop.
fn stop_secs(end: bool, at: f64) -> f64 {
    let all = crate::settings::blend_stops(end);
    all[(at.round().max(0.0) as usize).min(all.len() - 1)]
}

/// Apply one row's edit to the settings and the player.
fn apply(a: &mut App, ui: &PlayerWindow, w: &SettingsWindow, id: &str, hw_ids: &[&'static str], edit: Edit) {
    let old = a.settings.clone();
    let (b, f, i, t) = match &edit {
        Edit::Bool(b) => (*b, 0.0, 0, ""),
        Edit::Float(f) => (false, *f as f64, 0, ""),
        Edit::Index(i) => (false, 0.0, (*i).max(0) as usize, ""),
        Edit::Text(t) => (false, 0.0, 0, t.as_str()),
        Edit::Press | Edit::Press2 => (false, 0.0, 0, ""),
    };
    trace(&format!("settings: {id}"));
    {
        let s = &mut a.settings;
        match id {
            "resume" => {
                s.resume_mode = RESUME_MODES[i.min(2)];
                s.resume = s.resume_mode != ResumeMode::Off;
            }
            "resume-min" => s.resume_min_minutes = f.round().clamp(1.0, 120.0),
            "exact-seek" => s.exact_seek = b,
            "seek-step" => s.seek_step = f.round().clamp(1.0, 60.0),
            "seek-step-small" => s.seek_step_small = f.round().clamp(1.0, 30.0),
            "thumbs" => s.thumbs = b,
            "thumb-width" => s.thumb_width = (f.round() as u32).clamp(160, 560),
            "thumb-delay" => s.thumb_delay_ms = (f.round() as u32).min(600),
            "thumb-exact" => s.thumb_exact = b,
            "thumb-scaler" => s.thumb_scaler = THUMB_SCALERS[i.min(2)].into(),
            "thumb-clarity" => s.thumb_clarity = b,
            "thumb-time" => s.thumb_show_time = b,
            "thumb-chapter" => s.thumb_show_chapter = b,
            "seek-wave" => s.seek_wave = b,
            "pin" => s.pin_controls = b,
            "motion-feel" => s.motion_feel = crate::settings::MOTION_FEELS[i.min(2)],
            "motion-light" => s.motion_light = (f * 100.0).round() as f32 / 100.0,
            "motion-back" => s.motion_back = (f * 100.0).round() as f32 / 100.0,
            "motion-menu" => s.motion_menu = (f * 100.0).round() as f32 / 100.0,
            "ui-mode" => s.ui_mode = crate::settings::UI_SIZES[i.min(2)],
            "ui-size" => s.ui_size = ((f * 20.0).round() / 20.0).clamp(0.6, 2.0) as f32,
            "playlist-zone" => s.playlist_zone = ((f * 100.0).round() / 100.0).clamp(0.03, 0.4) as f32,
            "bottom-zone" => s.bottom_zone = ((f * 100.0).round() / 100.0).clamp(0.05, 0.6) as f32,
            "info-card" => s.info_card = INFO_CARDS[i.min(2)],
            "idle" => s.idle_seconds = ((f * 10.0).round() / 10.0).clamp(0.5, 5.0) as f32,
            "hide-cursor" => s.hide_cursor = b,
            "click-pause" => s.click_action = if b { ClickAction::Pause } else { ClickAction::Nothing },
            "smooth" => s.smooth_motion = b,
            "ahve" => s.interp = b,
            "interp-smooth" => s.interp_smoothness = i.min(2) as u8,
            "interp-every" => s.interp_every = (i.min(1) + 1) as u8,
            "interp-cuts" => s.interp_cuts = i.min(2) as u8,
            "interp-unsure" => s.interp_hold = i == 1,
            "interp-anime" => {
                s.interp_anime = i >= 1;
                s.interp_anime_move = i == 1;
            }
            "deband" => s.deband = b,
            "comb-lines" => s.comb_lines = b,
            "draw-less" => s.draw_less = b,
            "screen-profile" => s.screen_profile = b,
            "hwdec" => s.hwdec = hw_ids.get(i).copied().unwrap_or(crate::hwdec::IDS[0]).into(),
            "shot-clarity" => s.screenshot_clarity = b,
            "shot-format" => s.screenshot_format = SHOT_FORMATS[i.min(2)].into(),
            "shot-dir" => s.screenshot_dir = t.trim().to_string(),
            "clip-dir" => s.clip_dir = t.trim().to_string(),
            "shot-template" => {
                s.screenshot_template = if t.trim().is_empty() { "%F %wH.%wM.%wS".into() } else { t.trim().replace('/', "-") }
            }
            "volume-path" => s.bit_perfect = i == 1,
            "receiver" => s.receiver = crate::receiver::RECEIVERS[i.min(3)],
            "volume-max" => s.volume_max = f.round().clamp(100.0, 150.0),
            "volume-boost" => s.volume_boost = b,
            "volume-step" => s.volume_step = ((f * 2.0).round() / 2.0).clamp(0.5, 10.0),
            "audio-lang" => s.audio_lang = t.trim().to_lowercase(),
            "sub-langs" => s.sub_langs = t.trim().to_lowercase(),
            "sub-known" => s.sub_known = crate::sublang::KNOWN[i.min(2)],
            "auto-subs" => s.auto_load_subs = b,
            "sub-scale" => s.sub_scale = ((f * 20.0).round() / 20.0).clamp(0.6, 1.8),
            "sub-style" => s.sub_style = crate::subs::STYLES.get(i).unwrap_or(&crate::subs::STYLES[0]).0.into(),
            "folder-playlist" => s.folder_playlist = b,
            "auto-next" => s.auto_next = b,
            "blend-change" => s.blend_change = stop_secs(false, f),
            "blend-end" => s.blend_end = stop_secs(true, f),
            "repeat" => s.repeat_playlist = b,
            "prefetch" => s.prefetch = b,
            "list-pictures" => s.list_pictures = b,
            "playlist-mode" => s.playlist_mode = PLAYLIST_MODES[i.min(2)],
            "single-instance" => s.single_instance = b,
            "raise-on-open" => s.raise_on_open = b,
            "recent-max" => s.recent_max = f.round().clamp(0.0, 50.0) as usize,
            "series-count" => s.series_count = f.round().clamp(2.0, 60.0) as u32,
            "news" => s.news = b,
            "remember-size" => s.remember_size = b,
            "on-top" => s.always_on_top = b,
            "theme" => s.theme = THEMES[i.min(2)],
            _ => {}
        }
    }
    // the visualizers: their own paths (the panel and this window are one)
    match id {
        "vis-on" => {
            a.vis_set_on(b);
            a.save_settings();
            return;
        }
        "vis-kind" => {
            a.vis_pick(ui, i);
            return;
        }
        "vis-covers" => {
            a.vis_set_covers(ui, i == 1);
            return;
        }
        "vis-reset" => {
            a.vis_reset(ui);
            return;
        }
        r if r.starts_with("vis-") => {
            let mut it = r[4..].split('-').filter_map(|x| x.parse::<usize>().ok());
            if let (Some(k), Some(j)) = (it.next(), it.next())
                && k == a.vis_active
                && let Some(p) = crate::vis::params::KINDS[k].params.get(j)
            {
                let x = if p.options.is_empty() { p.min + f * p.step } else { p.min + i as f64 };
                a.vis_set_value(ui, p.id, x, true);
            }
            return;
        }
        _ => {}
    }
    // the picture choice and its strength are the bar's sticky choice:
    // their own paths, so the bar and this window stay one
    match id {
        "picture" => {
            a.set_clarity(ui, ClarityPreset::from_index(i as i32));
            return;
        }
        "playlist-mode" => {
            a.set_playlist_mode(a.settings.playlist_mode);
            return;
        }
        "strength" => {
            if a.clarity.has_strength() {
                a.set_strength(ui, (f as f32 * 100.0).round() / 100.0, true);
            }
            return;
        }
        // About's links open in the browser at the click
        "about-site" => {
            crate::news::open_site();
            return;
        }
        "about-eh" => {
            a.news_open_about_link(if matches!(edit, Edit::Press2) { 1 } else { 0 });
            return;
        }
        r if r.starts_with("about-review-") => {
            if let Ok(n) = r["about-review-".len()..].parse::<usize>() {
                a.news_open_about_review(n);
            }
            return;
        }
        // the Keys page's link to the steps (they are hard to find otherwise):
        // Playback, where Seeking is, out of any search
        "key-seek-steps" => {
            if let Some(w) = a.settings_win.as_ref().map(|w| w.as_weak()) {
                slint::Timer::single_shot(Duration::ZERO, move || {
                    let Some(w) = w.upgrade() else { return };
                    if !w.get_query().is_empty() {
                        w.set_query("".into());
                        w.invoke_search_edited("".into());
                    }
                    w.invoke_nav_clicked(PLAYBACK as i32);
                });
            }
            return;
        }
        "forget" => {
            a.store.forget_positions();
            a.store.save_if_dirty();
            // the playlist's saved-position marks follow
            a.playlist_marks_changed(ui);
            a.show_toast(ui, "Every file starts from the beginning".into());
            return;
        }
        _ => {}
    }
    let new = a.settings.clone();
    if new.bit_perfect != old.bit_perfect {
        a.set_audio_path_from_settings(ui);
        w.set_bit_perfect(new.bit_perfect);
    }
    if new.motion_times() != old.motion_times() {
        a.tell_motion(ui.global::<Tok>());
        if let Some(w) = a.settings_win.as_ref() {
            a.tell_motion(w.global::<Tok>());
        }
    }
    if new.list_pictures != old.list_pictures {
        a.list_pictures_changed(ui);
    }
    if new.receiver != old.receiver {
        a.receiver_changed();
    }
    if new.volume_cap() != old.volume_cap() {
        let _ = a.engine.expert_option("volume-max", &format!("{}", new.volume_cap()));
        let v = a.settings.volume.min(new.volume_cap());
        a.set_volume_target(ui, v);
    }
    if new.hwdec != old.hwdec {
        let deblock = a.deblock_on;
        let _ = a.engine.expert_option("hwdec", &crate::hwdec::mpv_value(&new.hwdec, deblock));
    }
    a.engine.set_blend(new.blend_change);
    if new.audio_lang != old.audio_lang {
        let _ = a.engine.expert_option("alang", &new.audio_lang);
    }
    if (new.sub_scale - old.sub_scale).abs() > 1e-6 {
        a.redraw_paused_subs();
        a.engine.set_sub_scale(new.sub_scale);
    }
    if new.sub_style != old.sub_style {
        a.apply_sub_style(&new.sub_style);
    }
    if new.auto_load_subs != old.auto_load_subs {
        let _ = a.engine.expert_option("sub-auto", if new.auto_load_subs { "fuzzy" } else { "no" });
    }
    if let Some(t) = a.thumbs.as_mut() {
        t.set_exact(new.thumb_exact);
        t.set_scaler(&new.thumb_scaler);
    }
    if new.thumb_clarity != old.thumb_clarity || new.deband != old.deband {
        a.apply_clarity();
    }
    if new.comb_lines != old.comb_lines {
        a.comb_again();
    }
    // Interpolated chosen, even again: another try after a fall-back (the
    // menu does the same)
    if id == "ahve" && new.interp {
        if let Some(l) = a.live.as_mut() {
            l.rearm();
        }
        if a.live_error != crate::slowcard::TOO_OLD {
            a.live_error.clear();
        }
    }
    if id == "smooth" && new.smooth_motion {
        if let Some(l) = a.live.as_mut() {
            l.rearm();
        }
    }
    if new.smooth_motion != old.smooth_motion
        || new.interp != old.interp
        || new.interp_smoothness != old.interp_smoothness
        || new.interp_every != old.interp_every
        || new.interp_cuts != old.interp_cuts
        || new.interp_hold != old.interp_hold
        || new.interp_anime != old.interp_anime
        || new.interp_anime_move != old.interp_anime_move
        || new.draw_less != old.draw_less
    {
        a.apply_smooth_motion();
    }
    // the playlist's saved-position marks follow the resume mode
    if new.resume_mode != old.resume_mode || new.resume_min_minutes != old.resume_min_minutes {
        a.playlist_marks_changed(ui);
    }
    // News off stops every request at once and ramps the spot out; on
    // brings the cached list back the same way
    if new.news != old.news {
        a.news_set_enabled(ui);
    }
    ui.set_on_top(new.always_on_top);
    a.apply_theme();
    a.save_settings();
    // (seen at once, also on a paused picture)
    ui.window().request_redraw();
}

// ------------------------------------------------------------ search

/// The query's words, lower case.
fn terms(q: &str) -> Vec<Vec<char>> {
    q.split_whitespace().map(|t| t.chars().flat_map(char::to_lowercase).collect::<Vec<_>>()).filter(|t| !t.is_empty()).collect()
}

fn lower(c: char) -> char {
    c.to_lowercase().next().unwrap_or(c)
}

/// Every place (char ranges, merged) where one of the terms occurs.
fn hits(text: &str, terms: &[Vec<char>]) -> Vec<(usize, usize)> {
    let chars: Vec<char> = text.chars().map(lower).collect();
    let mut out: Vec<(usize, usize)> = Vec::new();
    for t in terms {
        if t.len() > chars.len() {
            continue;
        }
        for start in 0..=chars.len() - t.len() {
            if chars[start..start + t.len()] == t[..] {
                out.push((start, start + t.len()));
            }
        }
    }
    out.sort();
    let mut merged: Vec<(usize, usize)> = Vec::new();
    for (a, b) in out {
        match merged.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => merged.push((a, b)),
        }
    }
    merged
}

fn contains(text: &str, term: &[char]) -> bool {
    let chars: Vec<char> = text.chars().map(lower).collect();
    term.len() <= chars.len() && chars.windows(term.len()).any(|w| w == term)
}

fn escape_md(out: &mut String, chars: &[char]) {
    for &c in chars {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(c);
    }
}

/// The text with each hit underlined (and drawn in `ink` when given), inside
/// the word, with no added space; `bold` for labels, options and keys.
fn marked(text: &str, ranges: &[(usize, usize)], bold: bool, ink: Option<&str>) -> StyledText {
    let chars: Vec<char> = text.chars().collect();
    if chars.is_empty() {
        return StyledText::default();
    }
    let mut md = String::new();
    if bold {
        md.push_str("**");
    }
    let mut pos = 0;
    for &(a, b) in ranges {
        escape_md(&mut md, &chars[pos..a]);
        md.push_str("<u>");
        if let Some(c) = ink {
            md.push_str(&format!("<font color=\"{c}\">"));
        }
        escape_md(&mut md, &chars[a..b]);
        if ink.is_some() {
            md.push_str("</font>");
        }
        md.push_str("</u>");
        pos = b;
    }
    escape_md(&mut md, &chars[pos..]);
    if bold {
        md.push_str("**");
    }
    StyledText::from_markdown(&md).unwrap_or_else(|e| {
        trace(&format!("settings: markdown {md:?}: {e}"));
        StyledText::from_plain_text(text)
    })
}

/// Rows matching every word, by page: (page, [(row index, marks)]).
fn search(entries: &[Entry], rows: &[SetRow], q: &str, ink: &str) -> Vec<(usize, Vec<(usize, SetMarks)>)> {
    let ts = terms(q);
    let mut out: Vec<(usize, Vec<(usize, SetMarks)>)> = Vec::new();
    if ts.is_empty() {
        return out;
    }
    for (page, _) in PAGES.iter().enumerate() {
        let mut found = Vec::new();
        for (i, (en, r)) in entries.iter().zip(rows.iter()).enumerate().filter(|(_, (en, _))| en.page == page) {
            let options: Vec<SharedString> = r.options.iter().collect();
            let all_found = ts.iter().all(|t| {
                contains(&r.label, t)
                    || contains(&r.hint, t)
                    || (r.kind == VALUE && contains(&r.text, t))
                    || (r.kind == CHOICE && options.iter().any(|o| contains(o, t)))
                    || contains(en.group, t)
                    || contains(PAGES[page].0, t)
            });
            if !all_found {
                continue;
            }
            let m = SetMarks {
                label: marked(&r.label, &hits(&r.label, &ts), true, None),
                hint: marked(&r.hint, &hits(&r.hint, &ts), false, Some(ink)),
                text: if r.kind == VALUE { marked(&r.text, &hits(&r.text, &ts), true, None) } else { StyledText::default() },
                options: ModelRc::new(VecModel::from(options.iter().map(|o| marked(o, &hits(o, &ts), true, None)).collect::<Vec<_>>())),
            };
            found.push((i, m));
        }
        if !found.is_empty() {
            out.push((page, found));
        }
    }
    out
}

// ------------------------------------------------------------ the view

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// Fill the side list, the heading and the groups for the current state.
/// `reset`: a new page (groups dissolve in, scroll to the top, help closed);
/// otherwise the groups are updated in place.
fn show(w: &SettingsWindow, v: &mut View, dark: bool, reset: bool) {
    let rows: Vec<SetRow> = v.rows.iter().collect();
    let mut groups: Vec<SetGroup> = Vec::new();
    let mut nav: Vec<SetNav> = Vec::new();
    let mut gold = -1;
    let q = v.query.trim().to_string();
    if q.is_empty() {
        v.filter = None;
        v.nav_pages = (0..PAGES.len()).map(Some).collect();
        for (t, icon) in PAGES {
            nav.push(SetNav { title: t.into(), icon, count: "".into() });
        }
        w.set_nav_current(v.page as i32);
        w.set_page_title(PAGES[v.page].0.into());
        let on_page: Vec<usize> = (0..v.entries.len()).filter(|&i| v.entries[i].page == v.page).collect();
        let sub = match v.page {
            KEYS => {
                let mouse = on_page.iter().filter(|&&i| v.entries[i].group == "Mouse").count();
                let keys = on_page.iter().filter(|&&i| rows[i].kind == VALUE).count().saturating_sub(mouse);
                format!("{} and {}", plural(keys, "key", "keys"), plural(mouse, "mouse action", "mouse actions"))
            }
            ABOUT => format!("Version {}", env!("CARGO_PKG_VERSION")),
            _ => format!("{}, applied at once", plural(on_page.iter().filter(|&&i| rows[i].kind != VALUE).count(), "setting", "settings")),
        };
        w.set_page_sub(sub.into());
        let mut by_group: Vec<(&'static str, Vec<i32>, i32)> = Vec::new();
        for &i in &on_page {
            let g = v.entries[i].group;
            // a header switch belongs to its card's header, not its rows
            let header = rows[i].header;
            match by_group.last_mut() {
                Some((t, list, h)) if *t == g => {
                    if header {
                        *h = i as i32;
                    } else {
                        list.push(i as i32)
                    }
                }
                _ => by_group.push((g, if header { vec![] } else { vec![i as i32] }, if header { i as i32 } else { -1 })),
            }
            if gold < 0 && rows[i].kind == CHOICE {
                gold = i as i32;
            }
        }
        for (t, list, header) in by_group {
            groups.push(SetGroup { title: t.into(), rows: ModelRc::new(VecModel::from(list)), marks: ModelRc::default(), header });
        }
    } else {
        let ink = if dark { "#f2f3f5" } else { "#14161a" };
        let found = search(&v.entries, &rows, &q, ink);
        let total: usize = found.iter().map(|(_, f)| f.len()).sum();
        v.nav_pages = std::iter::once(None).chain(found.iter().map(|(p, _)| Some(*p))).collect();
        nav.push(SetNav { title: "Results".into(), icon: SEARCH_ICON, count: total.to_string().into() });
        for (p, f) in &found {
            nav.push(SetNav { title: PAGES[*p].0.into(), icon: PAGES[*p].1, count: f.len().to_string().into() });
        }
        if v.filter.is_some_and(|p| !found.iter().any(|(fp, _)| *fp == p)) {
            v.filter = None;
        }
        w.set_nav_current(v.filter.and_then(|p| v.nav_pages.iter().position(|x| *x == Some(p))).unwrap_or(0) as i32);
        w.set_page_title(format!("Results For “{q}”").into());
        let only_settings = found.iter().all(|(_, f)| f.iter().all(|(i, _)| rows[*i].kind != VALUE));
        let sub = if total == 0 {
            "Nothing matches; try another word".to_string()
        } else {
            format!(
                "{} on {}",
                if only_settings { plural(total, "setting", "settings") } else { plural(total, "result", "results") },
                plural(found.len(), "page", "pages")
            )
        };
        w.set_page_sub(sub.into());
        for (p, f) in found.into_iter().filter(|(p, _)| v.filter.is_none_or(|x| x == *p)) {
            for (i, _) in &f {
                if gold < 0 && rows[*i].kind == CHOICE {
                    gold = *i as i32;
                }
            }
            let (idx, marks): (Vec<i32>, Vec<SetMarks>) = f.into_iter().map(|(i, m)| (i as i32, m)).unzip();
            groups.push(SetGroup {
                title: PAGES[p].0.into(),
                rows: ModelRc::new(VecModel::from(idx)),
                marks: ModelRc::new(VecModel::from(marks)),
                header: -1,
            });
        }
    }
    // the side list keeps its entries; new ones dissolve in
    sync(&v.nav, nav);
    w.set_gold_row(gold);
    if reset {
        w.set_help_row(-1);
        w.set_scroll_y(0.0);
        v.groups.set_vec(groups);
    } else {
        // in place: cards stay (no dissolve while typing a search)
        sync(&v.groups, groups);
    }
}

/// Bring a model to `items` in place: changed rows are set, the rest added
/// or removed, so the instances that stay never pop or fade again.
fn sync<T: Clone + PartialEq + 'static>(m: &VecModel<T>, items: Vec<T>) {
    for (i, it) in items.iter().enumerate() {
        if i < m.row_count() {
            if m.row_data(i).as_ref() != Some(it) {
                m.set_row_data(i, it.clone());
            }
        } else {
            m.push(it.clone());
        }
    }
    while m.row_count() > items.len() {
        m.remove(m.row_count() - 1);
    }
}

fn same_strings(a: &ModelRc<SharedString>, b: &ModelRc<SharedString>) -> bool {
    a.row_count() == b.row_count() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

fn same_bools(a: &ModelRc<bool>, b: &ModelRc<bool>) -> bool {
    a.row_count() == b.row_count() && a.iter().zip(b.iter()).all(|(x, y)| x == y)
}

/// Rebuild every row from the settings; only changed rows are touched (a
/// choice keeps its option list, so its segments stay and dissolve).
fn refresh(app: &App, w: &SettingsWindow, v: &mut View) {
    let mut hw = Vec::new();
    let fresh = entries(app, &mut hw);
    v.hw_ids = hw;
    if fresh.len() != v.rows.row_count() {
        v.rows.set_vec(fresh.iter().map(|e| e.row.clone()).collect::<Vec<_>>());
    } else {
        for (i, en) in fresh.iter().enumerate() {
            let old = v.rows.row_data(i).unwrap_or_default();
            let mut row = en.row.clone();
            if same_strings(&old.options, &row.options) {
                row.options = old.options.clone();
            }
            if same_bools(&old.disabled, &row.disabled) {
                row.disabled = old.disabled.clone();
            }
            if old != row {
                v.rows.set_row_data(i, row);
            }
        }
    }
    let regroup = fresh.len() != v.entries.len();
    // a row that comes or goes (News's "Last checked", About's reviews)
    // moves the indices: an open help stays with its own row
    let help_id = usize::try_from(w.get_help_row()).ok().and_then(|h| v.entries.get(h)).map(|e| e.id);
    v.entries = fresh;
    if regroup {
        let h = help_id.and_then(|id| v.entries.iter().position(|e| e.id == id)).map(|i| i as i32).unwrap_or(-1);
        w.set_help_row(h);
    }
    // search marks follow the texts; a different row count moves indices
    if regroup || !v.query.trim().is_empty() {
        show(w, v, app.is_dark(), false);
    }
}

/// Something the rows show changed outside the window (a news check
/// landed): re-read them if the window is open.
pub fn refresh_open(a: &App) {
    let Some(w) = a.settings_win.as_ref().map(|w| w.clone_strong()) else { return };
    if !w.window().is_visible() {
        return;
    }
    let Some(view) = VIEW.with(|x| x.borrow().clone()) else { return };
    let Ok(mut v) = view.try_borrow_mut() else { return };
    refresh(a, &w, &mut v);
}

/// The menu's Audiophile Heaven › News: Settings opens on the page that
/// holds News, where it is easily found.
pub fn start_on_news() {
    LAST_PAGE.with(|p| p.set(WINDOW));
}

/// Settings opens on the Vision Engine's card (the Picture panel's link).
pub fn start_on_engine() {
    LAST_PAGE.with(|p| p.set(PICTURE));
    TO_ENGINE.with(|t| t.set(true));
}

/// Bring the Vision Engine's card into view, when that was asked for.
fn go_to_engine(w: &SettingsWindow) {
    if !TO_ENGINE.with(|t| t.take()) {
        return;
    }
    if !w.get_query().is_empty() {
        w.set_query("".into());
        w.invoke_search_edited("".into());
    }
    w.invoke_nav_clicked(PICTURE as i32);
    w.set_goto_row(-1);
    let w = w.as_weak();
    // once the page is laid out
    slint::Timer::single_shot(Duration::from_millis(30), move || {
        let Some(w) = w.upgrade() else { return };
        let rows = w.get_rows();
        let row = (0..rows.row_count()).find(|&i| rows.row_data(i).is_some_and(|r| r.header && r.label == crate::brand::ENGINE_SHORT));
        trace(&format!("settings: to the Vision Engine's card, row {row:?}"));
        w.set_goto_row(row.map_or(-1, |i| i as i32));
    });
}

pub fn open_settings(app: &Rc<RefCell<App>>, ui: &PlayerWindow) {
    // an open window comes to the front; a closed one is rebuilt
    let existing = app.borrow().settings_win.as_ref().map(|w| (w.clone_strong(), w.window().is_visible()));
    if let Some((w, visible)) = existing {
        if visible {
            trace("settings: already open, raise");
            let _ = w.show();
            go_to_engine(&w);
            return;
        }
        trace("settings: rebuild a closed window");
        drop(w);
        app.borrow_mut().settings_win = None;
    }
    let Ok(w) = SettingsWindow::new() else {
        trace("settings: window creation failed");
        return;
    };
    let view = Rc::new(RefCell::new(View { page: LAST_PAGE.with(|p| p.get()), ..Default::default() }));
    {
        let a = app.borrow();
        let mut v = view.borrow_mut();
        w.set_dark(a.is_dark());
        w.global::<Tok>().set_app_name(crate::brand::NAME.into());
        w.global::<Tok>().set_light(a.theme.value);
        a.tell_motion(w.global::<Tok>());
        w.set_clarity_default(a.clarity.index());
        w.set_clarity_strength(a.strength);
        w.set_bit_perfect(a.settings.bit_perfect);
        let mut hw = Vec::new();
        v.entries = entries(&a, &mut hw);
        v.hw_ids = hw;
        v.rows = Rc::new(VecModel::from(v.entries.iter().map(|e| e.row.clone()).collect::<Vec<_>>()));
        v.groups = Rc::new(VecModel::default());
        v.nav = Rc::new(VecModel::default());
        w.set_rows(ModelRc::from(v.rows.clone()));
        w.set_groups(ModelRc::from(v.groups.clone()));
        w.set_nav(ModelRc::from(v.nav.clone()));
        show(&w, &mut v, a.is_dark(), true);
    }
    VIEW.with(|x| *x.borrow_mut() = Some(view.clone()));

    // the side list
    {
        let (app2, view2, ww) = (app.clone(), view.clone(), w.as_weak());
        w.on_nav_clicked(move |i| {
            let Some(w) = ww.upgrade() else { return };
            let dark = app2.borrow().is_dark();
            let mut v = view2.borrow_mut();
            let Some(&target) = v.nav_pages.get(i.max(0) as usize) else { return };
            if v.query.trim().is_empty() {
                let Some(p) = target else { return };
                if p == v.page {
                    return;
                }
                v.page = p;
                LAST_PAGE.with(|x| x.set(p));
            } else {
                if v.filter == target {
                    return;
                }
                v.filter = target;
            }
            show(&w, &mut v, dark, true);
        });
    }
    // search
    {
        let (app2, view2, ww) = (app.clone(), view.clone(), w.as_weak());
        w.on_search_edited(move |text| {
            let Some(w) = ww.upgrade() else { return };
            let dark = app2.borrow().is_dark();
            let mut v = view2.borrow_mut();
            let was = !v.query.trim().is_empty();
            v.query = text.to_string();
            let now = !v.query.trim().is_empty();
            v.filter = None;
            // entering or leaving search is a new view; typing updates it
            show(&w, &mut v, dark, was != now);
            if was == now {
                w.set_scroll_y(0.0);
            }
        });
    }
    // row edits: settings first, then every row re-read from them
    fn run(app: &Rc<RefCell<App>>, view: &Rc<RefCell<View>>, w: &SettingsWindow, ui: &PlayerWindow, idx: i32, edit: Edit) {
        let (id, hw) = {
            let v = view.borrow();
            let Some(en) = v.entries.get(idx.max(0) as usize) else { return };
            (en.id, v.hw_ids.clone())
        };
        {
            let mut a = app.borrow_mut();
            apply(&mut a, ui, w, id, &hw, edit);
        }
        let a = app.borrow();
        refresh(&a, w, &mut view.borrow_mut());
    }
    macro_rules! on_row {
        ($on:ident, |$i:ident $(, $arg:ident)*| $edit:expr) => {{
            let (app2, view2, ww, uiw) = (app.clone(), view.clone(), w.as_weak(), ui.as_weak());
            w.$on(move |$i $(, $arg)*| {
                let (Some(w), Some(ui)) = (ww.upgrade(), uiw.upgrade()) else { return };
                run(&app2, &view2, &w, &ui, $i, $edit);
            });
        }};
    }
    on_row!(on_row_toggled, |i, b| Edit::Bool(b));
    on_row!(on_row_slid, |i, f| Edit::Float(f));
    on_row!(on_row_picked, |i, c| Edit::Index(c));
    on_row!(on_row_typed, |i, t| Edit::Text(t.to_string()));
    on_row!(on_row_pressed, |i| Edit::Press);
    on_row!(on_row_pressed2, |i| Edit::Press2);
    // the bar changed the picture choice, its strength or the volume path:
    // re-read the rows once the player has let go of its state
    {
        let (app2, view2, ww) = (app.clone(), view.clone(), w.as_weak());
        w.on_external_changed(move || {
            let (app3, view3, ww2) = (app2.clone(), view2.clone(), ww.clone());
            slint::Timer::single_shot(Duration::ZERO, move || {
                let Some(w) = ww2.upgrade() else { return };
                let Ok(a) = app3.try_borrow() else { return };
                let Ok(mut v) = view3.try_borrow_mut() else { return };
                refresh(&a, &w, &mut v);
            });
        });
    }
    // where the window thread is while this window draws (stall.rs)
    let _ = w.window().set_rendering_notifier(|state, _| match state {
        slint::RenderingState::BeforeRendering => crate::stall::step(crate::stall::Step::SettingsDraw),
        slint::RenderingState::AfterRendering => crate::stall::step(crate::stall::Step::SettingsPresent),
        _ => {}
    });
    // closing hides the window; the next open builds a new one
    w.window().on_close_requested(|| {
        trace("settings: closed");
        slint::CloseRequestResponse::HideWindow
    });
    // 1600 x 940, smaller on a smaller screen (Slint would open it at the
    // layout's narrower preferred width)
    let (mut width, mut height) = (1600.0f32, 940.0f32);
    let screen = crate::app::screen(ui);
    if let Some(((sw, sh), _)) = screen {
        width = width.min(sw * 0.88).max(SMALLEST.0);
        height = height.min(sh * 0.88).max(SMALLEST.1);
    }
    trace(&format!("settings: {width:.0}×{height:.0} on a screen of {screen:?}"));
    w.window().set_size(slint::LogicalSize::new(width, height));
    app.borrow_mut().settings_win = Some(w.clone_strong());
    trace("settings: shown");
    if let Err(e) = w.show() {
        trace(&format!("settings: show failed {e}"));
    }
    go_to_engine(&w);
    let dark = app.borrow().is_dark();
    if !crate::app::title_bar(w.window(), dark) {
        let w = w.as_weak();
        slint::Timer::single_shot(std::time::Duration::from_millis(50), move || {
            if let Some(w) = w.upgrade() {
                crate::app::title_bar(w.window(), dark);
            }
        });
    }
    // a child of the player: above it, one task bar entry
    if !crate::raise::set_parent(&mut app.borrow_mut(), ui.window(), w.window()) {
        let (app, ui, w) = (app.clone(), ui.as_weak(), w.as_weak());
        slint::Timer::single_shot(std::time::Duration::from_millis(100), move || {
            if let (Some(ui), Some(w)) = (ui.upgrade(), w.upgrade()) {
                crate::raise::set_parent(&mut app.borrow_mut(), ui.window(), w.window());
            }
        });
    }
}

// ------------------------------------------------------------ test script

/// The smallest size its pages still work at (settings.slint `min-width`): a
/// laptop's 1920 x 1080 at a scale of 2 leaves 960 x 540.
const SMALLEST: (f32, f32) = (860.0, 460.0);

/// Steps for headless tests (testscript.rs: `settings-page 2`,
/// `settings-search vol`, `settings-help smooth`, `settings-theme light`,
/// `settings-scroll 400`, `settings-size 1600 940`, `settings-click 900 300`,
/// `settings-type jpn`, `settings-shot build/x.png`, `settings-press ROW-ID`,
/// `settings-pick ROW-ID N`).
pub fn script(app: &Rc<RefCell<App>>, cmd: &str, arg: &str) {
    let Some(w) = app.borrow().settings_win.as_ref().map(|w| w.clone_strong()) else {
        trace(&format!("settings script {cmd}: no window"));
        return;
    };
    let view = VIEW.with(|x| x.borrow().clone());
    match cmd {
        "settings-page" => {
            let i = arg.parse::<i32>().ok().or_else(|| PAGES.iter().position(|(t, _)| t.eq_ignore_ascii_case(arg)).map(|i| i as i32));
            if let Some(i) = i {
                w.invoke_nav_clicked(i);
            }
        }
        "settings-search" => {
            w.set_query(arg.into());
            w.invoke_search_edited(arg.into());
        }
        // a row's choice by its id: `settings-pick interp-anime 1` (its place on
        // the page moves with every new row above it)
        "settings-pick" => {
            let (id, n) = arg.split_once(' ').unwrap_or((arg, "0"));
            if let Some(v) = view.clone() {
                let i = v.borrow().entries.iter().position(|e| e.id == id);
                if let (Some(i), Ok(n)) = (i, n.trim().parse()) {
                    w.invoke_row_picked(i as i32, n);
                }
            }
        }
        "settings-press" => {
            // a row's button by its id (the Keys page's link to the steps)
            if let Some(v) = view.clone() {
                let i = v.borrow().entries.iter().position(|e| e.id == arg).map(|i| i as i32).unwrap_or(-1);
                if i >= 0 {
                    w.invoke_row_pressed(i);
                }
            }
        }
        "settings-help" => {
            if let Some(v) = view {
                let i = v.borrow().entries.iter().position(|e| e.id == arg).map(|i| i as i32).unwrap_or(-1);
                w.set_help_row(i);
            }
        }
        "settings-theme" => {
            {
                let mut a = app.borrow_mut();
                a.settings.theme = match arg {
                    "light" => ThemeChoice::Light,
                    "dark" => ThemeChoice::Dark,
                    _ => ThemeChoice::System,
                };
                a.apply_theme();
            }
            if let Some(v) = view {
                let a = app.borrow();
                refresh(&a, &w, &mut v.borrow_mut());
            }
        }
        "settings-scroll" => w.set_scroll_y(-arg.parse::<f32>().unwrap_or(0.0)),
        "settings-click" => {
            // a left click at logical x y in the settings window
            let mut it = arg.split_whitespace().filter_map(|x| x.parse::<f32>().ok());
            if let (Some(x), Some(y)) = (it.next(), it.next()) {
                use slint::platform::{PointerEventButton, WindowEvent};
                let position = slint::LogicalPosition::new(x, y);
                let win = w.window();
                win.dispatch_event(WindowEvent::PointerMoved { position });
                win.dispatch_event(WindowEvent::PointerPressed { position, button: PointerEventButton::Left });
                win.dispatch_event(WindowEvent::PointerReleased { position, button: PointerEventButton::Left });
            }
        }
        "settings-type" => {
            // keys into the focused field of the settings window
            use slint::platform::WindowEvent;
            for c in arg.chars() {
                let text: SharedString = c.to_string().into();
                w.window().dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
                w.window().dispatch_event(WindowEvent::KeyReleased { text });
            }
        }
        "settings-size" => {
            let mut it = arg.split_whitespace().filter_map(|x| x.parse::<f32>().ok());
            if let (Some(wd), Some(ht)) = (it.next(), it.next()) {
                w.window().set_size(slint::LogicalSize::new(wd, ht));
            }
            let s = w.window().size();
            trace(&format!("settings size {}x{} scale {}", s.width, s.height, w.window().scale_factor()));
        }
        "settings-shot" => match w.window().take_snapshot() {
            Ok(buf) => {
                let path = PathBuf::from(arg);
                if let Some(dir) = path.parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let ok = std::fs::File::create(&path).ok().and_then(|f| {
                    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), buf.width(), buf.height());
                    enc.set_color(png::ColorType::Rgba);
                    enc.set_depth(png::BitDepth::Eight);
                    enc.write_header().ok()?.write_image_data(buf.as_bytes()).ok()
                });
                trace(&format!("settings shot {} {}x{} {}", path.display(), buf.width(), buf.height(), if ok.is_some() { "ok" } else { "failed" }));
            }
            Err(e) => trace(&format!("settings shot failed: {e}")),
        },
        other => trace(&format!("settings script: unknown {other}")),
    }
}
