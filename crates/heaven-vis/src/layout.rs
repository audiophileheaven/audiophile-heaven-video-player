// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Band layouts: which FFT tier feeds each band, and the weight of every bin.
//!
//! Weights integrate the linear-interpolation ("tent") basis of each bin over
//! the band's frequency range. The tents add up to one everywhere, so the
//! bands share each bin's energy exactly (nothing counted twice or lost), and
//! a band narrower than a bin reads the interpolated power, not a step.

use crate::tier::Tier;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Part {
    pub tier: u8,
    /// The share of this tier in the band (tier blending).
    pub mix: f32,
    pub start: u32,
    pub len: u32,
    pub off: u32,
}

#[derive(Clone, Debug)]
pub(crate) struct Entry {
    pub lo: f64,
    pub hi: f64,
    pub centre: f64,
    pub parts: [Part; 2],
    pub n_parts: u8,
    /// True when some tier resolves the band (a centred sine stays inside it).
    pub resolved: bool,
}

pub(crate) struct Layout {
    pub entries: Vec<Entry>,
    pool: Vec<f32>,
}

/// The tier choice for a band: up to two (tier, share) pairs.
pub(crate) struct Choice {
    pub parts: [(usize, f32); 2],
    pub n: usize,
    pub resolved: bool,
}

fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Shortest tier whose window resolves `width` Hz `resolve` times over, blended
/// with the next longer tier over the first `blend` octaves above its
/// threshold (the display uses 1: a narrower blend leaves a visible step in
/// time smear in the spectrogram; onsets use 0, the sharpest timing).
/// Tiers are ordered long (0) to short (2); `min_tier` excludes longer ones.
pub(crate) fn choose(
    width: f64,
    res_hz: [f64; 3],
    resolve: f64,
    min_tier: usize,
    blend: f64,
) -> Choice {
    let mut ts = None;
    for t in (min_tier..3).rev() {
        if width >= resolve * res_hz[t] {
            ts = Some(t);
            break;
        }
    }
    match ts {
        None => Choice {
            parts: [(min_tier, 1.0), (0, 0.0)],
            n: 1,
            resolved: false,
        },
        Some(t) if t == min_tier => Choice {
            parts: [(t, 1.0), (0, 0.0)],
            n: 1,
            resolved: true,
        },
        Some(t) => {
            let x = (width / (resolve * res_hz[t])).log2();
            let mix = if blend <= 0.0 {
                1.0
            } else {
                smoothstep(0.0, blend, x) as f32
            };
            if mix >= 1.0 {
                Choice {
                    parts: [(t, 1.0), (0, 0.0)],
                    n: 1,
                    resolved: true,
                }
            } else {
                Choice {
                    parts: [(t - 1, 1.0 - mix), (t, mix)],
                    n: 2,
                    resolved: true,
                }
            }
        }
    }
}

impl Layout {
    /// `edges` has one more entry than there are bands; `pick(lo, hi)` chooses tiers.
    pub fn build(edges: &[f64], tiers: &[Tier; 3], pick: impl Fn(f64, f64) -> Choice) -> Self {
        let t = |i: usize| (tiers[i].bin_hz, tiers[i].bins());
        Self::build_for(edges, [t(0), t(1), t(2)], pick)
    }

    /// The same from each tier's bin spacing and number of bins.
    pub fn build_for(
        edges: &[f64],
        tiers: [(f64, usize); 3],
        pick: impl Fn(f64, f64) -> Choice,
    ) -> Self {
        let mut entries = Vec::with_capacity(edges.len().saturating_sub(1));
        let mut pool = Vec::new();
        for w in edges.windows(2) {
            let (lo, hi) = (w[0], w[1]);
            let ch = pick(lo, hi);
            let mut parts = [Part::default(); 2];
            for (p, &(t, mix)) in parts.iter_mut().zip(ch.parts.iter()).take(ch.n) {
                let (bin_hz, nbins) = tiers[t];
                let (start, len, off) = tent_weights(lo, hi, bin_hz, nbins, &mut pool);
                *p = Part {
                    tier: t as u8,
                    mix,
                    start,
                    len,
                    off,
                };
            }
            entries.push(Entry {
                lo,
                hi,
                centre: (lo * hi).sqrt(),
                parts,
                n_parts: ch.n as u8,
                resolved: ch.resolved,
            });
        }
        Layout { entries, pool }
    }

    /// The share of band `i` that comes from `tier`, from that tier's power per bin.
    #[inline]
    pub fn energy(&self, i: usize, tier: usize, power: &[f32]) -> f32 {
        let e = &self.entries[i];
        let mut acc = 0.0f32;
        for p in &e.parts[..e.n_parts as usize] {
            if p.tier as usize == tier {
                let s = p.start as usize;
                let o = p.off as usize;
                let l = p.len as usize;
                let mut sum = 0.0f32;
                for (w, x) in self.pool[o..o + l].iter().zip(&power[s..s + l]) {
                    sum += w * x;
                }
                acc += p.mix * sum;
            }
        }
        acc
    }

    /// The bins of `tier` that band `i` takes, each with its share.
    #[inline]
    pub fn bins(&self, i: usize, tier: usize) -> impl Iterator<Item = (usize, f32)> + '_ {
        let e = &self.entries[i];
        e.parts[..e.n_parts as usize]
            .iter()
            .filter(move |p| p.tier as usize == tier)
            .flat_map(move |p| {
                let (s, o, l) = (p.start as usize, p.off as usize, p.len as usize);
                self.pool[o..o + l]
                    .iter()
                    .enumerate()
                    .map(move |(k, w)| (s + k, w * p.mix))
            })
    }

    /// True when band `i` takes anything from `tier`.
    #[inline]
    pub fn uses(&self, i: usize, tier: usize) -> bool {
        let e = &self.entries[i];
        e.parts[..e.n_parts as usize]
            .iter()
            .any(|p| p.tier as usize == tier)
    }
}

/// Weights of bins `start..start+len` for the band `[lo, hi)`.
fn tent_weights(
    lo: f64,
    hi: f64,
    bin_hz: f64,
    nbins: usize,
    pool: &mut Vec<f32>,
) -> (u32, u32, u32) {
    // ∫ (1 - |u|) du from 0 to u, for u in [-1, 1].
    let big_f = |u: f64| {
        let u = u.clamp(-1.0, 1.0);
        u - u * u.abs() / 2.0
    };
    let j0 = ((lo / bin_hz).floor() as i64 - 1).max(0) as usize;
    let j1 = (((hi / bin_hz).ceil() as i64 + 1).max(0) as usize).min(nbins - 1);
    let off = pool.len();
    let mut start = None;
    let mut last = 0;
    for j in j0..=j1 {
        let fj = j as f64 * bin_hz;
        let w = big_f((hi - fj) / bin_hz) - big_f((lo - fj) / bin_hz);
        if w > 1e-9 {
            if start.is_none() {
                start = Some(j);
            }
            // Keep the run contiguous: zero weights inside it stay as zeros.
            let s = start.unwrap_or(j);
            while pool.len() - off < j - s {
                pool.push(0.0);
            }
            pool.push(w as f32);
            last = j;
        }
    }
    match start {
        Some(s) => (s as u32, (last - s + 1) as u32, off as u32),
        None => (0, 0, off as u32),
    }
}
