// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Onsets: spectral flux in the SuperFlux style (Böck & Widmer 2013; ideas
//! only, our own code). Log magnitudes in 48 log-spaced bands from the short
//! tiers, a 3-band maximum filter on the frame two hops back, rises only.
//! Peak picking looks 30 ms ahead, which the analyzer provides by running the
//! short tiers ahead of the frame it emits.

/// Frames of history kept for novelty (more than the ±30 ms and 100 ms windows).
const NOV_LEN: usize = 64;
const LAG: usize = 2;

pub(crate) struct Onset {
    nb: usize,
    lambda: f32,
    hist: [Vec<f32>; LAG + 1],
    cur: Vec<f32>,
    nov: [f32; NOV_LEN],
    pushed: u64,
    last: i64,
    /// ± frames for the local maximum (30 ms at 5 ms hops).
    pub w: usize,
    /// Frames averaged for the threshold (100 ms).
    avg: usize,
    /// Smallest gap between onsets in frames (50 ms).
    gap: usize,
    /// Margin above the running mean, per band. Stationary pink and white noise
    /// rise at most 0.10 and 0.13 per band above their mean (measured); a
    /// stick-like ping over −30 dBFS noise gives about 3.9.
    delta: f32,
}

impl Onset {
    pub fn new(nb: usize, w: usize) -> Self {
        Onset {
            nb,
            lambda: 1.0e4,
            hist: std::array::from_fn(|_| vec![0.0; nb]),
            cur: vec![0.0; nb],
            nov: [0.0; NOV_LEN],
            pushed: 0,
            last: i64::MIN / 2,
            w,
            avg: 20,
            gap: 10,
            delta: 0.15,
        }
    }

    pub fn reset(&mut self) {
        for h in &mut self.hist {
            h.fill(0.0);
        }
        self.nov = [0.0; NOV_LEN];
        self.pushed = 0;
        self.last = i64::MIN / 2;
    }

    /// Band energies (amplitude² re full scale) of frame `k`; frames arrive in order.
    pub fn push(&mut self, k: u64, energies: &[f32]) {
        for (c, &e) in self.cur.iter_mut().zip(energies) {
            *c = (1.0 + self.lambda * e.max(0.0).sqrt()).ln();
        }
        let prev = &self.hist[(k as usize + LAG + 1 - LAG) % (LAG + 1)];
        let nb = self.nb;
        let mut d = 0.0f32;
        for b in 0..nb {
            let lo = b.saturating_sub(1);
            let hi = (b + 1).min(nb - 1);
            let m = prev[lo].max(prev[b]).max(prev[hi]);
            d += (self.cur[b] - m).max(0.0);
        }
        let slot = k as usize % (LAG + 1);
        self.hist[slot].copy_from_slice(&self.cur);
        self.nov[k as usize % NOV_LEN] = d;
        self.pushed = k + 1;
    }

    /// Decide frame `k` (needs novelty up to `k + w`). Returns (onset, novelty, threshold).
    pub fn decide(&mut self, k: u64) -> (bool, f32, f32) {
        let d = self.nov[k as usize % NOV_LEN];
        let ki = k as i64;
        let mut is_max = self.pushed > k + self.w as u64 && d > 0.0;
        if is_max {
            for j in (ki - self.w as i64)..=(ki + self.w as i64) {
                if j < 0 || j == ki {
                    continue;
                }
                let v = self.nov[j as usize % NOV_LEN];
                // Earlier equal values win, so a plateau gives one onset.
                if v > d || (j < ki && v >= d) {
                    is_max = false;
                    break;
                }
            }
        }
        let mut sum = 0.0f32;
        let mut n = 0;
        for j in (ki - self.avg as i64)..ki {
            if j >= 0 {
                sum += self.nov[j as usize % NOV_LEN];
                n += 1;
            }
        }
        let mean = if n > 0 { sum / n as f32 } else { 0.0 };
        let thr = mean + self.delta * self.nb as f32;
        let onset = is_max && d >= thr && ki - self.last >= self.gap as i64;
        if onset {
            self.last = ki;
        }
        (onset, d, thr)
    }
}
