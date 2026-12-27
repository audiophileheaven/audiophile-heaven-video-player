// SPDX-License-Identifier: GPL-3.0-or-later
//! Where plain-text subtitles sit. Before this the control bar covered them,
//! and in a film with black bars a two-line subtitle straddled the picture's
//! edge. Now: in a film whose bottom black bar holds two lines, the subtitles
//! sit in the bar; with a thinner bar, wholly over the picture; and when the
//! control bar shows they rise above it on its own spring (and come down with
//! it). ASS subtitles keep their own placing (as authored).

use std::time::{Duration, Instant};

use ah_video::VideoEngine;
use slint::ComponentHandle;

use crate::app::App;
use crate::trace::trace;
use crate::PlayerWindow;

/// The looks offered in the Subtitles panel (name, label), the first the
/// default.
pub const STYLES: [(&str, &str); 3] = [("shadow", "Shadow"), ("outline", "Outline"), ("box", "Box")];

/// mpv's options for a look (plain-text subtitles; ASS keeps its own).
/// Shadow: a soft dark halo, no hard edge. Outline: a thin dark outline and
/// a small shadow. Box: a dark glass box behind the lines.
pub fn style_options(name: &str) -> Vec<(&'static str, &'static str)> {
    let mut v = vec![("sub-spacing", "0.3")];
    v.extend(match name {
        "outline" => [
            ("sub-border-style", "outline-and-shadow"),
            ("sub-outline-size", "1.8"),
            ("sub-outline-color", "#E6101114"),
            ("sub-shadow-offset", "1.0"),
            ("sub-back-color", "#66000000"),
            ("sub-blur", "0.3"),
        ],
        "box" => [
            ("sub-border-style", "background-box"),
            ("sub-outline-size", "9"),
            ("sub-outline-color", "#E6101114"),
            ("sub-shadow-offset", "0"),
            ("sub-back-color", "#B8101114"),
            ("sub-blur", "0"),
        ],
        _ => [
            ("sub-border-style", "outline-and-shadow"),
            ("sub-outline-size", "4.5"),
            ("sub-outline-color", "#A0000000"),
            ("sub-shadow-offset", "0"),
            ("sub-back-color", "#00000000"),
            ("sub-blur", "4"),
        ],
    });
    v
}

/// The subtitles' rise over the control bar: a critically damped spring a
/// little quicker than the bar's own (ah_motion's REVEAL, 30).
const SUB_RISE_OMEGA: f32 = 55.0;

/// The style's own distance from the bottom (main.rs, `sub-margin-y`).
pub const BASE_UNITS: f64 = 38.0;
/// The style's size (main.rs, `sub-font-size`), and the height two lines
/// cover on screen, to it (measured on Manrope Bold).
const FONT_UNITS: f64 = 44.0;
const TWO_LINES: f64 = 1.7;

/// Plain-text subtitles' own distance from the window's bottom, in the
/// window's pixels: `h` the window's height, `below` the film's black bar
/// under the picture, `scale` the Size. (mpv keeps the same distance from the
/// top for a line placed there.)
pub fn film_px(h: f64, below: f64, scale: f64) -> f64 {
    let unit = h / 720.0;
    let base = BASE_UNITS * unit;
    let font = FONT_UNITS * scale * unit;
    // a wide film: in the black bar, anchored low, when two lines fit there
    // (two lines of Manrope Bold cover 1.7 times the font's size); else
    // wholly on the picture, just above its edge; never across it
    let low = 0.25 * base;
    if below <= 1.0 {
        base
    } else if below >= TWO_LINES * font + low + 0.1 * base {
        low
    } else {
        below + 0.6 * base
    }
}

/// How far they are lifted to clear the control bar: `film` their own place,
/// `bar` the bar's top above the bottom, `reveal` how far it has come in.
pub fn lift_px(h: f64, film: f64, bar: f64, reveal: f64) -> f64 {
    let above_bar = bar + 0.5 * BASE_UNITS * h / 720.0;
    (above_bar - film).max(0.0) * reveal.clamp(0.0, 1.0)
}

/// That lift as mpv's `sub-pos`. libass measures it over the height less the
/// line's own margin (measured: 11.8 % moved a line 80 of 720, not 85), and
/// moves only lines placed at the bottom: a top line (`{\\an8}`) stays, which
/// a bigger margin pushed down.
pub fn lift_percent(h: f64, film: f64, lift: f64) -> f64 {
    100.0 - 100.0 * lift / (h - film).max(1.0)
}

/// The chosen subtitle track, by who places its lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Shown {
    /// none, or off
    Nothing,
    /// plain text: the house look, placed and lifted by us
    Text,
    /// ASS (its own places) or pictures (PGS, DVD: placed by the stream)
    Own,
}

impl Shown {
    fn of(t: Option<&ah_video::Track>) -> Self {
        match t {
            None => Shown::Nothing,
            Some(t) if is_text_codec(&t.codec) => Shown::Text,
            Some(_) => Shown::Own,
        }
    }
}

impl App {
    /// A look picked in the Subtitles panel: kept, and on screen at once.
    pub fn set_sub_style(&mut self, name: &str) {
        trace(&format!("subtitles: the {name} style"));
        self.settings.sub_style = name.to_string();
        self.apply_sub_style(name);
        self.save_settings();
    }

    /// A look on screen at once (the panel, Settings), paused too.
    pub fn apply_sub_style(&mut self, name: &str) {
        self.redraw_paused_subs();
        for (k, v) in style_options(name) {
            let _ = self.engine.expert_option(k, v);
        }
    }

    /// Paused, a change to the subtitles shows: with our engine mpv first
    /// goes exactly to the frame shown (paused, mpv's own frame is a
    /// lookahead ahead of the picture), then each redraw of it is the
    /// picture; without it mpv's redraw is the picture anyway. Only a video's
    /// picture: a song's cover or a visualizer carries no subtitles (and a
    /// cover's frame label is the song's start).
    pub fn redraw_paused_subs(&mut self) {
        use crate::vis_ui::FilePicture;
        if matches!(self.file_picture(), FilePicture::Video | FilePicture::Cover) && self.paused_now() && self.live_resync() {
            trace("subtitles: paused, mpv on the frame shown");
        }
    }

    /// What the chosen subtitle track is, from mpv's track list, parsed at
    /// most every 300 ms. (The open panel follows the list: a pick shows as
    /// chosen once mpv has it.)
    fn sub_shown(&mut self, ui: &PlayerWindow) -> Shown {
        if let Some((t, s)) = self.sub_checked {
            if t.elapsed() < Duration::from_millis(300) {
                return s;
            }
        }
        let on = self.engine.tracks().into_iter().find(|t| t.kind == ah_video::TrackKind::Subtitle && t.selected);
        let s = Shown::of(on.as_ref());
        self.sub_checked = Some((Instant::now(), s));
        let id = on.map(|t| t.id);
        // (a pick lights its row for a moment by itself; then mpv's list
        // counts, whatever became of the pick)
        let told = self.sub_picked.is_some_and(|(t, _)| t.elapsed() >= Duration::from_secs(1));
        if told {
            self.sub_picked = None;
        }
        if id != self.sub_chosen || told {
            self.sub_chosen = id;
            if self.panel_kind == "subs" {
                self.refresh_sound_panels(ui);
            }
        }
        s
    }

    /// A track just picked (None: off): known at once, before mpv's list
    /// says so, so its first line is already in its place.
    pub fn subs_now(&mut self, picked: Option<&ah_video::Track>) {
        self.sub_checked = Some((Instant::now(), Shown::of(picked)));
    }

    /// Every housekeeping tick: the subtitles' place for the window, the
    /// film's shape and the control bar.
    pub fn subs_place(&mut self, ui: &PlayerWindow) {
        // (kept current for any video, so a subtitle turned on is in its
        // place; the paused redraw only when a text subtitle shows)
        let now = Instant::now();
        let dt = self.sub_rise_at.map(|t| (now - t).as_secs_f32()).unwrap_or(0.0);
        self.sub_rise_at = Some(now);
        use crate::vis_ui::FilePicture;
        // (a song's cover too: its lyrics, an .lrc beside it, are drawn on it)
        if self.current.is_none() || !matches!(self.file_picture(), FilePicture::Video | FilePicture::Cover) {
            return;
        }
        let ls = ui.window().size().to_logical(ui.window().scale_factor());
        let (w, h) = (ls.width as f64, ls.height as f64);
        if h < 10.0 {
            return;
        }
        let unit = h / 720.0;
        let st = self.engine.state();
        let v = &st.video;
        let mut aspect = self.aspect.unwrap_or(if v.aspect > 0.0 { v.aspect } else if v.height > 0 { v.width as f64 / v.height as f64 } else { 0.0 });
        if (v.rotate as i32 + self.rotation).rem_euclid(180) == 90 && aspect > 0.0 {
            aspect = 1.0 / aspect;
        }
        // the film's black bar under the picture, as the picture is placed
        // (filling the window, zoomed)
        let below = if aspect > 0.0 {
            let fill = if self.settings.fill_window { 1.0 } else { 0.0 };
            let (_, y, _, ph) = ah_interp::video_rect(w as f32, h as f32, aspect as f32, fill, 2f32.powf(self.zoom as f32));
            (h - (y + ph) as f64).max(0.0)
        } else {
            0.0
        };
        // the control bar: coming in, the subtitles rise on their own spring
        // from rest, a little quicker than the bar (with our engine a frame
        // shows a lookahead after mpv draws it, so they start that much
        // later and still arrive about with it); going, they come down with
        // the bar itself, never under it
        let bar_r = self.reveal_bottom.value.clamp(0.0, 1.0);
        if self.reveal_bottom.target() < 0.5 {
            self.sub_rise.snap(bar_r);
        } else {
            self.sub_rise.spring_to(1.0, SUB_RISE_OMEGA);
            self.sub_rise.step(dt);
        }
        let reveal = (self.sub_rise.value as f64).clamp(0.0, 1.0);
        let bar = h - ui.get_bar_y() as f64;
        let units = (film_px(h, below, self.settings.sub_scale) / unit).round() as i64;
        let film = units as f64 * unit;
        let shown = self.sub_shown(ui);
        // (`sub-pos` would move ASS lines too: those keep their own places.
        // With none on it is kept as well: one turned on is in its place)
        let lift = if shown == Shown::Own { 0.0 } else { lift_px(h, film, bar, reveal) };
        let pos = lift_percent(h, film, lift);
        // (the trace: each settled place once; the spring only nears its ends)
        let settled = if reveal > 0.999 { 1 } else if reveal < 0.001 { 0 } else { -1 };
        if settled >= 0 && self.sub_margin_traced != (units, settled) {
            self.sub_margin_traced = (units, settled);
            let up = ((film + lift) / unit).round();
            trace(&format!("subtitles: {up} from the bottom (the bar {}, the film's black bar {below:.0} of {h:.0})", if settled == 1 { "in" } else { "away" }));
        }
        // (0.02 % is under half a pixel at 4K; at its ends, exactly)
        let moved = (pos - self.sub_pos_set).abs() >= if settled >= 0 { 1e-6 } else { 0.02 };
        if units == self.sub_margin_set && !moved {
            return;
        }
        if shown == Shown::Text {
            self.redraw_paused_subs();
        }
        if units != self.sub_margin_set {
            self.sub_margin_set = units;
            self.engine.set_sub_margin(units);
        }
        if moved {
            self.sub_pos_set = pos;
            self.engine.set_sub_pos(pos);
        }
    }
}

/// Text subtitles (mpv's codec names) take the house look and place; ASS
/// keeps its own, and picture subtitles (PGS, DVD, DVB) are placed by the
/// stream.
pub fn is_text_codec(codec: &str) -> bool {
    matches!(
        codec,
        "subrip" | "srt" | "webvtt" | "vtt" | "text" | "mov_text" | "microdvd" | "mpl2" | "subviewer" | "subviewer1" | "sami" | "realtext" | "vplayer" | "pjs" | "jacosub" | "stl" | "eia_608"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    // a 4K screen: 2160 high, a 2.39:1 film's bar under the picture 276
    const H: f64 = 2160.0;

    #[test]
    fn places() {
        let unit = H / 720.0;
        // a 16:9 video: the style's own place
        assert!((film_px(H, 0.0, 1.0) - BASE_UNITS * unit).abs() < 1e-9);
        // a 2.39:1 film at Normal: in the bar, low
        let m = film_px(H, 276.0, 1.0);
        assert!(m < 276.0 - TWO_LINES * FONT_UNITS * unit, "{m}");
        // Larger: two lines no longer fit, wholly on the picture
        assert!(film_px(H, 276.0, 1.2) > 276.0);
        // a 1.85:1 film's thin bar: on the picture
        assert!(film_px(H, 42.0, 1.0) > 42.0);
        // the control bar fully in: above it; half way: half way
        let (film, bar) = (film_px(H, 0.0, 1.0), 260.0);
        let full = lift_px(H, film, bar, 1.0);
        assert!(film + full > bar);
        assert!((lift_px(H, film, bar, 0.5) - full / 2.0).abs() < 1e-9);
        // a bar lower than the subtitles never pulls them down
        assert_eq!(lift_px(H, film, 10.0, 1.0), 0.0);
        // as mpv's sub-pos: none = 100; as measured, 11.8 % = 80 of 720
        assert_eq!(lift_percent(H, film, 0.0), 100.0);
        assert!((lift_percent(720.0, 38.0, 80.5) - 88.2).abs() < 0.01);
    }

    #[test]
    fn text_codecs() {
        assert!(is_text_codec("subrip") && is_text_codec("webvtt"));
        assert!(!is_text_codec("ass") && !is_text_codec("hdmv_pgs_subtitle") && !is_text_codec("dvd_subtitle"));
    }

    #[test]
    fn looks() {
        assert_eq!(STYLES[0].0, "shadow");
        for (n, _) in STYLES {
            let o = style_options(n);
            assert!(o.iter().any(|(k, _)| *k == "sub-border-style"), "{n}");
        }
        assert!(style_options("box").contains(&("sub-border-style", "background-box")));
        // an unknown name (an older settings file) gets the default
        assert_eq!(style_options("?"), style_options("shadow"));
    }
}
