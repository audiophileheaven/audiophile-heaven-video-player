// SPDX-License-Identifier: GPL-3.0-or-later
//! Clip pairs for the eye: a window played through two engine configurations,
//! side by side (left the first, right the second), at the source rate times
//! `--k`, written with ffmpeg. No window opens.
//!
//!   interp-bench render --clip PATH --ss S --n N --src-fps 30 --k 4
//!                       --configs "before:--overlay 0;after:" --out FILE.mp4
//!                       [--crop X,Y,W,H] [--slow F]
//!
//! As the player plans its pairs: a frame that repeats its predecessor
//! (anime on twos and threes) is no drawing, and the pictures between two
//! drawings follow their real times. Cuts hold the older frame (the
//! engine's own decision). `--slow F` writes the file at rate / F (slow
//! motion for close looks); the default plays at the real rate.

use super::frames;
use super::{Opts, Uploader, metrics, params, read_rgba8, rgba_to_rgb};
use ah_interp::{Engine, Mode};
use std::io::Write as _;
use std::process::{Command, Stdio};

pub fn render_cmd(o: &Opts) {
    let clip = o.get("clip").expect("--clip PATH");
    let fr = frames::load_clip(clip, o.num("ss", 0.0), o.num("n", 48)).unwrap_or_else(|e| panic!("{e}"));
    let (w, h) = (fr[0].w, fr[0].h);
    let (wu, hu) = (w as usize, h as usize);
    let src_fps: f64 = o.num("src-fps", 24.0);
    let k: usize = o.num("k", 5);
    let slow: f64 = o.num("slow", 1.0);
    let out_path = o.get("out").expect("--out FILE.mp4").to_string();
    let crop: Vec<usize> = o.get("crop").map(|c| c.split(',').map(|v| v.parse().unwrap()).collect()).unwrap_or(vec![0, 0, wu, hu]);
    let (cx, cy, cw, ch) = (crop[0], crop[1], crop[2] & !1, crop[3] & !1);

    // the drawings (repeats are not), as the player's cadence rule finds them
    let base = params(&Opts::parse(&[]), w, h);
    let mut st = vec![(0f32, 0f32); fr.len()];
    let mut cut_after = vec![false; fr.len()];
    for i in 1..fr.len() {
        cut_after[i] = metrics::cut_score(&fr[i - 1].rgb, &fr[i].rgb, wu, hu).0 > 1.0;
        let (m, b) = metrics::repeat_stats(&fr[i - 1].rgb, &fr[i].rgb, wu, hu);
        st[i] = (m as f32, b as f32);
    }
    let mut anchors = vec![0usize];
    for i in 1..fr.len() {
        let prev = if i >= 2 && !cut_after[i - 1] { Some(st[i - 1]) } else { None };
        let next = if i + 1 < fr.len() && !cut_after[i + 1] { Some(st[i + 1]) } else { None };
        let abs = st[i].0 < base.repeat_mean && st[i].1 < base.repeat_block;
        if cut_after[i] || !(abs || ah_interp::repeat_by_cadence(prev, st[i], next)) {
            anchors.push(i);
        }
    }

    let h_egl = super::context(o);
    let gl = &h_egl.gl;
    let mut cfgs: Vec<Engine> = Vec::new();
    for spec in o.get("configs").unwrap_or("before:--overlay 0;after:").split(';').filter(|s| !s.trim().is_empty()) {
        let (_, args) = spec.split_once(':').unwrap_or((spec, ""));
        let args: Vec<String> = args.split_whitespace().map(String::from).collect();
        cfgs.push(unsafe { Engine::new(gl, params(&Opts::parse(&args), w, h), w, h, 4) }.unwrap_or_else(|e| panic!("engine: {e}")));
    }
    let up = unsafe { Uploader::new(gl, w, h) };
    let out = unsafe { cfgs[0].new_output(gl) };
    let (ow, oh) = (cw * cfgs.len() + 8 * (cfgs.len() - 1), ch);
    let rate = src_fps * k as f64 / slow;
    let mut ff = Command::new("ffmpeg")
        .args(["-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", &format!("{ow}x{oh}"), "-r", &format!("{rate}"), "-i", "-"])
        .args(["-c:v", "libx264", "-preset", "medium", "-crf", "14", "-pix_fmt", "yuv420p", "-movflags", "+faststart", &out_path])
        .stdin(Stdio::piped())
        .spawn()
        .expect("ffmpeg");
    let mut pipe = ff.stdin.take().unwrap();
    let mut frame = vec![0u8; ow * oh * 3];
    let mut written = 0;
    for pair in anchors.windows(2) {
        let (a, b) = (pair[0], pair[1]);
        let steps = (b - a) * k;
        for j in 0..steps {
            let t = j as f32 / steps as f32;
            frame.fill(0);
            for (ci, e) in cfgs.iter_mut().enumerate() {
                let rgb = unsafe {
                    up.upload(gl, e, &fr[a], 0);
                    up.upload(gl, e, &fr[b], 1);
                    e.gray(gl, 0);
                    e.gray(gl, 1);
                    e.run_pair(gl, 0, 1, 0, false);
                    e.output(gl, 0, 1, 0, t, Mode::Ours, out);
                    rgba_to_rgb(&read_rgba8(gl, out, w, h))
                };
                let ox = ci * (cw + 8);
                for y in 0..ch {
                    let s = ((cy + y) * wu + cx) * 3;
                    let d = (y * ow + ox) * 3;
                    frame[d..d + cw * 3].copy_from_slice(&rgb[s..s + cw * 3]);
                }
            }
            pipe.write_all(&frame).expect("ffmpeg pipe");
            written += 1;
        }
    }
    drop(pipe);
    let _ = ff.wait();
    eprintln!("# {out_path}: {written} pictures at {rate} fps, {} drawings of {} frames, {}x{}", anchors.len(), fr.len(), ow, oh);
}
