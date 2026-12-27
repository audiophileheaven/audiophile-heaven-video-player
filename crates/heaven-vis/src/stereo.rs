// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Stereo image: correlation, width, mid and side levels, integrated over
//! about 300 ms (one-pole per hop).

pub(crate) struct Stereo {
    alpha: f64,
    ll: f64,
    rr: f64,
    lr: f64,
}

/// Integration time of the stereo statistics, seconds.
pub const STEREO_TAU: f64 = 0.3;

impl Stereo {
    pub fn new(fs: f64, hop: usize) -> Self {
        Stereo {
            alpha: 1.0 - (-(hop as f64) / (STEREO_TAU * fs)).exp(),
            ll: 0.0,
            rr: 0.0,
            lr: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.ll = 0.0;
        self.rr = 0.0;
        self.lr = 0.0;
    }

    /// Feed one hop's sums of L², R², L·R over `n` samples.
    pub fn hop(&mut self, sll: f64, srr: f64, slr: f64, n: usize) {
        let k = 1.0 / n.max(1) as f64;
        let a = self.alpha;
        self.ll += a * (sll * k - self.ll);
        self.rr += a * (srr * k - self.rr);
        self.lr += a * (slr * k - self.lr);
    }

    /// +1 mono, 0 unrelated, −1 out of phase. 0 when either side is silent.
    pub fn correlation(&self) -> f32 {
        let d = self.ll * self.rr;
        if d < 1e-18 {
            0.0
        } else {
            (self.lr / d.sqrt()).clamp(-1.0, 1.0) as f32
        }
    }

    fn mm(&self) -> f64 {
        ((self.ll + self.rr + 2.0 * self.lr) / 2.0).max(0.0)
    }

    fn ss(&self) -> f64 {
        ((self.ll + self.rr - 2.0 * self.lr) / 2.0).max(0.0)
    }

    /// RMS of M = (L+R)/√2.
    pub fn mid_rms(&self) -> f32 {
        self.mm().sqrt() as f32
    }

    /// RMS of S = (L−R)/√2.
    pub fn side_rms(&self) -> f32 {
        self.ss().sqrt() as f32
    }

    /// S_rms / M_rms: 0 mono, 1 unrelated equal channels, large out of phase (capped at 10).
    pub fn width(&self) -> f32 {
        let (m, s) = (self.mm(), self.ss());
        if m + s < 1e-18 {
            0.0
        } else if m < 1e-18 {
            10.0
        } else {
            ((s / m).sqrt() as f32).min(10.0)
        }
    }
}
