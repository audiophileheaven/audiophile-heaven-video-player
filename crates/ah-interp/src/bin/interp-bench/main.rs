// SPDX-License-Identifier: GPL-3.0-or-later
//! interp-bench: headless timing and quality test of ah-interp on the GPU.
//!
//!   interp-bench time    [frames] [--out 2160] [--flow 960|1920] [engine options]
//!   interp-bench quality [frames] --name NAME [--drawings] [engine options]
//!   interp-bench check   [frames] --i N --dump DIR [engine options]
//!   interp-bench lab     --windows FILE --configs "main:;new:OPTS" [--sheets] (lab.rs)
//!   interp-bench prints  --clips "NAME=PATH@SS;..." --outdir DIR (prints.rs: every result, to compare runs)
//!   interp-bench render  --clip PATH --src-fps F --k K --configs "a:;b:" --out FILE.mp4 (render.rs)
//!
//! frames: --frames DIR (PNGs) | --clip PATH [--ss SEC] [--n N]
//! engine options: --finest L --no-vr --vr-from L --patch N --overlap F
//!                 --iters N --footprint 1|2 --coarsest L
//!
//! --es on any of them: an OpenGL ES context instead (the phone's engine).
//!   interp-bench shaders --outdir DIR (every shader as a driver gets it)
//!
//! Opens no window: an EGL context on the GPU with no surface.

mod egl;
mod frames;
mod lab;
mod metrics;
mod prints;
mod render;

use ah_interp::timer::GpuTimer;
use ah_interp::{Engine, Mode, Params, Step, read_rgba8};
use frames::Frame;
use glow::HasContext;
use std::collections::BTreeMap;
use std::fmt::Write as _;

struct Opts {
    kv: BTreeMap<String, String>,
    flags: Vec<String>,
}

impl Opts {
    fn parse(args: &[String]) -> Self {
        let mut kv = BTreeMap::new();
        let mut flags = Vec::new();
        let mut i = 0;
        while i < args.len() {
            let a = &args[i];
            if let Some(k) = a.strip_prefix("--") {
                if i + 1 < args.len() && !args[i + 1].starts_with("--") {
                    kv.insert(k.to_string(), args[i + 1].clone());
                    i += 2;
                    continue;
                }
                flags.push(k.to_string());
            }
            i += 1;
        }
        Self { kv, flags }
    }
    fn get(&self, k: &str) -> Option<&str> {
        self.kv.get(k).map(|s| s.as_str())
    }
    fn num<T: std::str::FromStr>(&self, k: &str, d: T) -> T {
        self.get(k).and_then(|v| v.parse().ok()).unwrap_or(d)
    }
    fn flag(&self, k: &str) -> bool {
        self.flags.iter().any(|f| f == k)
    }
}

/// The context the commands run in: OpenGL, or with --es OpenGL ES (as a
/// phone has it).
fn context(o: &Opts) -> egl::Headless {
    egl::create(o.flag("es")).unwrap_or_else(|e| panic!("EGL: {e}"))
}

/// Every shader as a driver gets it, for a checker.
fn shaders_cmd(o: &Opts) {
    let dir = o.get("outdir").unwrap_or("build/shaders").to_string();
    for (kind, es) in [("gl", None), ("es310", Some(310)), ("es320", Some(320))] {
        std::fs::create_dir_all(format!("{dir}/{kind}")).unwrap();
        for (name, stage, text) in ah_interp::sources(es) {
            std::fs::write(format!("{dir}/{kind}/{name}.{stage}"), text).unwrap();
        }
    }
}

fn load_frames(o: &Opts, default_n: usize) -> Vec<Frame> {
    let n = o.num("n", default_n);
    let r = if let Some(d) = o.get("frames") {
        frames::load_dir(d, n)
    } else if let Some(c) = o.get("clip") {
        frames::load_clip(c, o.num("ss", 30.0), n)
    } else {
        Err("give --frames DIR or --clip PATH".into())
    };
    match r {
        Ok(f) => f,
        Err(e) => {
            eprintln!("frames: {e}");
            std::process::exit(2);
        }
    }
}

fn params(o: &Opts, ow: i32, oh: i32) -> Params {
    let mut p = if o.flag("phone") || o.flag("phone-light") { Params::phone(ow, oh) } else { Params::with_flow_width(ow, oh, o.num("flow", 960)) };
    if o.flag("phone-light") {
        p.light();
    }
    p.finest = o.num("finest", p.finest);
    p.coarsest = o.num("coarsest", p.coarsest);
    p.patch_size = o.num("patch", p.patch_size);
    p.overlap = o.num("overlap", p.overlap);
    p.search_iters = o.num("iters", p.search_iters);
    p.splat_footprint = o.num("footprint", p.splat_footprint);
    p.vr_from = o.num("vr-from", p.vr_from);
    if o.flag("no-vr") {
        p.vr_from = u32::MAX;
    }
    if let Some(v) = o.get("vr-outer") {
        p.vr_outer = v.parse().ok();
    }
    p.sor_iters = o.num("sor", p.sor_iters);
    p.fallback_lo = o.num("fallback-lo", p.fallback_lo);
    p.fallback_hi = o.num("fallback-hi", p.fallback_hi);
    p.dif_lo = o.num("dif-lo", p.dif_lo);
    p.dif_hi = o.num("dif-hi", p.dif_hi);
    p.thr_base = o.num("thr", p.thr_base);
    if o.flag("no-soft-cut") {
        p.soft_cut = [f32::MAX; 3];
    }
    p.fill_depth = o.num("fill-depth", p.fill_depth);
    p.mismatch_lo = o.num("mismatch-lo", p.mismatch_lo);
    p.mismatch_hi = o.num("mismatch-hi", p.mismatch_hi);
    p.repeat_mean = o.num("repeat-mean", p.repeat_mean);
    p.repeat_block = o.num("repeat-block", p.repeat_block);
    p.vr_max = o.num("vr-max", p.vr_max);
    // the refinement's fixes: 1 on, 0 off
    p.overlay = o.num("overlay", p.overlay as u8) != 0;
    p.still_lo = o.num("still-lo", p.still_lo);
    p.still_hi = o.num("still-hi", p.still_hi);
    p.overlay_bits = o.num("overlay-bits", p.overlay_bits);
    p.keep_gate = [o.num("keep-move", p.keep_gate[0]), o.num("keep-agree", p.keep_gate[1])];
    p.tile_guard = o.num("tile-guard", p.tile_guard as u8) != 0;
    p.hold_unsure = o.num("hold", p.hold_unsure as u8) != 0;
    p.tile_lo = o.num("tile-lo", p.tile_lo);
    p.tile_hi = o.num("tile-hi", p.tile_hi);
    p.edges = o.num("edges", p.edges as u8) != 0;
    p.edges_margin = o.num("edges-margin", p.edges_margin);
    p.edges_win = o.num("edges-win", p.edges_win as u8) != 0;
    p.anime = o.num("anime", p.anime as u8) != 0;
    p.anime_move = o.num("anime-move", p.anime_move as u8) != 0;
    p.anime_follow = [o.num("anime-lo", p.anime_follow[0]), o.num("anime-hi", p.anime_follow[1])];
    p.anime_share = o.num("anime-share", p.anime_share);
    p.anime_inlier = o.num("anime-inlier", p.anime_inlier);
    p.edges_gate = [o.num("edges-gate-lo", p.edges_gate[0]), o.num("edges-gate-hi", p.edges_gate[1])];
    p
}

/// Frame upload: RGB8 into a staging texture, then a blit (scaling when the
/// output differs from the frame size, as mpv would render to the window).
struct Uploader {
    tex: glow::Texture,
    fbo: glow::Framebuffer,
    w: i32,
    h: i32,
}

impl Uploader {
    unsafe fn new(gl: &glow::Context, w: i32, h: i32) -> Self {
        unsafe {
            let tex = gl.create_texture().unwrap();
            gl.bind_texture(glow::TEXTURE_2D, Some(tex));
            gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, w, h);
            let fbo = gl.create_framebuffer().unwrap();
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            Self { tex, fbo, w, h }
        }
    }
    unsafe fn free(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbo);
            gl.delete_texture(self.tex);
        }
    }
    unsafe fn upload(&self, gl: &glow::Context, e: &Engine, f: &Frame, slot: usize) {
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, Some(self.tex));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            if gl.version().is_embedded {
                // (ES takes no three-channel data into an RGBA texture)
                let v: Vec<u8> = f.rgb.chunks_exact(3).flat_map(|c| [c[0], c[1], c[2], 255]).collect();
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, f.w, f.h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&v)));
            } else {
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, f.w, f.h, glow::RGB, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&f.rgb)));
            }
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(self.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(e.frames[slot].fbo));
            let filter = if self.w == e.out_w && self.h == e.out_h { glow::NEAREST } else { glow::LINEAR };
            gl.blit_framebuffer(0, 0, self.w, self.h, 0, 0, e.out_w, e.out_h, glow::COLOR_BUFFER_BIT, filter);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
        }
    }
}

fn rgba_to_rgb(v: &[u8]) -> Vec<u8> {
    v.chunks_exact(4).flat_map(|c| [c[0], c[1], c[2]]).collect()
}

fn stats(v: &mut [f64]) -> (f64, f64, f64) {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let q = |p: f64| v[((v.len() - 1) as f64 * p).round() as usize];
    (q(0.5), q(0.99), *v.last().unwrap())
}

fn outdir(o: &Opts) -> String {
    let d = o.get("outdir").unwrap_or("build/interp-gl").to_string();
    std::fs::create_dir_all(&d).ok();
    d
}

fn describe(e: &Engine) -> String {
    let p = &e.p;
    format!(
        "out {}x{}, flow base {}x{}, flow level {} ({}x{}), DIS levels {}..{}, patch {} overlap {} iters {}, VR {}, splat footprint {}",
        e.out_w,
        e.out_h,
        p.flow_w,
        p.flow_h,
        p.finest,
        e.flw,
        e.flh,
        p.coarsest,
        p.finest,
        p.patch_size,
        p.overlap,
        p.search_iters,
        if p.vr_from == u32::MAX {
            "off".to_string()
        } else {
            format!(
                "levels {}..{} ({} outer, {} SOR)",
                p.vr_max.min(p.coarsest),
                p.vr_from.max(p.finest),
                p.vr_outer.map(|v| v.to_string()).unwrap_or("level+1".into()),
                p.sor_iters
            )
        },
        p.splat_footprint
    )
}

/// Split an ordered list of costs into at most `s` contiguous groups,
/// minimising the largest group (exact DP). Returns group start indices.
fn partition(costs: &[f64], s: usize) -> Vec<usize> {
    let n = costs.len();
    let mut pre = vec![0.0; n + 1];
    for i in 0..n {
        pre[i + 1] = pre[i] + costs[i];
    }
    let inf = f64::INFINITY;
    let mut dp = vec![vec![inf; n + 1]; s + 1];
    let mut cut = vec![vec![0usize; n + 1]; s + 1];
    dp[0][0] = 0.0;
    for k in 1..=s {
        for i in 1..=n {
            for j in (k - 1)..i {
                let v = dp[k - 1][j].max(pre[i] - pre[j]);
                if v < dp[k][i] {
                    dp[k][i] = v;
                    cut[k][i] = j;
                }
            }
        }
    }
    let mut best_k = 1;
    for k in 1..=s {
        if dp[k][n] < dp[best_k][n] {
            best_k = k;
        }
    }
    let mut starts = Vec::new();
    let (mut k, mut i) = (best_k, n);
    while k > 0 {
        let j = cut[k][i];
        starts.push(j);
        i = j;
        k -= 1;
    }
    starts.reverse();
    starts
}

fn time_cmd(o: &Opts) {
    let h = context(o);
    let gl = &h.gl;
    let frames = load_frames(o, 48);
    let (fw, fh) = (frames[0].w, frames[0].h);
    let (ow, oh) = match o.get("out") {
        Some("2160") => (3840, 2160),
        Some("1080") => (1920, 1080),
        _ => (fw, fh),
    };
    let mut e = unsafe { Engine::new(gl, params(o, ow, oh), ow, oh, 4) }.unwrap_or_else(|e| panic!("engine: {e}"));
    let up = unsafe { Uploader::new(gl, fw, fh) };
    let out = unsafe { e.new_output(gl) };
    let nf = frames.len();
    let pairs = o.num("pairs", nf - 1).min(nf - 1);
    println!("# timing: {}", h.how);
    println!("# {}", unsafe { gl.get_parameter_string(glow::RENDERER) });
    println!("# frames {}x{} x {}, {}", fw, fh, nf, describe(&e));

    let steps = e.pair_steps(true);
    let mut timer = GpuTimer::new();
    let mut per_step: Vec<Vec<f64>> = vec![Vec::new(); steps.len()];
    let mut per_class: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    let mut pair_tot = Vec::new();
    let mut pair_marked = Vec::new();
    let mut out_class: BTreeMap<&'static str, Vec<f64>> = BTreeMap::new();
    let mut out_tot = Vec::new();
    let warm = 4.min(pairs);
    unsafe {
        up.upload(gl, &e, &frames[0], 0);
        e.gray(gl, 0);
        for round in 0..(warm + pairs) {
            let i = round % pairs;
            let (s0, s1) = (round % 4, (round + 1) % 4);
            up.upload(gl, &e, &frames[i + 1], s1);
            if round > 0 && i == 0 {
                // wrapped round: slot s0 must hold frame 0
                up.upload(gl, &e, &frames[0], s0);
                e.gray(gl, s0);
            }
            gl.finish();
            e.begin_pair(gl, s0, s1, round % 2);
            timer.mark(gl, "start");
            for &s in &steps {
                e.run(gl, s);
                timer.mark(gl, s.class());
            }
            let segs = timer.collect(gl);
            // the same pair again with only two marks: the clean total
            // (a timestamp between every step costs a little itself)
            e.begin_pair(gl, s0, s1, round % 2);
            gl.finish();
            timer.mark(gl, "start");
            for &s in &steps {
                e.run(gl, s);
            }
            timer.mark(gl, "pair");
            let clean = timer.collect(gl)[0].1;
            if round >= warm {
                let mut by: BTreeMap<&'static str, f64> = BTreeMap::new();
                let mut tot = 0.0;
                for (k, (label, ns)) in segs.iter().enumerate() {
                    per_step[k].push(*ns);
                    *by.entry(label).or_default() += ns;
                    tot += ns;
                }
                for (k, v) in by {
                    per_class.entry(k).or_default().push(v);
                }
                pair_marked.push(tot);
                pair_tot.push(clean);
            }
            // output frames of this pair at the 24 -> 165 phases
            for j in 1..=6 {
                let t = j as f32 / 6.875;
                gl.finish();
                timer.mark(gl, "start");
                for os in e.output_steps() {
                    e.run_out(gl, os, s0, s1, round % 2, t, Mode::Ours, out);
                    timer.mark(gl, os.name());
                }
                let segs = timer.collect(gl);
                gl.finish();
                timer.mark(gl, "start");
                e.output(gl, s0, s1, round % 2, t, Mode::Ours, out);
                timer.mark(gl, "output");
                let clean = timer.collect(gl)[0].1;
                if round >= warm {
                    for (label, ns) in segs {
                        out_class.entry(label).or_default().push(ns);
                    }
                    out_tot.push(clean);
                }
            }
        }
    }
    let ms = |v: f64| v / 1e6;
    println!("\n## Per pair (once per source frame), {} pairs, GPU ms (passes timed with a mark between every step; the total from a separate run with two marks)", pair_tot.len());
    println!("| pass | median | p99 | max |\n|---|---|---|---|");
    let order = ["gray + mips", "cut/repeat stats", "still mask", "sobel", "DIS search", "densify", "var. refinement", "fb consistency", "camera fit", "finalize"];
    for k in order {
        if let Some(v) = per_class.get_mut(k) {
            let (a, b, c) = stats(v);
            println!("| {k} | {:.3} | {:.3} | {:.3} |", ms(a), ms(b), ms(c));
        }
    }
    let (mm, m99, mmax) = stats(&mut pair_marked);
    println!("| (sum of the marked passes) | {:.3} | {:.3} | {:.3} |", ms(mm), ms(m99), ms(mmax));
    let (pm, p99, pmax) = stats(&mut pair_tot);
    println!("| **pair total** | **{:.3}** | {:.3} | {:.3} |", ms(pm), ms(p99), ms(pmax));
    println!("\n## Per output frame, {} frames, GPU ms", out_tot.len());
    println!("| pass | median | p99 | max |\n|---|---|---|---|");
    for k in ["splat", "resolve", "push-pull fill", "compose"] {
        if let Some(v) = out_class.get_mut(k) {
            let (a, b, c) = stats(v);
            println!("| {k} | {:.3} | {:.3} | {:.3} |", ms(a), ms(b), ms(c));
        }
    }
    let (om, o99, omax) = stats(&mut out_tot);
    println!("| **output total** | **{:.3}** | {:.3} | {:.3} |", ms(om), ms(o99), ms(omax));
    if o.flag("steps") {
        println!("\n## Per step (median ms)");
        let mut line = String::new();
        for (k, s) in steps.iter().enumerate() {
            let mut v = per_step[k].clone();
            let _ = write!(line, "{:?}={:.3} ", s, ms(stats(&mut v).0));
        }
        println!("{line}");
    }

    let budget = 1000.0 / 165.0;
    println!("\n## Per second of 24p video on a 165 Hz display (medians; budget {budget:.2} ms per refresh)");
    println!("| mode | outputs/s | GPU ms per s | GPU share | mean per refresh |\n|---|---|---|---|---|");
    for (name, outs) in [("k=1 (165 fps)", 165.0), ("k=2 (82.5 fps)", 82.5)] {
        let per_s = 24.0 * ms(pm) + outs * ms(om);
        println!("| {name} | {outs} | {:.1} | {:.1} % | {:.2} ms |", per_s, per_s / 10.0, per_s / 165.0);
    }

    // ---- time-sliced schedule: per-pair work spread over the refreshes ----
    let slices = o.num("slices", 6usize);
    let costs: Vec<f64> = per_step.iter_mut().map(|v| stats(v).0).collect();
    let starts = partition(&costs, slices);
    let mut groups: Vec<Vec<Step>> = Vec::new();
    for (gi, &s) in starts.iter().enumerate() {
        let end = starts.get(gi + 1).copied().unwrap_or(steps.len());
        groups.push(steps[s..end].to_vec());
    }
    let est: Vec<f64> = starts
        .iter()
        .enumerate()
        .map(|(gi, &s)| costs[s..starts.get(gi + 1).copied().unwrap_or(steps.len())].iter().sum::<f64>())
        .collect();
    println!(
        "\n## Time-sliced schedule: per-pair work in {} slices (planned from the medians: {})",
        groups.len(),
        est.iter().map(|v| format!("{:.2}", ms(*v))).collect::<Vec<_>>().join(" / ")
    );
    for (k_name, k) in [("k=1", 1usize), ("k=2", 2usize)] {
        for sliced in [true, false] {
            let r = unsafe { simulate(gl, &mut e, &up, &frames, &groups, &steps, k, sliced, out, &mut timer) };
            let mut tot = r.0.clone();
            let (m, p99, mx) = stats(&mut tot);
            let over = r.0.iter().filter(|&&v| ms(v) + 3.0 > budget).count();
            if o.flag("worst") {
                let mut idx: Vec<usize> = (0..r.0.len()).collect();
                idx.sort_by(|&a, &b| r.0[b].partial_cmp(&r.0[a]).unwrap());
                let top: Vec<String> = idx.iter().take(5).map(|&i| format!("r{}(j{})={:.2}", i, r.1[i], ms(r.0[i]))).collect();
                println!("  worst refreshes {k_name} {}: {}", if sliced { "sliced" } else { "unsliced" }, top.join(" "));
            }
            println!(
                "| {k_name} {} | {} refreshes | median {:.3} ms | p99 {:.3} | **worst {:.3} ms** | worst + 3 ms player = {:.2} ms of {budget:.2} | refreshes over budget with +3 ms: {} |",
                if sliced { "sliced" } else { "unsliced" },
                r.0.len(),
                ms(m),
                ms(p99),
                ms(mx),
                ms(mx) + 3.0,
                over
            );
        }
    }
}

/// Play the pairs as the player would at 165 Hz (24p in): refresh r shows
/// pair n = floor(r * 24 / 165) at phase t; during pair n's interval the
/// next pair (n+1, n+2) is computed, one slice per refresh (or all at the
/// interval's first refresh when unsliced). Returns GPU ns per refresh.
#[allow(clippy::too_many_arguments)]
unsafe fn simulate(
    gl: &glow::Context,
    e: &mut Engine,
    up: &Uploader,
    frames: &[Frame],
    groups: &[Vec<Step>],
    steps: &[Step],
    k: usize,
    sliced: bool,
    out: glow::Texture,
    timer: &mut GpuTimer,
) -> (Vec<f64>, Vec<usize>) {
    let nf = frames.len();
    let mut res = Vec::new();
    let mut slot_of = Vec::new();
    unsafe {
        // frames 0, 1, 2 in slots, pair 0 ready before the first refresh
        for m in 0..3.min(nf) {
            up.upload(gl, e, &frames[m], m % 4);
            e.gray(gl, m % 4);
        }
        e.run_pair(gl, 0, 1, 0, false);
        gl.finish();
        let last_interval = nf - 3; // pair (n+1, n+2) must exist
        let total_refreshes = (last_interval as f64 * 165.0 / 24.0).floor() as usize;
        let mut computing: Option<usize> = None;
        for r in 0..total_refreshes {
            let x = r as f64 * 24.0 / 165.0;
            let n = x.floor() as usize;
            let t = (x - n as f64) as f32;
            let first = ((n as f64) * 165.0 / 24.0).ceil() as usize;
            let j = r - first;
            // new interval: start the next pair (upload of frame n+2 is mpv's work, untimed)
            if j == 0 {
                let m = n + 2;
                if m < nf && m >= 3 {
                    up.upload(gl, e, &frames[m], m % 4);
                }
                e.begin_pair(gl, (n + 1) % 4, (n + 2) % 4, (n + 1) % 2);
                computing = Some(n + 1);
            }
            gl.finish();
            timer.mark(gl, "start");
            if computing.is_some() {
                if sliced {
                    if j < groups.len() {
                        for &s in &groups[j] {
                            e.run(gl, s);
                        }
                    }
                } else if j == 0 {
                    for &s in steps {
                        e.run(gl, s);
                    }
                }
            }
            if r % k == 0 {
                e.output(gl, n % 4, (n + 1) % 4, n % 2, t, Mode::Ours, out);
            }
            timer.mark(gl, "refresh");
            let segs = timer.collect(gl);
            res.push(segs.iter().map(|s| s.1).sum());
            slot_of.push(j);
        }
    }
    (res, slot_of)
}

struct Row {
    frame: usize,
    t: f64,
    cut_ref: bool,
    gpu_cut: bool,
    gpu_score: f32,
    cpu_score: f64,
    fallback: f32,
    incons: f32,
    ratio: f32,
    mdif: f32,
    ours: (f64, f64),
    blend: (f64, f64),
    repeat: (f64, f64),
    morph: Option<(f64, f64)>,
    extra: Option<(f64, f64)>,
}

fn quality_cmd(o: &Opts) {
    let h = context(o);
    let gl = &h.gl;
    let frames = load_frames(o, 48);
    let name = o.get("name").unwrap_or("clip").to_string();
    let (w, hh) = (frames[0].w, frames[0].h);
    let mut e = unsafe { Engine::new(gl, params(o, w, hh), w, hh, 4) }.unwrap_or_else(|e| panic!("engine: {e}"));
    let up = unsafe { Uploader::new(gl, w, hh) };
    let out = unsafe { e.new_output(gl) };
    let dir = outdir(o);
    eprintln!("# quality {name}: {} frames {}x{}; {}", frames.len(), w, hh, describe(&e));
    let lumas: Vec<Vec<u8>> = frames.iter().map(|f| metrics::luma(&f.rgb)).collect();
    let (wu, hu) = (w as usize, hh as usize);
    let m = |p: &[u8], r: &[u8]| (metrics::psnr_y(p, r), metrics::ssim_y(p, r, wu, hu));

    // predict target frame from frames ia, ib at phase t; returns ours rgb, state
    let predict = |e: &mut Engine, ia: usize, ib: usize, t: f32, mode: Mode| -> (Vec<u8>, ah_interp::PairState) {
        unsafe {
            up.upload(gl, e, &frames[ia], 0);
            up.upload(gl, e, &frames[ib], 1);
            e.gray(gl, 0);
            e.gray(gl, 1);
            e.run_pair(gl, 0, 1, 0, false);
            e.output(gl, 0, 1, 0, t, mode, out);
            let st = e.read_state(gl, 0);
            (rgba_to_rgb(&read_rgba8(gl, out, w, hh)), st)
        }
    };

    let mut rows: Vec<Row> = Vec::new();
    let drawings = o.flag("drawings");
    let mut cadence = String::new();
    let mut repeat_agree = (0usize, 0usize, 0usize, 0usize); // gpu&cpu, gpu only, cpu only, total
    if !drawings {
        // the prototype's protocol: frame i from i-1 and i+1 at t = 0.5
        for i in (1..frames.len() - 1).step_by(2) {
            let (a, r, b) = (&frames[i - 1], &frames[i], &frames[i + 1]);
            let s_ar = metrics::cut_score(&a.rgb, &r.rgb, wu, hu).0;
            let s_rb = metrics::cut_score(&r.rgb, &b.rgb, wu, hu).0;
            let s_ab = metrics::cut_score(&a.rgb, &b.rgb, wu, hu).0;
            let cut_ref = s_ar.max(s_rb).max(s_ab) > 1.0;
            let (ours, st) = predict(&mut e, i - 1, i + 1, 0.5, Mode::Ours);
            let morph = if st.cut != 0 { Some(m(&metrics::luma(&predict(&mut e, i - 1, i + 1, 0.5, Mode::NoCutHold).0), &lumas[i])) } else { None };
            let bl = metrics::blend(&a.rgb, &b.rgb, 0.5);
            rows.push(Row {
                frame: i,
                t: 0.5,
                cut_ref,
                gpu_cut: st.cut != 0,
                gpu_score: st.cut_score,
                cpu_score: s_ab,
                fallback: st.fallback,
                incons: st.incons_frac,
                ratio: st.res_ratio,
                mdif: st.mean_dif,
                ours: m(&metrics::luma(&ours), &lumas[i]),
                blend: m(&metrics::luma(&bl), &lumas[i]),
                repeat: m(&lumas[i - 1], &lumas[i]),
                morph,
                extra: None,
            });
            save_strip_candidate(&dir, &name, i, [&frames[i - 1], &frames[i], &frames[i + 1]], &ours, &bl);
        }
    } else {
        // anime: find the drawings (a frame that repeats its predecessor is
        // not a new drawing), then predict drawing k from drawings k-1 and
        // k+1 at the phase of their real times ("with"), and at the phase a
        // frame-timed engine would use ("without"): same images, other t.
        let mut starts = vec![0usize];
        let mut cuts_after = vec![false; frames.len()];
        let mut pair_stats = vec![(0f32, 0f32); frames.len()];
        let mut gpu_abs = vec![false; frames.len()];
        let mut cpu_stats = vec![(0f32, 0f32); frames.len()];
        for i in 1..frames.len() {
            let (s, _, _) = metrics::cut_score(&frames[i - 1].rgb, &frames[i].rgb, wu, hu);
            let (cm, cb) = metrics::repeat_stats(&frames[i - 1].rgb, &frames[i].rgb, wu, hu);
            cpu_stats[i] = (cm as f32, cb as f32);
            let st = unsafe {
                up.upload(gl, &e, &frames[i - 1], 0);
                up.upload(gl, &e, &frames[i], 1);
                e.gray(gl, 0);
                e.gray(gl, 1);
                e.begin_pair(gl, 0, 1, 0);
                e.run(gl, Step::Stats);
                e.finalize(gl);
                e.read_state(gl, 0)
            };
            pair_stats[i] = (st.l0_mean(), st.block_max());
            gpu_abs[i] = st.repeat_frame != 0;
            cuts_after[i] = s > 1.0;
        }
        let rule = |v: &[(f32, f32)], i: usize| {
            let prev = if i >= 2 && !cuts_after[i - 1] { Some(v[i - 1]) } else { None };
            let next = if i + 1 < v.len() && !cuts_after[i + 1] { Some(v[i + 1]) } else { None };
            !cuts_after[i] && ah_interp::repeat_by_cadence(prev, v[i], next)
        };
        for i in 1..frames.len() {
            let gpu_rep = gpu_abs[i] || rule(&pair_stats, i);
            let cpu_abs = cpu_stats[i].0 < e.p.repeat_mean && cpu_stats[i].1 < e.p.repeat_block;
            let cpu_rep = cpu_abs || rule(&cpu_stats, i);
            repeat_agree.3 += 1;
            match (gpu_rep, cpu_rep) {
                (true, true) => repeat_agree.0 += 1,
                (true, false) => repeat_agree.1 += 1,
                (false, true) => repeat_agree.2 += 1,
                _ => {}
            }
            cadence.push(if cuts_after[i] { '|' } else if gpu_rep { '=' } else { 'o' });
            if !gpu_rep {
                starts.push(i);
            }
        }
        eprintln!("# cadence (o new drawing, = repeat, | cut): {cadence}");
        for k in 1..starts.len().saturating_sub(1) {
            let (sp, sk, sn) = (starts[k - 1], starts[k], starts[k + 1]);
            let cut_ref = (sp + 1..=sn).any(|i| cuts_after[i]);
            let t_with = (sk - sp) as f64 / (sn - sp) as f64;
            let t_without = 1.0 / (sn - sk + 1) as f64;
            let (ours, st) = predict(&mut e, sp, sn, t_with as f32, Mode::Ours);
            let (ours_wo, _) = predict(&mut e, sp, sn, t_without as f32, Mode::Ours);
            let bl = metrics::blend(&frames[sp].rgb, &frames[sn].rgb, t_with);
            let nearest = if t_with <= 0.5 { sp } else { sn };
            rows.push(Row {
                frame: sk,
                t: t_with,
                cut_ref,
                gpu_cut: st.cut != 0,
                gpu_score: st.cut_score,
                cpu_score: metrics::cut_score(&frames[sp].rgb, &frames[sn].rgb, wu, hu).0,
                fallback: st.fallback,
                incons: st.incons_frac,
                ratio: st.res_ratio,
                mdif: st.mean_dif,
                ours: m(&metrics::luma(&ours), &lumas[sk]),
                blend: m(&metrics::luma(&bl), &lumas[sk]),
                repeat: m(&lumas[nearest], &lumas[sk]),
                morph: None,
                extra: Some(m(&metrics::luma(&ours_wo), &lumas[sk])),
            });
            save_strip_candidate(&dir, &format!("{name}-drw"), sk, [&frames[sp], &frames[sk], &frames[sn]], &ours, &bl);
        }
    }

    // ---- summary ----
    // the prototype's --score rule: not a cut, and not (near) static
    let moving: Vec<&Row> = rows.iter().filter(|r| !r.cut_ref && r.repeat.0 < 42.0).collect();
    let noncut: Vec<&Row> = rows.iter().filter(|r| !r.cut_ref).collect();
    let mean = |f: &dyn Fn(&Row) -> f64, v: &[&Row]| if v.is_empty() { f64::NAN } else { v.iter().map(|r| f(r)).sum::<f64>() / v.len() as f64 };
    let mut js = String::new();
    let _ = write!(js, "{{\"clip\":\"{name}\",\"protocol\":\"{}\",\"engine\":\"{}\",", if drawings { "drawings" } else { "frames" }, describe(&e));
    let _ = write!(
        js,
        "\"held_out\":{},\"moving\":{},\"ours_psnr\":{:.3},\"ours_ssim\":{:.4},\"blend_psnr\":{:.3},\"blend_ssim\":{:.4},\"repeat_psnr\":{:.3},\"repeat_ssim\":{:.4}",
        rows.len(),
        moving.len(),
        mean(&|r| r.ours.0, &moving),
        mean(&|r| r.ours.1, &moving),
        mean(&|r| r.blend.0, &moving),
        mean(&|r| r.blend.1, &moving),
        mean(&|r| r.repeat.0, &moving),
        mean(&|r| r.repeat.1, &moving)
    );
    let _ = write!(
        js,
        ",\"noncut\":{},\"noncut_ours_psnr\":{:.3},\"noncut_blend_psnr\":{:.3},\"noncut_repeat_psnr\":{:.3}",
        noncut.len(),
        mean(&|r| r.ours.0, &noncut),
        mean(&|r| r.blend.0, &noncut),
        mean(&|r| r.repeat.0, &noncut)
    );
    if drawings {
        let _ = write!(
            js,
            ",\"without_psnr\":{:.3},\"without_ssim\":{:.4},\"cadence\":\"{cadence}\",\"repeat_gpu_cpu_agree\":[{},{},{},{}]",
            mean(&|r| r.extra.unwrap().0, &moving),
            mean(&|r| r.extra.unwrap().1, &moving),
            repeat_agree.0,
            repeat_agree.1,
            repeat_agree.2,
            repeat_agree.3
        );
    }
    let cut_rows: Vec<&Row> = rows.iter().filter(|r| r.cut_ref).collect();
    let _ = write!(
        js,
        ",\"cut_frames\":{},\"cut_gpu_detected\":{},\"cut_ours_psnr\":{:.3},\"cut_morph_psnr\":{:.3},\"cut_blend_psnr\":{:.3},\"cut_repeat_psnr\":{:.3}",
        cut_rows.len(),
        cut_rows.iter().filter(|r| r.gpu_cut).count(),
        mean(&|r| r.ours.0, &cut_rows),
        mean(&|r| r.morph.map(|x| x.0).unwrap_or(r.ours.0), &cut_rows),
        mean(&|r| r.blend.0, &cut_rows),
        mean(&|r| r.repeat.0, &cut_rows)
    );
    let fb = rows.iter().filter(|r| r.fallback > 0.0).count();
    let _ = write!(js, ",\"guard_engaged\":{fb},\"rows\":[");
    for (k, r) in rows.iter().enumerate() {
        let _ = write!(
            js,
            "{}{{\"frame\":{},\"t\":{:.3},\"cut_ref\":{},\"gpu_cut\":{},\"gpu_score\":{:.3},\"cpu_score\":{:.3},\"incons\":{:.3},\"ratio\":{:.3},\"mdif\":{:.2},\"fallback\":{:.2},\"ours\":[{:.2},{:.4}],\"blend\":[{:.2},{:.4}],\"repeat\":[{:.2},{:.4}]{}{}}}",
            if k > 0 { "," } else { "" },
            r.frame,
            r.t,
            r.cut_ref,
            r.gpu_cut,
            r.gpu_score,
            r.cpu_score,
            r.incons,
            r.ratio,
            r.mdif,
            r.fallback,
            r.ours.0,
            r.ours.1,
            r.blend.0,
            r.blend.1,
            r.repeat.0,
            r.repeat.1,
            r.morph.map(|x| format!(",\"morph\":[{:.2},{:.4}]", x.0, x.1)).unwrap_or_default(),
            r.extra.map(|x| format!(",\"without\":[{:.2},{:.4}]", x.0, x.1)).unwrap_or_default()
        );
    }
    js.push_str("]}");
    let path = format!("{dir}/quality-{name}{}.json", if drawings { "-drawings" } else { "" });
    std::fs::write(&path, &js).unwrap();
    // one summary line to stdout
    let head = js.split(",\"rows\"").next().unwrap();
    println!("{head}}}");

    // ---- strips of the worst frames: keep the two where ours loses most to the blend, and the lowest ours ----
    let mut cand: Vec<&Row> = moving.clone();
    cand.sort_by(|a, b| (a.ours.0 - a.blend.0).partial_cmp(&(b.ours.0 - b.blend.0)).unwrap());
    let mut keep: Vec<usize> = cand.iter().take(2).map(|r| r.frame).collect();
    if let Some(r) = moving.iter().min_by(|a, b| a.ours.0.partial_cmp(&b.ours.0).unwrap())
        && !keep.contains(&r.frame)
    {
        keep.push(r.frame);
    }
    let sname = if drawings { format!("{name}-drw") } else { name.clone() };
    for r in &rows {
        let p = format!("{dir}/strips/{sname}-{:03}.png", r.frame);
        if !keep.contains(&r.frame) {
            let _ = std::fs::remove_file(&p);
        } else {
            eprintln!("# strip {p}  (ours {:.2} dB, blend {:.2}, repeat {:.2})", r.ours.0, r.blend.0, r.repeat.0);
        }
    }
}

/// [previous | ours | blend | real | next | |ours - real| x 4], each a crop
/// one third of the frame around the 64 x 64 block where ours errs most.
fn save_strip_candidate(dir: &str, name: &str, i: usize, f: [&Frame; 3], ours: &[u8], blend: &[u8]) {
    let (w, h) = (f[1].w as usize, f[1].h as usize);
    let real = &f[1].rgb;
    let (bw, bh) = (w / 64, h / 64);
    let mut best = (0usize, 0usize, 0u64);
    for by in 0..bh {
        for bx in 0..bw {
            let mut s = 0u64;
            for y in (by * 64..by * 64 + 64).step_by(2) {
                for x in (bx * 64..bx * 64 + 64).step_by(2) {
                    let k = (y * w + x) * 3;
                    s += (0..3).map(|c| (ours[k + c] as i32 - real[k + c] as i32).unsigned_abs() as u64).sum::<u64>();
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
    let err: Vec<u8> = ours
        .chunks_exact(3)
        .zip(real.chunks_exact(3))
        .flat_map(|(a, b)| {
            let d = (0..3).map(|c| (a[c] as i32 - b[c] as i32).abs()).max().unwrap();
            let v = (d * 4).min(255) as u8;
            [v, v, v]
        })
        .collect();
    let panels: [&[u8]; 6] = [&f[0].rgb, ours, blend, real, &f[2].rgb, &err];
    let sw = cw * panels.len();
    let mut strip = vec![0u8; sw * ch * 3];
    for (pi, pnl) in panels.iter().enumerate() {
        for y in 0..ch {
            let src = ((cy + y) * w + cx) * 3;
            let dst = (y * sw + pi * cw) * 3;
            strip[dst..dst + cw * 3].copy_from_slice(&pnl[src..src + cw * 3]);
        }
    }
    std::fs::create_dir_all(format!("{dir}/strips")).ok();
    let _ = frames::save_png(&format!("{dir}/strips/{name}-{i:03}.png"), sw as i32, ch as i32, &strip);
}

/// Dump one held-out prediction for the CPU reference (tools/cpu_ref.py).
fn check_cmd(o: &Opts) {
    let h = context(o);
    let gl = &h.gl;
    let frames = load_frames(o, 48);
    let i: usize = o.num("i", 9);
    let t: f32 = o.num("t", 0.5);
    let dump = o.get("dump").unwrap_or("build/interp-gl/check").to_string();
    std::fs::create_dir_all(&dump).unwrap();
    let (w, hh) = (frames[0].w, frames[0].h);
    let mut e = unsafe { Engine::new(gl, params(o, w, hh), w, hh, 4) }.unwrap_or_else(|e| panic!("engine: {e}"));
    let up = unsafe { Uploader::new(gl, w, hh) };
    let out = unsafe { e.new_output(gl) };
    unsafe {
        up.upload(gl, &e, &frames[i - 1], 0);
        up.upload(gl, &e, &frames[i + 1], 1);
        e.gray(gl, 0);
        e.gray(gl, 1);
        e.run_pair(gl, 0, 1, 0, false);
        e.output(gl, 0, 1, 0, t, Mode::Ours, out);
        let st = e.read_state(gl, 0);
        if e.p.anime {
            eprintln!("# camera model: {:?}", e.read_cam(gl, 0));
        }
        let rgb = rgba_to_rgb(&read_rgba8(gl, out, w, hh));
        frames::save_png(&format!("{dump}/ours.png"), w, hh, &rgb).unwrap();
        frames::save_png(&format!("{dump}/a.png"), w, hh, &frames[i - 1].rgb).unwrap();
        frames::save_png(&format!("{dump}/real.png"), w, hh, &frames[i].rgb).unwrap();
        frames::save_png(&format!("{dump}/b.png"), w, hh, &frames[i + 1].rgb).unwrap();
        let wr = |name: &str, v: &[f32]| {
            let b: Vec<u8> = v.iter().flat_map(|x| x.to_le_bytes()).collect();
            std::fs::write(format!("{dump}/{name}.f32"), b).unwrap();
        };
        wr("flow", &e.read_flow(gl, 0));
        wr("vis", &e.read_vis(gl, 0));
        wr("fill", &e.read_fill(gl));
        let (gw, gh, g0) = e.read_gray(gl, 0, e.p.finest as i32);
        let (_, _, g1) = e.read_gray(gl, 1, e.p.finest as i32);
        wr("gray0", &g0);
        wr("gray1", &g1);
        let meta = format!(
            "{{\"w\":{w},\"h\":{hh},\"fill_depth\":{},\"flw\":{},\"flh\":{},\"gw\":{gw},\"gh\":{gh},\"t\":{t},\"footprint\":{},\"mismatch\":[{},{}],\"cut\":{},\"cut_score\":{},\"fallback\":{},\"incons_frac\":{},\"mad\":{},\"hist_dist\":{},\"engine\":\"{}\"}}",
            e.p.fill_depth,
            e.flw,
            e.flh,
            e.p.splat_footprint,
            e.p.mismatch_lo,
            e.p.mismatch_hi,
            st.cut,
            st.cut_score,
            st.fallback,
            st.incons_frac,
            st.mad,
            st.hist_dist,
            describe(&e)
        );
        std::fs::write(format!("{dump}/meta.json"), &meta).unwrap();
        println!("{meta}");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("");
    let o = Opts::parse(&args[2.min(args.len())..]);
    match cmd {
        "time" => time_cmd(&o),
        "quality" => quality_cmd(&o),
        "check" => check_cmd(&o),
        "lab" => lab::lab_cmd(&o),
        "render" => render::render_cmd(&o),
        "prints" => prints::prints_cmd(&o),
        "shaders" => shaders_cmd(&o),
        _ => {
            eprintln!("usage: interp-bench time|quality|check|lab|render|prints|shaders [--frames DIR | --clip PATH --ss S --n N] [options]");
            std::process::exit(2);
        }
    }
}
