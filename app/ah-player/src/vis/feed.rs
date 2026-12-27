// SPDX-License-Identifier: GPL-3.0-or-later
//! The sound for the visualizers: the playing file decoded a second time,
//! quietly, by ffmpeg, a little ahead of what is heard, and analysed
//! (heaven-vis). Nothing here touches what mpv plays, so bit-perfect output
//! stays untouched.

use super::AudioStream;
use heaven_vis::{Analyzer, Config, FLAG_ONSET, Frame, STAGE_BANDS, STAGE_PLACES, Sink};
use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const RATE: f64 = 48000.0;
pub const MAP: usize = STAGE_BANDS * STAGE_PLACES;
/// Decoding starts this long before the place heard (the analysis looks
/// back, and its slow bands take this long to fill).
const BEFORE: f64 = 0.35;
/// Analysed ahead of what is heard, and kept behind it.
const AHEAD: f64 = 0.6;
const BEHIND: f64 = 0.4;

/// What the visualizers read of one 5 ms frame (the 60 bands of 1/6 octave).
#[derive(Clone, Copy)]
pub struct Snap {
    pub bands: [f32; STAGE_BANDS],
    pub pan: [f32; STAGE_BANDS],
    pub vu: [f32; 2],
    pub ppm1: [f32; 2],
    pub ppm2: [f32; 2],
    pub true_peak: [f32; 2],
    pub sample_peak: [f32; 2],
    pub rms: [f32; 2],
}

impl Snap {
    fn of(f: &Frame) -> Self {
        Snap {
            bands: std::array::from_fn(|i| f.bands[i]),
            pan: std::array::from_fn(|i| f.pan[i]),
            vu: f.vu,
            ppm1: f.ppm1,
            ppm2: f.ppm2,
            true_peak: f.true_peak,
            sample_peak: f.sample_peak,
            rms: f.rms,
        }
    }
    fn mix(a: &Snap, b: &Snap, k: f32) -> Snap {
        let m = |x: f32, y: f32| x + (y - x) * k;
        let m2 = |x: [f32; 2], y: [f32; 2]| [m(x[0], y[0]), m(x[1], y[1])];
        Snap {
            bands: std::array::from_fn(|i| m(a.bands[i], b.bands[i])),
            pan: std::array::from_fn(|i| m(a.pan[i], b.pan[i])),
            vu: m2(a.vu, b.vu),
            ppm1: m2(a.ppm1, b.ppm1),
            ppm2: m2(a.ppm2, b.ppm2),
            true_peak: m2(a.true_peak, b.true_peak),
            sample_peak: m2(a.sample_peak, b.sample_peak),
            rms: m2(a.rms, b.rms),
        }
    }
}

/// A fine stage map: the two around the moment heard, and how far between.
pub type FinePair = (Arc<Vec<u8>>, Arc<Vec<u8>>, f32);

/// What is heard at one moment.
#[derive(Clone)]
pub struct Now {
    pub f: Snap,
    /// The stage map, dB per pitch and place (`STAGE_PLACES` per band).
    pub map: Vec<f32>,
    pub fine: Option<FinePair>,
    /// Since the last moment read: onsets, the highest true peak.
    pub onsets: u32,
    pub tp: [f32; 2],
}

impl Now {
    /// Two sounds heard at once (a blend), each at its gain: powers add.
    pub fn blend(a: Option<(Now, f32)>, b: Option<(Now, f32)>) -> Option<Now> {
        let (a, ga, b, gb) = match (a, b) {
            (None, None) => return None,
            (Some((a, ga)), None) => (a, ga, None, 0.0),
            (None, Some((b, gb))) => (b, gb, None, 0.0),
            (Some((a, ga)), Some((b, gb))) => (a, ga, Some(b), gb),
        };
        let p = |db: f32| if db <= -149.0 { 0.0 } else { 10f32.powf(db / 10.0) };
        let db = |pw: f32| if pw > 1e-15 { (10.0 * pw.log10()).max(-150.0) } else { -150.0 };
        let (wa, wb) = (ga * ga, gb * gb);
        let Some(b) = b else {
            if (ga - 1.0).abs() < 1e-4 {
                return Some(a);
            }
            // one sound fading: its level goes with its gain
            let mut a = a;
            let off = 20.0 * ga.max(1e-6).log10();
            a.f.bands.iter_mut().for_each(|x| *x = (*x + off).max(-150.0));
            a.map.iter_mut().for_each(|x| *x = (*x + off).max(-150.0));
            let s = |x: &mut [f32; 2]| x.iter_mut().for_each(|v| *v *= ga);
            for x in [&mut a.f.vu, &mut a.f.ppm1, &mut a.f.ppm2, &mut a.f.true_peak, &mut a.f.sample_peak, &mut a.f.rms, &mut a.tp] {
                s(x);
            }
            if let Some((x, y, t)) = a.fine.take() {
                a.fine = Some((Arc::new(scale_fine(&x, off)), Arc::new(scale_fine(&y, off)), t));
            }
            return Some(a);
        };
        let rms = |x: [f32; 2], y: [f32; 2]| [(wa * x[0] * x[0] + wb * y[0] * y[0]).sqrt(), (wa * x[1] * x[1] + wb * y[1] * y[1]).sqrt()];
        let pk = |x: [f32; 2], y: [f32; 2]| [(ga * x[0]).max(gb * y[0]), (ga * x[1]).max(gb * y[1])];
        let mut f = a.f;
        for i in 0..STAGE_BANDS {
            let (pa, pb) = (wa * p(a.f.bands[i]), wb * p(b.f.bands[i]));
            f.bands[i] = db(pa + pb);
            f.pan[i] = if pa + pb > 0.0 { (pa * a.f.pan[i] + pb * b.f.pan[i]) / (pa + pb) } else { 0.0 };
        }
        f.vu = rms(a.f.vu, b.f.vu);
        f.ppm1 = rms(a.f.ppm1, b.f.ppm1);
        f.ppm2 = rms(a.f.ppm2, b.f.ppm2);
        f.rms = rms(a.f.rms, b.f.rms);
        f.true_peak = pk(a.f.true_peak, b.f.true_peak);
        f.sample_peak = pk(a.f.sample_peak, b.f.sample_peak);
        let map = a.map.iter().zip(&b.map).map(|(x, y)| db(wa * p(*x) + wb * p(*y))).collect();
        let fine = match (&a.fine, &b.fine) {
            (Some((x0, x1, t)), Some((y0, y1, _))) => {
                let one = |x: &[u8], y: &[u8]| Arc::new(mix_fine(x, y, wa, wb));
                Some((one(x0, y0), one(x1, y1), *t))
            }
            (Some(x), None) => Some(x.clone()),
            (None, Some(y)) => Some(y.clone()),
            _ => None,
        };
        Some(Now { f, map, fine, onsets: a.onsets + b.onsets, tp: pk(a.tp, b.tp) })
    }
}

/// A fine-map byte: `(dB + 110) * 255 / 110`.
fn fine_db(v: u8) -> f32 {
    v as f32 * heaven_vis::FINE_DB / 255.0 - heaven_vis::FINE_DB
}
fn fine_byte(db: f32) -> u8 {
    ((db + heaven_vis::FINE_DB) * 255.0 / heaven_vis::FINE_DB).round().clamp(0.0, 255.0) as u8
}
fn scale_fine(x: &[u8], off: f32) -> Vec<u8> {
    x.iter().map(|&v| if v == 0 { 0 } else { fine_byte(fine_db(v) + off) }).collect()
}
fn mix_fine(x: &[u8], y: &[u8], wa: f32, wb: f32) -> Vec<u8> {
    let p = |v: u8| if v == 0 { 0.0 } else { 10f32.powf(fine_db(v) / 10.0) };
    x.iter().zip(y).map(|(&a, &b)| {
        let s = wa * p(a) + wb * p(b);
        if s > 0.0 { fine_byte(10.0 * s.log10()) } else { 0 }
    }).collect()
}

#[derive(Default)]
struct Shared {
    file: PathBuf,
    /// Which audio stream.
    stream: AudioStream,
    heard: f64,
    /// Decode from here (a new file, a seek).
    ask: Option<f64>,
    asked: Option<Instant>,
    quit: bool,
    frames: VecDeque<(f64, Snap, bool)>,
    maps: VecDeque<(f64, Vec<f32>)>,
    fines: VecDeque<(f64, Arc<Vec<u8>>)>,
    /// The file's end was reached.
    end: bool,
    /// ffmpeg could not start for this file: not asked again until another.
    dead: bool,
    /// Decoders started, and how long the last took to its first frame.
    starts: u32,
    start_ms: f64,
}

pub struct Feed {
    s: Arc<(Mutex<Shared>, Condvar)>,
    fine: Arc<AtomicBool>,
    /// What was read last (for the onsets and peaks between two moments).
    last: Option<f64>,
}

/// ffmpeg could not be started (not installed): told once.
pub static NO_FFMPEG: AtomicBool = AtomicBool::new(false);

impl Feed {
    pub fn new() -> Self {
        let s = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let fine = Arc::new(AtomicBool::new(false));
        let (t, f) = (s.clone(), fine.clone());
        std::thread::Builder::new().name("visualizer".into()).spawn(move || run(&t, &f)).expect("a thread");
        Feed { s, fine, last: None }
    }

    /// The fine stage map is wanted (it costs about as much as the rest).
    pub fn set_fine(&self, on: bool) {
        self.fine.store(on, Ordering::Relaxed);
    }

    /// A file begins to play, heard from `at`.
    pub fn open(&mut self, file: &Path, stream: AudioStream, at: f64) {
        let mut g = self.s.0.lock().unwrap();
        g.file = file.into();
        g.stream = stream;
        g.dead = false;
        g.heard = at;
        g.frames.clear();
        g.maps.clear();
        g.fines.clear();
        g.end = false;
        g.ask = Some(at);
        g.asked = Some(Instant::now());
        self.last = Some(at);
        self.s.1.notify_all();
    }

    /// Nothing to decode (no file plays here now).
    pub fn close(&mut self) {
        let mut g = self.s.0.lock().unwrap();
        g.file = PathBuf::new();
        g.frames.clear();
        g.maps.clear();
        g.fines.clear();
        g.ask = None;
        self.last = None;
        self.s.1.notify_all();
    }

    /// (decoders started, the last one's time to its first frame in ms)
    pub fn stats(&self) -> (u32, f64) {
        let g = self.s.0.lock().unwrap();
        (g.starts, g.start_ms)
    }

    /// What is heard at `t`; a jump outside of what is analysed starts the
    /// decoder again there.
    pub fn at(&mut self, t: f64) -> Option<Now> {
        let fine_on = self.fine.load(Ordering::Relaxed);
        let mut g = self.s.0.lock().unwrap();
        g.heard = t;
        self.s.1.notify_all();
        if g.file.as_os_str().is_empty() {
            return None;
        }
        let (first, last) = (g.frames.front().map(|f| f.0), g.frames.back().map(|f| f.0));
        let inside = first.is_some_and(|f| t >= f - 0.1) && last.is_some_and(|l| t <= l + 0.2 || g.end);
        if !inside && !g.dead && g.ask.is_none() && g.asked.is_none_or(|a| a.elapsed() > Duration::from_millis(400)) {
            g.ask = Some(t);
            g.asked = Some(Instant::now());
            self.last = Some(t);
            self.s.1.notify_all();
        }
        if !first.is_some_and(|f| t >= f - 0.1) || !last.is_some_and(|l| t <= l + 0.05) {
            return None;
        }
        let i = g.frames.partition_point(|f| f.0 <= t).clamp(1, g.frames.len().max(2) - 1);
        let (a, b) = (g.frames.get(i - 1)?, g.frames.get(i)?);
        let k = ((t - a.0) / (b.0 - a.0).max(1e-6)).clamp(0.0, 1.0) as f32;
        let f = Snap::mix(&a.1, &b.1, k);
        // what passed since the last moment read (not before the place
        // decoding began at: its first samples jump from silence)
        let from = self.last.filter(|l| *l <= t && t - *l < 0.5).unwrap_or(t - 0.02);
        let (mut onsets, mut tp) = (0, [0f32; 2]);
        for (ft, s, onset) in g.frames.iter().filter(|x| x.0 > from && x.0 <= t) {
            let _ = ft;
            onsets += *onset as u32;
            tp = [tp[0].max(s.true_peak[0]), tp[1].max(s.true_peak[1])];
        }
        self.last = Some(t);
        let map = if g.maps.len() >= 2 {
            let j = g.maps.partition_point(|m| m.0 <= t).clamp(1, g.maps.len() - 1);
            let (ma, mb) = (&g.maps[j - 1], &g.maps[j]);
            let mk = ((t - ma.0) / (mb.0 - ma.0).max(1e-6)).clamp(0.0, 1.0) as f32;
            ma.1.iter().zip(&mb.1).map(|(x, y)| x + (y - x) * mk).collect()
        } else {
            g.maps.front().map_or_else(|| vec![-150.0; MAP], |m| m.1.clone())
        };
        let fine = (fine_on && g.fines.len() >= 2).then(|| {
            let j = g.fines.partition_point(|m| m.0 <= t).clamp(1, g.fines.len() - 1);
            let (ma, mb) = (&g.fines[j - 1], &g.fines[j]);
            (ma.1.clone(), mb.1.clone(), ((t - ma.0) / (mb.0 - ma.0).max(1e-6)).clamp(0.0, 1.0) as f32)
        });
        Some(Now { f, map, fine, onsets, tp })
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.s.0.lock().unwrap().quit = true;
        self.s.1.notify_all();
    }
}

struct Out<'a> {
    base: f64,
    frames: &'a mut Vec<(f64, Snap, bool)>,
    maps: &'a mut Vec<(f64, Vec<f32>)>,
    fines: &'a mut Vec<(f64, Arc<Vec<u8>>)>,
}

impl Sink for Out<'_> {
    fn frame(&mut self, f: &Frame) {
        self.frames.push((self.base + f.sample / RATE, Snap::of(f), f.flags & FLAG_ONSET != 0));
    }
    fn stage(&mut self, sample: f64, map: &[f32]) {
        self.maps.push((self.base + sample / RATE, map.to_vec()));
    }
    fn fine(&mut self, sample: f64, map: &[u8]) {
        self.fines.push((self.base + sample / RATE, Arc::new(map.to_vec())));
    }
}

/// A file on this computer (not a stream, a disc or a pipe: those would be
/// fetched a second time, and a live one never ends).
pub fn local(p: &Path) -> bool {
    let s = p.to_string_lossy();
    !s.is_empty() && s != "-" && !s.contains("://")
}

/// ffmpeg's input for a file: the file: protocol and its absolute path, so
/// a name like "a:b.flac" is not read as a protocol, nor "-x.flac" as an
/// option.
pub fn file_arg(p: &Path) -> std::ffi::OsString {
    let mut s = std::ffi::OsString::from("file:");
    s.push(std::path::absolute(p).unwrap_or_else(|_| p.into()));
    s
}

/// ffmpeg's -map for an audio stream: its index when mpv read the file
/// through FFmpeg, else the n-th audio stream (never called for one that is
/// not readable so).
pub fn map_of(stream: AudioStream) -> String {
    match stream {
        AudioStream::Index(i) => format!("0:{i}"),
        AudioStream::Nth(n) => format!("0:a:{n}?"),
        AudioStream::Unreadable => "0:a:0?".into(),
    }
}

struct Decoder(Child);
impl Drop for Decoder {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

/// The fine map's rows: their edges in Hz (the same for every file).
pub fn fine_edges() -> &'static [f32] {
    use std::sync::OnceLock;
    static E: OnceLock<Vec<f32>> = OnceLock::new();
    E.get_or_init(|| {
        let mut c = Config::new(RATE, 2);
        c.fine = true;
        c.spec_rows = 16;
        Analyzer::new(c).fine_edges().to_vec()
    })
}

fn run(s: &(Mutex<Shared>, Condvar), fine: &AtomicBool) {
    let (lock, wake) = s;
    loop {
        let (file, stream, at) = {
            let mut g = lock.lock().unwrap();
            loop {
                if g.quit {
                    return;
                }
                if let Some(at) = g.ask.take() {
                    g.frames.clear();
                    g.maps.clear();
                    g.fines.clear();
                    g.end = false;
                    g.starts += 1;
                    break (g.file.clone(), g.stream, at);
                }
                g = wake.wait(g).unwrap();
            }
        };
        if file.as_os_str().is_empty() {
            continue;
        }
        let t0 = Instant::now();
        let base = (at - BEFORE).max(0.0);
        let child = crate::helpers::command(crate::helpers::ffmpeg())
            .args(["-nostdin", "-v", "error", "-ss", &format!("{base:.6}"), "-i"])
            .arg(file_arg(&file))
            .args(["-vn", "-map", &map_of(stream), "-f", "f32le", "-ar", "48000", "-ac", "2", "-"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut d = match child {
            Ok(c) => Decoder(c),
            Err(e) => {
                if e.kind() == std::io::ErrorKind::NotFound && !NO_FFMPEG.swap(true, Ordering::Relaxed) {
                    eprintln!("ah-player: the visualizers need ffmpeg, which is not installed");
                }
                // (tried once; again only for another file)
                let mut g = lock.lock().unwrap();
                if g.file == file {
                    g.dead = true;
                }
                continue;
            }
        };
        let mut pipe = d.0.stdout.take().expect("a pipe");
        let mut cfg = Config::new(RATE, 2);
        // (the spectrogram's columns are not drawn here: as few as it allows)
        cfg.spec_rows = 16;
        cfg.spec_every = 8;
        cfg.fine = true;
        let mut an = Analyzer::new(cfg);
        let mut fine_on = fine.load(Ordering::Relaxed);
        an.set_fine(fine_on);
        let mut raw = vec![0u8; 960 * 8];
        let (mut l, mut r) = (vec![0f32; 960], vec![0f32; 960]);
        let (mut frames, mut maps, mut fines) = (Vec::new(), Vec::new(), Vec::new());
        let mut first = true;
        'read: loop {
            let f = fine.load(Ordering::Relaxed);
            if f != fine_on {
                fine_on = f;
                an.set_fine(f);
            }
            let mut n = 0;
            let mut failed = false;
            while n < raw.len() {
                match pipe.read(&mut raw[n..]) {
                    Ok(0) => break,
                    Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(_) => {
                        failed = true;
                        break;
                    }
                    Ok(k) => n += k,
                }
            }
            let got = n / 8;
            for (i, c) in raw[..got * 8].chunks_exact(8).enumerate() {
                l[i] = f32::from_le_bytes([c[0], c[1], c[2], c[3]]);
                r[i] = f32::from_le_bytes([c[4], c[5], c[6], c[7]]);
            }
            let over = got < 960;
            let mut out = Out { base, frames: &mut frames, maps: &mut maps, fines: &mut fines };
            an.push(&l[..got], Some(&r[..got]), &mut out);
            if over {
                let z = vec![0f32; an.lookahead()];
                an.push(&z, Some(&z), &mut out);
            }
            let mut g = lock.lock().unwrap();
            g.frames.extend(frames.drain(..));
            g.maps.extend(maps.drain(..));
            g.fines.extend(fines.drain(..));
            g.end = over;
            if first && g.frames.back().is_some_and(|f| f.0 >= at) {
                first = false;
                g.start_ms = t0.elapsed().as_secs_f64() * 1000.0;
            }
            let old = g.heard - BEHIND;
            while g.frames.len() > 2 && g.frames[1].0 < old {
                g.frames.pop_front();
            }
            while g.maps.len() > 2 && g.maps[1].0 < old {
                g.maps.pop_front();
            }
            while g.fines.len() > 2 && g.fines[1].0 < old {
                g.fines.pop_front();
            }
            if !fine_on {
                g.fines.clear();
            }
            if over {
                // (its end: ffmpeg has finished, and is reaped now, not left
                // waiting until the next file; a pipe that failed may leave it
                // running: stopped first)
                drop(g);
                if failed {
                    let _ = d.0.kill();
                }
                let _ = d.0.wait();
                g = lock.lock().unwrap();
            }
            loop {
                if g.quit {
                    return;
                }
                if g.ask.is_some() || g.file != file {
                    break 'read;
                }
                if !over && g.frames.back().is_none_or(|f| f.0 < g.heard + AHEAD) {
                    break;
                }
                g = wake.wait(g).unwrap();
            }
        }
    }
}
