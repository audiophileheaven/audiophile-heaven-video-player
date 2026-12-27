// SPDX-License-Identifier: GPL-3.0-or-later
//! Taking the comb lines out: which of a file's filters are in, and when
//! (what they are: ah-comb, filters.rs).

use super::*;
use crate::{Comb, CombPlan};

/// A change of kind is made this much before its place: what is on its way
/// was filtered already.
const EARLY: f64 = 0.15;

impl MpvEngine {
    fn comb_plan(&self) -> Option<&CombPlan> {
        self.combs.get(&self.path)
    }

    /// The format in memory of what plays: as it was read, else what the
    /// graphics card's decoder says it has.
    fn comb_format(&self) -> String {
        match self.comb_plan().map(|p| p.format.as_str()) {
            Some(f) if !f.is_empty() => f.into(),
            _ => match self.state.video.pixel_format.as_str() {
                "nv12" => "yuv420p".into(),
                "p010" | "p010le" => "yuv420p10".into(),
                _ => String::new(),
            },
        }
    }

    fn comb_vf(&self, comb: Comb, plays: bool) -> String {
        let fps = self.comb_plan().map(|p| p.fps).filter(|f| *f > 0.0).unwrap_or(self.file_fps);
        ah_comb::filters::mpv(comb, fps, &self.comb_format(), plays)
    }

    /// The whole list of a file's filters: its own colours first (dolby.rs),
    /// then these, and after them the smoothing of coarse blocks if that is on (one list in mpv: who sets it sets all).
    pub(super) fn all_filters(&self) -> String {
        [self.dolby.as_str(), self.comb_set.as_str(), self.deblock.as_str()].into_iter().filter(|f| !f.is_empty()).collect::<Vec<_>>().join(",")
    }

    /// What reading exactly needs then: no frame left out on the way (the
    /// filters would see others than when it plays), and two fives of a beat
    /// before the place.
    fn comb_seeks(comb: Comb) -> [(&'static str, &'static str); 2] {
        [
            ("hr-seek-framedrop", if comb == Comb::Whole { "yes" } else { "no" }),
            ("hr-seek-demuxer-offset", if matches!(comb, Comb::Film { beat: true, .. }) { "0.5" } else { "0" }),
        ]
    }

    /// For a file that opens at `start`: its own options.
    pub(super) fn comb_for_load(&mut self, path: &Path, start: f64) -> Option<String> {
        self.path = path.to_path_buf();
        self.file_fps = 0.0;
        self.state.video.pixel_format.clear();
        self.dolby.clear();
        let comb = self.comb_plan().map_or(Comb::Whole, |p| p.at(start));
        let before = std::mem::replace(&mut self.comb_now, comb);
        // (an ordinary file after an ordinary one: nothing is said at all)
        self.comb_used |= before != Comb::Whole || comb != Comb::Whole;
        if !self.comb_used {
            self.comb_set.clear();
            return None;
        }
        self.comb_plays = false;
        self.comb_set = self.comb_vf(comb, false);
        let vf = self.all_filters();
        let [a, b] = Self::comb_seeks(comb).map(|(k, v)| format!("{k}={v}"));
        Some(format!("vf=%{}%{vf},{a},{b}", vf.len()))
    }

    /// It is sent to this time.
    pub(super) fn comb_at(&mut self, t: f64) {
        let Some(comb) = self.comb_plan().map(|p| p.at(t)) else { return };
        let again = std::mem::take(&mut self.comb_plays) && matches!(comb, Comb::Film { beat: true, .. });
        self.comb_change(comb, again, false);
    }

    pub(super) fn comb_while(&mut self, t: f64) {
        let next = self.comb_plan().filter(|p| p.parts.len() > 1).map(|p| p.at(t + EARLY));
        if let Some(comb) = next.filter(|c| *c != self.comb_now && !self.state.paused && !self.state.seeking) {
            self.comb_plays = true;
            self.comb_change(comb, false, true);
        }
    }

    fn comb_change(&mut self, comb: Comb, again: bool, plays: bool) {
        if comb == self.comb_now && !again {
            return;
        }
        self.comb_now = comb;
        self.comb_used = true;
        for (k, v) in Self::comb_seeks(comb) {
            let _ = self.set_property(k, v);
        }
        self.comb_set = self.comb_vf(comb, plays);
        let _ = self.command(&["vf", "set", &self.all_filters()]);
        self.comb_rate();
    }

    /// The file's format or rate is known only now: the same filters, rightly
    /// fed. (Only what was missing is added, so it ends at once.)
    pub(super) fn comb_fed(&mut self) {
        if self.comb_now != Comb::Whole && self.comb_vf(self.comb_now, self.comb_plays).len() > self.comb_set.len() {
            // (one that has failed is kept as it is by mpv when it is given
            // again: first none)
            let _ = self.command(&["vf", "set", ""]);
            self.comb_change(self.comb_now, true, self.comb_plays);
        }
    }

    /// The pictures a second that are shown.
    pub(super) fn comb_rate(&mut self) {
        let fps = self.comb_plan().map(|p| p.fps).filter(|f| *f > 0.0 && self.comb_now != Comb::Whole).unwrap_or(self.file_fps);
        self.state.video.fps = fps * self.comb_now.pictures();
    }

    pub(super) fn comb_told(&mut self, path: &Path, plan: CombPlan) {
        let ours = self.path == path;
        // (a few files: what is on screen, what comes next, what was before)
        if self.combs.len() > 40 {
            let here = self.path.clone();
            self.combs.retain(|p, _| *p == here);
        }
        self.combs.insert(path.to_path_buf(), plan);
        if ours && !path.as_os_str().is_empty() {
            let comb = self.comb_plan().map_or(Comb::Whole, |p| p.at(self.state.position));
            // (its format or its rate is known only now: the same filters,
            // rightly fed)
            let again = comb != Comb::Whole && self.comb_vf(comb, self.comb_plays) != self.comb_set;
            if again || comb != self.comb_now {
                self.comb_plays = !self.state.paused;
                self.comb_change(comb, again, self.comb_plays);
            }
        }
    }
}
