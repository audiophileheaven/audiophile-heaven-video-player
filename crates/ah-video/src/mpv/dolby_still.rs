// SPDX-License-Identifier: GPL-3.0-or-later AND LGPL-2.1-or-later
//! One frame of a film in Dolby Vision, profile 5, as a picture. mpv saves
//! pictures on the processor, past the shaders, so there it would keep its
//! false colours: FFmpeg hands over the frame as it is in the file, with its
//! numbers, and what dolby.glsl does (after libplacebo, (c) Niklas Haas and
//! others) is done here. The result is what mpv
//! saves of any HDR film: BT.2020, PQ, 16 bits.

use super::dolby::{Found, Numbers, usual};
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::time::{Duration, Instant};

pub struct Still {
    pub width: u32,
    pub height: u32,
    /// red, green, blue; rows from the top
    pub rgb: Vec<u16>,
}

/// The first frame that is not before `at` (seconds; mpv's own tolerance), or
/// what went wrong; behind the film's last frame, one shortly before it. `ffmpeg`: gives the
/// program, ready to be told what to do; it may take this long, and `stop` ends
/// it at once.
pub fn still(ffmpeg: impl Fn() -> Command, film: &Path, at: f64, limit: Duration, stop: &AtomicBool) -> Result<Still, String> {
    let until = Instant::now() + limit;
    let mut got = Err(String::new());
    // (where the sound is longer than the picture, "now" may be past the last)
    for back in [0.0, 0.05, 0.2, 0.5, 1.0, 2.0] {
        got = one_try(ffmpeg(), film, at - back, until, stop);
        if !got.as_ref().is_err_and(|e| e == NONE) || at <= back {
            break;
        }
    }
    got
}

const NONE: &str = "no frame there";

fn one_try(mut ffmpeg: Command, film: &Path, at: f64, until: Instant, stop: &AtomicBool) -> Result<Still, String> {
    let from = format!("{:.4}", (at - 0.005).max(0.0));
    ffmpeg.args(["-hide_banner", "-nostdin", "-nostats", "-v", "info", "-ss", &from, "-i"]).arg(film);
    // (named as what the shader's result will be: only its colour planes are
    // brought to full size, nothing else is touched)
    ffmpeg.args(["-map", "0:V:0", "-frames:v", "1", "-vf", "showinfo=checksum=0,setparams=colorspace=bt2020nc:range=pc"]);
    ffmpeg.args(["-pix_fmt", "yuv444p10le", "-f", "rawvideo", "-"]);
    let mut child = ffmpeg.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|e| format!("ffmpeg can't be started: {e}"))?;
    let mut said = child.stderr.take().ok_or("ffmpeg says nothing")?;
    let words = std::thread::spawn(move || {
        let mut v = Vec::new();
        let _ = said.read_to_end(&mut v);
        String::from_utf8_lossy(&v).into_owned()
    });
    let mut out = child.stdout.take().ok_or("ffmpeg gives nothing")?;
    let (tell, told) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut raw = Vec::new();
        let _ = tell.send(out.read_to_end(&mut raw).map(|_| raw));
    });
    let raw = loop {
        match told.recv_timeout(Duration::from_millis(50)) {
            Err(RecvTimeoutError::Timeout) if Instant::now() < until && !stop.load(Ordering::Relaxed) => {}
            r => break r,
        }
    };
    if raw.is_err() {
        let _ = child.kill();
    }
    // (never waited for here: one that hangs on a network folder that went away
    // does not die)
    std::thread::spawn(move || child.wait());
    let raw = raw.map_err(|_| "ffmpeg took too long")?.map_err(|e| format!("ffmpeg stopped: {e}"))?;
    let words = words.join().unwrap_or_default();
    let (width, height) = size(&words).ok_or(NONE)?;
    if raw.len() != width as usize * height as usize * 6 {
        return Err(NONE.into());
    }
    let numbers = Found::first_in(&words).unwrap_or_else(usual);
    Ok(Still { width, height, rgb: colours(&raw, width as usize, &numbers) })
}

impl Still {
    /// For an ordinary screen and at most `most` pixels a side: red, green,
    /// blue in 8 bits. Up to the brightness of paper as it is, above that ever
    /// flatter (a film's whole range on such a screen would be all dark).
    pub fn small(&self, most: u32) -> (u32, u32, Vec<u8>) {
        let step = self.width.max(self.height).div_ceil(most.max(1)).max(1);
        let (w, h) = ((self.width / step).max(1), (self.height / step).max(1));
        let mut out = Vec::with_capacity(3 * w as usize * h as usize);
        for y in 0..h {
            for x in 0..w {
                let mut sum = [0.0f32; 3];
                let (mut n, row) = (0.0, 3 * self.width as usize);
                for yy in y * step..((y + 1) * step).min(self.height) {
                    for xx in x * step..((x + 1) * step).min(self.width) {
                        let at = yy as usize * row + 3 * xx as usize;
                        (0..3).for_each(|c| sum[c] += self.rgb[at + c] as f32);
                        n += 65535.0;
                    }
                }
                out.extend(plain(sum.map(|v| v / n)));
            }
        }
        (w, h, out)
    }
}

/// BT.2020 and PQ to an ordinary screen's colours.
fn plain(v: [f32; 3]) -> [u8; 3] {
    // light, 1.0 being paper white (203 candelas)
    let light = v.map(|v| light(v) * 10000.0 / 203.0);
    const TO_BT709: [[f32; 3]; 3] = [[1.6605, -0.5876, -0.0728], [-0.1246, 1.1329, -0.0083], [-0.0182, -0.1006, 1.1187]];
    const KNEE: f32 = 0.6;
    let top = light.iter().copied().fold(1e-6, f32::max);
    let less = if top <= KNEE { 1.0 } else { (KNEE + (1.0 - KNEE) * (1.0 - (-(top - KNEE) / (1.0 - KNEE)).exp())) / top };
    TO_BT709.map(|r| {
        let x = (0..3).map(|c| r[c] * light[c] * less).sum::<f32>().clamp(0.0, 1.0);
        let x = if x <= 0.0031308 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
        (x * 255.0 + 0.5) as u8
    })
}

/// "s:1920x1080" in the frame's own line.
fn size(words: &str) -> Option<(u32, u32)> {
    let line = words.lines().find(|l| l.contains("pts_time:"))?;
    let (w, h) = line.split(" s:").nth(1)?.split_whitespace().next()?.split_once('x')?;
    Some((w.parse().ok()?, h.parse().ok()?))
}

/// Three planes of ten bits, one after the other, to what is saved.
fn colours(raw: &[u8], width: usize, d: &Numbers) -> Vec<u16> {
    let all = raw.len() / 6;
    let at = |plane: usize, i: usize| {
        let k = 2 * (plane * all + i);
        u16::from_le_bytes([raw[k], raw[k + 1]]) as f32 / 1023.0
    };
    let mut rgb = vec![0u16; 3 * all];
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 8);
    let rows = (all / width).div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (part, out) in rgb.chunks_mut(3 * width * rows).enumerate() {
            s.spawn(move || {
                for (i, px) in out.chunks_exact_mut(3).enumerate() {
                    let i = i + part * width * rows;
                    let v = one([at(0, i), at(1, i), at(2, i)], d);
                    for c in 0..3 {
                        px[c] = (v[c] * 65535.0 + 0.5) as u16;
                    }
                }
            });
        }
    });
    rgb
}

const M1: f32 = 2610.0 / 16384.0;
const M2: f32 = 2523.0 / 32.0;
const C1: f32 = 3424.0 / 4096.0;
const C2: f32 = 2413.0 / 128.0;
const C3: f32 = 2392.0 / 128.0;

/// PQ to light, 1.0 being 10,000 candelas.
fn light(v: f32) -> f32 {
    let x = v.powf(1.0 / M2);
    ((x - C1).max(0.0) / (C2 - C3 * x)).powf(1.0 / M1)
}

/// One pixel (`hook` in dolby.glsl; the numbers lie as it says there).
fn one(px: [f32; 3], d: &Numbers) -> [f32; 3] {
    let sig: [f32; 3] = std::array::from_fn(|c| px[c].clamp(d[6][c], d[7][c].max(d[6][c])));
    let v: [f32; 3] = std::array::from_fn(|c| shape(c, sig, d).clamp(0.0, 1.0));
    let lms: [f32; 3] = std::array::from_fn(|i| light((dot(&d[i], v) + d[i][3]).clamp(0.0, 1.0)));
    std::array::from_fn(|i| {
        let x = dot(&d[3 + i], lms).max(0.0).powf(M1);
        ((C1 + C2 * x) / (1.0 + C3 * x)).powf(M2).clamp(0.0, 1.0)
    })
}

fn dot(a: &[f32; 4], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `ah_shape` in dolby.glsl.
fn shape(c: usize, sig: [f32; 3], d: &Numbers) -> f32 {
    let (b, s) = (8 + c * 58, sig[c]);
    let piece = (0..7).filter(|k| s >= d[b + k / 4][k % 4]).max().map_or(0, |k| k + 1);
    let q = d[b + 2 + piece];
    if q[3] < 0.5 {
        return (q[2] * s + q[1]) * s + q[0];
    }
    let m = b + 10 + (q[1] + 0.5) as usize;
    let x = [sig[0] * sig[1], sig[0] * sig[2], sig[1] * sig[2], sig[0] * sig[1] * sig[2]];
    let mut out = q[0];
    for n in 0..(q[3] + 0.5) as usize {
        let p = |v: f32| v.powi(n as i32 + 1);
        out += dot(&d[m + 2 * n], sig.map(p)) + d[m + 2 * n + 1].iter().zip(x.map(p)).map(|(a, b)| a * b).sum::<f32>();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Black, white and grey stay without a colour; a picture's rows come in
    /// their order, whatever the number of threads.
    #[test]
    fn grey_stays_grey() {
        let d = usual();
        for y in [0.0, 0.2, 0.5, 0.75] {
            let v = one([y, 512.0 / 1023.0, 512.0 / 1023.0], &d);
            assert!(v.iter().all(|c| (c - y).abs() < 0.01), "{y}: {v:?}");
        }
        let (w, h) = (4, 37);
        let mut raw = Vec::new();
        for p in 0..3 {
            for i in 0..w * h {
                raw.extend_from_slice(&(if p == 0 { (i / w) as u16 * 20 } else { 512 }).to_le_bytes());
            }
        }
        let rgb = colours(&raw, w, &d);
        assert!((1..h).all(|y| rgb[3 * w * y + 1] > rgb[3 * w * (y - 1) + 1]));
    }

    /// Grey is grey, brighter stays brighter, paper white is nearly white.
    #[test]
    fn small_ones_for_an_ordinary_screen() {
        let of = |v: f32| plain([v; 3]);
        assert!(of(0.0).iter().all(|c| *c == 0));
        let mut last = 0;
        for v in [0.2, 0.4, 0.5, 0.58, 0.62] {
            let [r, g, b] = of(v);
            assert!(r.abs_diff(g) < 3 && g.abs_diff(b) < 3 && g > last, "{v}: {r} {g} {b}");
            last = g;
        }
        assert!((215..=240).contains(&of(0.58)[1]), "{:?}", of(0.58));
        let s = Still { width: 5, height: 4, rgb: vec![30000; 60] };
        let (w, h, px) = s.small(3);
        assert_eq!((w, h, px.len()), (2, 2, 12));
    }

    #[test]
    fn the_size_is_read() {
        assert_eq!(size("x\n[Parsed_showinfo_0 @ 0x7f] n:   0 pts:      5 pts_time:0.005   fmt:yuv420p10le cl:left sar:0/1 s:1920x1080 i:P iskey:1\n"), Some((1920, 1080)));
        assert_eq!(size("no frame"), None);
    }
}
