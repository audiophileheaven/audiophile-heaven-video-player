// SPDX-License-Identifier: GPL-3.0-or-later
//! The seek line of a song is its waveform: bars as high as the song is loud
//! there, gold as far as it is heard. Read as the Turntable reads it
//! (song.rs): once, quietly, on a thread of its own; until it is there, a
//! quiet row of low bars, which then rise. A video, and a song that can't be
//! read, keep the plain line. Settings, Controls, turns it off.

use std::path::PathBuf;
use std::rc::Rc;

use ah_video::{AudioStream, TrackKind, VideoEngine};
use slint::{Model, ModelRc, VecModel};

use crate::app::App;
use crate::vis::song::{Curve, Song};
use crate::PlayerWindow;

/// How many bars.
const BARS: usize = 160;
/// A bar's height before the song is read, and of silence.
const REST: f32 = 0.03;

pub struct Wave {
    song: Song,
    bars: Rc<VecModel<f32>>,
    /// the read last drawn
    drawn: Option<(PathBuf, u64)>,
    /// a song that can't be read: it has the plain line
    plain: Option<PathBuf>,
    on: bool,
}

impl Default for Wave {
    fn default() -> Self {
        Wave { song: Song::new(), bars: Rc::new(VecModel::from(vec![REST; BARS])), drawn: None, plain: None, on: false }
    }
}

/// The bars of a song's curve: the mean loudness (RMS) of each stretch, in
/// dB, from 30 below the loudest one. (Not the peaks: a loud modern master's
/// are all at the top, while its loudness still moves.)
fn bars(c: &Curve) -> Option<Vec<f32>> {
    let (l, r) = (c.left.as_ref()?, c.right.as_ref()?);
    let n = l.len().min(r.len());
    if n < BARS {
        return None;
    }
    let mean = |b: usize| {
        let (from, to) = (b * n / BARS, (b + 1) * n / BARS);
        let sum: f32 = (from..to).map(|i| (l[i] * l[i] + r[i] * r[i]) / 2.0).sum();
        (sum / (to - from) as f32).sqrt()
    };
    let all: Vec<f32> = (0..BARS).map(mean).collect();
    let top = all.iter().copied().fold(1e-9, f32::max);
    Some(all.iter().map(|v| (1.0 + 20.0 * (v / top).max(1e-6).log10() / 30.0).clamp(REST, 1.0)).collect())
}

impl App {
    /// The song's stream, as ffmpeg counts them.
    fn wave_stream(&self) -> Option<AudioStream> {
        let audio = self.engine.tracks().into_iter().filter(|t| t.kind == TrackKind::Audio);
        audio.enumerate().find(|(_, t)| t.selected).map(|(i, t)| if t.external { AudioStream::Unreadable } else { AudioStream::Nth(i as i64) })
    }

    /// Every housekeeping tick.
    pub fn wave_tick(&mut self, ui: &PlayerWindow) {
        // (the tracks are still the last song's)
        if self.engine.changing() {
            return;
        }
        let file = self.current.clone().filter(|p| self.settings.seek_wave && self.audio_only() && crate::vis::feed::local(p) && self.wave.plain.as_ref() != Some(p));
        let on = file.is_some();
        if on != self.wave.on {
            self.wave.on = on;
            ui.set_wave_on(on);
            if on {
                ui.set_wave(ModelRc::from(self.wave.bars.clone()));
            } else {
                self.wave.song.stop();
                self.wave.drawn = None;
            }
        }
        let Some(file) = file else { return };
        // (its tracks are parsed once: until its stream is known)
        let known = self.wave.drawn.as_ref().is_some_and(|d| d.0 == file);
        if !known {
            self.wave.song.want(&file, self.wave_stream());
        }
        if self.wave.song.unreadable() {
            self.wave.plain = Some(file);
            return;
        }
        let version = self.wave.song.version();
        if self.wave.drawn.as_ref().is_some_and(|d| d.0 == file && d.1 == version) {
            return;
        }
        let new = bars(&self.wave.song.now());
        if known || new.is_some() || self.wave.song.asked() {
            self.wave.drawn = Some((file, version));
        }
        for i in 0..BARS {
            let v = new.as_ref().map_or(REST, |b| b[i]);
            if self.wave.bars.row_data(i).is_some_and(|old| (old - v).abs() > 1e-4) {
                self.wave.bars.set_row_data(i, v);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn curve(f: impl Fn(usize) -> f32) -> Curve {
        let v = Arc::new((0..2048).map(f).collect::<Vec<_>>());
        Curve { left: Some(v.clone()), right: Some(v), ..Default::default() }
    }

    #[test]
    fn loud_quiet_and_silent() {
        // the first half loud, then 15 dB less, then nothing
        let b = bars(&curve(|i| if i < 1024 { 0.8 } else if i < 1536 { 0.8 * 0.1778 } else { 0.0 })).unwrap();
        assert_eq!(b.len(), BARS);
        assert!((b[10] - 1.0).abs() < 1e-3 && (b[100] - 0.5).abs() < 0.01 && b[150] == REST, "{} {} {}", b[10], b[100], b[150]);
        assert!(bars(&Curve::default()).is_none());
        // silence from end to end
        assert!(bars(&curve(|_| 0.0)).unwrap().iter().all(|v| *v == REST));
    }
}
