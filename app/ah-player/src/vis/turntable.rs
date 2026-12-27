// SPDX-License-Identifier: GPL-3.0-or-later
//! Turntable: the song as a record. Its groove is the song's own loudness from
//! the rim (start) to the label (end), the needle stands where we are, and the
//! turn of groove it has just played glows as loud as it was, the left channel
//! inwards and the right outwards (as a record is cut). It turns at 33 1/3 a
//! minute, spins up on play and coasts down on pause.

use super::canvas::{Align, Base, Canvas, rgba};
use super::gl::{Look, Post, Prog, Tex, U, look_camera, texture, upload};
use super::mesh::{Drawn, Mesh};
use super::music::{Spring, clamp01};
use super::song::{Curve, POINTS, Song};
use super::{Scene, St};
use glow::HasContext;
use std::f32::consts::{PI, TAU};

const ROOM: &str = include_str!("shaders/room.glsl");
const TURNTABLE: &str = include_str!("shaders/turntable.glsl");

const R_IN: f32 = 0.40;
const R_OUT: f32 = 0.965;
const R_REST: f32 = 1.17;
/// Seconds a turn.
const TURN: f32 = 1.8;
const RATE: f32 = TAU / TURN;
/// The arm, as on a real deck (in record radii): pivot to spindle, pivot to
/// needle, the headshell's offset angle.
const D: f32 = 1.433;
const L: f32 = 1.533;
const OFFSET: f32 = 20.8 * PI / 180.0;
/// Where the arm's pivot stands: wide windows, and square ones (closer in).
const PIVOT_DESK: f32 = -31.0 * PI / 180.0;
const PIVOT_PHONE: f32 = -49.0 * PI / 180.0;
const KEY: [f32; 3] = [-2.0, 2.7, -0.9];
const STRIP: [f32; 3] = [2.1, 1.7, -2.5];
/// The light at the needle, round the record.
const CELLS: usize = 720;
/// The name on the plinth: left, back, width, depth.
const NAME: [f32; 4] = [1.24, -0.16, 0.76, 1.05];
/// The groove, unrolled.
const GW: i32 = 2048;
const GH: i32 = 1024;
const IDENTITY: [f32; 16] = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0];

// Lacquer, turned metal, chrome, black satin, gold, vinyl, the dotted rim.
const LACQUER: f32 = 0.0;
const METAL: f32 = 1.0;
const CHROME: f32 = 2.0;
const SATIN: f32 = 3.0;
const GOLD: f32 = 4.0;
const VINYL: f32 = 5.0;
const DOTS: f32 = 6.0;

/// The needle's place at distance r from the spindle, and the arm's angle.
fn needle_at(r: f32, pivot: f32) -> [f32; 3] {
    let b = ((r * r + D * D - L * L) / (2.0 * r * D)).clamp(-1.0, 1.0).acos();
    let a = pivot + b;
    [r * a.cos(), r * a.sin(), a]
}

fn tube_y(x: f32) -> f32 {
    0.165 - 0.05 * x
}

/// The headshell lies along the groove.
fn shell_at(x: f32, z: f32) -> [f32; 2] {
    [L + x * OFFSET.cos() - z * OFFSET.sin(), x * OFFSET.sin() + z * OFFSET.cos()]
}

/// The arm's tube: straight, then bent to the headshell.
fn tube_path() -> Vec<[f32; 3]> {
    let [ex, ez] = shell_at(-0.40, 0.0);
    let mut path = Vec::new();
    for i in 0..=10 {
        let x = -0.40 + (i as f32 / 10.0) * (0.40 + ex * 0.74);
        path.push([x, 0.0, (ez / ex) * x]);
    }
    let (a, b) = ([ex * 0.74, ez * 0.74], shell_at(-0.24, 0.0));
    for i in 1..=16 {
        let t = i as f32 / 16.0;
        let u = 1.0 - t;
        path.push([u * u * a[0] + 2.0 * u * t * ex + t * t * b[0], 0.0, u * u * a[1] + 2.0 * u * t * ez + t * t * b[1]]);
    }
    let e = shell_at(-0.10, 0.0);
    path.push([e[0], 0.0, e[1]]);
    for p in path.iter_mut() {
        p[1] = tube_y(p[0]);
    }
    path
}

fn tip() -> [f32; 3] {
    let s = shell_at(0.06, 0.0);
    [s[0], 0.095, s[1]]
}

fn build_static(px: f32, pz: f32) -> Mesh {
    let mut m = Mesh::default();
    m.boxed(0.36, 0.0, 1.72, 1.27, 0.09, -0.165, -0.42, 0.024, LACQUER, None);
    m.turned(&[[1.012, -0.02], [1.034, -0.024], [1.044, -0.033], [1.048, -0.046]], METAL, 0.0, 0.0, 256, false, None);
    m.turned(&[[1.048, -0.046], [1.048, -0.143]], DOTS, 0.0, 0.0, 256, false, None);
    m.turned(&[[1.048, -0.143], [1.043, -0.152], [1.0, -0.156]], METAL, 0.0, 0.0, 256, false, None);
    m.turned(&[[1.0, 0.0], [1.0015, -0.007], [0.998, -0.016]], VINYL, 0.0, 0.0, 256, false, None);
    m.turned(&[[0.003, 0.052], [0.013, 0.046], [0.019, 0.032], [0.020, 0.0]], CHROME, 0.0, 0.0, 32, true, None);
    // the arm's base
    m.turned(&[[0.185, -0.12], [0.197, -0.124], [0.200, -0.135], [0.200, -0.165]], SATIN, px, pz, 96, true, None);
    m.turned(&[[0.104, 0.02], [0.112, 0.012], [0.112, -0.10], [0.135, -0.12]], METAL, px, pz, 96, true, None);
    m
}

fn build_arm() -> Mesh {
    let mut m = Mesh::default();
    let elbow = shell_at(-0.40, 0.0);
    m.tube(&tube_path(), 0.0215, CHROME, 24);
    // the bearing
    m.turned(&[[0.056, 0.232], [0.066, 0.224], [0.070, 0.212], [0.070, 0.022]], SATIN, 0.0, 0.0, 64, true, None);
    m.turned(&[[0.030, 0.240], [0.036, 0.234], [0.036, 0.228]], CHROME, 0.0, 0.0, 48, true, None);
    // the weight behind it: a drum along the tube
    let x0 = -0.29;
    let along = move |p: [f32; 3], w: f32| [w * x0 + p[1], w * tube_y(x0) + p[0], w * (elbow[1] / elbow[0]) * x0 + p[2]];
    m.turned(&[[0.066, 0.092], [0.082, 0.088], [0.090, 0.074], [0.090, -0.066]], SATIN, 0.0, 0.0, 64, true, Some(&along));
    m.turned(&[[0.090, -0.066], [0.092, -0.070], [0.092, -0.086], [0.084, -0.094], [0.0, -0.094]], METAL, 0.0, 0.0, 64, false, Some(&along));
    // headshell, cartridge, needle
    let shell = |p: [f32; 3], w: f32| {
        let (x, z) = (p[0] * OFFSET.cos() - p[2] * OFFSET.sin(), p[0] * OFFSET.sin() + p[2] * OFFSET.cos());
        [w * L + x, p[1], z]
    };
    let collar = |p: [f32; 3], w: f32| shell([w * -0.155 + p[1], w * tube_y(1.38) + p[0], p[2]], w);
    m.turned(&[[0.029, 0.03], [0.031, 0.026], [0.031, -0.03], [0.024, -0.034]], METAL, 0.0, 0.0, 40, true, Some(&collar));
    m.boxed(-0.012, 0.0, 0.115, 0.047, 0.024, 0.104, 0.086, 0.006, METAL, Some(&shell));
    for z in [-0.022f32, 0.022] {
        let pin = move |p: [f32; 3], w: f32| shell([p[0] + w * 0.02, p[1], p[2] + w * z], w);
        m.turned(&[[0.008, 0.108], [0.010, 0.106], [0.010, 0.10]], GOLD, 0.0, 0.0, 20, true, Some(&pin));
    }
    m.boxed(-0.004, 0.0, 0.066, 0.038, 0.010, 0.086, 0.022, 0.006, GOLD, Some(&shell));
    let cantilever: Vec<[f32; 3]> = [[-0.02, 0.024, 0.0], [0.0, 0.002, 0.0]].iter().map(|&p| shell(p, 1.0)).collect();
    m.tube(&cantilever, 0.0045, METAL, 10);
    let lift: Vec<[f32; 3]> = [[0.055, 0.096, -0.04], [0.06, 0.098, -0.075], [0.075, 0.106, -0.10], [0.095, 0.122, -0.112]].iter().map(|&p| shell(p, 1.0)).collect();
    m.tube(&lift, 0.0055, CHROME, 10);
    m
}

/// The label: a fine ring, and a mark that shows it turning.
fn paint_label(c: &mut Canvas) {
    let w = 1024.0;
    let m = w / 2.0;
    c.begin(1024, 1024);
    c.fill_rect(0.0, 0.0, w, w, rgba(0, 0, 0, 1.0));
    let ink = rgba(0xc3, 0xc7, 0xcd, 1.0);
    c.ring(m, m, 486.0, 5.0, ink);
    c.ring(m, m, 130.0, 2.5, ink);
    c.stroke(&[(m, m - 486.0), (m, m - 340.0)], 7.0, ink, false);
}

/// Lines of `s` that fit `w` at the first size that fits (else the last,
/// cut with an ellipsis), at most `max` lines.
fn set_lines(c: &mut Canvas, s: &str, sizes: &[f32], weight: u32, max: usize, w: f32) -> (Vec<String>, f32) {
    for (k, &size) in sizes.iter().enumerate() {
        let mut lines: Vec<String> = Vec::new();
        for word in s.split_whitespace() {
            if let Some(last) = lines.last_mut() {
                let t = format!("{last} {word}");
                if c.measure(&t, size, weight) <= w {
                    *last = t;
                    continue;
                }
            }
            lines.push(word.to_string());
        }
        let fits = lines.len() <= max && lines.iter().all(|l| c.measure(l, size, weight) <= w);
        if !fits && k + 1 != sizes.len() {
            continue;
        }
        let cut = |c: &mut Canvas, l: &str| {
            let mut l: Vec<char> = l.chars().collect();
            while l.len() > 2 && c.measure(&format!("{}…", l.iter().collect::<String>()), size, weight) > w {
                l.pop();
            }
            format!("{}…", l.iter().collect::<String>().trim_end())
        };
        let more = lines.len() > max;
        let mut out: Vec<String> = lines.into_iter().take(max).collect();
        for l in out.iter_mut() {
            if c.measure(l, size, weight) > w {
                *l = cut(c, l);
            }
        }
        if more && let Some(l) = out.last_mut() {
            *l = cut(c, l);
        }
        return (out, size);
    }
    (vec![], 0.0)
}

/// The song's name and who plays it, for the plinth.
fn paint_name(c: &mut Canvas, title: &str, artist: &str) {
    let w = 1024u32;
    let h = (1024.0 * NAME[3] / NAME[2]).round() as u32;
    c.begin(w, h);
    let wf = w as f32;
    let (lines, size) = set_lines(c, title, &[132.0, 118.0, 104.0, 92.0, 82.0], 600, 4, wf);
    let mut y = 0.0;
    for l in &lines {
        y += size * 1.16;
        c.text(l, 0.0, y, size, 600, rgba(0xf0, 0xbd, 0x68, 1.0), Align::Left, Base::Alphabetic);
    }
    if !artist.is_empty() {
        let (lines, size) = set_lines(c, artist, &[80.0, 70.0, 62.0], 500, 2, wf);
        y += size * 0.5;
        for l in &lines {
            y += size * 1.2;
            c.text(l, 0.0, y, size, 500, rgba(0xc2, 0x9a, 0x5c, 1.0), Align::Left, Base::Alphabetic);
        }
    }
}

struct Gpu {
    groove: glow::Texture,
    fbo: glow::Framebuffer,
    curve: glow::Texture,
    trail: glow::Texture,
}

pub struct Turntable {
    bake: Prog,
    disc: Prog,
    mesh: Prog,
    still: Option<(Drawn, bool)>,
    arm: Drawn,
    face: Drawn,
    gpu: Option<Gpu>,
    label: Canvas,
    name: Canvas,
    song: Song,
    curve: Curve,
    speed: Spring,
    radius: Spring,
    lift: Spring,
    lamp: Spring,
    cut: Spring,
    cells: Vec<f32>,
    cell_bytes: Vec<u8>,
    now: [f32; 2],
    was: [f32; 2],
    phi: f32,
    dots: f32,
    last_cell: Option<f32>,
    name_key: Option<(u64, String, String)>,
    /// The name on the plinth fades out and the next one in.
    name_fade: Spring,
    name_next: Option<(String, String)>,
    baked: Option<(u64, i64)>,
    tube: Vec<[f32; 3]>,
}

impl Turntable {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            Ok(Turntable {
                bake: Prog::new(gl, &["PASS_BAKE"], &[ROOM, TURNTABLE])?,
                disc: Prog::new(gl, &["PASS_DISC", "CUSTOM_VERTEX"], &[ROOM, TURNTABLE])?,
                mesh: Prog::new(gl, &["PASS_MESH", "CUSTOM_VERTEX"], &[ROOM, TURNTABLE])?,
                still: None,
                arm: build_arm().upload(gl)?,
                face: {
                    let mut m = Mesh::default();
                    m.turned(&[[1.0, 0.0], [1.0, -1e-4]], VINYL, 0.0, 0.0, 256, true, None);
                    m.upload(gl)?
                },
                gpu: None,
                label: Canvas::new(true),
                name: Canvas::new(true),
                song: Song::new(),
                curve: Curve::default(),
                speed: Spring::new(0.0, 2.0),
                radius: Spring::new(R_REST, 3.0),
                lift: Spring::new(1.0, 8.0),
                lamp: Spring::new(0.7, 4.0),
                cut: Spring::new(0.0, 3.0),
                cells: vec![0.0; CELLS * 2],
                cell_bytes: vec![0; CELLS * 2],
                now: [0.0; 2],
                was: [0.0; 2],
                phi: 0.0,
                dots: 0.0,
                last_cell: None,
                name_key: None,
                name_fade: Spring::new(0.0, 9.0),
                name_next: None,
                baked: None,
                tube: tube_path(),
            })
        }
    }

    unsafe fn gpu(&mut self, gl: &glow::Context) -> Result<&Gpu, String> {
        unsafe {
            if self.gpu.is_none() {
                let groove = texture(gl, GW, GH, glow::RGBA8, glow::RGBA, glow::UNSIGNED_BYTE, Tex { wrap_s: glow::REPEAT, mip: true, ..Default::default() });
                gl.tex_parameter_f32(glow::TEXTURE_2D, glow::TEXTURE_MAX_ANISOTROPY_EXT, 16.0);
                let _ = gl.get_error();
                let fbo = gl.create_framebuffer()?;
                gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(groove), 0);
                gl.bind_framebuffer(glow::FRAMEBUFFER, None);
                let curve = texture(gl, POINTS as i32, 1, glow::RG8, glow::RG, glow::UNSIGNED_BYTE, Tex::default());
                let trail = texture(gl, CELLS as i32, 1, glow::RG8, glow::RG, glow::UNSIGNED_BYTE, Tex { wrap_s: glow::REPEAT, ..Default::default() });
                self.gpu = Some(Gpu { groove, fbo, curve, trail });
                // (cut again from nothing, so it fades in rather than blinks)
                self.baked = None;
                self.cut = Spring::new(0.0, 3.0);
            }
            Ok(self.gpu.as_ref().unwrap())
        }
    }

    /// The song's loudness into the record's groove.
    unsafe fn cut_groove(&mut self, gl: &glow::Context, vao: glow::VertexArray, duration: f32) -> Result<(), String> {
        unsafe {
            let mut px = vec![0u8; POINTS * 2];
            if let (Some(l), Some(r)) = (&self.curve.left, &self.curve.right) {
                for i in 0..POINTS {
                    px[i * 2] = (255.0 * l[i]).round() as u8;
                    px[i * 2 + 1] = (255.0 * r[i]).round() as u8;
                }
            }
            let g = self.gpu(gl)?;
            let (groove, fbo, curve) = (g.groove, g.fbo, g.curve);
            upload(gl, curve, POINTS as i32, 1, glow::RG, glow::UNSIGNED_BYTE, &px);
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            gl.viewport(0, 0, GW, GH);
            gl.disable(glow::BLEND);
            gl.disable(glow::DEPTH_TEST);
            gl.bind_vertex_array(Some(vao));
            self.bake.tex(gl, "u_curve", 0, curve);
            let turns = (if duration > 0.0 { duration } else { 240.0 } / TURN).max(4.0);
            self.bake.set(gl, &[("u_size", U::V(&[GW as f32, GH as f32])), ("u_turns", U::F(turns))]);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_framebuffer(glow::FRAMEBUFFER, None);
            gl.bind_texture(glow::TEXTURE_2D, Some(groove));
            gl.generate_mipmap(glow::TEXTURE_2D);
            Ok(())
        }
    }

    /// The record turns, the arm moves, the light runs off with the groove.
    fn step(&mut self, st: &St, pivot: f32) {
        let (dt, p) = (st.dt, st.p);
        let playing = st.playing;
        self.speed.step_w(if playing { 1.0 } else { 0.0 }, dt, if playing { 2.2 } else { 1.25 });
        self.phi = (self.phi + self.speed.x * RATE * dt) % TAU;
        // Under its lamp the rim's dots stand still at the right speed, and run when it is not.
        self.dots -= 0.35 * self.speed.x * (1.0 - self.speed.x) * dt;

        let at = (st.song.duration > 0.0).then(|| (st.song.position / st.song.duration).clamp(0.0, 1.0) as f32);
        let goal = at.map_or(R_REST, |a| R_OUT + (R_IN - R_OUT) * a);
        self.lift.step(if (goal - self.radius.x).abs() > 0.03 { 1.0 } else { 0.0 }, dt);
        self.radius.step_w(goal, dt, if at.is_none() { 2.0 } else { 3.2 });

        // How loud it is now, on the groove's own scale; quick up, a little slower down.
        let reference = if self.curve.reference > 0.0 { self.curve.reference } else { 0.25 };
        let down = clamp01(1.0 - self.lift.x * 1.4);
        for ch in 0..2 {
            let x = match st.now {
                Some(n) if playing => clamp01(n.f.rms[ch] / reference / 1.25) * down,
                _ => 0.0,
            };
            self.now[ch] = x.max(self.now[ch] * (-dt / 0.085).exp());
        }
        let level = self.now[0].max(self.now[1]);
        let b = p.get("breath") as f32 / 100.0;
        let lamp = (p.get("lamp") as f32 / 100.0) * (1.0 - 0.55 * b + 0.85 * b * clamp01(level)) * (0.55 + 0.45 * st.music.alive.x);
        self.lamp.step(lamp, dt);

        let fade = (-dt / 1.15).exp();
        self.cells.iter_mut().for_each(|c| *c *= fade);
        let psi = needle_at(self.radius.x, pivot)[2];
        let c = ((psi - self.phi) / TAU).rem_euclid(1.0) * CELLS as f32;
        if let Some(last) = self.last_cell {
            // The place under the needle moves backwards round the record.
            let n = (last - c).rem_euclid(CELLS as f32);
            if n < CELLS as f32 / 4.0 {
                let steps = n.ceil().max(1.0) as usize;
                for i in 0..=steps {
                    let k = ((last - n * i as f32 / steps as f32).round() as i64).rem_euclid(CELLS as i64) as usize;
                    for ch in 0..2 {
                        let v = self.was[ch] + (self.now[ch] - self.was[ch]) * i as f32 / steps as f32;
                        if i > 0 || self.cells[k * 2 + ch] < v {
                            self.cells[k * 2 + ch] = v;
                        }
                    }
                }
            }
        }
        self.last_cell = Some(c);
        self.was = self.now;
        for (b, c) in self.cell_bytes.iter_mut().zip(&self.cells) {
            *b = (255.0 * c.clamp(0.0, 1.0)).round() as u8;
        }
    }
}

impl Scene for Turntable {
    unsafe fn draw(&mut self, st: &St, post: &mut Post) -> Result<(), String> {
        let gl = st.gl;
        let p = st.p;
        let (w, h, dt) = (post.w, post.h, st.dt);
        let aspect = w as f32 / h as f32;
        let wide = clamp01((aspect - 1.0) / 0.6);
        // the arm stands closer in on a squarer picture
        let square = wide < 0.5;
        let pivot = if square { PIVOT_PHONE } else { PIVOT_DESK };
        let (px, pz) = (D * pivot.cos(), D * pivot.sin());
        unsafe {
            if self.still.as_ref().is_none_or(|s| s.1 != square) {
                if let Some((s, _)) = self.still.take() {
                    s.free(gl);
                }
                self.still = Some((build_static(px, pz).upload(gl)?, square));
            }
            self.song.want(&st.song.path, st.song.stream);
            self.curve = self.song.now();
            self.step(st, pivot);
            self.gpu(gl)?;

            let artist = self.curve.artist.clone();
            // the player's own title (as its title card shows it), else the tag's
            let title = if st.song.title.is_empty() { self.curve.title.clone() } else { st.song.title.clone() };
            // another song's name: the one on the plinth fades out, then the
            // new one is engraved and fades in (painted again at once when its
            // texture was let go)
            // (a name that comes back before it was engraved over, an
            // artist missing for a moment, is never engraved)
            let key = (0, title.clone(), artist.clone());
            self.name_next = (self.name_key.as_ref() != Some(&key)).then_some((title, artist));
            let lost = self.name.tex.is_none();
            if let Some((t, a)) = self.name_next.as_ref()
                && (lost || self.name_fade.x < 0.02)
            {
                paint_name(&mut self.name, t, a);
                self.name.upload(gl);
                self.name.empty = t.is_empty() && a.is_empty();
                self.name_key = Some((0, t.clone(), a.clone()));
                self.name_next = None;
            } else if lost && let Some((_, t, a)) = self.name_key.clone() {
                paint_name(&mut self.name, &t, &a);
                self.name.upload(gl);
            }
            self.name_fade.step(if self.name_next.is_some() { 0.0 } else { 1.0 }, dt);
            if self.label.tex.is_none() {
                paint_label(&mut self.label);
                self.label.upload(gl);
            }
            let bake_key = (self.curve.version, (st.song.duration * 10.0).round() as i64);
            if self.baked != Some(bake_key) && self.cut.x < 0.02 {
                self.cut_groove(gl, post.vao, st.song.duration as f32)?;
                self.baked = Some(bake_key);
            }
            let done = self.baked == Some(bake_key);
            self.cut.step_w(if done && self.curve.left.is_some() { 1.0 } else { 0.0 }, dt, if done { 3.0 } else { 14.0 });
            let g = self.gpu.as_ref().unwrap();
            gl.bind_texture(glow::TEXTURE_2D, Some(g.trail));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, CELLS as i32, 1, glow::RG, glow::UNSIGNED_BYTE, glow::PixelUnpackData::Slice(Some(&self.cell_bytes)));
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);

            // The camera: low and wide on a wide window, higher over a square one.
            let d = st.music.drift(29.0, 41.0);
            let el = ((p.get("height") as f32 + 16.0 * (1.0 - wide)).min(80.0) + d[1] * 0.7) * PI / 180.0;
            let az = d[0] * 1.6 * PI / 180.0;
            let aim = [0.055 + 0.395 * wide, -0.03, -0.11 + 0.155 * wide];
            let far = 5.2;
            let eye = [aim[0] + far * el.cos() * az.sin(), aim[1] + far * el.sin(), aim[2] + far * el.cos() * az.cos()];
            let vp = look_camera(eye, aim, (1.235 - 0.315 * wide) / far, aspect, 1.0, 12.0);

            let [nx, nz, _] = needle_at(self.radius.x, pivot);
            let a = (nz - pz).atan2(nx - px);
            let lift = self.lift.x * 0.042;
            let model = [a.cos(), lift, a.sin(), 0.0, 0.0, 1.0, 0.0, 0.0, -a.sin(), 0.0, a.cos(), 0.0, px, 0.0, pz, 1.0];
            let point = |q: [f32; 3]| [px + q[0] * a.cos() - q[2] * a.sin(), q[1] + lift * q[0], pz + q[0] * a.sin() + q[2] * a.cos()];
            let shadow = |q: [f32; 3], width: f32| {
                let q = point(q);
                let t = q[1] / (KEY[1] - q[1]);
                [q[0] + (q[0] - KEY[0]) * t, q[2] + (q[2] - KEY[2]) * t, width, 0.010 + 0.16 * q[1]]
            };
            let s = [shadow(self.tube[0], 0.07), shadow(self.tube[10], 0.022), shadow(self.tube[18], 0.022), shadow(self.tube[26], 0.022), shadow(tip(), 0.045)];
            let needle = [nx, nz];
            let light = p.get("light") as f32 / 100.0;
            let shared = |pr: &Prog| {
                pr.set(gl, &[
                    ("u_vp", U::V(&vp)),
                    ("u_eye", U::V(&eye)),
                    ("u_key", U::V(&KEY)),
                    ("u_strip", U::V(&STRIP)),
                    ("u_lamp", U::F(self.lamp.x)),
                    ("u_needle", U::V(&needle)),
                    ("u_now", U::V(&self.now)),
                    ("u_light", U::F(light)),
                    ("u_s0", U::V(&s[0])),
                    ("u_s1", U::V(&s[1])),
                    ("u_s2", U::V(&s[2])),
                    ("u_s3", U::V(&s[3])),
                    ("u_s4", U::V(&s[4])),
                ])
            };
            let name_tex = self.name.tex.unwrap();
            post.begin(gl, true)?;
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            // The arm's image in the record, then the record over it.
            self.mesh.tex(gl, "u_name", 3, name_tex);
            shared(&self.mesh);
            self.mesh.set(gl, &[("u_model", U::V(&model)), ("u_flip", U::F(-1.0)), ("u_flip2", U::F(-1.0)), ("u_dots", U::F(self.dots)), ("u_nameAt", U::V(&[0.0; 4]))]);
            self.arm.draw(gl);
            gl.clear(glow::DEPTH_BUFFER_BIT);
            gl.enable(glow::BLEND);
            gl.blend_color(0.10, 0.10, 0.10, 1.0);
            gl.blend_func(glow::ONE, glow::CONSTANT_COLOR);
            self.disc.tex(gl, "u_groove", 0, g.groove);
            self.disc.tex(gl, "u_label", 1, self.label.tex.unwrap());
            self.disc.tex(gl, "u_trail", 2, g.trail);
            shared(&self.disc);
            self.disc.set(gl, &[
                ("u_model", U::V(&IDENTITY)),
                ("u_flip", U::F(1.0)),
                ("u_phi", U::F(self.phi)),
                ("u_rn", U::F(self.radius.x)),
                ("u_sheen", U::F(p.get("sheen") as f32 / 100.0)),
                ("u_cut", U::F(clamp01(self.cut.x))),
                ("u_blank", U::F(if st.song.duration > 0.0 { 0.0 } else { 1.0 })),
            ]);
            self.face.draw(gl);
            gl.disable(glow::BLEND);
            let name_at = if wide > 0.5 && !self.name.empty { NAME } else { [0.0; 4] };
            self.mesh.tex(gl, "u_name", 3, name_tex);
            self.mesh.set(gl, &[
                ("u_model", U::V(&IDENTITY)),
                ("u_flip", U::F(1.0)),
                ("u_flip2", U::F(1.0)),
                ("u_dots", U::F(self.dots)),
                ("u_nameAt", U::V(&name_at)),
                ("u_nameFade", U::F(clamp01(self.name_fade.x))),
            ]);
            if let Some((still, _)) = &self.still {
                still.draw(gl);
            }
            self.mesh.set(gl, &[("u_model", U::V(&model))]);
            self.arm.draw(gl);
            gl.disable(glow::DEPTH_TEST);
            for u in [3, 2, 1, 0] {
                gl.active_texture(glow::TEXTURE0 + u);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
            gl.bind_vertex_array(Some(post.vao));
        }
        Ok(())
    }

    /// (tests: the groove's cut, the name's fade, the song's version)
    fn probe(&self) -> Option<[f32; 4]> {
        Some([self.cut.x, self.name_fade.x, self.curve.version as f32, self.curve.artist.is_empty() as u8 as f32])
    }

    fn settled(&self, _st: &St) -> bool {
        self.speed.x < 0.001
            && self.speed.v.abs() < 0.001
            && self.radius.v.abs() < 0.0005
            && self.lift.v.abs() < 0.001
            && self.lamp.v.abs() < 0.005
            && self.cut.v.abs() < 0.001
            && self.name_fade.v.abs() < 0.001
            && self.name_next.is_none()
    }

    fn look(&self) -> (Look, bool) {
        (Look { bloom: 0.11, spread: 0.62, exposure: 1.25 }, true)
    }

    fn text(&self) -> Option<glow::Texture> {
        None
    }

    /// A small picture is drawn twice as fine: thin metal breaks up otherwise.
    fn scale(&self, w: i32) -> f32 {
        if w < 720 { 2.0 } else { 1.0 }
    }

    unsafe fn let_go(&mut self, gl: &glow::Context) {
        // (a read of the song under way stops: nothing shows it now)
        self.song.stop();
        unsafe {
            self.label.let_go(gl);
            self.name.let_go(gl);
            if let Some(g) = self.gpu.take() {
                gl.delete_framebuffer(g.fbo);
                for t in [g.groove, g.curve, g.trail] {
                    gl.delete_texture(t);
                }
            }
        }
    }

    fn held(&self) -> u64 {
        let g = if self.gpu.is_some() { (GW * GH * 4) as u64 * 4 / 3 + (POINTS * 2 + CELLS * 2) as u64 } else { 0 };
        g + self.label.held() + self.name.held()
    }

    unsafe fn free(self: Box<Self>, gl: &glow::Context) {
        unsafe {
            let mut me = *self;
            me.let_go(gl);
            me.bake.free(gl);
            me.disc.free(gl);
            me.mesh.free(gl);
            me.arm.free(gl);
            me.face.free(gl);
            if let Some((s, _)) = me.still.take() {
                s.free(gl);
            }
        }
    }
}
