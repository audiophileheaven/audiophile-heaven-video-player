// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Known-signal tests for the visualizer analysis. Run with `--nocapture` to
//! see the measured numbers.

use heaven_vis::signals::{pink, sine, white};
use heaven_vis::*;

#[derive(Default)]
struct Collect {
    frames: Vec<Frame>,
    cols: Vec<(f64, Vec<f32>)>,
    keep_cols: bool,
    scope_pts: usize,
    scope_first: Vec<f64>,
}

impl Sink for Collect {
    fn frame(&mut self, f: &Frame) {
        self.frames.push(*f);
    }
    fn column(&mut self, s: f64, rows: &[f32]) {
        if self.keep_cols {
            self.cols.push((s, rows.to_vec()));
        }
    }
    fn scope(&mut self, first: f64, _os: usize, lr: &[f32]) {
        self.scope_pts += lr.len() / 2;
        self.scope_first.push(first);
    }
}

/// Feed in 128-sample chunks (a render quantum), then flush with zeros.
fn run_cfg(cfg: Config, l: &[f32], r: Option<&[f32]>, keep_cols: bool) -> (Analyzer, Collect) {
    let mut an = Analyzer::new(cfg);
    let mut c = Collect {
        keep_cols,
        ..Default::default()
    };
    for (i, chunk) in l.chunks(128).enumerate() {
        let rr = r.map(|r| &r[i * 128..i * 128 + chunk.len()]);
        an.push(chunk, rr, &mut c);
    }
    let z = vec![0.0f32; an.lookahead()];
    an.push(&z, r.map(|_| &z[..]), &mut c);
    (an, c)
}

fn run(fs: f64, l: &[f32], r: Option<&[f32]>) -> (Analyzer, Collect) {
    run_cfg(
        Config::new(fs, if r.is_some() { 2 } else { 1 }),
        l,
        r,
        false,
    )
}

fn frame_at(c: &Collect, sample: f64) -> &Frame {
    c.frames
        .iter()
        .min_by(|a, b| {
            (a.sample - sample)
                .abs()
                .total_cmp(&(b.sample - sample).abs())
        })
        .unwrap()
}

fn e_db(db: f32) -> f64 {
    10f64.powf(db as f64 / 10.0)
}

#[test]
fn tiers_and_timing() {
    for fs in [44_100.0, 48_000.0, 96_000.0] {
        let an = Analyzer::new(Config::new(fs, 2));
        println!(
            "fs {fs}: hop {} lookahead {} ({:.1} ms) oversample x{}",
            an.hop(),
            an.lookahead(),
            an.lookahead() as f64 / fs * 1000.0,
            an.oversample()
        );
        for (t, s) in an.tiers().iter().enumerate() {
            println!(
                "  tier {t}: window {} fft {} ({:.1} ms, every {:.0} ms) feeds bands from {:.0} Hz, alone from {:.0} Hz",
                s.window, s.fft, s.window_ms, s.update_ms, s.from_hz, s.only_from_hz
            );
        }
    }
    let an = Analyzer::new(Config::new(48_000.0, 2));
    assert_eq!(an.hop(), 240);
    assert_eq!(an.band_count(), 60);
    assert!(
        (an.band_centre(0) - 22.097).abs() < 0.01
            && (an.band_centre(33) - 1000.0).abs() < 1e-9
            && (an.band_centre(59) - 20_158.7).abs() < 0.1
    );
    assert_eq!(an.row_count(), 512);
}

/// A full-scale sine at each band centre lands in its band at 0 dB.
#[test]
fn sine_lands_in_its_band_at_0_db() {
    for fs in [48_000.0, 44_100.0] {
        let an0 = Analyzer::new(Config::new(fs, 2));
        let nb = an0.band_count();
        let mut rows = vec![];
        for b in 0..nb {
            let f = an0.band_centre(b);
            let x = sine(fs, f, 1.0, 0.3, (fs * 0.6) as usize);
            let (_, c) = run(fs, &x, Some(&x));
            let fr = frame_at(&c, fs * 0.45);
            let own = fr.bands[b];
            let peak = (0..nb)
                .max_by(|&i, &j| fr.bands[i].total_cmp(&fr.bands[j]))
                .unwrap();
            let total: f64 = (0..nb).map(|i| e_db(fr.bands[i])).sum();
            rows.push((
                b,
                f,
                own,
                peak as i64 - b as i64,
                10.0 * total.log10(),
                an0.band_resolved(b),
            ));
        }
        println!(
            "fs {fs}: band centre, reading of its own band (dB), peak band offset, energy sum of all bands (dB)"
        );
        for &(b, f, own, dp, sum, res) in &rows {
            if b % 6 == 0 || !res {
                println!(
                    "  {f:8.1} Hz  own {own:+6.2}  peak {dp:+}  sum {sum:+6.2}{}",
                    if res {
                        ""
                    } else {
                        "  (narrower than the longest window resolves)"
                    }
                );
            }
        }
        let resolved: Vec<_> = rows.iter().filter(|r| r.5).collect();
        let worst = resolved.iter().map(|r| r.2.abs()).fold(0.0f32, f32::max);
        println!(
            "fs {fs}: {} of {nb} bands resolved, from {:.0} Hz; worst reading there {worst:.3} dB",
            resolved.len(),
            resolved[0].1
        );
        for &(_, f, own, dp, sum, res) in &rows {
            if res {
                assert!(own.abs() < 0.25, "{f} Hz reads {own} dB in its band");
                assert_eq!(dp, 0, "{f} Hz peaks {dp} bands away");
            } else {
                // The 171 ms window cannot resolve a band this narrow: the
                // sine's energy spreads over the neighbours, but peaks here.
                assert!(dp.abs() <= 1, "{f} Hz peaks {dp} bands away");
            }
            // Energy is conserved, apart from what leaks below 20 Hz for the lowest bands.
            if f > 40.0 {
                assert!(sum.abs() < 0.15, "{f} Hz: energy sum {sum} dB");
            }
        }
    }
}

fn mean_bands(c: &Collect, from: f64) -> Vec<f64> {
    let nb = c.frames[0].n_bands as usize;
    let mut acc = vec![0.0f64; nb];
    let mut n = 0;
    for f in c.frames.iter().filter(|f| f.sample >= from) {
        for (a, &v) in acc.iter_mut().zip(&f.bands[..nb]) {
            *a += e_db(v);
        }
        n += 1;
    }
    acc.iter().map(|a| 10.0 * (a / n as f64).log10()).collect()
}

fn slope_db_per_oct(an: &Analyzer, lv: &[f64], from_hz: f64) -> f64 {
    let pts: Vec<(f64, f64)> = (0..lv.len())
        .filter(|&i| an.band_centre(i) >= from_hz)
        .map(|i| ((an.band_centre(i) / 1000.0).log2(), lv[i]))
        .collect();
    let n = pts.len() as f64;
    let mx = pts.iter().map(|p| p.0).sum::<f64>() / n;
    let my = pts.iter().map(|p| p.1).sum::<f64>() / n;
    pts.iter().map(|p| (p.0 - mx) * (p.1 - my)).sum::<f64>()
        / pts.iter().map(|p| (p.0 - mx).powi(2)).sum::<f64>()
}

/// Pink noise reads flat with the 3 dB/oct tilt; 4.5 dB/oct tilts it up 1.49 dB/oct.
#[test]
fn pink_noise_reads_flat() {
    let fs = 48_000.0;
    let len = 1 << 21; // 43.7 s
    let l = pink(fs, len, 0.1, 5.0, 1);
    let r = pink(fs, len, 0.1, 5.0, 2);
    let (an, c) = run(fs, &l, Some(&r));
    let lv = mean_bands(&c, 1.0 * fs);
    let mid = lv.iter().sum::<f64>() / lv.len() as f64;
    let mut worst_hi = 0.0f64;
    let mut worst_lo = 0.0f64;
    println!("pink, mean band level {mid:.2} dB; deviation per band:");
    for (i, v) in lv.iter().enumerate() {
        let d = v - mid;
        if an.band_centre(i) >= 40.0 {
            worst_hi = worst_hi.max(d.abs());
        } else {
            worst_lo = worst_lo.max(d.abs());
        }
        if i % 4 == 0 {
            println!("  {:8.1} Hz {d:+.2}", an.band_centre(i));
        }
    }
    let slope = slope_db_per_oct(&an, &lv, 40.0);
    println!(
        "pink: worst deviation {worst_hi:.3} dB (40 Hz up), {worst_lo:.3} dB (20-40 Hz); slope {slope:+.4} dB/oct"
    );
    assert!(worst_hi < 0.5, "pink deviates {worst_hi} dB");
    assert!(worst_lo < 1.0, "pink deviates {worst_lo} dB below 40 Hz");
    assert!(slope.abs() < 0.03);

    let mut cfg = Config::new(fs, 2);
    cfg.tilt_db_per_oct = 4.5;
    let (an, c) = run_cfg(cfg, &l[..len / 4], Some(&r[..len / 4]), false);
    let slope45 = slope_db_per_oct(&an, &mean_bands(&c, 1.0 * fs), 40.0);
    println!("pink at 4.5 dB/oct tilt: slope {slope45:+.3} dB/oct (expected +1.49)");
    assert!((slope45 - 1.4897).abs() < 0.05);

    // The spectrogram rows share the scale: pink reads flat there too.
    let (an, c) = run_cfg(Config::new(fs, 2), &l[..len / 4], Some(&r[..len / 4]), true);
    let nr = an.row_count();
    let mut acc = vec![0.0f64; nr];
    let cols: Vec<_> = c.cols.iter().filter(|c| c.0 >= fs).collect();
    for (_, rows) in &cols {
        for (a, &v) in acc.iter_mut().zip(rows) {
            *a += e_db(v);
        }
    }
    let rl: Vec<f64> = acc
        .iter()
        .map(|a| 10.0 * (a / cols.len() as f64).log10())
        .collect();
    let sel: Vec<f64> = (0..nr)
        .filter(|&i| an.row_centre(i) > 40.0 && an.row_centre(i) < 20_000.0)
        .map(|i| rl[i])
        .collect();
    let m = sel.iter().sum::<f64>() / sel.len() as f64;
    let worst = sel.iter().map(|v| (v - m).abs()).fold(0.0, f64::max);
    println!(
        "spectrogram rows on pink: mean {m:.2} dB (bands {mid:.2}), worst row deviation 40 Hz-20 kHz {worst:.2} dB (single rows, 11 s average)"
    );
    assert!((m - mid).abs() < 0.5);
    assert!(worst < 2.0);
}

/// VU: 99% of a step in 300 ms, about 1.25% overshoot, a sine reads its RMS.
#[test]
fn vu_step_response() {
    let fs = 48_000.0;
    let a = 10f64.powf(-18.0 / 20.0);
    // Per sample, on the meter itself, fed a ×4 oversampled tone as in the analyzer.
    let rate = fs * 4.0;
    let mut vu = Vu::new(rate);
    let x = sine(rate, 1000.0, a, 0.0, (rate * 2.0) as usize);
    let rms = a / 2f64.sqrt();
    let ys: Vec<f64> = x
        .iter()
        .map(|&v| {
            vu.process(0, v);
            vu.value(0) as f64
        })
        .collect();
    let fin = ys[ys.len() - 1];
    let t99 = ys.iter().position(|&y| y >= 0.99 * fin).unwrap() as f64 / rate;
    let over = (ys.iter().cloned().fold(0.0, f64::max) / fin - 1.0) * 100.0;
    // Fall: switch off and time the drop to 1%.
    let mut t_fall = None;
    for n in 0..(rate as usize) {
        vu.process(0, 0.0);
        if t_fall.is_none() && (vu.value(0) as f64 / fin) <= 0.01 {
            t_fall = Some(n as f64 / rate);
        }
    }
    println!(
        "VU: 99% at {:.1} ms, overshoot {over:.3}%, a sine reads {:.5} of its RMS, fall to 1% in {:.1} ms",
        t99 * 1000.0,
        fin / rms,
        t_fall.unwrap() * 1000.0
    );
    assert!((t99 - 0.300).abs() < 0.005, "t99 {t99}");
    assert!((1.0..=1.5).contains(&over), "overshoot {over}%");
    assert!((fin / rms - 1.0).abs() < 0.0005, "steady {}", fin / rms);
    assert!((t_fall.unwrap() - t99).abs() < 0.01);
    let target = rms;

    // Through the analyzer: a step at 0.5 s, frames every 5 ms.
    let mut s = vec![0.0f32; (fs * 0.5) as usize];
    s.extend(sine(fs, 1000.0, a, 0.0, (fs * 1.5) as usize));
    let (_, c) = run(fs, &s, Some(&s));
    let t99f = c
        .frames
        .iter()
        .find(|f| f.vu[0] as f64 / target >= 0.99)
        .unwrap()
        .sample
        / fs
        - 0.5;
    let pk = c
        .frames
        .iter()
        .map(|f| f.vu[0] as f64 / target)
        .fold(0.0, f64::max);
    println!(
        "VU via frames: 99% at {:.0} ms after the step (5 ms frames), overshoot {:.2}%",
        t99f * 1000.0,
        (pk - 1.0) * 100.0
    );
    assert!((t99f - 0.300).abs() <= 0.006);
}

fn burst_peak_db(c: &Collect, a: f64, from: f64, type2: bool) -> f64 {
    let m = c
        .frames
        .iter()
        .filter(|f| f.sample >= from)
        .map(|f| if type2 { f.ppm2[0] } else { f.ppm1[0] })
        .fold(0.0f32, f32::max);
    20.0 * (m as f64 / a).log10()
}

/// PPM: the burst table (5 kHz tone bursts) and the fall rates.
#[test]
fn ppm_bursts_and_fall() {
    let fs = 48_000.0;
    let a = 0.5;
    let mut results = vec![];
    for (dur, ty2, expect) in [
        (0.005, false, -2.0),
        (0.010, false, -1.0),
        (0.005, true, -4.0),
    ] {
        let mut s = vec![0.0f32; (fs * 0.2) as usize];
        s.extend(sine(fs, 5000.0, a, 0.0, (fs * dur) as usize));
        s.extend(vec![0.0f32; (fs * 0.3) as usize]);
        let (_, c) = run(fs, &s, Some(&s));
        let got = burst_peak_db(&c, a, 0.0, ty2);
        println!(
            "PPM type {}: {:.0} ms burst reads {got:+.2} dB (table {expect:+.1})",
            if ty2 { "II" } else { "I" },
            dur * 1000.0
        );
        results.push((got, expect));
    }
    for (got, expect) in results {
        assert!(
            (got - expect).abs() <= 0.3,
            "burst reads {got}, table {expect}"
        );
    }
    // Steady reading and fall.
    let mut s = sine(fs, 5000.0, a, 0.0, (fs * 1.0) as usize);
    let off = s.len() as f64;
    s.extend(vec![0.0f32; (fs * 4.0) as usize]);
    let (_, c) = run(fs, &s, Some(&s));
    let steady = frame_at(&c, off - 2000.0);
    println!(
        "PPM steady 5 kHz: type I {:+.3} dB, type II {:+.3} dB",
        20.0 * (steady.ppm1[0] as f64 / a).log10(),
        20.0 * (steady.ppm2[0] as f64 / a).log10()
    );
    assert!(
        (steady.ppm1[0] as f64 / a - 1.0).abs() < 0.01
            && (steady.ppm2[0] as f64 / a - 1.0).abs() < 0.01
    );
    let t_fall = |db: f64, ty2: bool| {
        c.frames
            .iter()
            .filter(|f| f.sample >= off)
            .find(|f| 20.0 * ((if ty2 { f.ppm2[0] } else { f.ppm1[0] }) as f64 / a).log10() <= -db)
            .unwrap()
            .sample
            / fs
            - off / fs
    };
    let (f1, f2) = (t_fall(20.0, false), t_fall(24.0, true));
    println!("PPM fall: type I 20 dB in {f1:.3} s (1.7), type II 24 dB in {f2:.3} s (2.8)");
    assert!((f1 - 1.7).abs() < 0.03 && (f2 - 2.8).abs() < 0.03);
}

/// True peak: intersample-peak vectors.
#[test]
fn true_peak_vectors() {
    let fs = 48_000.0;
    let os = Oversampler::for_rate(fs);
    assert_eq!(os.factor, 4);
    let mut up = Vec::new();
    let tp = |x: &[f32], up: &mut Vec<f32>| {
        os.upsample(x, up);
        let skip = up.len() / 4;
        up[skip..up.len() - skip]
            .iter()
            .fold(0.0f32, |m, v| m.max(v.abs()))
    };
    // 1. The classic: [+1, +1, −1, −1] at 0 dBFS is a fs/4 sine at 45°, true peak +3.01 dBTP.
    let x: Vec<f32> = (0..4800)
        .map(|n| if n % 4 < 2 { 1.0 } else { -1.0 })
        .collect();
    let t = 20.0 * tp(&x, &mut up).log10();
    println!("true peak: [+1 +1 -1 -1] at 0 dBFS reads {t:+.3} dBTP (expected +3.010)");
    assert!((t - 3.0103).abs() < 0.02);
    // 2. Sines with random phase, peak −6.02 dBFS: true peak within the ×4 grid bound.
    let mut r = heaven_vis::signals::Rng::new(7);
    for f in [997.0, 3000.0, 7000.0, 11_000.0, 15_000.0, 19_000.0] {
        let mut worst: f64 = 0.0;
        let mut best: f64 = -9.0;
        for _ in 0..16 {
            let x = sine(fs, f, 0.5, r.uniform() * std::f64::consts::TAU, 4800);
            let t = 20.0 * (tp(&x, &mut up) as f64 / 0.5).log10();
            worst = worst.min(t);
            best = best.max(t);
        }
        let bound = 20.0 * (std::f64::consts::PI * f / (4.0 * fs)).cos().log10();
        println!(
            "true peak: {f:6.0} Hz random phase reads {worst:+.3} to {best:+.3} dB (x4 grid bound {bound:+.3})"
        );
        assert!(
            worst >= bound - 0.03 && best <= 0.03,
            "{f} Hz: {worst}..{best}"
        );
    }
    // 3. Through the analyzer: fs/4 at 45°, sample peak −0.5 dBFS → +2.51 dBTP.
    let a = 10f64.powf(-0.5 / 20.0) * 2f64.sqrt();
    let x = sine(
        fs,
        12_000.0,
        a,
        std::f64::consts::FRAC_PI_4,
        (fs * 0.5) as usize,
    );
    let (_, c) = run(fs, &x, Some(&x));
    let f = frame_at(&c, fs * 0.25);
    let (tpd, spd) = (db(f.true_peak[0]), db(f.sample_peak[0]));
    println!(
        "true peak via frames: sample peak {spd:+.3} dBFS, true peak {tpd:+.3} dBTP (expected +2.510)"
    );
    assert!((tpd - 2.51).abs() < 0.03 && (spd + 0.5).abs() < 0.01);
}

/// Stereo: mono +1, inverted −1.
#[test]
fn stereo_correlation_and_width() {
    let fs = 48_000.0;
    let n = (fs * 1.5) as usize;
    let l = pink(fs, 1 << 17, 0.1, 20.0, 3);
    let l = &l[..n];
    let inv: Vec<f32> = l.iter().map(|v| -v).collect();
    let other = pink(fs, 1 << 17, 0.1, 20.0, 4);
    let silent = vec![0.0f32; n];
    let cases: [(&str, &[f32], f32, f32); 4] = [
        ("mono (L = R)", l, 1.0, 0.0),
        ("inverted (R = -L)", &inv, -1.0, 10.0),
        ("unrelated noise", &other[..n], 0.0, 1.0),
        ("left only", &silent, 0.0, 1.0),
    ];
    for (name, r, corr, width) in cases {
        let (_, c) = run(fs, l, Some(r));
        let f = frame_at(&c, fs * 1.2);
        println!(
            "stereo {name}: correlation {:+.4}, width {:.3}, mid {:.4} side {:.4}",
            f.correlation, f.width, f.mid_rms, f.side_rms
        );
        let tol = if name.starts_with("unrelated") {
            0.06
        } else {
            0.001
        };
        assert!(
            (f.correlation - corr).abs() <= tol,
            "{name}: {}",
            f.correlation
        );
        assert!(
            (f.width - width).abs() <= if width == 10.0 { 0.0 } else { 0.06 },
            "{name}: width {}",
            f.width
        );
    }
    // Mono input (one channel) reports +1 and width 0.
    let (_, c) = run(fs, l, None);
    let f = frame_at(&c, fs * 1.2);
    assert_eq!((f.correlation, f.width), (1.0, 0.0));
}

/// Frames describe their own sample: a click shows at its sample, not later.
#[test]
fn band_coherence() {
    let fs = 48_000.0;
    let n = 96_000;
    let (a, b) = (pink(fs, n, 0.1, 20.0, 1), pink(fs, n, 0.1, 20.0, 2));
    let inv: Vec<f32> = a.iter().map(|x| -x).collect();
    let quiet: Vec<f32> = a.iter().map(|x| 0.3 * x).collect();
    let zero = vec![0.0f32; n];
    let mean = |l: &[f32], r: &[f32]| {
        let (an, c) = run(fs, l, Some(r));
        let f = frame_at(&c, 72_000.0);
        let v: Vec<f64> = (0..an.band_count())
            .filter(|&i| an.band_centre(i) > 200.0)
            .map(|i| f.coherence[i] as f64)
            .collect();
        let m = v.iter().sum::<f64>() / v.len() as f64;
        (m, v.iter().cloned().fold(f64::MAX, f64::min))
    };
    for (name, l, r, want, tol) in [
        ("mono", &a, &a, 1.0, 1e-3),
        ("inverted", &a, &inv, -1.0, 1e-3),
        ("panned (R at -10 dB)", &a, &quiet, 1.0, 1e-3),
        ("left only", &a, &zero, 1.0, 1e-3),
        ("unrelated", &a, &b, 0.0, 0.15),
    ] {
        let (m, lo) = mean(l, r);
        println!("band coherence, {name}: mean {m:+.3}, lowest band {lo:+.3}");
        assert!((m - want).abs() < tol, "{name}: {m}");
    }
}

#[test]
fn frames_are_centred_on_their_sample() {
    let fs = 48_000.0;
    let mut x = white((fs * 1.5) as usize, 0.0005, 9);
    let at = 33_333usize;
    x[at] = 0.9;
    let (an, c) = run(fs, &x, Some(&x));
    let top = an.band_count() - 3; // a short-window band
    let f = c
        .frames
        .iter()
        .filter(|f| f.sample > 0.3 * fs)
        .max_by(|a, b| a.bands[top].total_cmp(&b.bands[top]))
        .unwrap();
    let rise = c.frames.iter().find(|f| f.true_peak[0] > 0.5).unwrap();
    let on = c
        .frames
        .iter()
        .filter(|f| f.flags & FLAG_ONSET != 0 && f.sample > 0.3 * fs)
        .map(|f| f.sample)
        .collect::<Vec<_>>();
    println!(
        "click at {at}: top band peaks at frame {} ({:+.1} ms), true peak shows in the hop ending {} ({:+.1} ms), onsets at {:?}",
        f.sample,
        (f.sample - at as f64) / fs * 1000.0,
        rise.sample,
        (rise.sample - at as f64) / fs * 1000.0,
        on
    );
    assert!((f.sample - at as f64).abs() <= an.hop() as f64);
    assert!(rise.sample > at as f64 && rise.sample - at as f64 <= an.hop() as f64);
    assert_eq!(on.len(), 1);
    assert!((on[0] - at as f64).abs() <= 2.0 * an.hop() as f64);
    // The scope trace is contiguous and starts where the frames say.
    assert_eq!(c.scope_pts, c.frames.len() * an.hop() * an.oversample());
    assert!(
        c.scope_first
            .windows(2)
            .all(|w| w[1] - w[0] == an.hop() as f64)
    );
}

/// Onsets: clicks over noise are found within 10 ms; steady sounds give none.
#[test]
fn onsets() {
    let fs = 48_000.0;
    let len = (fs * 6.0) as usize;
    let mut x = pink(fs, 1 << 19, 10f64.powf(-30.0 / 20.0), 20.0, 5);
    x.truncate(len);
    let clicks: Vec<usize> = (0..10)
        .map(|i| (fs * (0.7 + 0.5 * i as f64)) as usize + 37 * i)
        .collect();
    for &c0 in &clicks {
        // A short decaying 3 kHz ping, like a stick on a rim.
        for n in 0..(fs * 0.03) as usize {
            let t = n as f64 / fs;
            x[c0 + n] +=
                (0.5 * (-t / 0.006).exp() * (std::f64::consts::TAU * 3000.0 * t).sin()) as f32;
        }
    }
    let (_, c) = run(fs, &x, Some(&x));
    let on: Vec<f64> = c
        .frames
        .iter()
        .filter(|f| f.flags & FLAG_ONSET != 0 && f.sample > 0.3 * fs)
        .map(|f| f.sample)
        .collect();
    let errs: Vec<f64> = clicks
        .iter()
        .map(|&c0| {
            on.iter()
                .map(|&o| (o - c0 as f64) / fs * 1000.0)
                .min_by(|a, b| a.abs().total_cmp(&b.abs()))
                .unwrap_or(999.0)
        })
        .collect();
    println!(
        "onsets: {} found for 10 clicks over pink noise; errors ms {:?}",
        on.len(),
        errs.iter()
            .map(|e| (e * 10.0).round() / 10.0)
            .collect::<Vec<_>>()
    );
    assert_eq!(on.len(), 10);
    assert!(errs.iter().all(|e| e.abs() <= 10.0));

    // Steady sine: nothing after the start.
    let s = sine(fs, 1000.0, 0.3, 0.0, (fs * 4.0) as usize);
    let (_, c) = run(fs, &s, Some(&s));
    let sine_on: Vec<f64> = c
        .frames
        .iter()
        .filter(|f| f.flags & FLAG_ONSET != 0)
        .map(|f| f.sample / fs * 1000.0)
        .collect();
    println!("onsets on a steady sine (ms): {sine_on:?}");
    // The sine stops abruptly at 4.0 s, an audible click: count only the steady part.
    let n_sine = sine_on
        .iter()
        .filter(|&&t| t > 100.0 && t < 3_900.0)
        .count();
    // Stationary pink noise.
    let p = pink(fs, 1 << 19, 0.1, 20.0, 6);
    let (_, c) = run(
        fs,
        &p[..(fs * 10.0) as usize],
        Some(&p[..(fs * 10.0) as usize]),
    );
    let n_pink = c
        .frames
        .iter()
        .filter(|f| f.flags & FLAG_ONSET != 0 && f.sample > 0.3 * fs)
        .count();
    println!("onsets: steady sine {n_sine} in 3.8 s, stationary pink noise {n_pink} in 9.7 s");
    assert_eq!(n_sine, 0);
    assert!((n_pink as f64) / 9.7 < 0.5);
}

/// push_through returns the input delayed by exactly lookahead() samples.
#[test]
fn delayed_output_is_exact() {
    let fs = 48_000.0;
    let x = white(30_000, 0.3, 11);
    let y = white(30_000, 0.3, 12);
    let mut an = Analyzer::new(Config::new(fs, 2));
    let d = an.lookahead();
    let (mut ol, mut or) = (vec![0.0f32; x.len()], vec![0.0f32; x.len()]);
    let mut c = Collect::default();
    for i in (0..x.len()).step_by(128) {
        let e = (i + 128).min(x.len());
        an.push_through(
            &x[i..e],
            Some(&y[i..e]),
            &mut ol[i..e],
            &mut or[i..e],
            &mut c,
        );
    }
    assert!(ol[..d].iter().all(|&v| v == 0.0));
    assert_eq!(&ol[d..], &x[..x.len() - d]);
    assert_eq!(&or[d..], &y[..y.len() - d]);
    // Each frame arrives when its own sample is the one being output.
    assert_eq!(
        c.frames.last().unwrap().sample as usize / an.hop(),
        (x.len() - d) / an.hop()
    );
}

/// Frame layout is what the lab and the apps read.
#[test]
fn frame_layout() {
    let l = Frame::layout();
    println!("frame: {} bytes; {:?}", Frame::BYTES, l);
    assert_eq!(Frame::BYTES % 8, 0);
    assert_eq!(l[0].1, 0);
    assert_eq!(l[5], ("bands", 24));
}

struct Maps(Vec<(f64, Vec<f32>)>);
impl Sink for Maps {
    fn frame(&mut self, _f: &Frame) {}
    fn stage(&mut self, s: f64, m: &[f32]) {
        self.0.push((s, m.to_vec()));
    }
}

/// The mean map (dB of the mean energy) over the last half of the signal.
fn stage_map(l: &[f32], r: &[f32]) -> Vec<f32> {
    let mut an = Analyzer::new(Config::new(48_000.0, 2));
    let mut s = Maps(Vec::new());
    an.push(l, Some(r), &mut s);
    let half = &s.0[s.0.len() / 2..];
    assert!(half.len() > 20);
    (0..STAGE_BANDS * STAGE_PLACES)
        .map(|i| {
            let e: f32 = half.iter().map(|(_, m)| 10f32.powf(m[i] / 10.0)).sum();
            10.0 * (e / half.len() as f32).log10()
        })
        .collect()
}
fn place_of(i: usize) -> f32 {
    STAGE_SPAN * (2.0 * i as f32 / (STAGE_PLACES - 1) as f32 - 1.0)
}
fn row(m: &[f32], b: usize) -> &[f32] {
    &m[b * STAGE_PLACES..(b + 1) * STAGE_PLACES]
}
/// The loudest place of a pitch, and its level.
fn top(m: &[f32], b: usize) -> (f32, f32) {
    let r = row(m, b);
    let i = (0..STAGE_PLACES)
        .max_by(|&a, &c| r[a].total_cmp(&r[c]))
        .unwrap();
    (place_of(i), r[i])
}
fn panned(x: &[f32], p: f32) -> (Vec<f32>, Vec<f32>) {
    let th = (p + 1.0) * std::f32::consts::FRAC_PI_4;
    (
        x.iter().map(|v| v * th.cos()).collect(),
        x.iter().map(|v| v * th.sin()).collect(),
    )
}

#[test]
fn stage_map_places_a_sound() {
    let x = pink(48_000.0, 96_000, 0.1, 20.0, 3);
    for p in [-1.0, -0.7, -0.25, 0.0, 0.5, 1.0] {
        let (l, r) = panned(&x, p);
        let m = stage_map(&l, &r);
        let (an, c) = run(48_000.0, &l, Some(&r));
        let lv = mean_bands(&c, 1.0);
        // From 120 Hz up, every pitch stands at its place, as loud as its band.
        for b in (15..55).step_by(5) {
            let (at, db) = top(&m, b);
            let f = an.band_centre(b);
            assert!((at - p).abs() < 0.045, "{f:.0} Hz at {p}: stands at {at}");
            assert!(
                (db as f64 - lv[b]).abs() < 2.0,
                "{f:.0} Hz at {p}: {db} dB, band {}",
                lv[b]
            );
        }
    }
}

#[test]
fn stage_map_keeps_two_sounds_in_one_band_apart() {
    // 975 and 1035 Hz share the 1 kHz band: one on the left, one on the right.
    let tone = |f: f32| -> Vec<f32> {
        (0..96_000)
            .map(|i| 0.2 * (std::f32::consts::TAU * f * i as f32 / 48_000.0).sin())
            .collect()
    };
    let (l1, r1) = panned(&tone(970.0), -0.7);
    let (l2, r2) = panned(&tone(1035.0), 0.7);
    let l: Vec<f32> = l1.iter().zip(&l2).map(|(a, b)| a + b).collect();
    let r: Vec<f32> = r1.iter().zip(&r2).map(|(a, b)| a + b).collect();
    let m = stage_map(&l, &r);
    let r = row(&m, 33);
    let near = |p: f32| {
        (0..STAGE_PLACES)
            .filter(|&i| (place_of(i) - p).abs() < 0.1)
            .map(|i| r[i])
            .fold(-150.0, f32::max)
    };
    let (left, mid, right) = (near(-0.7), near(0.0), near(0.7));
    println!("left {left:.1} dB, middle {mid:.1}, right {right:.1}");
    assert!((left - right).abs() < 2.0 && left - mid > 20.0);
}

#[test]
fn stage_map_lets_the_room_go() {
    // Sound that is unlike in the two channels comes from nowhere: at every
    // place it stands far lower than the same sound from one place.
    let a = pink(48_000.0, 96_000, 0.1, 20.0, 5);
    let b = pink(48_000.0, 96_000, 0.1, 20.0, 6);
    let one = stage_map(&a, &a);
    let room = stage_map(&a, &b);
    let mut worst = -150f32;
    for p in (20..55).step_by(5) {
        worst = worst.max(top(&room, p).1 - top(&one, p).1);
    }
    println!("reverb-like noise, against the same from one place: at most {worst:.1} dB");
    assert!(worst < -8.0, "{worst}");
}

#[test]
fn stage_map_out_of_phase_stands_outside() {
    let a = pink(48_000.0, 96_000, 0.1, 20.0, 5);
    let b: Vec<f32> = a.iter().map(|v| -v).collect();
    let m = stage_map(&a, &b);
    for p in (20..55).step_by(5) {
        assert!(top(&m, p).0.abs() > 1.15);
    }
}

// ---------- The fine stage map ----------

/// The loudest cells of the last fine map: pitch, place, dB.
fn fine_tops(l: &[f32], r: &[f32], count: usize) -> Vec<(f64, f32, f32)> {
    struct Last(Vec<u8>);
    impl Sink for Last {
        fn frame(&mut self, _: &Frame) {}
        fn fine(&mut self, _: f64, m: &[u8]) {
            self.0 = m.to_vec();
        }
    }
    let mut cfg = Config::new(48_000.0, 2);
    cfg.fine = true;
    let mut an = Analyzer::new(cfg);
    let mut s = Last(Vec::new());
    an.push(l, Some(r), &mut s);
    let edges = an.fine_edges();
    let mut cells: Vec<usize> = (0..s.0.len()).collect();
    cells.sort_by_key(|&i| std::cmp::Reverse(s.0[i]));
    cells[..count]
        .iter()
        .map(|&i| {
            let row = i / FINE_PLACES;
            (
                (edges[row] as f64 * edges[row + 1] as f64).sqrt(),
                2.0 * (i % FINE_PLACES) as f32 / (FINE_PLACES - 1) as f32 - 1.0,
                s.0[i] as f32 * FINE_DB / 255.0 - FINE_DB,
            )
        })
        .collect()
}

#[test]
fn fine_map_puts_a_tone_in_its_cell() {
    for f in [47.0f32, 110.0, 333.3, 1000.7, 2517.0, 7040.0] {
        for p in [-1.0, -0.5, 0.0, 0.75] {
            let x: Vec<f32> = (0..96_000)
                .map(|i| 0.5 * (std::f32::consts::TAU * f * i as f32 / 48_000.0).sin())
                .collect();
            let (l, r) = panned(&x, p);
            let (at, place, db) = fine_tops(&l, &r, 1)[0];
            println!("{f} Hz at {p}: in the cell at {at:.1} Hz, {place:.3}, {db:.1} dB");
            let row = (6.0f64).max(0.015 * f as f64);
            assert!((at - f as f64).abs() < row, "{f} Hz stands at {at}");
            assert!((place - p).abs() < 0.013, "{f} Hz at {p} stands at {place}");
            // Half the amplitude is -6 dB, half the power of the two channels another 3.
            assert!((db + 9.0).abs() < 3.5, "{f} Hz: {db} dB");
        }
    }
}

#[test]
fn fine_map_keeps_a_semitone_apart() {
    // Two flutes' worth of tones a semitone apart, left and right.
    let tone = |f: f32| -> Vec<f32> {
        (0..96_000)
            .map(|i| 0.2 * (std::f32::consts::TAU * f * i as f32 / 48_000.0).sin())
            .collect()
    };
    let (l1, r1) = panned(&tone(784.0), -0.7);
    let (l2, r2) = panned(&tone(830.6), 0.7);
    let l: Vec<f32> = l1.iter().zip(&l2).map(|(a, b)| a + b).collect();
    let r: Vec<f32> = r1.iter().zip(&r2).map(|(a, b)| a + b).collect();
    let top = fine_tops(&l, &r, 4);
    println!("{top:?}");
    for (f, p) in [(784.0, -0.7), (830.6, 0.7)] {
        assert!(
            top.iter()
                .any(|t| (t.0 - f).abs() < 12.0 && (t.1 - p).abs() < 0.04)
        );
    }
}

#[test]
fn fine_map_leaves_out_of_phase_off_the_stage_and_runs_only_when_asked() {
    struct Count(usize, u8);
    impl Sink for Count {
        fn frame(&mut self, _: &Frame) {}
        fn fine(&mut self, _: f64, m: &[u8]) {
            self.0 += 1;
            self.1 = *m.iter().max().unwrap_or(&0);
        }
    }
    let x: Vec<f32> = (0..96_000)
        .map(|i| 0.5 * (std::f32::consts::TAU * 1000.7 * i as f32 / 48_000.0).sin())
        .collect();
    let minus: Vec<f32> = x.iter().map(|v| -v).collect();
    let mut cfg = Config::new(48_000.0, 2);
    cfg.fine = true;
    // A tone in one speaker and its inverse in the other: no place the ear could give it.
    let mut an = Analyzer::new(cfg.clone());
    let mut s = Count(0, 0);
    an.push(&x, Some(&minus), &mut s);
    assert!(s.0 > 0);
    assert_eq!(s.1, 0, "out of phase stands on the map");
    // Switched off, nothing of the fine map is made.
    let mut an = Analyzer::new(cfg);
    an.set_fine(false);
    let mut s = Count(0, 0);
    an.push(&x, Some(&x), &mut s);
    assert_eq!(s.0, 0);
    an.set_fine(true);
    an.push(&x, Some(&x), &mut s);
    assert!(s.0 > 0 && s.1 > 0);
}
