// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Known test signals (sine, white and exactly pink noise) and a small WAV
//! writer, for the tests and the lab's test files. Not used by the analysis.

use realfft::RealFftPlanner;

/// Deterministic xorshift64* generator.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    /// Uniform in [0, 1).
    pub fn uniform(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Standard normal (Box–Muller).
    pub fn gauss(&mut self) -> f64 {
        let u1 = self.uniform().max(1e-300);
        let u2 = self.uniform();
        (-2.0 * u1.ln()).sqrt() * (std::f64::consts::TAU * u2).cos()
    }
}

pub fn sine(fs: f64, freq: f64, amp: f64, phase: f64, len: usize) -> Vec<f32> {
    (0..len)
        .map(|n| (amp * (std::f64::consts::TAU * freq * n as f64 / fs + phase).sin()) as f32)
        .collect()
}

pub fn white(len: usize, rms: f64, seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    (0..len).map(|_| (rms * r.gauss()) as f32).collect()
}

/// Pink noise with an exactly 1/f power spectrum from `f_lo` to 0.49·fs,
/// synthesised in the frequency domain (random phases). `len` must be even;
/// the result repeats with period `len`.
pub fn pink(fs: f64, len: usize, rms: f64, f_lo: f64, seed: u64) -> Vec<f32> {
    let mut r = Rng::new(seed);
    let mut planner = RealFftPlanner::<f64>::new();
    let ifft = planner.plan_fft_inverse(len);
    let mut sp = ifft.make_input_vec(); // len/2 + 1 complex bins, all zero
    let mut x = ifft.make_output_vec();
    let half = len / 2;
    for (j, s) in sp.iter_mut().enumerate().take(half).skip(1) {
        let f = j as f64 * fs / len as f64;
        if f >= f_lo && f <= 0.49 * fs {
            let a = 1.0 / f.sqrt();
            let ph = std::f64::consts::TAU * r.uniform();
            *s = realfft::num_complex::Complex::new(a * ph.cos(), a * ph.sin());
        }
    }
    let _ = ifft.process(&mut sp, &mut x);
    let ms = x.iter().map(|v| v * v).sum::<f64>() / len as f64;
    let g = rms / ms.sqrt();
    x.iter().map(|v| (v * g) as f32).collect()
}

/// Write 24-bit PCM WAV. `chans` are the channels (same length).
pub fn write_wav24(path: &std::path::Path, fs: u32, chans: &[&[f32]]) -> std::io::Result<()> {
    use std::io::Write;
    let nch = chans.len() as u16;
    let n = chans.first().map_or(0, |c| c.len());
    let data_len = n as u32 * nch as u32 * 3;
    let mut w = std::io::BufWriter::new(std::fs::File::create(path)?);
    w.write_all(b"RIFF")?;
    w.write_all(&(36 + data_len).to_le_bytes())?;
    w.write_all(b"WAVEfmt ")?;
    w.write_all(&16u32.to_le_bytes())?;
    w.write_all(&1u16.to_le_bytes())?;
    w.write_all(&nch.to_le_bytes())?;
    w.write_all(&fs.to_le_bytes())?;
    w.write_all(&(fs * nch as u32 * 3).to_le_bytes())?;
    w.write_all(&(nch * 3).to_le_bytes())?;
    w.write_all(&24u16.to_le_bytes())?;
    w.write_all(b"data")?;
    w.write_all(&data_len.to_le_bytes())?;
    let mut r = Rng::new(0x5eed);
    for i in 0..n {
        for c in chans {
            // TPDF dither at 24 bits.
            let d = r.uniform() - r.uniform();
            let v = (c[i] as f64 * 8_388_607.0 + d)
                .round()
                .clamp(-8_388_608.0, 8_388_607.0) as i32;
            w.write_all(&v.to_le_bytes()[..3])?;
        }
    }
    w.flush()
}
