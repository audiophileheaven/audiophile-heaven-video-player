// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! One FFT tier: a window length, its Hann and Blackman–Harris windows and a
//! real FFT with preallocated buffers (no allocation per call).

use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use crate::ring::Ring;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Win {
    /// Hann: the display bands and onsets.
    Hann,
    /// 4-term Blackman–Harris (−92 dB side lobes): the spectrogram.
    Bh,
}

pub(crate) struct Tier {
    /// Window length in samples.
    pub n: usize,
    /// FFT length (window × zero padding).
    pub m: usize,
    /// Bin spacing of the padded FFT, Hz.
    pub bin_hz: f64,
    /// Resolution of the window, fs / n, Hz.
    pub res_hz: f64,
    fft: Arc<dyn RealToComplex<f32>>,
    hann: Vec<f32>,
    bh: Vec<f32>,
    norm_hann: f32,
    norm_bh: f32,
    buf: Vec<f32>,
    spec: Vec<Complex<f32>>,
    /// The other channel's spectrum, kept for the cross power.
    held: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
}

impl Tier {
    pub fn new(planner: &mut RealFftPlanner<f32>, n: usize, pad: usize, fs: f64) -> Self {
        let m = n * pad;
        let fft = planner.plan_fft_forward(m);
        let tau = std::f64::consts::TAU;
        // Periodic windows: the peak sits at index n/2, the frame's centre sample.
        let hann: Vec<f32> = (0..n)
            .map(|i| (0.5 - 0.5 * (tau * i as f64 / n as f64).cos()) as f32)
            .collect();
        let (a0, a1, a2, a3) = (0.35875, 0.48829, 0.14128, 0.01168);
        let bh: Vec<f32> = (0..n)
            .map(|i| {
                let x = tau * i as f64 / n as f64;
                (a0 - a1 * x.cos() + a2 * (2.0 * x).cos() - a3 * (3.0 * x).cos()) as f32
            })
            .collect();
        // A sine of amplitude A puts M·A²·Σw²/4 into the positive-frequency
        // bins (Parseval); this scale makes a band that holds all of it read A².
        let norm = |w: &[f32]| {
            (4.0 / (m as f64 * w.iter().map(|&v| v as f64 * v as f64).sum::<f64>())) as f32
        };
        let norm_hann = norm(&hann);
        let norm_bh = norm(&bh);
        let buf = fft.make_input_vec();
        let spec = fft.make_output_vec();
        let held = fft.make_output_vec();
        let scratch = fft.make_scratch_vec();
        Tier {
            n,
            m,
            bin_hz: fs / m as f64,
            res_hz: fs / n as f64,
            fft,
            hann,
            bh,
            norm_hann,
            norm_bh,
            buf,
            spec,
            held,
            scratch,
        }
    }

    /// Number of one-sided bins (DC to Nyquist).
    pub fn bins(&self) -> usize {
        self.m / 2 + 1
    }

    /// Calibrated power per bin of the window centred on sample `centre`.
    pub fn power(&mut self, ring: &Ring, ch: usize, centre: i64, win: Win, out: &mut [f32]) {
        let (w, norm) = match win {
            Win::Hann => (&self.hann, self.norm_hann),
            Win::Bh => (&self.bh, self.norm_bh),
        };
        ring.windowed(ch, centre - (self.n / 2) as i64, w, &mut self.buf);
        // Lengths are fixed at construction, so this cannot fail.
        let _ = self
            .fft
            .process_with_scratch(&mut self.buf, &mut self.spec, &mut self.scratch);
        for (o, c) in out.iter_mut().zip(self.spec.iter()) {
            *o = c.norm_sqr() * norm;
        }
    }

    /// Hann power of both channels, and Re(L·R*) per bin on the same scale
    /// (it equals the power when L and R are the same signal).
    pub fn power_pair(
        &mut self,
        ring: &Ring,
        centre: i64,
        out: &mut [Vec<f32>; 2],
        cross: &mut [f32],
    ) {
        let [l, r] = out;
        self.power(ring, 0, centre, Win::Hann, l);
        std::mem::swap(&mut self.spec, &mut self.held);
        self.power(ring, 1, centre, Win::Hann, r);
        let norm = self.norm_hann;
        for ((o, a), b) in cross.iter_mut().zip(&self.held).zip(&self.spec) {
            *o = (a.re * b.re + a.im * b.im) * norm;
        }
    }
}
