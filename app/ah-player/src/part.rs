// SPDX-License-Identifier: GPL-3.0-or-later
//! A part of the file, played over and over (the A-B loop). A three times:
//! it starts here, it ends here (and plays from its start at once), it is
//! over. The same three are in the menu under Loop a part, where either end
//! can also be set again. Its ends stand on the seek bar. Seeking out of it
//! leaves it: before it, the file plays into it; after it, on. Paused, the
//! ends are exact: the picture on screen is the first or the last one of the
//! part (, and . step a picture at a time).

use ah_video::{Seek, SeekPrecision, VideoEngine};

use crate::app::App;
use crate::trace::trace;
use crate::PlayerWindow;

/// Shorter than this is a slip of the finger, and mpv would do nothing but
/// jump.
const SHORTEST: f64 = 0.2;

/// Where it starts and ends (seconds).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Part {
    pub a: Option<f64>,
    pub b: Option<f64>,
}

impl Part {
    pub fn both(&self) -> Option<(f64, f64)> {
        self.a.zip(self.b)
    }

    /// It starts at `t`. An end that is not after it is gone.
    fn from(self, t: f64) -> Part {
        Part { a: Some(t), b: self.b.filter(|b| *b - t >= SHORTEST) }
    }

    /// It ends at `t`; from the file's start when nothing was said. Before
    /// its start, the two change places. None: too short.
    fn to(self, t: f64) -> Option<Part> {
        let a = self.a.unwrap_or(0.0);
        let (a, b) = (a.min(t), a.max(t));
        (b - a >= SHORTEST).then_some(Part { a: Some(a), b: Some(b) })
    }
}

/// "1:23.4": tenths matter in a part.
pub fn fmt_tenths(t: f64) -> String {
    let tenths = (t.max(0.0) * 10.0).round() as u64;
    format!("{}.{}", crate::app::fmt_time((tenths / 10) as f64), tenths % 10)
}

impl App {
    /// The time of the picture on screen; for the part's end, the end of
    /// that picture when it stands still.
    fn part_here(&self, end: bool) -> f64 {
        let st = self.engine.state();
        // (a song's cover is one picture, its time the song's start)
        let film = self.live_on && self.file_picture() == crate::vis_ui::FilePicture::Video;
        let shown = self.live.as_ref().filter(|_| film).and_then(|l| l.shown_pts());
        let still = st.paused.then(|| self.shown_frame_time()).flatten();
        // (the first picture after a seek has no time yet: mpv's, less what
        // the ring lies behind it)
        let t = still.or(shown).unwrap_or(st.position - if film && !st.paused { self.live_lookahead } else { 0.0 });
        let frame = if end && st.paused && st.video.fps > 0.0 && still.is_some() { 1.0 / st.video.fps } else { 0.0 };
        (t + frame).clamp(0.0, st.duration.max(0.0))
    }

    /// A: start here, end here, stop.
    pub fn part_key(&mut self, ui: &PlayerWindow) {
        // (the next file is on its way: this one's times mean nothing there)
        if self.engine.changing() {
            return;
        }
        match (self.part.a, self.part.b) {
            (None, _) => self.part_from(ui),
            (Some(_), None) => self.part_to(ui),
            _ => self.part_off(ui),
        }
    }

    pub fn part_from(&mut self, ui: &PlayerWindow) {
        if self.current.is_none() {
            return;
        }
        let part = self.part.from(self.part_here(false));
        self.set_part(ui, part);
        let from = fmt_tenths(part.a.unwrap_or(0.0));
        self.show_toast(ui, match part.b {
            None => format!("The loop starts at {from} · A again where it ends"),
            Some(b) => format!("Looping {from} to {}", fmt_tenths(b)),
        });
    }

    pub fn part_to(&mut self, ui: &PlayerWindow) {
        if self.current.is_none() {
            return;
        }
        let Some(part) = self.part.to(self.part_here(true)) else {
            self.show_toast(ui, "Too short to loop: go on a little first".into());
            return;
        };
        self.set_part(ui, part);
        if let Some((a, b)) = part.both() {
            // from its start, at once (mpv loops only what it plays into)
            self.note_seek(SeekPrecision::Exact);
            self.seek_goal = Some((a, std::time::Instant::now()));
            self.engine.seek(Seek::Absolute(a), SeekPrecision::Exact);
            self.show_toast(ui, format!("Looping {} to {} · A stops it", fmt_tenths(a), fmt_tenths(b)));
        }
    }

    pub fn part_off(&mut self, ui: &PlayerWindow) {
        self.set_part(ui, Part::default());
        self.show_toast(ui, "The loop is off".into());
    }

    fn set_part(&mut self, ui: &PlayerWindow, part: Part) {
        if part != self.part {
            trace(&format!("part {:?} to {:?}", part.a, part.b));
            self.part = part;
            self.engine.set_loop(part.both());
        }
        self.draw_part(ui);
    }

    /// Another file: the part was the last one's (its engine forgets it by
    /// itself).
    pub fn part_of_another_file(&mut self, ui: &PlayerWindow) {
        self.part = Part::default();
        self.draw_part(ui);
    }

    /// Its ends on the seek bar. (An end that goes fades where it stood.)
    pub fn draw_part(&mut self, ui: &PlayerWindow) {
        let d = self.engine.state().duration;
        let at = |t: Option<f64>| t.filter(|_| d > 0.0).map(|t| (t / d).clamp(0.0, 1.0) as f32);
        ui.set_part_a_on(self.part.a.is_some());
        ui.set_part_b_on(self.part.b.is_some());
        if let Some(a) = at(self.part.a) {
            ui.set_part_a(a);
        }
        if let Some(b) = at(self.part.b) {
            ui.set_part_b(b);
        }
    }

    /// The menu's word for it.
    pub fn part_words(&self) -> String {
        match (self.part.a, self.part.b) {
            (Some(a), Some(b)) => format!("{} – {}", crate::app::fmt_time(a), crate::app::fmt_time(b)),
            (Some(a), None) => format!("from {}", crate::app::fmt_time(a)),
            _ => "off".into(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn part(a: f64, b: f64) -> Part {
        Part { a: Some(a), b: Some(b) }
    }

    #[test]
    fn its_two_ends() {
        let p = Part::default().from(10.0);
        assert_eq!(p, Part { a: Some(10.0), b: None });
        assert_eq!(p.to(15.0), Some(part(10.0, 15.0)));
        // the end was before the start: the other way round
        assert_eq!(p.to(4.0), Some(part(4.0, 10.0)));
        assert_eq!(p.to(10.1), None);
        // its start moved, and past its end
        assert_eq!(part(10.0, 15.0).from(12.0), part(12.0, 15.0));
        assert_eq!(part(10.0, 15.0).from(20.0), Part { a: Some(20.0), b: None });
        // only an end: from the file's start
        assert_eq!(Part::default().to(8.0), Some(part(0.0, 8.0)));
    }

    #[test]
    fn tenths() {
        assert_eq!(fmt_tenths(83.44), "1:23.4");
        assert_eq!(fmt_tenths(59.96), "1:00.0");
        assert_eq!(fmt_tenths(3723.0), "1:02:03.0");
    }
}
