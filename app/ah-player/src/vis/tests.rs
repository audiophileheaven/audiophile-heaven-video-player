// SPDX-License-Identifier: GPL-3.0-or-later
//! The visualizers' arithmetic, without a picture: two sounds heard at once,
//! the settings' steps and words, how the pitches are shared out, the
//! song's curve, the meters' ballistics, and the feed's clock against the
//! file's own (that one needs ffmpeg, and says so when it is missing).

use super::feed::{self, Feed, MAP, Now, Snap};
use super::music::centre;
use super::params::{Param, When, format, snap};
use super::song::{Blocks, POINTS, Song};
use super::{AudioStream, Hold};
use super::stage::{fine_share, fine_steps, share_out};
use super::vu::{Meter, NEEDLE_FASTEST, PPM_FLOOR, ppm_ballistics};
use heaven_vis::STAGE_BANDS;
use std::path::Path;
use std::time::{Duration, Instant};

// ---- Now::blend: two sounds at once, each at its gain ----

fn now(db: f32, level: f32, pan: f32) -> Now {
    let f = Snap {
        bands: [db; STAGE_BANDS],
        pan: [pan; STAGE_BANDS],
        vu: [level; 2],
        ppm1: [level; 2],
        ppm2: [level; 2],
        true_peak: [level; 2],
        sample_peak: [level; 2],
        rms: [level; 2],
    };
    Now { f, map: vec![db; MAP], fine: None, onsets: 0, tp: [level; 2] }
}

fn near(a: f32, b: f32, eps: f32) -> bool {
    (a - b).abs() <= eps
}

#[test]
fn blend_nothing_and_one() {
    assert!(Now::blend(None, None).is_none());
    // one sound at full gain: itself
    let one = Now::blend(Some((now(-20.0, 0.3, 0.25), 1.0)), None).unwrap();
    assert!(near(one.f.bands[7], -20.0, 1e-6) && near(one.f.vu[0], 0.3, 1e-6) && near(one.f.pan[3], 0.25, 1e-6));
    // the other alone (the first has gone): itself too
    let other = Now::blend(None, Some((now(-30.0, 0.1, 0.0), 1.0))).unwrap();
    assert!(near(other.f.bands[0], -30.0, 1e-6));
}

#[test]
fn blend_one_fading() {
    // at half its gain: 6.02 dB lower, its levels halved, its place kept
    let half = Now::blend(Some((now(-20.0, 0.4, -0.5), 0.5)), None).unwrap();
    assert!(near(half.f.bands[10], -26.0206, 1e-3), "{}", half.f.bands[10]);
    assert!(near(half.map[100], -26.0206, 1e-3));
    assert!(near(half.f.vu[1], 0.2, 1e-6) && near(half.f.ppm1[0], 0.2, 1e-6) && near(half.f.sample_peak[0], 0.2, 1e-6));
    assert!(near(half.tp[0], 0.2, 1e-6));
    assert!(near(half.f.pan[10], -0.5, 1e-6));
    // gone (gain 0): at the floor, never below
    let gone = Now::blend(Some((now(-20.0, 0.4, 0.0), 0.0)), None).unwrap();
    assert!(gone.f.bands.iter().all(|b| *b >= -150.0 && *b <= -140.0));
}

#[test]
fn blend_two_sounds() {
    // two equally loud sounds: powers add (+3.01 dB), RMS-like levels by
    // power, peaks the higher, the place weighted by power
    let both = Now::blend(Some((now(-20.0, 0.3, -1.0), 1.0)), Some((now(-20.0, 0.3, 1.0), 1.0))).unwrap();
    assert!(near(both.f.bands[20], -16.9897, 1e-3), "{}", both.f.bands[20]);
    assert!(near(both.map[5], -16.9897, 1e-3));
    assert!(near(both.f.vu[0], 0.3 * 2f32.sqrt(), 1e-5));
    assert!(near(both.f.rms[1], 0.3 * 2f32.sqrt(), 1e-5));
    assert!(near(both.f.sample_peak[0], 0.3, 1e-6) && near(both.f.true_peak[1], 0.3, 1e-6));
    assert!(near(both.f.pan[20], 0.0, 1e-5));
    // a silent second sound changes nothing
    let quiet = Now::blend(Some((now(-20.0, 0.3, 0.4), 1.0)), Some((now(-150.0, 0.0, 0.0), 1.0))).unwrap();
    assert!(near(quiet.f.bands[3], -20.0, 1e-3) && near(quiet.f.pan[3], 0.4, 1e-4) && near(quiet.f.vu[0], 0.3, 1e-6));
    // a crossfade at equal power (0.707 each): as loud as one of them
    let g = 0.5f32.sqrt();
    let mid = Now::blend(Some((now(-20.0, 0.3, 0.0), g)), Some((now(-20.0, 0.3, 0.0), g))).unwrap();
    assert!(near(mid.f.bands[0], -20.0, 1e-3), "{}", mid.f.bands[0]);
}

// ---- the settings: steps and words ----

fn param(min: f64, max: f64, step: f64, unit: &'static str) -> Param {
    Param { id: "x", label: "X", min, max, step, value: min, unit, help: "", options: &[], when: When::Always, off: false, colour: false }
}

#[test]
fn snap_to_steps() {
    let p = param(0.0, 200.0, 5.0, "%");
    assert_eq!(snap(&p, 52.4), 50.0);
    assert_eq!(snap(&p, 52.6), 55.0);
    assert_eq!(snap(&p, -10.0), 0.0);
    assert_eq!(snap(&p, 1e9), 200.0);
    // steps counted from the minimum, decimals kept clean
    let q = param(0.1, 2.0, 0.1, "s");
    assert_eq!(snap(&q, 0.30000000000000004), 0.3);
    assert_eq!(snap(&q, 0.24), 0.2);
    let r = param(-60.0, 0.0, 3.0, "dBFS");
    assert_eq!(snap(&r, -10.0), -9.0);
    let s = param(1.0, 10.0, 2.0, "");
    assert_eq!(snap(&s, 4.0), 5.0);
    assert_eq!(snap(&s, 10.0), 10.0);
}

#[test]
fn format_words() {
    assert_eq!(format(&param(0.0, 200.0, 5.0, "%"), 150.0), "150 %");
    assert_eq!(format(&param(0.1, 2.0, 0.1, "s"), 0.2), "0.2 s");
    assert_eq!(format(&param(0.0, 1.0, 0.05, ""), 0.25), "0.25");
    // a minus sign, not a hyphen
    assert_eq!(format(&param(-60.0, 0.0, 1.0, "dBFS"), -9.0), "−9 dBFS");
    assert_eq!(format(&param(0.0, 90.0, 1.0, "°"), 50.0), "50°");
    let mut o = param(0.0, 10.0, 1.0, "s");
    o.off = true;
    assert_eq!(format(&o, 0.0), "Off");
    assert_eq!(format(&o, 3.0), "3 s");
    let mut c = param(1.0, 2.0, 1.0, "");
    c.options = &["Type I", "Type II"];
    assert_eq!(format(&c, 1.0), "Type I");
    assert_eq!(format(&c, 2.0), "Type II");
    assert_eq!(format(&c, 7.0), "");
}

// ---- how the pitches are shared out ----

#[test]
fn share_out_covers_in_order() {
    for (lo, hi) in [(20.0, 20000.0), (40.0, 16000.0), (200.0, 2000.0)] {
        let all: Vec<usize> = (0..STAGE_BANDS).filter(|&i| centre(i) >= lo && centre(i) < hi).collect();
        for count in [1, 4, 12, all.len(), all.len() + 7] {
            let g = share_out(lo, hi, count);
            assert_eq!(g.len(), count);
            assert!(g.iter().all(|x| !x.is_empty()), "an empty group ({lo}-{hi}, {count})");
            // in order, each band once when there are enough to go round
            let flat: Vec<usize> = g.iter().flatten().copied().collect();
            assert!(flat.windows(2).all(|w| w[0] <= w[1]));
            if count <= all.len() {
                assert_eq!(flat, all, "{lo}-{hi}, {count}");
                let (a, b) = (g.iter().map(Vec::len).min().unwrap(), g.iter().map(Vec::len).max().unwrap());
                assert!(b - a <= 1, "uneven: {a}..{b}");
            }
        }
    }
}

#[test]
fn fine_share_even_on_a_log_scale() {
    let e = feed::fine_edges();
    let steps = fine_steps(e, 30.0, 18000.0);
    assert!(steps.len() > 20);
    // the steps follow one another
    assert!(steps.windows(2).all(|w| w[0].1 == w[1].0) && steps.iter().all(|s| s.1 > s.0));
    for count in [8, 24, 48] {
        let g = fine_share(e, &steps, count);
        assert_eq!(g.len(), count.min(steps.len()));
        let flat: Vec<usize> = g.iter().flatten().copied().collect();
        let want: Vec<usize> = (steps[0].0..steps.last().unwrap().1).collect();
        assert_eq!(flat, want, "every row once, in order ({count})");
        // even on a log scale where whole steps allow: no group more than
        // three times another's octaves among those wider than one step
        let w: Vec<f32> = g.iter().map(|x| (e[*x.last().unwrap() + 1] / e[x[0]]).log2()).collect();
        let top = w.iter().cloned().fold(0.0, f32::max);
        let ideal = (e[*flat.last().unwrap() + 1] / e[flat[0]]).log2() / g.len() as f32;
        assert!(top <= ideal * 3.0, "{count}: widest {top} against {ideal}");
    }
    assert!(fine_share(e, &[], 10).is_empty());
}

// ---- the song's curve (the Turntable's groove) ----

#[test]
fn song_blocks_bin_by_time() {
    // silence for 30 % of the song, then full: the curve steps at 30 %
    let n = 3_000_000;
    let mut b = Blocks::new();
    for i in 0..n {
        let v = if i < n * 3 / 10 { 0.0 } else { 0.5 };
        b.push(v, v * 0.5);
    }
    let (l, r, reference) = b.curve().unwrap();
    assert_eq!((l.len(), r.len()), (POINTS, POINTS));
    assert!(near(reference, 0.5, 1e-4), "{reference}");
    let step = l.iter().position(|v| *v > 0.5).unwrap();
    let want = POINTS * 3 / 10;
    assert!(step.abs_diff(want) <= 2, "the step at {step}, not {want}");
    assert!(near(l[POINTS - 1], 1.0, 1e-4) && near(r[POINTS - 1], 0.5, 1e-4));
    assert!(l[..want - 2].iter().all(|v| *v < 1e-6));
    assert!(Blocks::new().curve().is_none());
}

#[test]
fn song_blocks_stay_bounded() {
    // twenty times past the first merge: the blocks stay under the bound,
    // and a steady sound stays one level from end to end
    let mut b = Blocks::new();
    for i in 0..(20 * 4 * POINTS * 64) {
        b.push(0.25, 0.25);
        if i % 100_000 == 0 {
            assert!(b.blocks.len() < 4 * POINTS, "{} blocks", b.blocks.len());
        }
    }
    let (l, _, reference) = b.curve().unwrap();
    assert!(near(reference, 0.25, 1e-4));
    assert!(l.iter().all(|v| near(*v, 1.0, 1e-4)));
}

// ---- the meters' ballistics ----

const DT: f32 = 1.0 / 60.0;

#[test]
fn needle_falls_on_its_ballistics() {
    let mut m = Meter::new();
    for _ in 0..120 {
        m.step(Some(1.0), Some(0.0), true, DT);
    }
    assert!(m.locked && near(m.needle, 1.0, 1e-3));
    // the sound stops: the needle falls, never faster than its spring can,
    // never past rest, and is at rest within half a second
    let mut prev = m.needle;
    for k in 0..90 {
        m.step(None, None, true, DT);
        let speed = (prev - m.needle).abs() / DT;
        assert!(speed <= NEEDLE_FASTEST * 1.03, "picture {k}: {speed} a second");
        assert!(m.needle >= -1e-4, "past rest: {}", m.needle);
        assert!(m.needle <= prev + 1e-6, "rose while falling");
        prev = m.needle;
        if k == 30 {
            assert!(m.needle < 0.003, "not at rest after 0.5 s: {}", m.needle);
        }
    }
    // (still only once the PPM, slower, has fallen too)
    assert!(m.speed.abs() < 0.002 && m.needle < 0.003);
}

#[test]
fn needle_rises_without_a_jump_or_overshoot() {
    let mut m = Meter::new();
    let mut prev = m.needle;
    let mut at = None;
    for k in 0..60 {
        m.step(Some(0.8), Some(-6.0), true, DT);
        let speed = (m.needle - prev) / DT;
        assert!(speed <= NEEDLE_FASTEST * 1.03, "picture {k}: {speed} a second");
        assert!(m.needle <= 0.8 + 1e-3, "overshoot: {}", m.needle);
        if at.is_none() && m.locked {
            at = Some(k);
        }
        prev = m.needle;
    }
    let at = at.expect("it settles on the reading");
    assert!(at < 30, "settled only at picture {at}");
    // then it rides the reading, and stays still while the reading does
    // (a pause keeps the paused moment's reading)
    for _ in 0..30 {
        m.step(Some(0.8), Some(-6.0), true, DT);
        assert!(near(m.needle, 0.8, 1e-4));
    }
    assert!(m.still(true));
}

#[test]
fn ppm_falls_at_its_rate() {
    for (type1, db, secs) in [(true, 20.0, 1.7), (false, 24.0, 2.8)] {
        let (fall, _) = ppm_ballistics(type1);
        assert!(near(fall, db / secs, 1e-4));
        let mut m = Meter::new();
        m.step(Some(1.0), Some(0.0), type1, DT);
        // (Type II's 2.5 ms leaves 0.01 dB after a 60 Hz picture)
        assert!(m.ppm_db > -0.02, "the rectifier charges within a picture: {}", m.ppm_db);
        let mut prev = m.ppm_db;
        let mut t = 0.0;
        while t < secs - 1e-4 {
            m.step(None, None, type1, DT);
            assert!(prev - m.ppm_db <= fall * DT + 1e-4);
            prev = m.ppm_db;
            t += DT;
        }
        assert!(near(m.ppm_db, -db, 0.25), "after {secs} s: {}", m.ppm_db);
        for _ in 0..600 {
            m.step(None, None, type1, DT);
        }
        assert!(near(m.ppm_db, PPM_FLOOR, 1e-3) && m.still(false));
    }
}

// ---- the feed's clock against the file's ----

fn ffmpeg() -> bool {
    std::process::Command::new("ffmpeg").arg("-version").stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
}

/// Reads the feed from `from` to `to` (2 ms steps) and gives each moment's
/// left sample peak. The decoder is let run ahead first, as it is in play
/// (this reads far faster than a player: a decoder behind would hold its
/// last frame, which is not what is tested here).
fn play(feed: &mut Feed, from: f64, to: f64) -> Vec<(f64, f32)> {
    let until = Instant::now() + Duration::from_secs(5);
    while feed.at(to).is_none() {
        assert!(Instant::now() < until, "nothing analysed at {to} s");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(200));
    let mut out = vec![];
    let mut t = from;
    while t <= to {
        let until = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(n) = feed.at(t) {
                out.push((t, n.f.sample_peak[0]));
                break;
            }
            assert!(Instant::now() < until, "nothing analysed at {t} s");
            std::thread::sleep(Duration::from_millis(2));
        }
        t += 0.002;
    }
    out
}

fn first(v: &[(f64, f32)], loud: bool) -> f64 {
    v.iter().find(|(_, p)| (*p > 0.25) == loud).map(|x| x.0).expect("a change")
}

#[test]
fn feed_time_is_the_files() {
    if !ffmpeg() {
        eprintln!("feed_time_is_the_files: no ffmpeg here, not run");
        return;
    }
    // 2 s of silence, a 1 kHz tone for 1 s, 1 s of silence
    let fs = 48000usize;
    let mut l = vec![0f32; 4 * fs];
    l[2 * fs..3 * fs].copy_from_slice(&heaven_vis::signals::sine(fs as f64, 1000.0, 0.5, 0.0, fs));
    struct Gone(std::path::PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!("ah-vis-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let _gone = Gone(dir.clone());
    let wav = dir.join("tone at 2 s.wav");
    heaven_vis::signals::write_wav24(&wav, fs as u32, &[&l, &l]).unwrap();
    let check = |at: f64, from: f64, to: f64, loud: bool, want: f64| {
        let mut f = Feed::new();
        f.open(Path::new(&wav), AudioStream::Nth(0), at);
        let v = play(&mut f, from, to);
        let got = first(&v, loud);
        // a 5 ms frame and the 2 ms steps
        // a 5 ms frame and the 2 ms steps
        assert!((got - want).abs() <= 0.008, "opened at {at} s: the change at {got:.4} s, not {want} s");
        got
    };
    // from the start, from a seek before the tone, and one into it (each
    // read within the 0.4 s the feed keeps behind what is heard)
    let a = check(0.0, 1.9, 2.1, true, 2.0);
    let b = check(1.6, 1.85, 2.1, true, 2.0);
    let c = check(2.5, 2.8, 3.1, false, 3.0);
    eprintln!("feed_time_is_the_files: the tone heard from {a:.3} s and {b:.3} s, gone at {c:.3} s");
}

#[test]
fn local_files_only() {
    assert!(feed::local(Path::new("/music/a.flac")));
    assert!(feed::local(Path::new("a:b.flac")));
    assert!(!feed::local(Path::new("https://example.com/a.flac")));
    assert!(!feed::local(Path::new("-")));
    assert!(!feed::local(Path::new("")));
    let a = feed::file_arg(Path::new("-x.flac"));
    let s = a.to_string_lossy();
    assert!(s.starts_with(if cfg!(windows) { "file:" } else { "file:/" }) && s.ends_with(&format!("{}-x.flac", std::path::MAIN_SEPARATOR)), "{s}");
    assert_eq!(feed::map_of(AudioStream::Nth(0)), "0:a:0?");
    assert_eq!(feed::map_of(AudioStream::Nth(2)), "0:a:2?");
    assert_eq!(feed::map_of(AudioStream::Index(3)), "0:3");
}

// ---- the song shown, held through moments without an answer (the
// Turntable once re-read its song at every song's end) ----

#[test]
fn hold_keeps_the_song_heard() {
    let a = || std::path::PathBuf::from("/m/a.flac");
    let b = || std::path::PathBuf::from("/m/b.flac");
    let s0 = AudioStream::Index(0);
    let mut h = Hold::default();
    // nothing heard yet: nothing shown (no read with an unknown stream)
    assert_eq!(h.song(&a(), None, 0.016), None);
    assert_eq!(h.song(&a(), Some((a(), s0)), 0.016), Some((a(), s0)));
    // a moment with no answer (its end, a seek, a picture after a long
    // pause): the song heard stays, however long
    for _ in 0..1000 {
        assert_eq!(h.song(&a(), None, 0.016), Some((a(), s0)));
    }
    assert_eq!(h.song(&a(), None, 60.0), Some((a(), s0)));
    // another file on screen: the song before stays while it is still heard
    // (a blend), and while nothing is heard, for at most WAIT seconds
    assert_eq!(h.song(&b(), Some((a(), s0)), 0.016), Some((a(), s0)));
    assert_eq!(h.song(&b(), None, 1.0), Some((a(), s0)));
    assert_eq!(h.song(&b(), Some((b(), AudioStream::Nth(1))), 0.016), Some((b(), AudioStream::Nth(1))));
    assert_eq!(h.song(&b(), None, 10.0), Some((b(), AudioStream::Nth(1))));
    // a new file that is never heard: the song before goes after WAIT
    assert_eq!(h.song(&a(), None, 1.0), Some((b(), AudioStream::Nth(1))));
    assert_eq!(h.song(&a(), None, Hold::WAIT), None);
}

#[test]
fn want_reads_a_song_once() {
    let v = |s: &Song| s.now().version;
    let a = std::path::Path::new("https://example.com/a.flac");
    let b = std::path::Path::new("https://example.com/b.flac");
    let s0 = Some(AudioStream::Index(0));
    let mut s = Song::new();
    // a new song not heard yet: the record is cleared, nothing read
    s.want(a, None);
    assert_eq!(v(&s), 1);
    // its stream heard: read, the record not cleared again
    s.want(a, s0);
    assert_eq!(v(&s), 1);
    // the same song with the stream unknown, or known again: no change
    s.want(a, None);
    s.want(a, s0);
    assert_eq!(v(&s), 1);
    // another stream of it, another song: read again
    s.want(a, Some(AudioStream::Index(1)));
    assert_eq!(v(&s), 2);
    s.want(b, s0);
    assert_eq!(v(&s), 3);
}
