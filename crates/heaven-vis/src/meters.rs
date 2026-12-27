// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Level meters with real ballistics: VU, PPM Type I and II, and the true-peak
//! oversampler (which also feeds the stereo scope its analog-like trace).

use crate::ring::Ring;

/// VU damping. With `VU_OMEGA` this meets IEC 60268-17: 99% of a step at
/// 300 ms and about 1.25% overshoot (a derivation gives ζ ≈ 0.81, ωn ≈ 13.6;
/// these values hit both numbers more exactly, see the tests).
pub const VU_ZETA: f64 = 0.8125;
/// VU natural frequency, rad/s (about 2.15 Hz).
pub const VU_OMEGA: f64 = 13.5;
/// Full-wave average to RMS for a sine: π / (2√2). A sine reads its RMS.
pub const VU_SCALE: f64 = std::f64::consts::PI / (2.0 * std::f64::consts::SQRT_2);

/// The VU needle: the rectified input through a second-order low-pass
/// (Lobdell & Allen). Exact zero-order-hold discretisation, f64 state, so the
/// needle moves the same at any sample rate. Its output is the needle; draw it
/// as is, with no extra smoothing. The analyzer feeds it the ×4 oversampled
/// stream, so a sampled sine rectifies to its true average at any frequency.
#[derive(Clone, Debug)]
pub struct Vu {
    phi: [f64; 4],
    gam: [f64; 2],
    st: [[f64; 2]; 2],
}

impl Vu {
    pub fn new(fs: f64) -> Self {
        Self::with(fs, VU_ZETA, VU_OMEGA)
    }

    pub fn with(fs: f64, zeta: f64, wn: f64) -> Self {
        let t = 1.0 / fs;
        let s = zeta * wn;
        let wd = wn * (1.0 - zeta * zeta).sqrt();
        let e = (-s * t).exp();
        let (sn, cs) = (wd * t).sin_cos();
        let p00 = e * (cs + s / wd * sn);
        let p01 = e * sn / wd;
        let p10 = -e * wn * wn / wd * sn;
        let p11 = e * (cs - s / wd * sn);
        // Γ = A⁻¹ (Φ − I) B with B = [0, ωn²]; the fixed point of a unit input is [1, 0].
        let g0 = 1.0 - p00;
        let g1 = -p10;
        Vu {
            phi: [p00, p01, p10, p11],
            gam: [g0, g1],
            st: [[0.0; 2]; 2],
        }
    }

    #[inline]
    pub fn process(&mut self, ch: usize, x: f32) {
        let u = (x.abs() as f64) * VU_SCALE;
        let [y, v] = self.st[ch];
        let p = &self.phi;
        self.st[ch] = [
            p[0] * y + p[1] * v + self.gam[0] * u,
            p[2] * y + p[3] * v + self.gam[1] * u,
        ];
    }

    /// Needle value, linear: a sine of peak A reads A/√2.
    pub fn value(&self, ch: usize) -> f32 {
        self.st[ch][0] as f32
    }

    pub fn reset(&mut self) {
        self.st = [[0.0; 2]; 2];
    }
}

/// PPM type (IEC 60268-10).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PpmType {
    /// Type I (DIN 45406): 5 ms integration, falls 20 dB in 1.7 s.
    I,
    /// Type II (BBC): 10 ms integration, falls 24 dB in 2.8 s.
    II,
}

/// Attack time constant of the peak rectifier, Type I. Fitted so 5 kHz tone
/// bursts of 5 ms and 10 ms read −2 and −1 dB (−2.16 and −0.80 here, the best
/// one pole can do). A DC step would suggest 3–4 ms; a peak rectifier charges
/// only near the crests of a tone, so the constant is shorter.
pub const PPM1_TAU: f64 = 0.001_45;
/// Type II: a 5 ms burst reads −4 dB.
pub const PPM2_TAU: f64 = 0.002_5;

/// Quasi-peak meter: a peak rectifier that charges with `tau` and falls
/// linearly in dB. Runs on the oversampled signal, so inter-sample peaks count.
#[derive(Clone, Debug)]
pub struct Ppm {
    att: f64,
    dec: f64,
    /// Calibration: a steady tone reads its peak (the rectifier droops a
    /// little between crests; the droop is the same at every frequency).
    gain: f64,
    y: [f64; 2],
}

impl Ppm {
    /// `rate` is the rate of the samples it is fed (the oversampled rate).
    pub fn new(kind: PpmType, rate: f64) -> Self {
        let (tau, fall_db, fall_s) = match kind {
            PpmType::I => (PPM1_TAU, 20.0, 1.7),
            PpmType::II => (PPM2_TAU, 24.0, 2.8),
        };
        let mut p = Ppm {
            att: 1.0 - (-1.0 / (rate * tau)).exp(),
            dec: 10f64.powf(-(fall_db / fall_s) / (20.0 * rate)),
            gain: 1.0,
            y: [0.0; 2],
        };
        // Settle on a 1 kHz tone for 0.2 s and take the reading over its last 10 ms.
        let n = (rate * 0.2) as usize;
        let mut top = 0.0f64;
        for i in 0..n {
            let v = (std::f64::consts::TAU * 1000.0 * i as f64 / rate)
                .sin()
                .abs();
            p.process(0, v as f32);
            if i > n - (rate * 0.01) as usize {
                top = top.max(p.y[0]);
            }
        }
        p.gain = 1.0 / top;
        p.y = [0.0; 2];
        p
    }

    #[inline]
    pub fn process(&mut self, ch: usize, v_abs: f32) {
        let v = v_abs as f64;
        let y = &mut self.y[ch];
        if v > *y {
            *y += (v - *y) * self.att;
        } else {
            *y *= self.dec;
        }
    }

    /// Reading, linear (a steady sine of peak A reads A).
    pub fn value(&self, ch: usize) -> f32 {
        (self.y[ch] * self.gain) as f32
    }

    pub fn reset(&mut self) {
        self.y = [0.0; 2];
    }
}

/// Polyphase interpolator for true peak (ITU-R BS.1770 Annex 2 measures with
/// oversampling): a Kaiser-windowed sinc, `TAPS` taps per phase. Phase 0 is
/// the input sample itself.
#[derive(Clone, Debug)]
pub struct Oversampler {
    pub factor: usize,
    kernel: Vec<f32>,
}

/// Taps per phase (16 input samples around each output point).
pub const OS_TAPS: usize = 16;

impl Oversampler {
    /// ×4 up to 48 kHz, ×2 up to 96 kHz, ×1 above (192 kHz is already fine).
    pub fn for_rate(fs: f64) -> Self {
        let factor = if fs <= 50_000.0 {
            4
        } else if fs <= 100_000.0 {
            2
        } else {
            1
        };
        Self::new(factor)
    }

    pub fn new(factor: usize) -> Self {
        let beta = 8.0;
        let half = OS_TAPS as f64 / 2.0;
        let i0b = bessel_i0(beta);
        let mut kernel = vec![0.0f32; factor * OS_TAPS];
        for p in 0..factor {
            let row = &mut kernel[p * OS_TAPS..(p + 1) * OS_TAPS];
            let mut sum = 0.0f64;
            let mut vals = [0.0f64; OS_TAPS];
            for (j, v) in vals.iter_mut().enumerate() {
                // Offset from the output point to input sample (i - half + 1 + j).
                let tau = p as f64 / factor as f64 + half - 1.0 - j as f64;
                let r = (tau / half).clamp(-1.0, 1.0);
                let win = bessel_i0(beta * (1.0 - r * r).sqrt()) / i0b;
                let sinc = if tau.abs() < 1e-12 {
                    1.0
                } else {
                    let x = std::f64::consts::PI * tau;
                    x.sin() / x
                };
                *v = sinc * win;
                sum += *v;
            }
            for (o, v) in row.iter_mut().zip(vals.iter()) {
                *o = if p == 0 { *v as f32 } else { (*v / sum) as f32 };
            }
        }
        Oversampler { factor, kernel }
    }

    /// Input samples the interpolator reads after the current one.
    pub fn lookahead(&self) -> usize {
        OS_TAPS / 2
    }

    /// The `factor` points from sample `i` (inclusive) to `i + 1` (exclusive).
    #[inline]
    pub(crate) fn run(&self, ring: &Ring, ch: usize, i: i64, out: &mut [f32]) {
        out[0] = ring.get(ch, i);
        if self.factor == 1 {
            return;
        }
        let base = i - (OS_TAPS / 2) as i64 + 1;
        let mut x = [0.0f32; OS_TAPS];
        for (j, v) in x.iter_mut().enumerate() {
            *v = ring.get(ch, base + j as i64);
        }
        for (p, o) in out.iter_mut().enumerate().take(self.factor).skip(1) {
            let k = &self.kernel[p * OS_TAPS..(p + 1) * OS_TAPS];
            let mut acc = 0.0f32;
            for (a, b) in x.iter().zip(k) {
                acc += a * b;
            }
            *o = acc;
        }
    }

    /// Interpolate a plain buffer (tests and offline use): `factor` points per input sample.
    pub fn upsample(&self, x: &[f32], out: &mut Vec<f32>) {
        out.clear();
        let n = x.len() as i64;
        let get = |i: i64| if i < 0 || i >= n { 0.0 } else { x[i as usize] };
        for i in 0..n {
            out.push(get(i));
            let base = i - (OS_TAPS / 2) as i64 + 1;
            for p in 1..self.factor {
                let k = &self.kernel[p * OS_TAPS..(p + 1) * OS_TAPS];
                let mut acc = 0.0f32;
                for (j, kv) in k.iter().enumerate() {
                    acc += get(base + j as i64) * kv;
                }
                out.push(acc);
            }
        }
    }
}

fn bessel_i0(x: f64) -> f64 {
    let mut sum = 1.0;
    let mut term = 1.0;
    let q = x * x / 4.0;
    for k in 1..64 {
        term *= q / (k as f64 * k as f64);
        sum += term;
        if term < sum * 1e-17 {
            break;
        }
    }
    sum
}
