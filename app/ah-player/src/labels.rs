// SPDX-License-Identifier: GPL-3.0-or-later
//! Which film time each of mpv's frames has. mpv hands a frame over without
//! it; what it tells is the time it stands at, as a notice of its own that
//! races the frame. The notices are kept in order and matched to the frames
//! by the time each frame is to be seen at.
//!
//! Good to a frame, in steady play. The paused picture's time is counted from
//! mpv's own position (ah_interp::live, `still_time`).

use std::collections::VecDeque;

#[derive(Default)]
pub struct Labels {
    /// told, not yet matched to a frame
    told: VecDeque<f64>,
    /// the last one told
    newest: Option<f64>,
    /// the last frame's (time to be seen at, film time)
    last: Option<(f64, f64)>,
    /// a seek: the next one told is the time asked for
    asked: bool,
}

impl Labels {
    /// mpv's notices since the last call (NaN: a new file; infinity: a seek).
    pub fn told(&mut self, times: impl IntoIterator<Item = f64>) {
        for v in times {
            if !v.is_finite() {
                *self = Self { asked: v.is_infinite(), ..Self::default() };
            } else if !std::mem::take(&mut self.asked) {
                self.told.push_back(v);
                self.newest = Some(v);
                if self.told.len() > 32 {
                    self.told.pop_front();
                }
            }
        }
    }

    /// A new speed, played on after a pause: the times to be seen at say
    /// nothing about the film's across that.
    pub fn new_clock(&mut self) {
        self.last = None;
    }

    /// The times up to this one belong to the frame just drawn (a still).
    pub fn passed(&mut self, t: f64, frame: f64) {
        while self.told.front().is_some_and(|v| *v <= t + 0.5 * frame) {
            self.told.pop_front();
        }
    }

    /// The film time of the frame drawn now. `seen`: when it is to be seen
    /// (None: a still); `frame`: one frame in seconds.
    pub fn next(&mut self, seen: Option<f64>, frame: f64, speed: f64) -> Option<f64> {
        let predicted = self.last.zip(seen).map(|((r, p), s)| p + (s - r) * speed.max(0.01));
        // mpv's own times come first. The one nearest the prediction (within
        // two frames) is this frame's, and those before it belong to frames
        // mpv let go; one far from it means the prediction is off (a gap the
        // times to be seen at do not show), so the notices win. Only when
        // there is none (mpv merged two) the prediction stays.
        let mut p = match predicted {
            Some(want) if !self.told.is_empty() => {
                let (i, d) = self.told.iter().enumerate().map(|(i, v)| (i, (v - want).abs())).fold((0, f64::MAX), |b, x| if x.1 < b.1 { x } else { b });
                if d <= 2.0 * frame {
                    self.told.drain(..i);
                }
                self.told.pop_front()
            }
            Some(_) => predicted,
            None => self.told.pop_front(),
        };
        // mpv holds one frame ready beside the one it hands over, no more: a
        // time further behind its newest is one of a frame that never came
        // (after a rough start every frame had a time two to nine behind).
        // Not so where the next one is all that waits and this one is where
        // it was expected: a film whose rate varies
        let expected = self.told.len() <= 1 && p.zip(predicted).is_some_and(|(p, w)| (p - w).abs() < 0.5 * frame);
        if let (Some(t), Some(newest), Some(_)) = (p, self.newest, seen)
            && t < newest - 1.5 * frame
            && !expected
        {
            let t = newest - frame;
            let t = self.told.iter().copied().find(|v| (v - t).abs() < 0.5 * frame).unwrap_or(t);
            self.passed(t, 0.0);
            p = Some(t);
        }
        if let (Some(p), Some(s)) = (p, seen) {
            self.last = Some((s, p));
        }
        p
    }

    pub fn waiting(&self) -> impl Iterator<Item = &f64> {
        self.told.iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const F: f64 = 1.0 / 60.0;

    #[test]
    fn in_step_and_through_a_gap() {
        let mut l = Labels::default();
        l.told([1.0]);
        assert_eq!(l.next(Some(10.0), F, 1.0), Some(1.0));
        l.told([1.017, 1.033]);
        assert_eq!(l.next(Some(10.017), F, 1.0), Some(1.017));
        // two frames let go: their times go with them
        l.told([1.05, 1.067, 1.083]);
        assert_eq!(l.next(Some(10.067), F, 1.0), Some(1.067));
        assert_eq!(l.next(Some(10.083), F, 1.0), Some(1.083));
        // a notice that is late: the frame's own time, from the one before
        assert!((l.next(Some(10.1), F, 1.0).unwrap() - 1.1).abs() < 1e-3);
        // at another speed
        l.new_clock();
        l.told([1.1, 1.117]);
        assert_eq!(l.next(Some(10.115), F, 2.0), Some(1.1));
        assert_eq!(l.next(Some(10.123), F, 2.0), Some(1.117));
    }

    /// Two real starts on a busy machine (25 Dec 2026), the film's frame
    /// numbers in the picture: 9 where the first notice said 0.
    #[test]
    fn a_rough_start() {
        let mut l = Labels::default();
        l.told([0.0, 0.017, 0.033, 0.067, 0.167]);
        assert_eq!((l.next(Some(1.998), F, 1.0).unwrap() * 60.0).round(), 9.0);
        // 24 frames a second, two behind for good before
        let f = 1001.0 / 24000.0;
        let mut l = Labels::default();
        l.told([0.0]);
        assert_eq!(l.next(Some(1.492), f, 1.0), Some(0.0));
        l.told([0.042, 0.083]);
        l.next(Some(1.735), f, 1.0);
        l.told([0.125, 0.209]);
        assert!(l.next(Some(1.992), f, 1.0).unwrap() > 0.16);
        l.told([0.25]);
        assert!(l.next(Some(2.0366), f, 1.0).unwrap() > 0.2);
        // a new file: nothing of before counts
        l.told([f64::NAN, 50.0]);
        assert_eq!(l.next(Some(3.0), f, 1.0), Some(50.0));
        // a seek: nor does the time asked for
        l.told([f64::INFINITY, 6.793]);
        assert_eq!(l.next(Some(9.6563), f, 1.0), None);
        l.told([8.05, 8.091]);
        assert_eq!(l.next(Some(9.7417), f, 1.0), Some(8.05));
    }

    /// A rate that varies: the next picture is told of, 100 ms further on.
    #[test]
    fn a_long_picture() {
        let mut l = Labels::default();
        l.told([2.0]);
        l.next(Some(20.0), 1.0 / 30.0, 1.0);
        l.told([2.033, 2.133]);
        assert_eq!(l.next(Some(20.033), 1.0 / 30.0, 1.0), Some(2.033));
        assert_eq!(l.next(Some(20.133), 1.0 / 30.0, 1.0), Some(2.133));
    }

    /// A still (paused): the time asked for, however old.
    #[test]
    fn a_still_takes_what_is_there() {
        let mut l = Labels::default();
        l.told([5.0, 9.0]);
        assert_eq!(l.next(None, F, 1.0), Some(5.0));
        l.passed(9.0, F);
        assert_eq!((l.next(None, F, 1.0), l.waiting().count()), (None, 0));
    }
}
