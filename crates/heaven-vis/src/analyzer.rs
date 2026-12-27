// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The analyzer: takes PCM in any chunk size and emits one `Frame` per 5 ms
//! hop, a spectrogram column every `spec_every` hops and the oversampled scope
//! trace. Everything is allocated in `Analyzer::new`; `push` never allocates.
//!
//! Timing: frame k describes sample `c = k·hop`. Every FFT window is centred
//! on `c`, so the analysis needs `lookahead()` samples past `c` before it can
//! emit the frame. The engine has them (it decodes ahead); the lab's
//! AudioWorklet delays its audio output by `lookahead()` (`push_through`), so
//! a frame is ready the moment its sample is played.

use realfft::RealFftPlanner;

use crate::config::{Config, MAX_BANDS, MAX_ROWS, PINK_TILT};
use crate::fine::{FINE_EVERY, Fine};
use crate::frame::{FLAG_COLUMN, FLAG_ONSET, Frame};
use crate::layout::{Choice, Layout, choose};
use crate::meters::{Oversampler, Ppm, PpmType, Vu};
use crate::onset::Onset;
use crate::ring::Ring;
use crate::stage::{STAGE_EVERY, StageMap};
use crate::stereo::Stereo;
use crate::tier::{Tier, Win};

/// Receives the analyzer's output. Called from inside `push`; must not block.
pub trait Sink {
    fn frame(&mut self, frame: &Frame);
    /// One spectrogram column for `sample`: dB per row (log-spaced 20 Hz to Nyquist).
    fn column(&mut self, _sample: f64, _rows: &[f32]) {}
    /// Oversampled trace, interleaved L, R. The first point is input sample
    /// `first_sample`; points are `1 / oversample` samples apart.
    fn scope(&mut self, _first_sample: f64, _oversample: usize, _lr: &[f32]) {}
    /// The stage map for `sample`: dB (as the bands, but not tilted) per pitch
    /// and place, `STAGE_PLACES` values per band, the lowest band first.
    fn stage(&mut self, _sample: f64, _map: &[f32]) {}
    /// The fine stage map for `sample` (`Config::fine`): bytes, `FINE_PLACES`
    /// per row, the lowest pitch first, `(dB + FINE_DB) * 255 / FINE_DB`.
    fn fine(&mut self, _sample: f64, _map: &[u8]) {}
    /// The same moment without the places: per row its level and its mean place.
    fn line(&mut self, _sample: f64, _line: &[u8]) {}
}

/// Window lengths aimed at (seconds): 171 ms, 43 ms, 10.7 ms (8192 / 2048 /
/// 512 at 48 kHz); each rounded to a power of two at the stream's rate.
const TIER_SECONDS: [f64; 3] = [0.171, 0.0427, 0.0107];
/// The long tier runs every 4th hop (20 ms); its Blackman–Harris pass 2 hops later.
const LONG_EVERY: u64 = 4;
const ONSET_BANDS: usize = 48;
/// Integration time of the per-band coherence, seconds.
const COHERENCE_TAU: f64 = 0.12;
/// Width of a 1/6-octave band relative to its centre: 2^(1/12) − 2^(−1/12).
const REL_SIXTH: f64 = 0.115_588_781_677_601_8;

/// What one tier does, for documentation and the lab.
#[derive(Clone, Copy, Debug)]
pub struct TierSummary {
    pub window: usize,
    pub fft: usize,
    pub window_ms: f64,
    pub update_ms: f64,
    /// Lowest band centre that reads this tier at all (Hz), or 0 when none.
    pub from_hz: f64,
    /// Lowest band centre read from this tier alone (Hz), or 0 when none.
    pub only_from_hz: f64,
}

pub struct Analyzer {
    cfg: Config,
    hop: usize,
    lookahead: usize,
    lead: usize,
    ring: Ring,
    n_in: u64,
    next_k: u64,
    tiers: [Tier; 3],
    bands: Layout,
    rows: Layout,
    onset_bands: Layout,
    pw: [[Vec<f32>; 2]; 3],
    /// Re(L·R*) per bin, one per tier (Hann).
    px: [Vec<f32>; 3],
    pc: Vec<f32>,
    /// Band shares of L, R and the cross power.
    t0_band: [Vec<f32>; 3],
    lead_band: Vec<[Vec<f32>; 3]>,
    /// L, R and cross power per band, integrated for the band coherence.
    coh: [Vec<f32>; 3],
    coh_alpha: f32,
    t0_rows: Vec<f32>,
    rows_e: Vec<f32>,
    rows_db: Vec<f32>,
    onset: Onset,
    onset_e: Vec<f32>,
    band_tilt: Vec<f32>,
    row_offset: Vec<f32>,
    vu: Vu,
    ppm1: Ppm,
    ppm2: Ppm,
    os: Oversampler,
    stereo: Stereo,
    stage: StageMap,
    fine: Option<Fine>,
    /// Whether the fine map is made now (`set_fine`); it is built only with `Config::fine`.
    fine_on: bool,
    scope: Vec<f32>,
    frame: Frame,
}

fn pow2_near(x: f64) -> usize {
    1usize << (x.max(16.0).log2().round() as u32)
}

impl Analyzer {
    pub fn new(cfg: Config) -> Self {
        let fs = cfg.sample_rate;
        let hop = (fs / 200.0).round().max(1.0) as usize;
        let pad = cfg.zero_pad.clamp(1, 4);
        let ns = TIER_SECONDS.map(|s| pow2_near(fs * s));
        let mut planner = RealFftPlanner::<f32>::new();
        let tiers = ns.map(|n| Tier::new(&mut planner, n, pad, fs));
        let lead = cfg.onset_lead.max(1);
        let os = Oversampler::for_rate(fs);
        let lookahead = (ns[0] / 2)
            .max(ns[1] / 2 + lead * hop)
            .max(ns[2] / 2 + lead * hop)
            .max(os.lookahead() + 1);
        // Back to the oldest window start, ahead to the newest sample, plus one chunk.
        let ring = Ring::new(ns[0] / 2 + lookahead + 4 * hop + ns[0]);
        let res = [tiers[0].res_hz, tiers[1].res_hz, tiers[2].res_hz];
        let resolve = cfg.resolve_bins;

        // Fractional-octave bands centred on 1 kHz (base 2): 1/6 octave runs
        // from 22.1 Hz to 20.2 kHz (k = -33..=26), 1/12 from 22.1 Hz to 21.4 kHz.
        let nb = cfg.band_res.count();
        let per_oct = (nb / 10) as f64;
        let k0 = -5.5 * per_oct;
        let band_edges: Vec<f64> = (0..=nb)
            .map(|i| 1000.0 * 2f64.powf((k0 + i as f64 - 0.5) / per_oct))
            .collect();
        let bands = Layout::build(&band_edges, &tiers, |lo, hi| {
            choose(hi - lo, res, resolve, 0, 1.0)
        });

        // Spectrogram rows: 20 Hz to Nyquist; tiers picked as for 1/6-octave bands.
        let nr = cfg.spec_rows.clamp(16, MAX_ROWS);
        let (fmin, fmax) = (20.0, fs / 2.0);
        let row_edges: Vec<f64> = (0..=nr)
            .map(|i| fmin * (fmax / fmin).powf(i as f64 / nr as f64))
            .collect();
        let rel6 = REL_SIXTH;
        let rows = Layout::build(&row_edges, &tiers, |lo, hi| -> Choice {
            choose((lo * hi).sqrt() * rel6, res, resolve, 0, 1.0)
        });

        let ofmax = (0.45 * fs).min(16_000.0);
        let onset_edges: Vec<f64> = (0..=ONSET_BANDS)
            .map(|i| 100.0 * (ofmax / 100.0).powf(i as f64 / ONSET_BANDS as f64))
            .collect();
        let onset_bands = Layout::build(&onset_edges, &tiers, |lo, hi| {
            choose(hi - lo, res, resolve, 1, 0.0)
        });

        let stage = StageMap::new(&mut planner, &tiers[0], fs, hop);
        let fine = cfg.fine.then(|| Fine::new(&mut planner, fs, hop));
        let pw = std::array::from_fn(|t| std::array::from_fn(|_| vec![0.0f32; tiers[t].bins()]));
        let px = std::array::from_fn(|t| vec![0.0f32; tiers[t].bins()]);
        let pc = vec![0.0f32; tiers[0].bins()];
        let rate_os = fs * os.factor as f64;
        let mut a = Analyzer {
            hop,
            lookahead,
            lead,
            ring,
            n_in: 0,
            next_k: 0,
            pw,
            px,
            pc,
            t0_band: std::array::from_fn(|_| vec![0.0; nb]),
            lead_band: (0..=lead)
                .map(|_| std::array::from_fn(|_| vec![0.0; nb]))
                .collect(),
            coh: std::array::from_fn(|_| vec![0.0; nb]),
            coh_alpha: 1.0 - (-(hop as f64) / (COHERENCE_TAU * fs)).exp() as f32,
            t0_rows: vec![0.0; nr],
            rows_e: vec![0.0; nr],
            rows_db: vec![0.0; nr],
            onset: Onset::new(ONSET_BANDS, lead),
            onset_e: vec![0.0; ONSET_BANDS],
            band_tilt: vec![0.0; nb],
            row_offset: vec![0.0; nr],
            vu: Vu::new(rate_os),
            ppm1: Ppm::new(PpmType::I, rate_os),
            ppm2: Ppm::new(PpmType::II, rate_os),
            scope: vec![0.0; 2 * os.factor * hop],
            os,
            stereo: Stereo::new(fs, hop),
            stage,
            fine_on: fine.is_some(),
            fine,
            frame: Frame {
                n_bands: nb as u32,
                ..Frame::default()
            },
            tiers,
            bands,
            rows,
            onset_bands,
            cfg,
        };
        a.frame.oversample = a.os.factor as u32;
        a.set_tilt(a.cfg.tilt_db_per_oct);
        a
    }

    /// Change the display tilt (dB per octave around 1 kHz).
    pub fn set_tilt(&mut self, tilt_db_per_oct: f32) {
        self.cfg.tilt_db_per_oct = tilt_db_per_oct;
        let extra = (tilt_db_per_oct - PINK_TILT) as f64;
        for (t, e) in self.band_tilt.iter_mut().zip(&self.bands.entries) {
            *t = (extra * (e.centre / 1000.0).log2()) as f32;
        }
        // Rows are narrower than the bands; scale them to the same 1/6-octave
        // energy so the spectrogram and the spectrum share one dB scale.
        let rel6 = REL_SIXTH;
        for (o, e) in self.row_offset.iter_mut().zip(&self.rows.entries) {
            let rel = (e.hi - e.lo) / e.centre;
            *o = (extra * (e.centre / 1000.0).log2() + 10.0 * (rel6 / rel).log10()) as f32;
        }
    }

    pub fn config(&self) -> &Config {
        &self.cfg
    }
    /// Samples per frame.
    pub fn hop(&self) -> usize {
        self.hop
    }
    /// The edges of the fine map's rows, Hz (empty without `Config::fine`).
    pub fn fine_edges(&self) -> &[f32] {
        self.fine.as_ref().map_or(&[], |f| f.edges())
    }
    /// Make the fine map from now on, or stop making it (it costs about as
    /// much as the rest of the analysis). Off, nothing of it runs; on again,
    /// it starts from silence. Needs `Config::fine`.
    pub fn set_fine(&mut self, on: bool) {
        if on && !self.fine_on {
            if let Some(f) = &mut self.fine {
                f.reset();
            }
        }
        self.fine_on = on && self.fine.is_some();
    }
    /// Samples the analysis needs past a frame's sample before it can emit it.
    pub fn lookahead(&self) -> usize {
        self.lookahead
    }
    pub fn oversample(&self) -> usize {
        self.os.factor
    }
    pub fn band_count(&self) -> usize {
        self.bands.entries.len()
    }
    pub fn band_centre(&self, i: usize) -> f64 {
        self.bands.entries[i].centre
    }
    pub fn band_edges(&self, i: usize) -> (f64, f64) {
        let e = &self.bands.entries[i];
        (e.lo, e.hi)
    }
    /// True when the band is wide enough for some window to hold a centred sine.
    pub fn band_resolved(&self, i: usize) -> bool {
        self.bands.entries[i].resolved
    }
    /// (tier, share) pairs feeding band `i`.
    pub fn band_tiers(&self, i: usize) -> Vec<(usize, f32)> {
        let e = &self.bands.entries[i];
        e.parts[..e.n_parts as usize]
            .iter()
            .map(|p| (p.tier as usize, p.mix))
            .collect()
    }
    pub fn row_count(&self) -> usize {
        self.rows.entries.len()
    }
    pub fn row_centre(&self, i: usize) -> f64 {
        self.rows.entries[i].centre
    }
    /// Samples received so far.
    pub fn samples_in(&self) -> u64 {
        self.n_in
    }

    pub fn tiers(&self) -> [TierSummary; 3] {
        let fs = self.cfg.sample_rate;
        std::array::from_fn(|t| {
            let mut from = 0.0;
            let mut only = 0.0;
            for (i, e) in self.bands.entries.iter().enumerate() {
                if from == 0.0 && self.bands.uses(i, t) {
                    from = e.centre;
                }
                if only == 0.0 && e.n_parts == 1 && e.parts[0].tier as usize == t {
                    only = e.centre;
                }
            }
            TierSummary {
                window: self.tiers[t].n,
                fft: self.tiers[t].m,
                window_ms: self.tiers[t].n as f64 / fs * 1000.0,
                update_ms: if t == 0 { LONG_EVERY as f64 } else { 1.0 } * self.hop as f64 / fs
                    * 1000.0,
                from_hz: from,
                only_from_hz: only,
            }
        })
    }

    /// Forget everything (seek, new file).
    pub fn reset(&mut self) {
        self.ring.clear();
        self.n_in = 0;
        self.next_k = 0;
        for v in self
            .t0_band
            .iter_mut()
            .chain(self.lead_band.iter_mut().flatten())
            .chain(self.coh.iter_mut())
        {
            v.fill(0.0);
        }
        self.t0_rows.fill(0.0);
        self.onset.reset();
        self.vu.reset();
        self.ppm1.reset();
        self.ppm2.reset();
        self.stereo.reset();
        self.stage.reset();
        if let Some(f) = &mut self.fine {
            f.reset();
        }
    }

    /// Feed samples. `right` is `None` for mono.
    pub fn push<S: Sink>(&mut self, left: &[f32], right: Option<&[f32]>, sink: &mut S) {
        self.run(left, right, None, sink);
    }

    /// Feed samples and get the same audio back delayed by `lookahead()`
    /// samples, so frames are ready when their sample is played.
    pub fn push_through<S: Sink>(
        &mut self,
        left: &[f32],
        right: Option<&[f32]>,
        out_l: &mut [f32],
        out_r: &mut [f32],
        sink: &mut S,
    ) {
        self.run(left, right, Some((out_l, out_r)), sink);
    }

    fn run<S: Sink>(
        &mut self,
        left: &[f32],
        right: Option<&[f32]>,
        mut out: Option<(&mut [f32], &mut [f32])>,
        sink: &mut S,
    ) {
        let n = left.len();
        let d = self.lookahead as i64;
        let mut i = 0;
        while i < n {
            let end = (i + self.hop).min(n);
            for j in i..end {
                let idx = self.n_in;
                if let Some((ol, or)) = out.as_mut() {
                    ol[j] = self.ring.get(0, idx as i64 - d);
                    or[j] = self.ring.get(1, idx as i64 - d);
                }
                let l = left[j];
                let r = right.map_or(l, |r| r[j]);
                self.ring.set(0, idx, l);
                self.ring.set(1, idx, r);
                self.n_in += 1;
            }
            i = end;
            while self.n_in >= self.next_k * self.hop as u64 + self.lookahead as u64 {
                self.process_frame(sink);
            }
        }
    }

    fn process_frame<S: Sink>(&mut self, sink: &mut S) {
        let k = self.next_k;
        self.next_k += 1;
        let hop = self.hop as i64;
        let c = k as i64 * hop;
        let stereo = self.cfg.channels == 2;
        let nch = if stereo { 2 } else { 1 };
        let nb = self.bands.entries.len();

        // 1. Meters and the scope trace over the hop's samples [c - hop, c).
        let f = self.os.factor;
        let mut tp = [0f32; 2];
        let mut sp = [0f32; 2];
        let mut sq = [0f64; 2];
        let (mut sll, mut srr, mut slr) = (0f64, 0f64, 0f64);
        let mut os_out = [0f32; 4];
        for (s, i) in ((c - hop)..c).enumerate() {
            let mut lr = [0f32; 2];
            for (ch, v) in lr.iter_mut().enumerate() {
                let x = self.ring.get(ch, i);
                *v = x;
                sp[ch] = sp[ch].max(x.abs());
                sq[ch] += x as f64 * x as f64;
                self.os.run(&self.ring, ch, i, &mut os_out[..f]);
                for (p, &y) in os_out[..f].iter().enumerate() {
                    let a = y.abs();
                    tp[ch] = tp[ch].max(a);
                    self.vu.process(ch, y);
                    self.ppm1.process(ch, a);
                    self.ppm2.process(ch, a);
                    self.scope[2 * (s * f + p) + ch] = y;
                }
            }
            let (l, r) = (lr[0] as f64, lr[1] as f64);
            sll += l * l;
            srr += r * r;
            slr += l * r;
        }
        self.stereo.hop(sll, srr, slr, self.hop);

        // 2. The long tier, centred on c: Hann every 4th hop, Blackman–Harris 2 hops later.
        if k.is_multiple_of(LONG_EVERY) {
            if stereo {
                self.tiers[0].power_pair(&self.ring, c, &mut self.pw[0], &mut self.px[0]);
            } else {
                self.tiers[0].power(&self.ring, 0, c, Win::Hann, &mut self.pw[0][0]);
            }
            for b in 0..nb {
                let el = self.bands.energy(b, 0, &self.pw[0][0]);
                let (er, ex) = if stereo {
                    (
                        self.bands.energy(b, 0, &self.pw[0][1]),
                        self.bands.energy(b, 0, &self.px[0]),
                    )
                } else {
                    (el, el)
                };
                self.t0_band[0][b] = el;
                self.t0_band[1][b] = er;
                self.t0_band[2][b] = ex;
            }
        }
        if k % LONG_EVERY == LONG_EVERY / 2 {
            self.combined_power(0, c);
            for (r, t) in self.t0_rows.iter_mut().enumerate() {
                *t = self.rows.energy(r, 0, &self.pc);
            }
        }

        // 3. The short tiers run `lead` hops ahead (for onset peak picking).
        // At the stream start, fill frames 0..lead too.
        let first = if k == 0 { 0 } else { k + self.lead as u64 };
        for kl in first..=k + self.lead as u64 {
            self.short_tiers(kl, nch, stereo);
        }

        // 4. Bands for frame k.
        let slot = (k % (self.lead as u64 + 1)) as usize;
        for b in 0..nb {
            let el = self.t0_band[0][b] + self.lead_band[slot][0][b];
            let er = self.t0_band[1][b] + self.lead_band[slot][1][b];
            let e = 0.5 * (el + er);
            self.frame.bands[b] = 10.0 * e.max(1e-15).log10() + self.band_tilt[b];
            let (al, ar) = (el.max(0.0).sqrt(), er.max(0.0).sqrt());
            self.frame.pan[b] = if al + ar > 1e-9 {
                (ar - al) / (ar + al)
            } else {
                0.0
            };
            // Coherence: the correlation of L and R inside the band, 120 ms.
            let ex = self.t0_band[2][b] + self.lead_band[slot][2][b];
            let a = self.coh_alpha;
            for (acc, x) in self.coh.iter_mut().zip([el, er, ex]) {
                acc[b] += a * (x - acc[b]);
            }
            let (sl, sr) = (self.coh[0][b].max(0.0), self.coh[1][b].max(0.0));
            // One silent side (hard-panned) or none: a point source.
            self.frame.coherence[b] = if sl.min(sr) < 1e-3 * sl.max(sr) || sl.max(sr) < 1e-14 {
                1.0
            } else {
                (self.coh[2][b] / (sl * sr).sqrt()).clamp(-1.0, 1.0)
            };
        }
        for b in nb..MAX_BANDS {
            self.frame.bands[b] = -150.0;
            self.frame.pan[b] = 0.0;
            self.frame.coherence[b] = 1.0;
        }

        // The stage map: every 4th frame, the one after the long tier's, so the two do not meet.
        let stage = k % STAGE_EVERY == 1;
        if stage {
            let [l, r] = &self.pw[0];
            let long = if stereo {
                (&l[..], &r[..], &self.px[0][..])
            } else {
                (&l[..], &l[..], &l[..])
            };
            self.stage.run(&self.ring, c, long);
        }

        // 5. Spectrogram column.
        // Columns fall on odd frames, away from the long tier's frames, to keep
        // the heaviest render quantum light.
        let se = self.cfg.spec_every.max(1) as u64;
        let column = k % se == se - 1;
        if column {
            self.rows_e.copy_from_slice(&self.t0_rows);
            for t in 1..3 {
                self.combined_power(t, c);
                for (r, e) in self.rows_e.iter_mut().enumerate() {
                    *e += self.rows.energy(r, t, &self.pc);
                }
            }
            for ((d, &e), &o) in self
                .rows_db
                .iter_mut()
                .zip(&self.rows_e)
                .zip(&self.row_offset)
            {
                *d = 10.0 * e.max(1e-15).log10() + o;
            }
        }

        // 6. Onset decision for frame k.
        let (is_onset, nov, thr) = self.onset.decide(k);

        // 7. The frame.
        let fr = &mut self.frame;
        fr.sample = c as f64;
        fr.index = k as u32;
        fr.flags = if is_onset { FLAG_ONSET } else { 0 } | if column { FLAG_COLUMN } else { 0 };
        for ch in 0..2 {
            fr.vu[ch] = self.vu.value(ch);
            fr.ppm1[ch] = self.ppm1.value(ch);
            fr.ppm2[ch] = self.ppm2.value(ch);
            fr.true_peak[ch] = tp[ch];
            fr.sample_peak[ch] = sp[ch];
            fr.rms[ch] = (sq[ch] / self.hop as f64).sqrt() as f32;
        }
        if stereo {
            fr.correlation = self.stereo.correlation();
            fr.width = self.stereo.width();
        } else {
            fr.correlation = if self.stereo.mid_rms() > 1e-9 {
                1.0
            } else {
                0.0
            };
            fr.width = 0.0;
        }
        fr.mid_rms = self.stereo.mid_rms();
        fr.side_rms = self.stereo.side_rms();
        fr.onset = nov;
        fr.onset_threshold = thr;
        sink.frame(&self.frame);
        if column {
            sink.column(c as f64, &self.rows_db);
        }
        if stage {
            sink.stage(c as f64, self.stage.map());
        }
        // The fine map: on the even frames, away from the stage map's and the columns'.
        if let Some(fine) = self.fine.as_mut().filter(|_| self.fine_on) {
            if k % FINE_EVERY == 0 {
                fine.run(&self.ring, c, stereo);
                sink.line(c as f64, fine.line());
                if k % (2 * FINE_EVERY) == 0 {
                    sink.fine(c as f64, fine.map());
                }
            }
        }
        sink.scope((c - hop) as f64, f, &self.scope);
    }

    /// Hann power of the short tiers centred on frame `kl`: its band shares
    /// (kept until frame `kl` is emitted) and its onset novelty.
    fn short_tiers(&mut self, kl: u64, nch: usize, stereo: bool) {
        let cl = kl as i64 * self.hop as i64;
        for t in 1..3 {
            if stereo {
                self.tiers[t].power_pair(&self.ring, cl, &mut self.pw[t], &mut self.px[t]);
            } else {
                self.tiers[t].power(&self.ring, 0, cl, Win::Hann, &mut self.pw[t][0]);
            }
        }
        let slot = (kl % (self.lead as u64 + 1)) as usize;
        for b in 0..self.bands.entries.len() {
            let e = |x: [&[f32]; 2]| self.bands.energy(b, 1, x[0]) + self.bands.energy(b, 2, x[1]);
            let el = e([&self.pw[1][0], &self.pw[2][0]]);
            let (er, ex) = if stereo {
                (
                    e([&self.pw[1][1], &self.pw[2][1]]),
                    e([&self.px[1], &self.px[2]]),
                )
            } else {
                (el, el)
            };
            self.lead_band[slot][0][b] = el;
            self.lead_band[slot][1][b] = er;
            self.lead_band[slot][2][b] = ex;
        }
        for (o, e) in self.onset_e.iter_mut().enumerate() {
            let mut sum = 0.0;
            for ch in 0..nch {
                sum += self.onset_bands.energy(o, 1, &self.pw[1][ch])
                    + self.onset_bands.energy(o, 2, &self.pw[2][ch]);
            }
            *e = sum / nch as f32;
        }
        self.onset.push(kl, &self.onset_e);
    }

    /// Blackman–Harris power of tier `t` at `c`, averaged over the channels, into `pc`.
    fn combined_power(&mut self, t: usize, c: i64) {
        let stereo = self.cfg.channels == 2;
        let bins = self.tiers[t].bins();
        self.tiers[t].power(&self.ring, 0, c, Win::Bh, &mut self.pw[t][0]);
        if stereo {
            self.tiers[t].power(&self.ring, 1, c, Win::Bh, &mut self.pw[t][1]);
            for ((o, a), b) in self.pc[..bins]
                .iter_mut()
                .zip(&self.pw[t][0])
                .zip(&self.pw[t][1])
            {
                *o = 0.5 * (a + b);
            }
        } else {
            self.pc[..bins].copy_from_slice(&self.pw[t][0]);
        }
    }
}
