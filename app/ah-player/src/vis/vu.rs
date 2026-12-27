// SPDX-License-Identifier: GPL-3.0-or-later
//! VU Pair: two real meters. The needles ride the analysis's VU filter (the
//! mass of a true VU), the filament under each dial is the PPM, its tick the
//! held true peak. The lamp breathes with the level, the bass stirs the dust, a
//! true peak strikes a few sparks off the filament, and the jewel lights when
//! the music clips (a true peak over 0 dBTP), for 1.2 s. The readouts under
//! each dial are drawn into the picture (under the glass), four times a second.

use super::canvas::{Align, Base, Canvas, rgba};
use super::gl::{Look, Post, Prog, U};
use super::music::{Spring, clamp01};
use super::particles::Emitter;
use super::{Scene, St};
use glow::HasContext;
use tiny_skia::{BlendMode, Transform};

const VU: &str = include_str!("shaders/vu.glsl");

/// +3 VU at the end of the arc.
fn full() -> f32 {
    10f32.powf(3.0 / 20.0)
}
const MARKS: [(f32, &str); 11] = [(-20.0, "20"), (-10.0, "10"), (-7.0, "7"), (-5.0, "5"), (-3.0, "3"), (-2.0, ""), (-1.0, ""), (0.0, "0"), (1.0, ""), (2.0, ""), (3.0, "+3")];

fn fmt(db: f32) -> String {
    if db <= PPM_FLOOR + 0.05 {
        return "−∞".into();
    }
    let sign = if db < 0.0 && (db.abs() * 10.0).round() > 0.0 {
        "−"
    } else if db > 0.0 && (db * 10.0).round() > 0.0 {
        "+"
    } else {
        ""
    };
    format!("{sign}{:.1}", db.abs())
}

fn to_db(x: f32) -> f32 {
    if x > 1e-6 { 20.0 * x.log10() } else { -150.0 }
}

/// The needle's own ballistics, where it moves without a reading: critically
/// damped, 99 % of a step in 300 ms (the VU time of IEC 60268-17).
pub const NEEDLE_OMEGA: f32 = 22.1;
/// The fastest it moves so (a full-scale step), in scale per second.
pub const NEEDLE_FASTEST: f32 = NEEDLE_OMEGA / std::f32::consts::E;
/// Where the filament rests, dB.
pub const PPM_FLOOR: f32 = -80.0;

/// The PPM's standard fall, dB a second, and its rise's time constant
/// (IEC 60268-10; heaven-vis/meters.rs).
pub fn ppm_ballistics(type1: bool) -> (f32, f32) {
    if type1 { (20.0 / 1.7, heaven_vis::PPM1_TAU as f32) } else { (24.0 / 2.8, heaven_vis::PPM2_TAU as f32) }
}

/// One meter between the analysis and the picture. With a reading, the
/// needle is the analysis's own VU (its IEC ballistics, drawn as is) and the
/// filament its PPM. Without one (a gap in the sound, a song not yet heard)
/// they do what a meter does when its signal goes: the needle returns on VU
/// ballistics, the filament falls at its standard rate; and they rise again
/// the same way. A reading that steps further in one picture than a needle
/// can move (a seek) is met on the same ballistics.
#[derive(Clone, Copy, Debug, Default)]
pub struct Meter {
    pub needle: f32,
    pub speed: f32,
    /// Riding the reading (else moving on its own ballistics).
    pub locked: bool,
    pub ppm_db: f32,
}

impl Meter {
    pub fn new() -> Self {
        Meter { ppm_db: PPM_FLOOR, ..Default::default() }
    }

    /// `needle`: the reading on the scale (1 = +3 VU, the end of the arc);
    /// `ppm`: its PPM in dB.
    pub fn step(&mut self, needle: Option<f32>, ppm: Option<f32>, type1: bool, dt: f32) {
        let dt = dt.max(1e-4);
        // a soft peg past the end of the arc
        let peg = |f: f32| if f < 1.0 { f } else { 1.0 + 0.03 * ((f - 1.0) / 0.03).tanh() };
        let target = needle.map_or(0.0, |f| peg(f.max(0.0)));
        if needle.is_some() && self.locked && (target - self.needle).abs() <= 1.25 * NEEDLE_FASTEST * dt {
            self.speed = (target - self.needle) / dt;
            self.needle = target;
        } else {
            self.locked = false;
            (self.needle, self.speed) = super::music::spring(self.needle, self.speed, target, NEEDLE_OMEGA, dt);
            if needle.is_some() && (self.needle - target).abs() < 0.003 {
                self.locked = true;
            }
        }
        let (fall, tau) = ppm_ballistics(type1);
        let to = ppm.unwrap_or(PPM_FLOOR).max(PPM_FLOOR);
        if to > self.ppm_db {
            // its rectifier charges (5 or 10 ms: nearly all of it within a picture)
            let (a, b) = (10f32.powf(self.ppm_db / 20.0), 10f32.powf(to / 20.0));
            self.ppm_db = 20.0 * (a + (b - a) * (1.0 - (-dt / tau).exp())).log10();
        } else {
            self.ppm_db = to.max(self.ppm_db - fall * dt);
        }
    }

    /// Come to rest where it is going.
    pub fn still(&self, reading: bool) -> bool {
        self.speed.abs() < 0.002 && (self.locked || (!reading && self.needle < 0.002)) && (reading || self.ppm_db <= PPM_FLOOR + 0.01)
    }
}

/// Dial geometry in units of the dial's half height: the scale's crown at
/// 0.36, its ends 81 % of the half width out.
#[derive(Clone, Copy)]
struct Geom {
    pivot: f32,
    r: f32,
    half: f32,
    asp: f32,
}

fn dial_geom(asp: f32) -> Geom {
    let r = 1.25 * asp;
    Geom { pivot: 0.36 - r, r, half: (0.75f32 / 1.25).asin(), asp }
}

/// Where the two meters stand: centre and half size each, the tubes' heights.
#[derive(Clone, Copy)]
struct Layout {
    hw: f32,
    hh: f32,
    m: [[f32; 4]; 2],
    tube: [f32; 2],
    side: bool,
    g: Geom,
}

fn measure(aspect: f32) -> Layout {
    if aspect >= 1.25 {
        let k = (aspect / 1.74).min(1.0);
        let (hw, hh) = (0.81 * k, 0.495 * k);
        let (cx, cy) = (0.865 * k, 0.11 * k);
        let t = cy - hh - 0.135 * k;
        return Layout { hw, hh, m: [[-cx, cy, hw, hh], [cx, cy, hw, hh]], tube: [t, t], side: true, g: dial_geom(hw / hh) };
    }
    let k = aspect.min(1.0);
    let (hw, hh) = (0.915 * k, 0.335 * k);
    let (y0, y1) = (0.565 * k, -0.415 * k);
    Layout { hw, hh, m: [[0.0, y0, hw, hh], [0.0, y1, hw, hh]], tube: [y0 - hh - 0.085 * k, y1 - hh - 0.085 * k], side: false, g: dial_geom(hw / hh) }
}

/// The printed dial: red ink, green the overload zone, blue the fine print
/// (added, as the lab's canvas does with 'lighter').
fn paint_dial(c: &mut Canvas, g: Geom, small: bool) {
    let w = 1536u32;
    let h = (w as f32 / g.asp).round() as u32;
    c.begin(w, h);
    let (wf, hf) = (w as f32, h as f32);
    let u = hf / 2.0;
    c.fill_rect(0.0, 0.0, wf, hf, rgba(0, 0, 0, 1.0));
    c.blend = BlendMode::Plus;
    let at = |r: f32, th: f32| (wf / 2.0 + r * th.sin() * u, hf / 2.0 - (g.pivot + r * th.cos()) * u);
    let ang = |db: f32| ((10f32.powf(db / 20.0) / full()) * 2.0 - 1.0) * g.half;
    let ink = rgba(255, 0, 0, 1.0);
    let zone = rgba(0, 255, 0, 1.0);
    let fine = rgba(0, 0, 255, 1.0);
    let arc = |c: &mut Canvas, r: f32, a: f32, b: f32, wd: f32, col| {
        let pts: Vec<(f32, f32)> = (0..=64).map(|i| at(r, a + (b - a) * i as f32 / 64.0)).collect();
        c.stroke(&pts, wd * u, col, false);
    };
    let tick = |c: &mut Canvas, th: f32, r0: f32, r1: f32, wd: f32, col| {
        c.stroke(&[at(r0, th), at(r1, th)], wd * u, col, false);
    };
    arc(c, g.r, -g.half, ang(0.0), 0.014, ink);
    arc(c, g.r + 0.035, ang(0.0), g.half, 0.085, zone);
    let words = |c: &mut Canvas, s: &str, x: f32, y: f32, th: f32, size: f32, weight: u32, col| {
        c.transform = Transform::from_rotate(th.to_degrees() * 0.7).post_translate(x, y);
        c.text(s, 0.0, 0.0, size, weight, col, Align::Centre, Base::Middle);
        c.transform = Transform::identity();
    };
    for (db, s) in MARKS {
        let th = ang(db);
        let major = !s.is_empty();
        let col = if db > 0.0 { zone } else { ink };
        tick(c, th, g.r - 0.005, g.r + if major { 0.15 } else { 0.10 }, if major { 0.020 } else { 0.013 }, col);
        if major {
            let (x, y) = at(g.r + 0.285, th);
            words(c, s, x, y, th, (0.185 * u).round(), 600, col);
        }
    }
    // the lower scale: per cent of 0 VU (left off where it could not be read)
    if !small {
        let r2 = g.r - 0.10;
        arc(c, r2, -g.half, ang(0.0), 0.007, fine);
        for p in (0..=100).step_by(5) {
            let th = ((p as f32 / 100.0 / full()) * 2.0 - 1.0) * g.half;
            let major = p % 20 == 0;
            tick(c, th, r2, r2 - if major { 0.075 } else { 0.04 }, if major { 0.010 } else { 0.006 }, fine);
            if major {
                let (x, y) = at(r2 - 0.15, th);
                words(c, &p.to_string(), x, y, th, (0.095 * u).round(), 500, fine);
            }
        }
    }
    c.text("VU", wf / 2.0, hf / 2.0 + 0.36 * u, (0.30 * u).round(), 600, ink, Align::Centre, Base::Middle);
    c.blend = BlendMode::SourceOver;
}

pub struct Vu {
    face: Prog,
    dust: Prog,
    sparks: Emitter,
    art: Canvas,
    text: Canvas,
    lamp: Spring,
    gust: Spring,
    jewels: [Spring; 2],
    jewel_hold: [f32; 2],
    tp_max: [f32; 2],
    /// The held true peak since the song began (or the last jump).
    tp_hold: [f32; 2],
    /// After a jump (a seek, another song): the peaks since, held apart
    /// until the old tick has faded out; the tick's fade.
    tp_next: Option<[f32; 2]>,
    tp_fade: Spring,
    cool: [f32; 2],
    meters: [Meter; 2],
    /// A reading this picture.
    reading: bool,
    wind: f32,
    layout: Option<Layout>,
    key: (i32, i32),
    read_t: f32,
    /// The readouts' rows on the page and what they show.
    rows: [(u32, u32); 2],
    shown: String,
}

impl Vu {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            Ok(Vu {
                face: Prog::new(gl, &["PASS_FACE"], &[VU])?,
                dust: Prog::new(gl, &["PASS_DUST", "CUSTOM_VERTEX"], &[VU])?,
                sparks: Emitter::new(gl, 512, "SPARK")?,
                art: Canvas::new(true),
                text: Canvas::new(false),
                lamp: Spring::new(1.0, 7.0),
                gust: Spring::new(0.0, 9.0),
                jewels: [Spring::new(0.0, 14.0), Spring::new(0.0, 14.0)],
                jewel_hold: [0.0; 2],
                tp_max: [0.0; 2],
                tp_hold: [0.0; 2],
                tp_next: None,
                tp_fade: Spring::new(1.0, 12.0),
                cool: [0.0; 2],
                meters: [Meter::new(); 2],
                reading: false,
                wind: 0.0,
                layout: None,
                key: (0, 0),
                read_t: 0.0,
                rows: [(0, 0); 2],
                shown: String::new(),
            })
        }
    }

    /// The readouts: side, PPM, true peak.
    unsafe fn readouts(&mut self, gl: &glow::Context, w: i32, h: i32, dpr: f32, kind: &str, ppm: [f32; 2], hold: [f32; 2]) {
        let l = self.layout.unwrap();
        let aspect = w as f32 / h as f32;
        let size = ((h as f32 / dpr) * if l.side { 0.022 } else { 0.030 }).clamp(10.0, 17.0) * dpr;
        let key = format!("{kind} {} {} {} {} {size}", fmt(ppm[0]), fmt(ppm[1]), fmt(hold[0]), fmt(hold[1]));
        if key == self.shown {
            return;
        }
        self.shown = key;
        let ink = rgba(0xf2, 0xf3, 0xf5, 1.0);
        let muted = rgba(0x8a, 0x91, 0x9c, 1.0);
        let gold = rgba(0xd4, 0xb1, 0x83, 1.0);
        let warn = rgba(0xe0, 0xa4, 0x4a, 1.0);
        // (side by side both lines share their rows: cleared once, then drawn)
        for ch in 0..2 {
            let top = (0.5 - (l.tube[ch] - if l.side { 0.055 } else { 0.04 }) * 0.5) * h as f32;
            let (y0, y1) = ((top - 0.2 * size).max(0.0) as u32, ((top + 1.6 * size).ceil() as u32).min(h as u32));
            self.text.clear_rect(0.0, y0 as f32, w as f32, (y1 - y0) as f32);
            self.rows[ch] = (y0, y1);
        }
        for ch in 0..2 {
            let cx = l.m[ch][0];
            let left = ((cx / aspect) * 0.5 + 0.5 - l.hw / aspect / 2.0) * w as f32;
            let width = (l.hw / aspect) * w as f32;
            let top = (0.5 - (l.tube[ch] - if l.side { 0.055 } else { 0.04 }) * 0.5) * h as f32;
            let base = top + 0.98 * size;
            let over = hold[ch] > 0.0;
            // the items, 0.4 em apart; values right-aligned in 3.2 em at least
            let side = if ch == 1 { "Right" } else { "Left" };
            let items: Vec<(String, bool, f32, rgba_t)> = vec![
                (side.into(), false, 0.9, gold),
                (kind.into(), false, 0.0, muted),
                (fmt(ppm[ch]), true, 0.0, ink),
                ("dBFS".into(), false, 1.0, muted),
                ("True peak".into(), false, 0.0, muted),
                (fmt(hold[ch]), true, 0.0, if over { warn } else { ink }),
                ("dBTP".into(), false, 0.0, muted),
            ];
            let gap = 0.4 * size;
            let widths: Vec<f32> = items
                .iter()
                .map(|(s, v, _, _)| {
                    let m = self.text.measure(s, size, 400);
                    if *v { m.max(3.2 * size) } else { m }
                })
                .collect();
            let total: f32 = widths.iter().sum::<f32>() + gap * (items.len() - 1) as f32 + items.iter().map(|i| i.2 * size).sum::<f32>();
            let mut x = left + (width - total) / 2.0;
            for ((s, v, after, col), wd) in items.iter().zip(&widths) {
                if *v {
                    self.text.text(s, x + wd, base, size, 400, *col, Align::Right, Base::Alphabetic);
                } else {
                    self.text.text(s, x, base, size, 400, *col, Align::Left, Base::Alphabetic);
                }
                x += wd + gap + after * size;
            }
        }
        unsafe {
            let (a, b) = (self.rows[0].0.min(self.rows[1].0), self.rows[0].1.max(self.rows[1].1));
            self.text.upload_rows(gl, a, b);
        }
    }
}

#[allow(non_camel_case_types)]
type rgba_t = tiny_skia::Color;

impl Scene for Vu {
    unsafe fn draw(&mut self, st: &St, post: &mut Post) -> Result<(), String> {
        let gl = st.gl;
        let p = st.p;
        let (w, h, dt) = (st.w, st.h, st.dt);
        let aspect = w as f32 / h as f32;
        if self.key != (w, h) || self.layout.is_none() || self.art.tex.is_none() || self.text.tex.is_none() {
            self.key = (w, h);
            let l = measure(aspect);
            paint_dial(&mut self.art, l.g, l.hh * h as f32 / st.dpr < 130.0);
            unsafe { self.art.upload(gl) };
            self.layout = Some(l);
            self.text.begin(w as u32, h as u32);
            unsafe { self.text.upload(gl) };
            self.shown.clear();
            self.read_t = 0.0;
        }
        let l = self.layout.unwrap();
        // a jump: the held tick fades out, then the peaks since show
        if st.jumped {
            self.tp_next = Some([0.0; 2]);
        }
        let now = st.now;
        let reference = 10f32.powf(p.get("ref") as f32 / 20.0) / std::f32::consts::SQRT_2;
        let type1 = p.get("ppm") as i32 == 1;
        let frac = |d: f32| ((d + 50.0) / 53.0).clamp(0.0, 1.0);
        self.reading = now.is_some();
        for ch in 0..2 {
            let needle = now.map(|n| n.f.vu[ch] / reference / full());
            let ppm = now.map(|n| to_db(if type1 { n.f.ppm1[ch] } else { n.f.ppm2[ch] }));
            self.meters[ch].step(needle, ppm, type1, dt);
        }
        let ppm_db: [f32; 2] = std::array::from_fn(|ch| self.meters[ch].ppm_db);
        let needles: [f32; 2] = std::array::from_fn(|ch| self.meters[ch].needle);
        if let Some(n) = now {
            let into = self.tp_next.as_mut().unwrap_or(&mut self.tp_hold);
            for ch in 0..2 {
                into[ch] = into[ch].max(n.tp[ch]);
            }
        }
        self.tp_fade.step(if self.tp_next.is_some() { 0.0 } else { 1.0 }, dt);
        if self.tp_fade.x < 0.02
            && let Some(x) = self.tp_next.take()
        {
            self.tp_hold = x;
        }
        let hold: [f32; 2] = std::array::from_fn(|ch| to_db(self.tp_hold[ch]));
        let level = needles[0].max(needles[1]);
        let music = st.music;
        let breath = p.get("breath") as f32 / 100.0;
        self.lamp.step((p.get("lamp") as f32 / 100.0) * (1.0 - 0.5 * breath + breath * 0.85 * level.clamp(0.0, 1.1)), dt);
        self.gust.step(music.bass.x * music.alive.x, dt);
        self.wind += dt * (0.12 * music.alive.x + 2.6 * self.gust.x * self.gust.x);

        self.sparks.step(dt);
        let sparks = p.get("sparks") as f32;
        for ch in 0..2 {
            // (the loudest true peak since the last picture: no over is missed)
            let tp = now.map_or(0.0, |n| n.tp[ch].max(n.f.true_peak[ch]));
            let tp_db = to_db(tp);
            self.tp_max[ch] = tp.max(self.tp_max[ch] * (-dt * 0.06).exp());
            if tp_db > 0.0 {
                // an over: the music clips
                self.jewel_hold[ch] = 1.2;
            }
            self.jewel_hold[ch] -= dt;
            let on = self.jewel_hold[ch] > 0.0;
            self.jewels[ch].step_w(if on { 1.0 } else { 0.0 }, dt, if on { 25.0 } else { 3.0 });
            self.cool[ch] -= dt;
            // a true peak: near the highest of the last seconds, and loud
            // (paused, time stands: no sparks from the held moment)
            if sparks > 0.0
                && st.playing
                && self.cool[ch] <= 0.0
                && tp_db > -14.0
                && tp > self.tp_max[ch] * 0.94
                && (music.kick > 0.0 || music.onset > 0 || tp_db > -0.3)
            {
                self.cool[ch] = 0.36;
                let x0 = l.m[ch][0] - 0.03 * l.hw + (frac(ppm_db[ch]) * 2.0 - 1.0) * l.hw * 0.86;
                let r = self.sparks.random();
                let n = (9.0 * (sparks / 100.0) * (0.6 + 0.8 * r)).round() as usize;
                for _ in 0..n {
                    let side = if self.sparks.random() < 0.5 { 0.5 } else { -0.2 };
                    let a = (self.sparks.random() - 0.5) * 2.2 + side;
                    let sp = 0.25 + 0.75 * self.sparks.random().powi(2);
                    let (life, size, heat) = (0.5 + 0.8 * self.sparks.random(), 0.0035 + 0.003 * self.sparks.random(), 0.7 + 0.5 * self.sparks.random());
                    self.sparks.spawn([x0, l.tube[ch], 0.0], [a.sin() * sp * 0.9, a.cos() * sp, 0.0], life, size, heat, 0.0, 0.0);
                }
            }
        }

        let d = music.drift(27.0, 37.0);
        let eye = [d[0] * 0.085, d[1] * 0.05];
        unsafe {
            post.begin(gl, false)?;
            let f = &self.face;
            f.tex(gl, "u_art", 0, self.art.tex.unwrap());
            f.set(gl, &[
                ("u_size", U::V(&[post.w as f32, post.h as f32])),
                ("u_aspect", U::F(aspect)),
                ("u_eye", U::V(&eye)),
                ("u_m0", U::V(&l.m[0])),
                ("u_m1", U::V(&l.m[1])),
                ("u_tubeY", U::V(&l.tube)),
                ("u_geom", U::V(&[l.g.pivot, l.g.r, l.g.half, l.g.asp])),
                ("u_needle", U::V(&needles)),
                ("u_ppm", U::V(&ppm_db.map(frac))),
                ("u_tp", U::V(&hold.map(|x| if x <= -149.0 { 0.0 } else { frac(x) }))),
                ("u_tpFade", U::F(self.tp_fade.x.clamp(0.0, 1.0))),
                ("u_jewel", U::V(&self.jewels.each_ref().map(|j| clamp01(j.x)))),
                ("u_lamp", U::F(self.lamp.x)),
                ("u_glass", U::F(p.get("glass") as f32 / 50.0)),
            ]);
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
            let dust = p.get("dust") as f32;
            if dust > 0.0 {
                gl.enable(glow::PROGRAM_POINT_SIZE);
                gl.enable(glow::BLEND);
                gl.blend_func(glow::ONE, glow::ONE);
                self.dust.set(gl, &[
                    ("u_aspect", U::F(aspect)),
                    ("u_size", U::V(&[post.w as f32, post.h as f32])),
                    ("u_eye", U::V(&eye)),
                    ("u_m0", U::V(&l.m[0])),
                    ("u_m1", U::V(&l.m[1])),
                    ("u_wind", U::F(self.wind)),
                    ("u_gust", U::F(self.gust.x)),
                    ("u_lamp", U::F(self.lamp.x)),
                    ("u_gain", U::F(0.9)),
                ]);
                gl.draw_arrays(glow::POINTS, 0, (300.0 * dust / 100.0).round() as i32);
                gl.disable(glow::BLEND);
                gl.disable(glow::PROGRAM_POINT_SIZE);
            }
            let ortho = [1.0 / aspect, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.1, 0.0, 0.0, 0.0, 0.0, 1.0];
            self.sparks.draw(gl, &ortho, [post.w as f32, post.h as f32], &[
                ("u_accel", U::V(&[0.0, -1.5, 0.0])),
                ("u_drag", U::F(0.8)),
                ("u_streak", U::F(0.035)),
                ("u_gain", U::F(1.1)),
            ]);
            gl.bind_vertex_array(Some(post.vao));
        }
        self.read_t -= dt;
        if self.read_t <= 0.0 {
            self.read_t = 0.25;
            unsafe { self.readouts(gl, w, h, st.dpr, if type1 { "PPM I" } else { "PPM II" }, ppm_db, hold) };
        }
        Ok(())
    }

    fn settled(&self, st: &St) -> bool {
        (st.now.is_none() || !st.playing || st.silent_for > 1.5)
            && self.meters.iter().all(|m| m.still(self.reading))
            && !self.sparks.alive()
            && self.lamp.v.abs() < 0.01
            && st.music.alive.x < 0.01
            && self.tp_next.is_none()
            && self.tp_fade.v.abs() < 0.001
    }

    fn probe(&self) -> Option<[f32; 4]> {
        Some([self.meters[0].needle, self.meters[1].needle, self.meters[0].ppm_db, self.meters[1].ppm_db])
    }

    fn look(&self) -> (Look, bool) {
        (Look { bloom: 0.34, ..Look::default() }, false)
    }

    fn text(&self) -> Option<glow::Texture> {
        self.text.tex
    }

    unsafe fn let_go(&mut self, gl: &glow::Context) {
        unsafe {
            self.text.let_go(gl);
            self.art.let_go(gl);
        }
        self.key = (0, 0);
    }

    fn held(&self) -> u64 {
        self.text.held() + self.art.held()
    }

    unsafe fn free(self: Box<Self>, gl: &glow::Context) {
        unsafe {
            let mut me = *self;
            me.face.free(gl);
            me.dust.free(gl);
            me.sparks.free(gl);
            me.text.let_go(gl);
            me.art.let_go(gl);
        }
    }
}
