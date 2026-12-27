// SPDX-License-Identifier: GPL-3.0-or-later
//! What the engine makes, written out whole: the flows, the visibility, the
//! filled flow, the luma, the decisions, the camera fit and both pictures, for
//! several settings and clips. Two runs are then compared file by file: the
//! desktop before and after a change has to be the same to the last bit, OpenGL
//! ES the same within a small error.
//!
//!   interp-bench prints --clips "NAME=PATH@SS;..." --outdir DIR [--n 4] [--configs "std:;fast:--vr-outer 1"]
//!                       [--states] (only the decisions, printed)

use super::{Opts, Uploader, frames, params};
use ah_interp::{Engine, Mode, Out8, read_rgba8};
use glow::HasContext;

pub const CONFIGS: &str = "std:;fast:--vr-outer 1;novr:--no-vr;anime:--anime 1 --anime-move 1;all:--tile-guard 1 --edges 1 --edges-win 1 --edges-gate-lo 0.5 --edges-gate-hi 1.5 --hold 1 --overlay-bits 31;phone:--no-vr --finest 1 --iters 5";
// (these names and settings stay the same, so that runs can be compared)

fn sum(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| (h ^ *x as u64).wrapping_mul(0x100_0000_01b3))
}

fn bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|x| x.to_le_bytes()).collect()
}

pub fn prints_cmd(o: &Opts) {
    let dir = o.get("outdir").unwrap_or("build/prints").to_string();
    let n = o.num("n", 4usize);
    // (about 60 MB a pair at 1080p)
    assert!(n <= 8 || o.flag("states"), "--n over 8 only with --states");
    let h = super::context(o);
    let gl = &h.gl;
    println!("# {}", h.how);
    println!("# {}", unsafe { gl.get_parameter_string(glow::RENDERER) });
    println!("# {}", unsafe { gl.get_parameter_string(glow::VERSION) });
    let clips = o.get("clips").expect("--clips \"NAME=PATH@SS;...\"").to_string();
    for clip in clips.split(';').filter(|c| !c.is_empty()) {
        let (name, rest) = clip.split_once('=').expect("NAME=PATH@SS");
        let (path, ss) = rest.rsplit_once('@').expect("NAME=PATH@SS");
        let fr = frames::load_clip(path, ss.parse().unwrap(), n + 1).unwrap_or_else(|e| panic!("{name}: {e}"));
        let (w, hh) = (fr[0].w, fr[0].h);
        for spec in o.get("configs").unwrap_or(CONFIGS).split(';').filter(|s| !s.trim().is_empty()) {
            let (cfg, args) = spec.split_once(':').unwrap_or((spec, ""));
            let args: Vec<String> = args.split_whitespace().map(String::from).collect();
            let co = Opts::parse(&args);
            let d = format!("{dir}/{name}/{}", cfg.trim());
            std::fs::create_dir_all(&d).unwrap();
            unsafe {
                let mut e = Engine::new(gl, params(&co, w, hh), w, hh, 2).unwrap_or_else(|e| panic!("engine: {e}"));
                let up = Uploader::new(gl, w, hh);
                let out = e.new_output(gl);
                let out8 = gl.create_texture().unwrap();
                gl.bind_texture(glow::TEXTURE_2D, Some(out8));
                gl.tex_storage_2d(glow::TEXTURE_2D, 1, glow::RGBA8, w, hh);
                let mut all = 0u64;
                for i in 0..fr.len() - 1 {
                    let (a, b) = (i % 2, (i + 1) % 2);
                    if i == 0 {
                        up.upload(gl, &e, &fr[0], 0);
                        e.gray(gl, 0);
                    }
                    up.upload(gl, &e, &fr[i + 1], b);
                    e.run_pair(gl, a, b, i % 2, true);
                    if o.flag("states") {
                        // the decisions alone, a line for each pair
                        let s = e.read_state(gl, i % 2);
                        let blk = s.blk_max as f32 / 256.0;
                        println!("S {name} {} {i} cut {} repeat {} block {blk:.2} guard {:.2} mean {:.3}", cfg.trim(), s.cut, s.repeat_frame, s.fallback, s.l0_mean());
                        continue;
                    }
                    let mut put = |what: &str, data: &[u8]| {
                        all = all.rotate_left(1) ^ sum(data);
                        std::fs::write(format!("{d}/{i}-{what}"), data).unwrap();
                    };
                    put("gray.f32", &bytes(&e.read_gray(gl, b, 0).2));
                    put("gray2.f32", &bytes(&e.read_gray(gl, b, 2).2));
                    put("flow.f32", &bytes(&e.read_flow(gl, i % 2)));
                    put("vis.f32", &bytes(&e.read_vis(gl, i % 2)));
                    let st = e.read_state(gl, i % 2);
                    put("state.bin", std::slice::from_raw_parts(&st as *const _ as *const u8, std::mem::size_of_val(&st)));
                    if e.p.anime {
                        put("cam.f32", &bytes(&e.read_cam(gl, i % 2)));
                    }
                    for (k, t) in [0.25f32, 0.6].into_iter().enumerate() {
                        e.output(gl, a, b, i % 2, t, Mode::Ours, out);
                        put(&format!("fill-{k}.f32"), &bytes(&e.read_fill(gl)));
                        put(&format!("out-{k}.rgba"), &read_rgba8(gl, out, w, hh));
                        let o8 = Out8 { t, t_os: 0.4, smooth_mix: if k == 0 { 0.0 } else { 0.3 }, hold_unsure: false, plain: false };
                        e.output8(gl, a, b, Some(i % 2), &o8, out8);
                        put(&format!("play-{k}.rgba"), &read_rgba8(gl, out8, w, hh));
                    }
                }
                let err = gl.get_error();
                println!("{name} {} {w}x{hh} {} pairs {all:016x}{}", cfg.trim(), fr.len() - 1, if err == 0 { String::new() } else { format!("  GL ERROR 0x{err:x}") });
                gl.delete_texture(out);
                gl.delete_texture(out8);
                up.free(gl);
                e.destroy(gl);
            }
        }
    }
}
