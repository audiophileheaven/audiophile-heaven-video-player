// SPDX-License-Identifier: GPL-3.0-or-later
//! The visualizers' side of the player: when one shows, which, and its
//! settings, from the panel (in the Picture panel's place), the right-click
//! menu, Settings and the C key. Every change is saved and shown at once; the
//! picture glides to it (vis/mod.rs).


use ah_video::VideoEngine;
use slint::{Color, ModelRc, VecModel};

use crate::app::App;
use crate::trace::trace;
use crate::vis::params::{self, KINDS, Values};
use crate::{ClarityItem, PlayerWindow, VisSet};

// VisSet.kind
const SLIDER: i32 = 0;
const CHOICE: i32 = 1;
const SWATCH: i32 = 2;

/// What the loaded file shows by itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilePicture {
    /// Its tracks are not known yet (it is still opening): a song and a
    /// video look alike, neither has a picture yet.
    Unknown,
    /// A video (or a picture opened as a file).
    Video,
    /// A song with its cover (embedded, or a cover.jpg beside it).
    Cover,
    /// A song with no picture (or a cover that never came).
    Nothing,
}

/// The file's picture from its track list (`known`: the list is the loaded
/// file's whole one; `video`, `cover`: it has a video track, a cover track;
/// `cover_missing`: its cover never came).
pub fn file_picture(known: bool, video: bool, cover: bool, cover_missing: bool) -> FilePicture {
    if !known {
        FilePicture::Unknown
    } else if video {
        FilePicture::Video
    } else if cover && !cover_missing {
        FilePicture::Cover
    } else {
        FilePicture::Nothing
    }
}

/// Whether the visualizer shows (never a flash of it while a file opens).
/// While the file's tracks are not known the picture stays as it was
/// (`before`): a song after a song keeps its visualizer, a file opened after
/// a video or from nothing shows none until it is known to have no picture. A
/// video never shows one; a song with a cover only when a visualizer was
/// chosen for covered music (`covers`).
pub fn vis_decides(before: bool, p: FilePicture, on: bool, covers: bool) -> bool {
    match p {
        FilePicture::Unknown => before,
        FilePicture::Video => false,
        FilePicture::Cover => on && covers,
        FilePicture::Nothing => on,
    }
}

impl App {
    /// The playing file's own picture (`FilePicture`).
    pub fn file_picture(&self) -> FilePicture {
        if self.current.is_none() {
            return FilePicture::Unknown;
        }
        let (video, cover) = self.engine.pictures();
        file_picture(self.engine.tracks_known(), video, cover, self.cover_missing)
    }

    /// Whether the picture is the visualizer's this refresh (`vis_decides`).
    pub fn vis_shown(&mut self) -> bool {
        if self.vis_failed || self.current.is_none() {
            return false;
        }
        let p = self.file_picture();
        let covers = self.covers_vis();
        vis_decides(self.vis_was_shown, p, self.settings.vis.on, covers)
    }

    /// A song (with a cover or none): the menu has the visualizers, and C
    /// goes through them (and the cover).
    pub fn audio_only(&self) -> bool {
        matches!(self.file_picture(), FilePicture::Cover | FilePicture::Nothing)
    }

    /// The picture's controls are the visualizers' (the Picture button's
    /// panel, the menu without aspect and zoom): a song with no picture, or
    /// a covered one showing a visualizer.
    pub fn vis_mode(&self) -> bool {
        match self.file_picture() {
            FilePicture::Nothing => true,
            FilePicture::Cover => self.settings.vis.on && self.covers_vis(),
            _ => false,
        }
    }

    /// A song with a cover shows a visualizer: the pick with C or the menu
    /// while the player is open, else Settings' standing choice (off unless
    /// chosen there).
    pub fn covers_vis(&self) -> bool {
        self.vis_session.unwrap_or(self.settings.vis.covers_always)
    }

    /// C or the menu on a song with a cover: a visualizer (true) or the
    /// cover, for this song and the next ones while the player is open (not
    /// saved); the picture crossfades.
    pub fn vis_set_session(&mut self, ui: &PlayerWindow, show: bool) {
        if show && !self.settings.vis.on {
            self.vis_set_on(true);
            self.settings.save();
        }
        if self.covers_vis() != show {
            trace(&format!("covered songs show {} until the player closes", if show { "a visualizer" } else { "their cover" }));
            self.vis_dirty = true;
        }
        self.vis_session = Some(show);
        self.vis_ui(ui);
        crate::settings_ui::refresh_open(self);
    }

    /// Settings: covered music shows a visualizer (true) or its cover, from
    /// now on (saved); the song's own pick gives way to it, and the picture
    /// crossfades (main.rs, `vis_refresh`).
    pub fn vis_set_covers(&mut self, ui: &PlayerWindow, covers: bool) {
        if covers && !self.settings.vis.on {
            self.vis_set_on(true);
        }
        let before = self.covers_vis();
        self.vis_session = None;
        if self.settings.vis.covers_always != covers {
            trace(&format!("covered music shows {}", if covers { "a visualizer" } else { "its cover" }));
            self.settings.vis.covers_always = covers;
        }
        if before != covers {
            self.vis_dirty = true;
        }
        self.settings.save();
        self.vis_ui(ui);
        crate::settings_ui::refresh_open(self);
    }

    fn vis_save(&mut self) {
        self.settings.vis.active = KINDS[self.vis_active].id.into();
        self.settings.vis.values = KINDS.iter().zip(&self.vis_values).map(|(k, v)| (k.id.to_string(), v.saved())).collect();
        self.settings.save();
    }

    fn vis_apply(&mut self) {
        if let Some(v) = self.vis.as_mut() {
            v.choose(self.vis_active);
            v.values = self.vis_values.clone();
        }
        self.vis_dirty = true;
    }

    /// Show visualizer i (the panel, the menu, Settings).
    /// Show visualizer `i`; false when Bars shows in its place (it cannot
    /// run here: a toast said so).
    pub fn vis_pick(&mut self, ui: &PlayerWindow, i: usize) -> bool {
        if i >= KINDS.len() {
            return false;
        }
        trace(&format!("visualizer: {}", KINDS[i].title));
        self.vis_active = i;
        self.vis_apply();
        self.vis_save();
        // (one this graphics driver could not build: Bars in its place)
        let shown = match self.vis.as_ref().filter(|v| !v.can_show(i)) {
            Some(v) => {
                self.vis_active = v.active;
                self.show_toast(ui, format!("{} cannot run on this graphics card: Soundstage Bars shows in its place", KINDS[i].title));
                false
            }
            None => true,
        };
        self.vis_ui(ui);
        crate::settings_ui::refresh_open(self);
        shown
    }

    /// C: the next visualizer; with the visualizers off, C turns them on
    /// (showing the one chosen), as the menu's pick does. On a song with a
    /// cover: the cover, then each visualizer, then the cover again.
    pub fn vis_next(&mut self, ui: &PlayerWindow) {
        let runs = |a: &Self, i: usize| a.vis.as_ref().is_none_or(|v| v.can_show(i));
        if self.file_picture() == FilePicture::Cover {
            let on_cover = !(self.settings.vis.on && self.covers_vis());
            let from = if on_cover { 0 } else { self.vis_active + 1 };
            match (from..KINDS.len()).find(|&i| runs(self, i)) {
                Some(i) => {
                    self.vis_set_session(ui, true);
                    if self.vis_pick(ui, i) {
                        self.show_toast(ui, KINDS[self.vis_active].title.into());
                    }
                }
                None => {
                    self.vis_set_session(ui, false);
                    self.show_toast(ui, "Cover".into());
                }
            }
            return;
        }
        let mut i = if self.settings.vis.on { (self.vis_active + 1) % KINDS.len() } else { self.vis_active };
        // (one that cannot run here is passed over: C reaches all the others)
        for _ in 0..KINDS.len() {
            if runs(self, i) {
                break;
            }
            i = (i + 1) % KINDS.len();
        }
        if !self.settings.vis.on {
            self.vis_set_on(true);
            self.settings.save();
            crate::settings_ui::refresh_open(self);
        }
        // (named in a toast: the one shown; one that cannot run here has
        // said so in its own)
        if self.vis_pick(ui, i) {
            self.show_toast(ui, KINDS[self.vis_active].title.into());
        }
    }

    /// The settings the panel shows on its page, by id.
    fn vis_rows(&self) -> Vec<&'static params::Param> {
        let k = &KINDS[self.vis_active];
        let v = &self.vis_values[self.vis_active];
        if self.vis_page == 0 {
            k.main.iter().filter_map(|id| k.params.iter().find(|p| p.id == *id)).collect()
        } else {
            k.params.iter().filter(|p| params::shown(p, v)).collect()
        }
    }

    /// A setting of the one shown, to `x` (in its own units).
    pub fn vis_set_value(&mut self, ui: &PlayerWindow, id: &str, x: f64, save: bool) {
        let k = &KINDS[self.vis_active];
        let Some(p) = k.params.iter().find(|p| p.id == id) else { return };
        let v = params::snap(p, x);
        let rebuild = !p.options.is_empty();
        if self.vis_values[self.vis_active].get(id) != v {
            self.vis_values[self.vis_active].0.insert(p.id, v);
            self.vis_apply();
        }
        if save {
            self.vis_save();
            crate::settings_ui::refresh_open(self);
        }
        if rebuild || save {
            self.vis_ui(ui);
        } else {
            self.vis_ui_values(ui);
        }
    }

    /// The panel's slider `row` to `t` (0..1); `fin`: let go.
    pub fn vis_slide(&mut self, ui: &PlayerWindow, row: usize, t: f32, fin: bool) {
        let Some(p) = self.vis_rows().get(row).copied() else { return };
        let x = p.min + (p.max - p.min) * t.clamp(0.0, 1.0) as f64;
        self.vis_set_value(ui, p.id, x, fin);
    }

    /// The panel's choice `row` to its option `j`.
    pub fn vis_option(&mut self, ui: &PlayerWindow, row: usize, j: usize) {
        let Some(p) = self.vis_rows().get(row).copied() else { return };
        self.vis_set_value(ui, p.id, p.min + j as f64, true);
    }

    /// A slider double-clicked: its default.
    pub fn vis_default(&mut self, ui: &PlayerWindow, row: usize) {
        let Some(p) = self.vis_rows().get(row).copied() else { return };
        self.vis_set_value(ui, p.id, p.value, true);
    }

    /// Reset to defaults: the one shown.
    pub fn vis_reset(&mut self, ui: &PlayerWindow) {
        self.vis_values[self.vis_active] = Values::defaults(&KINDS[self.vis_active]);
        self.vis_apply();
        self.vis_save();
        self.vis_ui(ui);
        crate::settings_ui::refresh_open(self);
    }

    pub fn vis_set_page(&mut self, ui: &PlayerWindow, page: i32) {
        self.vis_page = page.clamp(0, 1);
        self.vis_ui(ui);
    }

    /// Settings' switch.
    pub fn vis_set_on(&mut self, on: bool) {
        self.settings.vis.on = on;
        self.vis_dirty = true;
    }

    fn vis_set(&self, p: &params::Param) -> VisSet {
        let v = self.vis_values[self.vis_active].get(p.id);
        let t = |x: f64| ((x - p.min) / (p.max - p.min).max(1e-9)) as f32;
        let kind = if p.colour { SWATCH } else if p.options.is_empty() { SLIDER } else { CHOICE };
        let swatches: Vec<Color> = if p.colour {
            (0..p.options.len()).map(|i| {
                let [r, g, b] = crate::vis::music::swatch(i);
                Color::from_rgb_u8(r, g, b)
            }).collect()
        } else {
            vec![]
        };
        VisSet {
            name: p.label.into(),
            help: p.help.into(),
            value: t(v),
            mark: t(p.value),
            text: params::format(p, v).into(),
            kind,
            options: ModelRc::new(VecModel::from(p.options.iter().map(|s| slint::SharedString::from(*s)).collect::<Vec<_>>())),
            on: (v - p.min).round() as i32,
            swatches: ModelRc::new(VecModel::from(swatches)),
            y: 0.0,
            h: 0.0,
        }
    }

    /// The panel, whole (a page, a pick).
    pub fn vis_ui(&mut self, ui: &PlayerWindow) {
        let k = &KINDS[self.vis_active];
        let items: Vec<ClarityItem> = KINDS.iter().map(|k| ClarityItem { name: k.title.into(), hint: k.hint.into(), algo: "".into() }).collect();
        ui.set_vis_items(ModelRc::new(VecModel::from(items)));
        ui.set_vis_index(self.vis_active as i32);
        ui.set_vis_title(k.title.into());
        ui.set_vis_page(self.vis_page);
        let mut sets: Vec<VisSet> = self.vis_rows().into_iter().map(|p| self.vis_set(p)).collect();
        // the More page: each help wraps to its lines (13 px text, about 72
        // characters a line in the panel's 432 px)
        let mut y = 0.0;
        for s in &mut sets {
            let lines = s.help.chars().count().div_ceil(72).clamp(1, 3);
            s.y = y;
            s.h = 51.0 + 17.0 * lines as f32;
            y += s.h;
        }
        ui.set_vis_sets_h(y);
        ui.set_vis_sets(ModelRc::new(VecModel::from(sets)));
        ui.set_vis_changed(self.vis_values[self.vis_active] != Values::defaults(k));
    }

    /// Only the values (a slider moving): the rows stay, their texts change.
    fn vis_ui_values(&mut self, ui: &PlayerWindow) {
        use slint::Model;
        let rows = self.vis_rows();
        let m = ui.get_vis_sets();
        if m.row_count() != rows.len() {
            return self.vis_ui(ui);
        }
        for (i, p) in rows.into_iter().enumerate() {
            let s = self.vis_set(p);
            let Some(old) = m.row_data(i) else { continue };
            if old.value != s.value || old.text != s.text {
                m.set_row_data(i, VisSet { y: old.y, h: old.h, ..s });
            }
        }
        ui.set_vis_changed(self.vis_values[self.vis_active] != Values::defaults(&KINDS[self.vis_active]));
    }

    /// A stream, not a file on this computer, or a file FFmpeg does not read
    /// as mpv does (a CUE sheet): the visualizer stays at rest (it would fetch
    /// the stream a second time, or hear another place), and says why, once.
    pub fn vis_stream_note(&mut self, ui: &PlayerWindow, file: &std::path::Path, sheet: bool) {
        if self.vis_stream_told != file {
            self.vis_stream_told = file.to_path_buf();
            let why = if sheet {
                "The visualizer cannot follow a cue sheet or an edit list: on one it rests"
            } else {
                "The visualizer listens to files on this computer: on a stream it rests"
            };
            self.show_toast(ui, why.into());
        }
    }

    /// ffmpeg is missing: said once, in a toast.

    pub fn vis_check_ffmpeg(&mut self, ui: &PlayerWindow) {
        if !self.vis_told && crate::vis::feed::NO_FFMPEG.load(std::sync::atomic::Ordering::Relaxed) {
            self.vis_told = true;
            self.show_toast(ui, "The visualizers need ffmpeg: install it, and they move with the music".into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picture_from_tracks() {
        use FilePicture::*;
        // opening: nothing is known, whatever list is left from before
        assert_eq!(file_picture(false, false, false, false), Unknown);
        assert_eq!(file_picture(false, true, false, false), Unknown);
        assert_eq!(file_picture(false, false, true, false), Unknown);
        assert_eq!(file_picture(true, false, false, false), Nothing);
        assert_eq!(file_picture(true, false, true, false), Cover);
        // a cover that never came is no cover
        assert_eq!(file_picture(true, false, true, true), Nothing);
        assert_eq!(file_picture(true, true, false, false), Video);
        // a video stays a video (its picture late, a cover beside it)
        assert_eq!(file_picture(true, true, true, true), Video);
    }

    #[test]
    fn show_decision() {
        use FilePicture::*;
        // no flash: opening from nothing or after a video, no visualizer
        // until the file is known to have no picture
        assert!(!vis_decides(false, Unknown, true, false));
        assert!(!vis_decides(false, Unknown, true, true));
        // a song after a song: the visualizer stays through the opening
        assert!(vis_decides(true, Unknown, true, false));
        // a video never shows one, whatever is chosen
        for (before, on, covers) in [(false, true, true), (true, true, true), (true, true, false)] {
            assert!(!vis_decides(before, Video, on, covers));
        }
        // a covered song: its cover, unless a visualizer was chosen for it
        assert!(!vis_decides(false, Cover, true, false));
        assert!(vis_decides(false, Cover, true, true));
        assert!(!vis_decides(true, Cover, false, true));
        // no picture: the visualizer, when they are on
        assert!(vis_decides(false, Nothing, true, false));
        assert!(!vis_decides(true, Nothing, false, false));
    }
}
