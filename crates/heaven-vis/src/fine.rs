// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The fine stage map: a spectrogram with the place between the speakers
//! across instead of the time. Every bin of three spectra is put where its
//! sound is: at its true pitch (frequency reassignment: how fast its phase
//! turns gives the pitch far finer than the bin) and at its place (the balance
//! of the two channels). Nothing is smoothed over pitch or place, so a tone is
//! one cell, and what is spread out in the picture is spread out in the sound.
//!
//! A row is half a bin of the window high, but not under 1/48 octave: wide
//! cells in the bass, fine ones above. (A tone alone is placed far finer than
//! that; two bass tones closer than two bins, 12 Hz, are not told apart.)

use std::sync::Arc;

use realfft::num_complex::Complex;
use realfft::{RealFftPlanner, RealToComplex};

use crate::ring::Ring;

/// Places across, evenly from the left speaker (−1) to the right one (+1).
pub const FINE_PLACES: usize = 201;
/// The map moves on every this many 5 ms hops, and is sent every second time.
pub const FINE_EVERY: u64 = 2;

/// The pitches covered, Hz.
const LOW: f64 = 28.0;
const HIGH: f64 = 16_000.0;
/// Below the first a window of 171 ms is read, below the second one of 85 ms, above it 43 ms.
const CROSS: [f64; 2] = [420.0, 3200.0];
const WINDOWS: [f64; 3] = [0.1707, 0.0854, 0.0427];
/// No row is finer than 1/48 octave.
const FINEST: f64 = 0.0145;
/// The balance of a bin is averaged over this long; the map's own rise and fall. Seconds.
const PLACE_TAU: f32 = 0.09;
const UP_TAU: f32 = 0.008;
const DOWN_TAU: f32 = 0.06;
/// A value is `(dB + 110) * 255 / 110`.
pub const FINE_DB: f32 = 110.0;

struct Spectrum {
    n: usize,
    fft: Arc<dyn RealToComplex<f32>>,
    ones: Vec<f32>,
    buf: Vec<f32>,
    left: Vec<Complex<f32>>,
    right: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    norm: f32,
    bin_hz: f32,
    /// The bins read, and the pitches they may tell.
    bins: std::ops::Range<usize>,
    hz: [f32; 2],
    /// Per bin: the two powers and the cross power, averaged; the power now; the true pitch.
    avg: [Vec<f32>; 3],
    now: Vec<f32>,
    pitch: Vec<f32>,
}

pub(crate) struct Fine {
    spectra: [Spectrum; 3],
    edges: Vec<f32>,
    cells: Vec<f32>,
    hit: Vec<f32>,
    out: Vec<u8>,
    /// Per row now: energy, direct energy, and that times its place; the same,
    /// ringing on for a quarter of the window; how much is left after a step.
    row: Vec<[f32; 3]>,
    ring: Vec<[f32; 3]>,
    keep: Vec<f32>,
    line: Vec<u8>,
    alpha: f32,
    up: f32,
    down: f32,
}

impl Fine {
    pub fn new(planner: &mut RealFftPlanner<f32>, fs: f64, hop: usize) -> Self {
        let lens = WINDOWS.map(|s| 1usize << ((fs * s).log2().round() as u32));
        let mut edges = vec![LOW];
        while edges[edges.len() - 1] < HIGH {
            let f = edges[edges.len() - 1];
            let t = CROSS.iter().filter(|&&c| f >= c).count();
            edges.push(f + (0.5 * fs / lens[t] as f64).max(f * FINEST));
        }
        let spectra = std::array::from_fn(|t| {
            let n = lens[t];
            let m = 2 * n;
            let fft = planner.plan_fft_forward(m);
            let bin = fs / m as f64;
            let (lo, hi) = (
                if t == 0 { LOW } else { CROSS[t - 1] },
                if t == 2 { HIGH } else { CROSS[t] },
            );
            let nb = m / 2 + 1;
            Spectrum {
                n,
                ones: vec![1.0; n],
                buf: fft.make_input_vec(),
                left: fft.make_output_vec(),
                right: fft.make_output_vec(),
                scratch: fft.make_scratch_vec(),
                fft,
                // A Hann window's squares sum to 3/8 n; a sine of amplitude A reads A² in all.
                norm: (4.0 / (m as f64 * n as f64 * 0.375)) as f32,
                bin_hz: bin as f32,
                bins: ((lo / bin) as usize).saturating_sub(4).max(3)
                    ..((hi / bin) as usize + 5).min(nb - 3),
                hz: [lo as f32, hi as f32],
                avg: std::array::from_fn(|_| vec![0.0; nb]),
                now: vec![0.0; nb],
                pitch: vec![0.0; nb],
            }
        });
        let rows = edges.len() - 1;
        let dt = (FINE_EVERY as usize * hop) as f32 / fs as f32;
        let k = |tau: f32| 1.0 - (-dt / tau).exp();
        Fine {
            spectra,
            edges: edges.iter().map(|&f| f as f32).collect(),
            cells: vec![0.0; rows * FINE_PLACES],
            hit: vec![0.0; rows * FINE_PLACES],
            out: vec![0; rows * FINE_PLACES],
            row: vec![[0.0; 3]; rows],
            ring: vec![[0.0; 3]; rows],
            keep: edges[..rows]
                .iter()
                .map(|&f| {
                    let t = CROSS.iter().filter(|&&c| f >= c).count();
                    (-dt / (0.25 * WINDOWS[t] as f32)).exp()
                })
                .collect(),
            line: vec![0; rows * 2],
            alpha: k(PLACE_TAU),
            up: k(UP_TAU),
            down: k(DOWN_TAU),
        }
    }

    /// The edges of the rows, Hz: one more than there are rows.
    pub fn edges(&self) -> &[f32] {
        &self.edges
    }

    pub fn reset(&mut self) {
        for v in self.spectra.iter_mut().flat_map(|s| s.avg.iter_mut()) {
            v.fill(0.0);
        }
        self.cells.fill(0.0);
        self.ring.fill([0.0; 3]);
    }

    /// Move the map on to the sound around sample `c`.
    pub fn run(&mut self, ring: &Ring, c: i64, stereo: bool) {
        self.hit.fill(0.0);
        self.row.fill([0.0; 3]);
        let last = (FINE_PLACES - 1) as f32;
        for s in &mut self.spectra {
            s.read(ring, c, stereo, self.alpha);
            for j in s.bins.clone() {
                let f = s.pitch[j];
                if f < s.hz[0] || f >= s.hz[1] {
                    continue;
                }
                let mean = |v: &[f32]| 0.25 * (v[j - 1] + 2.0 * v[j] + v[j + 1]);
                let [ll, rr, lr] = [0, 1, 2].map(|i| mean(&s.avg[i]));
                let total = ll + rr;
                if total < 1e-14 {
                    continue;
                }
                let row = self.edges.partition_point(|&e| e <= f);
                if row == 0 || row >= self.edges.len() {
                    continue;
                }
                let row = row - 1;
                // As in `stage.rs`: the stronger principal direction, and how far it exceeds the other.
                let (d, x) = (ll - rr, 2.0 * lr);
                let share = ((d * d + x * x).sqrt() / total).min(1.0);
                let th = x.atan2(d) * 0.5;
                let p = th * (4.0 / std::f32::consts::PI) - 1.0;
                // Out of phase: the ear cannot place it, and here it would pile up on
                // a speaker's edge (the stage map puts it outside the speakers, where
                // nothing is drawn): it counts for the row's level, not for a place.
                let anti = (-x / total).clamp(0.0, 1.0);
                let r = &mut self.row[row];
                r[0] += s.now[j];
                if p < -1.0 {
                    continue;
                }
                let e = s.now[j] * share * share * share * (1.0 - 0.9 * anti);
                let at = (p + 1.0) * 0.5 * last;
                let i = (at as usize).min(FINE_PLACES - 2);
                let t = at - i as f32;
                let o = row * FINE_PLACES + i;
                self.hit[o] += e * (1.0 - t);
                self.hit[o + 1] += e * t;
                r[1] += e;
                r[2] += e * p;
            }
        }
        for (a, &x) in self.cells.iter_mut().zip(&self.hit) {
            *a += (x - *a) * if x > *a { self.up } else { self.down };
        }
        for (g, o) in self.line.chunks_exact_mut(2).enumerate() {
            let r = &mut self.ring[g];
            let k = self.keep[g];
            r[0] = (r[0] * k).max(self.row[g][0]);
            for i in 1..3 {
                r[i] = r[i] * k + self.row[g][i];
            }
            o[0] = byte(r[0]);
            let p = if r[1] > 0.0 { r[2] / r[1] } else { 0.0 };
            o[1] = (127.5 + 127.0 * p) as u8;
        }
    }

    /// The map: a byte per cell, `FINE_PLACES` per row, the lowest pitch first.
    pub fn map(&mut self) -> &[u8] {
        for (o, &a) in self.out.iter_mut().zip(&self.cells) {
            *o = byte(a);
        }
        &self.out
    }

    /// All the places together, for a spectrogram in time: per row its level
    /// and its mean place (0 the left speaker .. 255 the right).
    pub fn line(&self) -> &[u8] {
        &self.line
    }
}

/// A power as a byte, 0.43 dB a step (the logarithm is good to 0.03 dB).
fn byte(x: f32) -> u8 {
    if x < 1e-11 {
        return 0;
    }
    let b = x.to_bits();
    let m = f32::from_bits(b & 0x007f_ffff | 0x3f80_0000);
    let log2 = (b >> 23) as f32 - 127.0 + (-0.335_828_8 * m + 2.0) * m - 1.658_71;
    ((log2 * 3.0103 + FINE_DB) * (255.0 / FINE_DB)) as u8
}

impl Spectrum {
    fn read(&mut self, ring: &Ring, c: i64, stereo: bool, alpha: f32) {
        let start = c - (self.n / 2) as i64;
        for ch in 0..=stereo as usize {
            ring.windowed(ch, start, &self.ones, &mut self.buf);
            let out = if ch == 0 {
                &mut self.left
            } else {
                &mut self.right
            };
            // Lengths are fixed at construction, so this cannot fail.
            let _ = self
                .fft
                .process_with_scratch(&mut self.buf, out, &mut self.scratch);
        }
        let (l, r) = (&self.left, if stereo { &self.right } else { &self.left });
        let norm = self.norm;
        let reach = self.bins.start - 1..self.bins.end + 1;
        for j in reach {
            // The window is Hann's, put on in frequency: that gives the spectrum under the
            // window's slope with it, and the two tell how far the pitch lies from the bin.
            let at = |v: &[Complex<f32>]| {
                let (a, b) = (v[j - 2], v[j + 2]);
                let h = v[j] * 0.5 - (a + b) * 0.25;
                let d = a - b;
                let turn = -(d.re * h.re + d.im * h.im) * 0.5;
                (h, turn)
            };
            let ((hl, tl), (hr, tr)) = (at(l), at(r));
            let (pl, pr) = (hl.norm_sqr(), hr.norm_sqr());
            let cross = hl.re * hr.re + hl.im * hr.im;
            for (a, v) in self.avg.iter_mut().zip([pl, pr, cross]) {
                a[j] += alpha * (v * norm - a[j]);
            }
            let sum = pl + pr;
            self.now[j] = 0.5 * norm * sum;
            let off = if sum > 1e-20 { -(tl + tr) / sum } else { 0.0 };
            self.pitch[j] = (j as f32 + off.clamp(-4.0, 4.0)) * self.bin_hz;
        }
    }
}
