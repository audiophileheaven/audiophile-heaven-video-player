// SPDX-License-Identifier: GPL-3.0-or-later
//! The Vision Engine lab: rebuilt frames scored by region, for several engine
//! configurations side by side.
//!
//!   interp-bench lab --windows FILE [--configs "main:;new:--overlay"]
//!                    [--outdir DIR] [--sheets] [--only NAME,NAME]
//!                    [--height 1080] (the videos scaled down first)
//!
//! A window line: NAME PROTOCOL FILE SS N [overlay|mask] (paths relative to
//! the working directory; # starts a comment):
//! - `drop`: decode 2N+1 frames and rebuild every odd one from its even
//!   neighbours at t = 0.5. On a 50/60 fps source that is exactly the gap
//!   the player bridges in 25/30 fps video; on 24p it is a "hard mode"
//!   (twice the real gap).
//! - `drawings`: anime. Find the drawings (a frame that repeats its
//!   predecessor is none), rebuild drawing k from k-1 and k+1 at its real
//!   phase.
//! - `real`: N consecutive pairs at t = 0.5, as the player sees them. No
//!   truth: pixels that both frames agree on must come out unchanged, and
//!   the overlay's colour must not leak outside it.
//! - `overlay`: a logo and a title (a picture cut from a video) pasted into
//!   every frame: text over real motion with an exact truth. `mask`: the
//!   same picture marks where the overlay already is (the video it was cut
//!   from), nothing pasted.
//!
//! Region classes (luma, judged at 1080p scale): still edges (edges where
//! both neighbours agree: logos, text), moving edges, flat areas (no edge
//! near), the overlay and the ring around it (where ghost letters land).
//! "Visible" = off by more than 24 of 255 levels.

use super::frames::{self, Frame};
use super::{Opts, Uploader, metrics, params, read_rgba8, rgba_to_rgb};
use ah_interp::{Engine, Mode};
use glow::HasContext;
use std::fmt::Write as _;

const CLASSES: [&str; 6] = ["still edge", "moving edge", "flat", "overlay", "ring", "all"];
const VISIBLE: i32 = 24;

#[derive(Clone)]
struct Window {
    name: String,
    protocol: String,
    file: String,
    ss: f64,
    n: usize,
    overlay: bool,
    mask: bool,
}

fn read_windows(path: &str) -> Vec<Window> {
    let text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut v = Vec::new();
    for line in text.lines() {
        let line = line.split('#').next().unwrap().trim();
        if line.is_empty() {
            continue;
        }
        let f: Vec<&str> = line.split_whitespace().collect();
        assert!(f.len() >= 5, "window line: NAME PROTOCOL FILE SS N [overlay|mask]: {line}");
        v.push(Window {
            name: f[0].into(),
            protocol: f[1].into(),
            file: f[2].into(),
            ss: f[3].parse().unwrap(),
            n: f[4].parse().unwrap(),
            overlay: f.get(5) == Some(&"overlay"),
            mask: f.get(5) == Some(&"mask"),
        });
    }
    v
}

/// Per predictor and class: error sum, pixels, visible pixels.
#[derive(Clone, Default)]
struct Acc {
    err: f64,
    n: u64,
    vis: u64,
}

impl Acc {
    fn mean(&self) -> f64 {
        if self.n == 0 { f64::NAN } else { self.err / self.n as f64 }
    }
    fn vis_pct(&self) -> f64 {
        if self.n == 0 { f64::NAN } else { 100.0 * self.vis as f64 / self.n as f64 }
    }
}

// ---------- image helpers (luma planes, binary masks) ----------

fn par_rows<F: Fn(usize, &mut [T]) + Sync, T: Send>(out: &mut [T], w: usize, f: F) {
    let h = out.len() / w;
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8).min(32);
    let rows = h.div_ceil(threads).max(1);
    std::thread::scope(|s| {
        for (ci, chunk) in out.chunks_mut(rows * w).enumerate() {
            let f = &f;
            s.spawn(move || {
                for (ri, row) in chunk.chunks_mut(w).enumerate() {
                    f(ci * rows + ri, row);
                }
            });
        }
    });
}

/// Sobel magnitude / 4 (about levels per pixel).
fn sobel(l: &[u8], w: usize, h: usize) -> Vec<f32> {
    let mut g = vec![0f32; w * h];
    par_rows(&mut g, w, |y, row| {
        let at = |x: isize, y: isize| l[(y.clamp(0, h as isize - 1) as usize) * w + x.clamp(0, w as isize - 1) as usize] as f32;
        let y = y as isize;
        for (x, o) in row.iter_mut().enumerate() {
            let x = x as isize;
            let gx = at(x + 1, y - 1) + 2.0 * at(x + 1, y) + at(x + 1, y + 1) - at(x - 1, y - 1) - 2.0 * at(x - 1, y) - at(x - 1, y + 1);
            let gy = at(x - 1, y + 1) + 2.0 * at(x, y + 1) + at(x + 1, y + 1) - at(x - 1, y - 1) - 2.0 * at(x, y - 1) - at(x + 1, y - 1);
            *o = (gx * gx + gy * gy).sqrt() / 4.0;
        }
    });
    g
}

/// Binary dilate (max) or erode (min) with a (2r+1) square, separable.
fn morph(m: &[bool], w: usize, h: usize, r: usize, dilate: bool) -> Vec<bool> {
    if r == 0 {
        return m.to_vec();
    }
    let mut tmp = vec![false; w * h];
    par_rows(&mut tmp, w, |y, row| {
        let src = &m[y * w..(y + 1) * w];
        for x in 0..w {
            let (a, b) = (x.saturating_sub(r), (x + r).min(w - 1));
            row[x] = if dilate { src[a..=b].iter().any(|&v| v) } else { src[a..=b].iter().all(|&v| v) };
        }
    });
    let mut out = vec![false; w * h];
    par_rows(&mut out, w, |y, row| {
        let (a, b) = (y.saturating_sub(r), (y + r).min(h - 1));
        for x in 0..w {
            let mut v = !dilate;
            for yy in a..=b {
                let t = tmp[yy * w + x];
                if dilate && t {
                    v = true;
                    break;
                }
                if !dilate && !t {
                    v = false;
                    break;
                }
            }
            row[x] = v;
        }
    });
    out
}

/// The region masks of one rebuilt frame (truth protocols).
fn regions(la: &[u8], lr: &[u8], lb: &[u8], overlay: Option<&[bool]>, w: usize, h: usize) -> Vec<Vec<bool>> {
    let s = ((w as f32 / 1920.0).round() as usize).max(1);
    let g = sobel(lr, w, h);
    let edge: Vec<bool> = g.iter().map(|&v| v > 12.0).collect();
    let near = morph(&edge, w, h, s, true);
    let agree: Vec<bool> = (0..w * h).map(|i| (la[i] as i32 - lr[i] as i32).abs().max((lb[i] as i32 - lr[i] as i32).abs()) < 6).collect();
    let still = morph(&agree, w, h, s, false);
    let moves: Vec<bool> = (0..w * h).map(|i| (la[i] as i32 - lb[i] as i32).abs() > 16).collect();
    let moving = morph(&moves, w, h, s, true);
    let mut c = vec![vec![false; w * h]; CLASSES.len()];
    for i in 0..w * h {
        c[0][i] = near[i] && still[i];
        c[1][i] = near[i] && moving[i] && !still[i];
        c[2][i] = !near[i] && g[i] < 3.0;
        c[5][i] = true;
    }
    if let Some(ov) = overlay {
        let ring = morph(ov, w, h, 12 * s, true);
        for i in 0..w * h {
            c[3][i] = ov[i];
            c[4][i] = ring[i] && !ov[i];
        }
    }
    c
}

fn add_errors(acc: &mut [Acc], pred: &[u8], truth: &[u8], cls: &[Vec<bool>]) {
    for (k, m) in cls.iter().enumerate() {
        let a = &mut acc[k];
        for i in 0..truth.len() {
            if m[i] {
                let e = (pred[i] as i32 - truth[i] as i32).abs();
                a.err += e as f64;
                a.n += 1;
                if e > VISIBLE {
                    a.vis += 1;
                }
            }
        }
    }
}

// ---------- overlay ----------

/// The overlay picture as RGBA at the frame's size (nearest scaling).
fn load_overlay(path: &str, w: i32, h: i32) -> (Vec<u8>, Vec<bool>, [f32; 3]) {
    let f = std::fs::File::open(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut dec = png::Decoder::new(std::io::BufReader::new(f));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).unwrap();
    assert_eq!(info.color_type, png::ColorType::Rgba, "{path}: RGBA expected");
    let (ow, oh) = (info.width as i32, info.height as i32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let mut mask = vec![false; (w * h) as usize];
    let (mut sum, mut n) = ([0f64; 3], 0f64);
    for y in 0..h {
        for x in 0..w {
            let (sx, sy) = ((x * ow / w).min(ow - 1), (y * oh / h).min(oh - 1));
            let s = ((sy * ow + sx) * 4) as usize;
            let d = ((y * w + x) * 4) as usize;
            rgba[d..d + 4].copy_from_slice(&buf[s..s + 4]);
            if buf[s + 3] > 127 {
                mask[(y * w + x) as usize] = true;
                for c in 0..3 {
                    sum[c] += buf[s + c] as f64;
                }
                n += 1.0;
            }
        }
    }
    let col = [(sum[0] / n) as f32, (sum[1] / n) as f32, (sum[2] / n) as f32];
    (rgba, mask, col)
}

fn paste(f: &mut Frame, rgba: &[u8]) {
    for (px, o) in f.rgb.chunks_exact_mut(3).zip(rgba.chunks_exact(4)) {
        let a = o[3] as u32;
        for c in 0..3 {
            px[c] = ((px[c] as u32 * (255 - a) + o[c] as u32 * a + 127) / 255) as u8;
        }
    }
}

// ---------- engine ----------

struct Cfg {
    name: String,
    e: Engine,
}

unsafe fn predict(gl: &glow::Context, e: &mut Engine, up: &Uploader, out: glow::Texture, a: &Frame, b: &Frame, t: f32) -> Vec<u8> {
    unsafe {
        up.upload(gl, e, a, 0);
        up.upload(gl, e, b, 1);
        e.gray(gl, 0);
        e.gray(gl, 1);
        e.run_pair(gl, 0, 1, 0, false);
        e.output(gl, 0, 1, 0, t, Mode::Ours, out);
        rgba_to_rgb(&read_rgba8(gl, out, e.out_w, e.out_h))
    }
}

// ---------- sheets ----------

/// The worst 64-px block of |p - r| (luma), as a crop of a third of the frame.
fn worst_crop(p: &[u8], r: &[u8], w: usize, h: usize) -> (usize, usize, usize, usize) {
    let (bw, bh) = (w / 64, h / 64);
    let mut best = (0, 0, 0u64);
    for by in 0..bh {
        for bx in 0..bw {
            let mut s = 0u64;
            for y in (by * 64..by * 64 + 64).step_by(2) {
                for x in (bx * 64..bx * 64 + 64).step_by(2) {
                    s += (p[y * w + x] as i32 - r[y * w + x] as i32).unsigned_abs() as u64;
                }
            }
            if s > best.2 {
                best = (bx, by, s);
            }
        }
    }
    let (cw, ch) = (w / 3, h / 3);
    let cx = (best.0 * 64 + 32).saturating_sub(cw / 2).min(w - cw);
    let cy = (best.1 * 64 + 32).saturating_sub(ch / 2).min(h - ch);
    (cx, cy, cw, ch)
}

/// Crops stacked in a grid of two columns, each scaled to at most 640 wide.
fn sheet(path: &str, imgs: &[&[u8]], w: usize, crop: (usize, usize, usize, usize)) {
    let (cx, cy, cw, ch) = crop;
    let k = cw.div_ceil(640).max(1);
    let (tw, th) = (cw / k, ch / k);
    let cols = 2;
    let rows = imgs.len().div_ceil(cols);
    let (sw, sh) = (tw * cols + 8 * (cols - 1), th * rows + 8 * (rows - 1));
    let mut out = vec![0u8; sw * sh * 3];
    for (i, img) in imgs.iter().enumerate() {
        let (ox, oy) = ((i % cols) * (tw + 8), (i / cols) * (th + 8));
        for y in 0..th {
            for x in 0..tw {
                let mut acc = [0u32; 3];
                for dy in 0..k {
                    for dx in 0..k {
                        let s = ((cy + y * k + dy) * w + cx + x * k + dx) * 3;
                        for c in 0..3 {
                            acc[c] += img[s + c] as u32;
                        }
                    }
                }
                let d = ((oy + y) * sw + ox + x) * 3;
                for c in 0..3 {
                    out[d + c] = (acc[c] / (k * k) as u32) as u8;
                }
            }
        }
    }
    let _ = frames::save_png(path, sw as i32, sh as i32, &out);
}

// ---------- the command ----------

pub fn lab_cmd(o: &Opts) {
    let wins = read_windows(o.get("windows").unwrap_or("windows.txt"));
    let only: Option<Vec<&str>> = o.get("only").map(|s| s.split(',').collect());
    let cfg_spec = o.get("configs").unwrap_or("main:").to_string();
    let dir = o.get("outdir").unwrap_or("build/ve-lab").to_string();
    let sheets = o.flag("sheets");
    // the jobs scored, one JSON line each, for scoring another predictor on
    // exactly these frames (RIFE, for one)
    let mut jobs_out = String::new();
    std::fs::create_dir_all(format!("{dir}/sheets")).ok();
    let overlay_png = o.get("overlay").unwrap_or("overlay.png").to_string();
    let h = super::context(o);
    let gl = &h.gl;
    let mut jsonl = String::new();
    let mut table = String::new();

    for win in wins.iter().filter(|w| only.as_ref().is_none_or(|v| v.contains(&w.name.as_str()))) {
        let n_dec = match win.protocol.as_str() {
            "drop" => 2 * win.n + 1,
            "real" => win.n + 1,
            _ => win.n,
        };
        let mut fr = frames::load_clip_at(&win.file, win.ss, n_dec, o.get("height").and_then(|v| v.parse().ok())).unwrap_or_else(|e| panic!("{}: {e}", win.name));
        let (w, hh) = (fr[0].w, fr[0].h);
        let (wu, hu) = (w as usize, hh as usize);
        let ov = (win.overlay || win.mask).then(|| load_overlay(&overlay_png, w, hh));
        if win.overlay {
            for f in fr.iter_mut() {
                paste(f, &ov.as_ref().unwrap().0);
            }
        }
        let ov_mask = ov.as_ref().map(|v| v.1.as_slice());
        // the configurations' engines, at this window's size
        let mut cfgs: Vec<Cfg> = Vec::new();
        for spec in cfg_spec.split(';').filter(|s| !s.trim().is_empty()) {
            let (name, args) = spec.split_once(':').unwrap_or((spec, ""));
            let args: Vec<String> = args.split_whitespace().map(String::from).collect();
            let co = Opts::parse(&args);
            let e = unsafe { Engine::new(gl, params(&co, w, hh), w, hh, 4) }.unwrap_or_else(|e| panic!("engine: {e}"));
            cfgs.push(Cfg { name: name.trim().into(), e });
        }
        let up = unsafe { Uploader::new(gl, w, hh) };
        let out = unsafe { cfgs[0].e.new_output(gl) };
        let preds: Vec<String> = cfgs.iter().map(|c| c.name.clone()).chain(["blend".into(), "nearest".into()]).collect();
        let mut acc = vec![vec![Acc::default(); CLASSES.len()]; preds.len()];
        let mut leak = vec![(0u64, 0u64); preds.len()];
        // per pixel against the first configuration: pixels worse / better by
        // more than 32 levels, and pixels seen
        let mut px = vec![(0u64, 0u64, 0u64); preds.len()];
        // "do no harm": pixels worse than the nearest real frame (the
        // engine's rule: t < 0.5 the older) by > 32 levels: what the engine
        // invents beyond plain judder (a cut's hold counts alike in every
        // configuration)
        let mut invented = vec![(0u64, 0u64); preds.len()];
        // smoothness kept: of the pixels where the nearest real frame is
        // visibly off the truth (they move between the two frames), the share
        // the prediction brings at least halfway to the truth. A hold keeps
        // none; a perfect in-between keeps all
        let mut kept = vec![(0u64, 0u64); preds.len()];
        let lumas: Vec<Vec<u8>> = fr.iter().map(|f| metrics::luma(&f.rgb)).collect();
        let (mut used, mut skipped) = (0usize, 0usize);
        let mut worst: Option<(u64, Vec<Vec<u8>>, Vec<u8>, usize)> = None; // (score, rgb per pred, truth rgb, frame)
        let mut gpu_ms = Vec::new();

        // (a, r, b, t): r rebuilt from a and b at phase t; r = None without truth
        let mut jobs: Vec<(usize, Option<usize>, usize, f64)> = Vec::new();
        match win.protocol.as_str() {
            "drop" => {
                for i in (1..fr.len() - 1).step_by(2) {
                    jobs.push((i - 1, Some(i), i + 1, 0.5));
                }
            }
            "real" => {
                for i in 0..fr.len() - 1 {
                    jobs.push((i, None, i + 1, 0.5));
                }
            }
            "drawings" => {
                let mut starts = vec![0usize];
                let mut cut_after = vec![false; fr.len()];
                let mut st = vec![(0f32, 0f32); fr.len()];
                for i in 1..fr.len() {
                    cut_after[i] = metrics::cut_score(&fr[i - 1].rgb, &fr[i].rgb, wu, hu).0 > 1.0;
                    let (m, b) = metrics::repeat_stats(&fr[i - 1].rgb, &fr[i].rgb, wu, hu);
                    st[i] = (m as f32, b as f32);
                }
                let p = &cfgs[0].e.p;
                for i in 1..fr.len() {
                    let prev = if i >= 2 && !cut_after[i - 1] { Some(st[i - 1]) } else { None };
                    let next = if i + 1 < fr.len() && !cut_after[i + 1] { Some(st[i + 1]) } else { None };
                    let abs = st[i].0 < p.repeat_mean && st[i].1 < p.repeat_block;
                    let rep = !cut_after[i] && (abs || ah_interp::repeat_by_cadence(prev, st[i], next));
                    if !rep {
                        starts.push(i);
                    }
                }
                for k in 1..starts.len().saturating_sub(1) {
                    let (sp, sk, sn) = (starts[k - 1], starts[k], starts[k + 1]);
                    if (sp + 1..=sn).any(|i| cut_after[i]) {
                        continue;
                    }
                    jobs.push((sp, Some(sk), sn, (sk - sp) as f64 / (sn - sp) as f64));
                }
            }
            p => panic!("{}: unknown protocol {p}", win.name),
        }

        for &(ia, ir, ib, t) in &jobs {
            if let Some(r) = ir {
                // cuts and (near) stills say nothing about motion
                let cut = [(ia, r), (r, ib), (ia, ib)].iter().any(|&(x, y)| metrics::cut_score(&fr[x].rgb, &fr[y].rgb, wu, hu).0 > 1.0);
                // a truth equal to either neighbour (a duplicate) carries no motion
                if cut || metrics::psnr_y(&lumas[ia], &lumas[r]) >= 42.0 || metrics::psnr_y(&lumas[ib], &lumas[r]) >= 42.0 {
                    skipped += 1;
                    continue;
                }
            }
            used += 1;
            let _ = writeln!(
                jobs_out,
                "{{\"window\":\"{}\",\"protocol\":\"{}\",\"file\":\"{}\",\"ss\":{},\"n_dec\":{},\"ia\":{ia},\"r\":{},\"ib\":{ib},\"t\":{t}}}",
                win.name, win.protocol, win.file, win.ss, n_dec, ir.map(|r| r as i64).unwrap_or(-1)
            );
            let mut rgbs: Vec<Vec<u8>> = Vec::new();
            for c in cfgs.iter_mut() {
                let t0 = std::time::Instant::now();
                let v = unsafe { predict(gl, &mut c.e, &up, out, &fr[ia], &fr[ib], t as f32) };
                gpu_ms.push(t0.elapsed().as_secs_f64() * 1e3);
                rgbs.push(v);
            }
            rgbs.push(metrics::blend(&fr[ia].rgb, &fr[ib].rgb, t));
            // the nearest real frame, by the engine's own rule (t < 0.5: the older)
            rgbs.push(if t < 0.5 { fr[ia].rgb.clone() } else { fr[ib].rgb.clone() });
            let ls: Vec<Vec<u8>> = rgbs.iter().map(|v| metrics::luma(v)).collect();
            match ir {
                Some(r) => {
                    let cls = regions(&lumas[ia], &lumas[r], &lumas[ib], ov_mask, wu, hu);
                    for (k, l) in ls.iter().enumerate() {
                        add_errors(&mut acc[k], l, &lumas[r], &cls);
                    }
                    let ln = &ls[ls.len() - 1];
                    for (k, l) in ls.iter().enumerate() {
                        for i in 0..wu * hu {
                            let d = (l[i] as i32 - lumas[r][i] as i32).abs() - (ln[i] as i32 - lumas[r][i] as i32).abs();
                            if d > 32 {
                                invented[k].0 += 1;
                            }
                            let en = (ln[i] as i32 - lumas[r][i] as i32).abs();
                            if en > 32 {
                                kept[k].1 += 1;
                                if 2 * (l[i] as i32 - lumas[r][i] as i32).abs() <= en {
                                    kept[k].0 += 1;
                                }
                            }
                        }
                        invented[k].1 += (wu * hu) as u64;
                    }
                    for k in 1..cfgs.len() {
                        for i in 0..wu * hu {
                            let d = (ls[k][i] as i32 - lumas[r][i] as i32).abs() - (ls[0][i] as i32 - lumas[r][i] as i32).abs();
                            if d > 32 {
                                px[k].0 += 1;
                            } else if d < -32 {
                                px[k].1 += 1;
                            }
                        }
                        px[k].2 += (wu * hu) as u64;
                    }
                    // ghosts: overlay colour in the ring where the truth has none
                    if let Some((_, _, col)) = ov.as_ref() {
                        let dist = |v: &[u8], i: usize| (0..3).map(|c| (v[i * 3 + c] as f32 - col[c]).abs()).fold(0f32, f32::max);
                        for (k, v) in rgbs.iter().enumerate() {
                            for i in 0..wu * hu {
                                if cls[4][i] {
                                    leak[k].1 += 1;
                                    if dist(v, i) < 48.0 && dist(&fr[r].rgb, i) > 72.0 {
                                        leak[k].0 += 1;
                                    }
                                }
                            }
                        }
                    }
                    if sheets {
                        // the first config's visible errors where the known
                        // cases live
                        let score: u64 = [0usize, 1, 4]
                            .iter()
                            .map(|&c| (0..wu * hu).filter(|&i| cls[c][i] && (ls[0][i] as i32 - lumas[r][i] as i32).abs() > VISIBLE).count() as u64)
                            .sum();
                        if worst.as_ref().is_none_or(|w| score > w.0) {
                            worst = Some((score, rgbs.clone(), fr[r].rgb.clone(), r));
                        }
                    }
                }
                None => {
                    // no truth: still pixels (both frames agree) must stay
                    let (la, lb) = (&lumas[ia], &lumas[ib]);
                    let s = ((wu as f32 / 1920.0).round() as usize).max(1);
                    let agree: Vec<bool> = (0..wu * hu).map(|i| (la[i] as i32 - lb[i] as i32).abs() < 6).collect();
                    let still = morph(&agree, wu, hu, s, false);
                    let g = sobel(la, wu, hu);
                    let edge: Vec<bool> = g.iter().map(|&v| v > 12.0).collect();
                    let near = morph(&edge, wu, hu, s, true);
                    let mut cls = vec![vec![false; wu * hu]; CLASSES.len()];
                    for i in 0..wu * hu {
                        cls[0][i] = still[i] && near[i];
                        cls[2][i] = still[i] && !near[i];
                    }
                    if let Some(om) = ov_mask {
                        let ring = morph(om, wu, hu, 12 * s, true);
                        for i in 0..wu * hu {
                            cls[3][i] = om[i];
                            cls[4][i] = ring[i] && !om[i];
                        }
                    }
                    let mid: Vec<u8> = (0..wu * hu).map(|i| ((la[i] as u32 + lb[i] as u32 + 1) / 2) as u8).collect();
                    for (k, l) in ls.iter().enumerate() {
                        // still classes against the frames' own value; overlay and ring only count leaks
                        let mut cl = cls.clone();
                        cl[3].fill(false);
                        cl[4].fill(false);
                        cl[5].fill(false);
                        add_errors(&mut acc[k], l, &mid, &cl);
                    }
                    if let Some((_, _, col)) = ov.as_ref() {
                        let dist = |v: &[u8], i: usize| (0..3).map(|c| (v[i * 3 + c] as f32 - col[c]).abs()).fold(0f32, f32::max);
                        for (k, v) in rgbs.iter().enumerate() {
                            for i in 0..wu * hu {
                                if cls[4][i] {
                                    leak[k].1 += 1;
                                    if dist(v, i) < 48.0 && dist(&fr[ia].rgb, i) > 72.0 && dist(&fr[ib].rgb, i) > 72.0 {
                                        leak[k].0 += 1;
                                    }
                                }
                            }
                        }
                    }
                    if sheets {
                        let score = (0..wu * hu).filter(|&i| cls[4][i] || cls[0][i]).filter(|&i| (ls[0][i] as i32 - mid[i] as i32).abs() > VISIBLE).count() as u64
                            + leak[0].0;
                        if worst.as_ref().is_none_or(|w| score > w.0) {
                            worst = Some((score, rgbs.clone(), fr[ia].rgb.clone(), ia));
                        }
                    }
                }
            }
        }

        // ---- report ----
        let _ = writeln!(table, "\n{} ({} {}x{}, {} rebuilt, {} skipped as cuts or stills)", win.name, win.protocol, w, hh, used, skipped);
        let _ = write!(table, "  {:12}", "class");
        for p in &preds {
            let _ = write!(table, " | {:>16}", p);
        }
        let _ = writeln!(table);
        let _ = write!(jsonl, "{{\"window\":\"{}\",\"protocol\":\"{}\",\"used\":{used}", win.name, win.protocol);
        for (k, c) in CLASSES.iter().enumerate() {
            if acc[0][k].n == 0 {
                continue;
            }
            let _ = write!(table, "  {:12}", c);
            for (pi, p) in preds.iter().enumerate() {
                let a = &acc[pi][k];
                let _ = write!(table, " | {:6.2} {:6.2} %", a.mean(), a.vis_pct());
                let _ = write!(jsonl, ",\"{p}|{c}\":[{:.4},{:.4},{}]", a.mean(), a.vis_pct(), a.n);
            }
            let _ = writeln!(table);
        }
        if ov.is_some() {
            let _ = write!(table, "  {:12}", "ring leak");
            for (pi, p) in preds.iter().enumerate() {
                let pct = 100.0 * leak[pi].0 as f64 / leak[pi].1.max(1) as f64;
                let _ = write!(table, " | {:>14.3} %", pct);
                let _ = write!(jsonl, ",\"{p}|leak\":{pct:.4}");
            }
            let _ = writeln!(table);
        }
        if cfgs.len() > 1 && px[1].2 > 0 {
            let _ = write!(table, "  {:12}", "px vs first");
            for (pi, p) in preds.iter().enumerate() {
                if pi == 0 || pi >= cfgs.len() {
                    continue;
                }
                let (wo, be, n) = px[pi];
                let ppm = |v: u64| 1e6 * v as f64 / n.max(1) as f64;
                let _ = write!(table, " | {p}: worse {:.0} better {:.0} ppm", ppm(wo), ppm(be));
                let _ = write!(jsonl, ",\"{p}|pxworse\":{:.1},\"{p}|pxbetter\":{:.1}", ppm(wo), ppm(be));
            }
            let _ = writeln!(table);
        }
        if invented[0].1 > 0 {
            let _ = write!(table, "  {:12}", "invented");
            for (pi, p) in preds.iter().enumerate() {
                let ppm = 1e6 * invented[pi].0 as f64 / invented[pi].1.max(1) as f64;
                let _ = write!(table, " | {:>12.0} ppm", ppm);
                let _ = write!(jsonl, ",\"{p}|invented\":{ppm:.1}");
            }
            let _ = writeln!(table);
            let _ = write!(table, "  {:12}", "smooth kept");
            for (pi, p) in preds.iter().enumerate() {
                let pc = 100.0 * kept[pi].0 as f64 / kept[pi].1.max(1) as f64;
                let _ = write!(table, " | {:>14.1} %", pc);
                let _ = write!(jsonl, ",\"{p}|kept\":{pc:.2}");
            }
            let _ = writeln!(table);
        }
        let _ = writeln!(jsonl, "}}");
        if let Some((_, rgbs, truth, f)) = worst.take() {
            let l0 = metrics::luma(&rgbs[0]);
            let crop = worst_crop(&l0, &metrics::luma(&truth), wu, hu);
            let mut imgs: Vec<&[u8]> = vec![&truth];
            imgs.extend(rgbs.iter().map(|v| v.as_slice()));
            sheet(&format!("{dir}/sheets/{}.png", win.name), &imgs, wu, crop);
            let _ = writeln!(table, "  sheet: {dir}/sheets/{}.png (frame {f}; order: {} then {})", win.name, if ir_none(&win.protocol) { "frame A" } else { "truth" }, preds.join(", "));
        }
        print!("{}", table);
        table.clear();
        for c in cfgs {
            unsafe { c.e.destroy(gl) };
        }
        unsafe {
            gl.delete_texture(out);
            gl.finish();
        }
    }
    std::fs::write(format!("{dir}/lab.jsonl"), &jsonl).ok();
    std::fs::write(format!("{dir}/jobs.jsonl"), &jobs_out).ok();
    eprintln!("# written {dir}/lab.jsonl");
}

fn ir_none(protocol: &str) -> bool {
    protocol == "real"
}
