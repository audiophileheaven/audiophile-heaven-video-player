// SPDX-License-Identifier: GPL-3.0-or-later
//! Chapters, a quiet extra: a file that has them gets a button in the bar
//! whose panel lists them (number, name, start; the one playing in gold), and
//! Shift+PgDn / Shift+PgUp step through them. Every other way of skipping goes
//! to the next file, never to a chapter: skipping is meant for the whole file.
//! A file without chapters shows nothing.

use std::time::{Duration, Instant};

use ah_video::{Seek, SeekPrecision, VideoEngine};
use slint::{Model, ModelRc, SharedString, VecModel};

use crate::app::{fmt_time, kinded, layout, App, MenuAct, BTN_CHAPTERS};
use crate::trace::trace;
use crate::{MenuEntry, PlayerWindow};

/// Shift+PgUp goes to this chapter's start; this soon after it, to the one
/// before.
const BACK_S: f64 = 2.0;

/// The chapter at this time: the last one begun. (A hair of tolerance: an
/// exact seek lands on the frame nearest a chapter's start.)
fn at(starts: impl DoubleEndedIterator<Item = f64> + ExactSizeIterator, t: f64) -> Option<usize> {
    let n = starts.len();
    starts.rev().position(|c| c <= t + 0.05).map(|back| n - 1 - back).or((n > 0).then_some(0))
}

/// Where a step goes from here; None: there is no next one.
fn step(starts: &[f64], t: f64, forward: bool) -> Option<usize> {
    let i = at(starts.iter().copied(), t)?;
    match forward {
        true => (i + 1 < starts.len()).then_some(i + 1),
        false if t - starts[i] > BACK_S => Some(i),
        // (two at the same time are one place)
        false => Some(starts[..i].iter().rposition(|c| *c < starts[i] - 0.05).unwrap_or(0)),
    }
}

impl App {
    /// Where the picture is, or will be once the last seek has landed: three
    /// quick presses go three chapters on.
    pub fn goes_to(&self) -> f64 {
        let st = self.engine.state();
        match self.seek_goal {
            Some((t, sent)) if st.seeking || sent.elapsed() < Duration::from_millis(300) => t,
            _ => st.position,
        }
    }

    fn chapter_playing(&self) -> Option<usize> {
        at(self.chapters.iter().map(|c| c.time), self.goes_to())
    }

    fn chapters_open(&self) -> bool {
        self.panel_kind == "chapters" && self.audio_panel.target() > 0.5
    }

    /// Every housekeeping tick: the button, and the panel's gold row.
    pub fn chapters_tick(&mut self, ui: &PlayerWindow) {
        let has = !self.chapters.is_empty() && self.current.is_some();
        // (from one film with chapters to the next the button stays: the list
        // is empty from the choice of a file until mpv has read the new one's,
        // and the last file's length stands for a part of that time. So it
        // waits a moment for the list, longer while a slow file still loads)
        if has {
            self.chapters_gone = None;
        }
        if ui.get_has_chapters() != has {
            let loading = self.engine.changing() || self.engine.state().duration <= 0.0;
            let wait = if has || self.current.is_none() { 0 } else if loading { 2000 } else { 600 };
            if self.chapters_gone.get_or_insert_with(Instant::now).elapsed().as_millis() >= wait {
                self.chapters_gone = None;
                ui.set_has_chapters(has);
            }
        }
        if !self.chapters_open() {
            return;
        }
        if !has {
            // (another file: this list was the last one's)
            self.close_panels();
            return;
        }
        let rows = ui.get_audio_entries();
        let now = self.chapter_playing().map(|i| i + 1);
        for i in 1..rows.row_count() {
            if let Some(e) = rows.row_data(i).filter(|e| e.checked != (now == Some(i))) {
                rows.set_row_data(i, MenuEntry { checked: !e.checked, ..e });
            }
        }
    }

    pub fn build_chapters_panel(&mut self, ui: &PlayerWindow) {
        let mut e = vec![kinded(5, "Chapters", "")];
        let mut acts = vec![MenuAct::None];
        let now = self.chapter_playing();
        for (i, c) in self.chapters.iter().enumerate() {
            // (its name as the file has it: never sentence-cased)
            let name = c.title.trim();
            let name = if name.is_empty() { format!("Chapter {}", i + 1) } else { name.to_string() };
            e.push(MenuEntry {
                enabled: true,
                label: SharedString::from(name),
                hint: fmt_time(c.time).into(),
                checked: now == Some(i),
                seg_on: i as i32 + 1,
                ..kinded(7, "", "")
            });
            acts.push(MenuAct::Chapter(i));
        }
        let h = layout(&mut e, false);
        ui.set_audio_entries(ModelRc::new(VecModel::from(e)));
        ui.set_audio_h(h);
        self.audio_acts = acts;
    }

    pub fn toggle_chapters_panel(&mut self, ui: &PlayerWindow) {
        if self.chapters_open() {
            self.close_panels();
            return;
        }
        // (the button waits for the next film's list: nothing to show yet)
        if self.chapters.is_empty() {
            return;
        }
        // the panel's place is shared: from Sound or Subtitles it stays open
        let other = self.audio_panel.target() > 0.5;
        self.panel_kind = "chapters";
        ui.set_audio_anchor(BTN_CHAPTERS as i32);
        self.build_chapters_panel(ui);
        self.panel_open_at(ui, self.chapter_playing().map(|i| i + 1));
        if !other {
            self.open_only("audio");
        }
    }

    /// To a chapter's start, exactly: it rarely is a keyframe.
    pub fn go_to_chapter(&mut self, ui: &PlayerWindow, i: usize) {
        let Some(c) = self.chapters.get(i) else { return };
        let (t, name) = (c.time, c.title.trim().to_string());
        self.note_seek(SeekPrecision::Exact);
        self.engine.seek(Seek::Absolute(t), SeekPrecision::Exact);
        self.seek_goal = Some((t, Instant::now()));
        trace(&format!("chapter {} at {t:.2}: {name}", i + 1));
        let n = format!("Chapter {} of {}", i + 1, self.chapters.len());
        self.show_toast(ui, if name.is_empty() { n } else { format!("{n} · {name}") });
    }

    /// Shift+PgDn, Shift+PgUp.
    pub fn step_chapter(&mut self, ui: &PlayerWindow, forward: bool) {
        if self.chapters.is_empty() {
            self.show_toast(ui, "No chapters in this file".into());
            return;
        }
        let starts: Vec<f64> = self.chapters.iter().map(|c| c.time).collect();
        match step(&starts, self.goes_to(), forward) {
            Some(i) => self.go_to_chapter(ui, i),
            None => self.show_toast(ui, "This is the last chapter".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_chapter_at_a_time() {
        let c = [0.0, 60.0, 120.5];
        let at = |t| at(c.iter().copied(), t);
        assert_eq!([0.0, 59.9, 59.97, 60.0, 120.4, 120.5, 9e9].map(at), [0, 0, 1, 1, 1, 2, 2].map(Some));
        // a first chapter that begins later: before it, it is still the first
        assert_eq!(super::at([5.0, 9.0].into_iter(), 1.0), Some(0));
        assert_eq!(super::at([].into_iter(), 1.0), None);
    }

    #[test]
    fn steps() {
        let c = [0.0, 60.0, 120.5];
        assert_eq!(step(&c, 10.0, true), Some(1));
        assert_eq!(step(&c, 60.0, true), Some(2));
        assert_eq!(step(&c, 121.0, true), None);
        // back: to this one's start, and soon after it to the one before
        assert_eq!(step(&c, 90.0, false), Some(1));
        assert_eq!(step(&c, 61.0, false), Some(0));
        assert_eq!(step(&c, 60.0, false), Some(0));
        assert_eq!(step(&c, 1.0, false), Some(0));
        assert_eq!(step(&[], 1.0, true), None);
    }
}
