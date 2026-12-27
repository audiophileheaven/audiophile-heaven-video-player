// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The stage map: how loud it is at every place between the two speakers, for
//! every pitch, 50 times a second.
//!
//! A pitch band usually holds several sounds, so one position per band is an
//! average that stands where nothing plays. Here every fine frequency bin gets
//! its own place (from the balance of the two channels) and its energy is
//! added up there, so two guitars on opposite sides stay two.
//!
//! What counts is the direct sound. In each bin the two channels' powers and
//! cross power split what comes from one place from what is the same on
//! neither side (reverb, spread-out sound): the part in excess, squared, is
//! what is shown. After a sound ends, what is left of it in the room falls
//! away faster than it does in the air, as the ear, too, hears a sound where it
//! starts and lets the room go (the precedence effect).

use realfft::RealFftPlanner;

use crate::layout::{Choice, Layout};
use crate::ring::Ring;
use crate::tier::Tier;

/// Pitches of the map: 1/6 octave, 60 bands centred on 1 kHz, as the display bands.
pub const STAGE_BANDS: usize = 60;
/// Places across the stage, evenly from `-STAGE_SPAN` to `+STAGE_SPAN`.
pub const STAGE_PLACES: usize = 61;
/// The left speaker is at −1 and the right one at +1 (a constant-power pan
/// pot's scale); sound out of phase stands, faintly, between them and the map's edge.
pub const STAGE_SPAN: f32 = 1.25;
/// One map every this many 5 ms hops.
pub const STAGE_EVERY: u64 = 4;

/// Bins below this are read from the long tier (171 ms), and below the second
/// from a window of 85 ms, above it from one of 43 ms.
const CROSS: [f64; 2] = [420.0, 3200.0];
/// The balance of a bin is averaged over about this long, seconds.
const PLACE_TAU: f32 = 0.04;
/// The map's own rise and fall, seconds.
const UP_TAU: f32 = 0.012;
const DOWN_TAU: f32 = 0.055;
/// A band may fall this fast (dB per second) before what is left counts as the room.
const ROOM_DB_PER_S: f32 = 30.0;

struct StageTier {
    ll: Vec<f32>,
    rr: Vec<f32>,
    lr: Vec<f32>,
    /// Per bin: the direct energy, and its place in cells.
    e: Vec<f32>,
    at: Vec<f32>,
}

pub(crate) struct StageMap {
    tiers: [Tier; 2],
    st: [StageTier; 3],
    pw: [[Vec<f32>; 2]; 2],
    px: [Vec<f32>; 2],
    bands: Layout,
    /// The raw map (linear energy), one row per band.
    acc: Vec<f32>,
    now: [f32; STAGE_PLACES],
    hold: [f32; STAGE_BANDS],
    kernel: Vec<[f32; 2 * REACH + 1]>,
    out: Vec<f32>,
    alpha: f32,
    up: f32,
    down: f32,
    hold_fall: f32,
}

/// How far past a speaker sound wholly out of phase stands.
const OUTSIDE: f32 = 0.16;
/// Reach of the widest kernel, cells.
const REACH: usize = 14;

impl StageMap {
    pub fn new(planner: &mut RealFftPlanner<f32>, long: &Tier, fs: f64, hop: usize) -> Self {
        let pow2 = |s: f64| 1usize << ((fs * s).max(16.0).log2().round() as u32);
        let tiers = [
            Tier::new(planner, pow2(0.0854), 2, fs),
            Tier::new(planner, pow2(0.0427), 2, fs),
        ];
        let edges: Vec<f64> = (0..=STAGE_BANDS)
            .map(|i| 1000.0 * 2f64.powf((i as f64 - 33.0 - 0.5) / 6.0))
            .collect();
        let pick = |lo: f64, hi: f64| {
            let c = (lo * hi).sqrt();
            let t = if c < CROSS[0] {
                0
            } else if c < CROSS[1] {
                1
            } else {
                2
            };
            Choice {
                parts: [(t, 1.0), (0, 0.0)],
                n: 1,
                resolved: true,
            }
        };
        let bands = Layout::build_for(
            &edges,
            [
                (long.bin_hz, long.bins()),
                (tiers[0].bin_hz, tiers[0].bins()),
                (tiers[1].bin_hz, tiers[1].bins()),
            ],
            pick,
        );
        let cell = 2.0 * STAGE_SPAN / (STAGE_PLACES - 1) as f32;
        let kernel = (0..STAGE_BANDS)
            .map(|b| {
                // A point is as broad as the ear can place it: sharp from 200 Hz up, vague in the deep bass.
                let f = 1000.0 * 2f32.powf((b as f32 - 33.0) / 6.0);
                let vague = ((200.0 / f).log2() / 2.0).clamp(0.0, 1.0);
                let s = 0.030 + 0.015 * vague;
                std::array::from_fn(|i| {
                    let d = (i as f32 - REACH as f32) * cell / s;
                    let w = (-0.5 * d * d).exp();
                    if w < 1e-4 { 0.0 } else { w }
                })
            })
            .collect();
        let dt = (STAGE_EVERY as usize * hop) as f32 / fs as f32;
        let k = |tau: f32| 1.0 - (-dt / tau).exp();
        let st = [long.bins(), tiers[0].bins(), tiers[1].bins()].map(|n| StageTier {
            ll: vec![0.0; n],
            rr: vec![0.0; n],
            lr: vec![0.0; n],
            e: vec![0.0; n],
            at: vec![0.0; n],
        });
        let pw = std::array::from_fn(|t| std::array::from_fn(|_| vec![0.0; tiers[t].bins()]));
        let px = std::array::from_fn(|t| vec![0.0; tiers[t].bins()]);
        StageMap {
            st,
            pw,
            px,
            tiers,
            bands,
            acc: vec![0.0; STAGE_BANDS * STAGE_PLACES],
            now: [0.0; STAGE_PLACES],
            hold: [0.0; STAGE_BANDS],
            kernel,
            out: vec![-150.0; STAGE_BANDS * STAGE_PLACES],
            alpha: k(PLACE_TAU),
            up: k(UP_TAU),
            down: k(DOWN_TAU),
            hold_fall: 10f32.powf(-ROOM_DB_PER_S * dt / 10.0),
        }
    }

    pub fn reset(&mut self) {
        for t in &mut self.st {
            t.ll.fill(0.0);
            t.rr.fill(0.0);
            t.lr.fill(0.0);
        }
        self.acc.fill(0.0);
        self.hold.fill(0.0);
    }

    /// The map centred on sample `c`. `long` is the long tier's L and R power
    /// and cross power of about now.
    pub fn run(&mut self, ring: &Ring, c: i64, long: (&[f32], &[f32], &[f32])) {
        for t in 0..2 {
            self.tiers[t].power_pair(ring, c, &mut self.pw[t], &mut self.px[t]);
        }
        let alpha = self.alpha;
        bins(&mut self.st[0], long.0, long.1, long.2, alpha);
        for t in 0..2 {
            bins(
                &mut self.st[t + 1],
                &self.pw[t][0],
                &self.pw[t][1],
                &self.px[t],
                alpha,
            );
        }
        for b in 0..STAGE_BANDS {
            // 1. The band's energy by place.
            self.now.fill(0.0);
            let mut total = 0.0;
            let mut direct = 0.0;
            for (t, st) in self.st.iter().enumerate() {
                for (j, w) in self.bands.bins(b, t) {
                    let e = st.e[j] * w;
                    total += w * 0.5 * (st.ll[j] + st.rr[j]);
                    direct += e;
                    let i = (st.at[j] as usize).min(STAGE_PLACES - 2);
                    let f = st.at[j] - i as f32;
                    self.now[i] += e * (1.0 - f);
                    self.now[i + 1] += e * f;
                }
            }
            // 2. What the room still holds after a sound has ended sinks faster.
            let hold = (self.hold[b] * self.hold_fall).max(total);
            self.hold[b] = hold;
            let room = if hold > 1e-15 {
                (total / hold).min(1.0)
            } else {
                1.0
            };
            // 3. What lies all over the place is haze, not a sound somewhere.
            let haze = 1.5 * direct / STAGE_PLACES as f32;
            let row = &mut self.acc[b * STAGE_PLACES..][..STAGE_PLACES];
            for (a, &x) in row.iter_mut().zip(&self.now) {
                let x = (x - haze).max(0.0) * room;
                *a += (x - *a) * if x > *a { self.up } else { self.down };
            }
            // 4. A sound is as broad as it can be placed; a point reads its own energy.
            let out = &mut self.out[b * STAGE_PLACES..][..STAGE_PLACES];
            let k = &self.kernel[b];
            for (i, o) in out.iter_mut().enumerate() {
                let lo = i.saturating_sub(REACH);
                let hi = (i + REACH).min(STAGE_PLACES - 1);
                let mut s = 0.0;
                for (j, a) in row[lo..=hi].iter().enumerate() {
                    s += a * k[lo + j + REACH - i];
                }
                *o = 10.0 * s.max(1e-15).log10();
            }
        }
    }

    /// The last map: dB, `STAGE_PLACES` per band.
    pub fn map(&self) -> &[f32] {
        &self.out
    }
}

/// Each bin's direct energy and its place.
fn bins(t: &mut StageTier, l: &[f32], r: &[f32], x: &[f32], alpha: f32) {
    for (s, v) in [(&mut t.ll, l), (&mut t.rr, r), (&mut t.lr, x)] {
        for (a, &b) in s.iter_mut().zip(v) {
            *a += alpha * (b - *a);
        }
    }
    let n = t.ll.len();
    let scale = (STAGE_PLACES - 1) as f32 / (2.0 * STAGE_SPAN);
    for j in 1..n - 1 {
        let m = |v: &[f32]| 0.25 * (v[j - 1] + 2.0 * v[j] + v[j + 1]);
        let (ll, rr, lr) = (m(&t.ll), m(&t.rr), m(&t.lr));
        let tr = ll + rr;
        if tr < 1e-14 {
            t.e[j] = 0.0;
            continue;
        }
        // The stronger of the two principal directions, and how much it exceeds the other.
        let (d, c) = (ll - rr, 2.0 * lr);
        let share = ((d * d + c * c).sqrt() / tr).min(1.0);
        // 0 all left, 1/4 turn the middle, 1/2 turn all right; below 0 out of phase.
        let th = c.atan2(d) * 0.5;
        let mut p = th * (4.0 / std::f32::consts::PI) - 1.0;
        if p < -1.0 {
            // Out of phase: outside the speaker on the louder side.
            p = if p >= -2.0 {
                -1.0 + OUTSIDE * (p + 1.0)
            } else {
                1.0 + OUTSIDE * (p + 3.0)
            };
        }
        // What is out of phase the ear cannot place either: it stays faint.
        let anti = (-c / tr).clamp(0.0, 1.0);
        t.e[j] = 0.5 * (l[j] + r[j]) * share * share * (1.0 - 0.9 * anti);
        t.at[j] = (p + STAGE_SPAN) * scale;
    }
}
