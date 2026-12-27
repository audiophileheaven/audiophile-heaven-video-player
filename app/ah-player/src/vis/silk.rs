// SPDX-License-Identifier: GPL-3.0-or-later
//! Silk: the spectrum now is the front edge of a sheet of silk in the plane of
//! the screen; the last seconds recede behind it. Each line of the cloth keeps
//! exactly the height it was drawn with.

use super::canvas::{Align, Base, Canvas, rgba};
use super::gl::{Look, Post, Prog, Tex, U, bytes, texture, upload, window_camera};
use super::music::{BANDS, BandSprings, GravityCaps, PaletteBlend, Spring, centre, clamp01};
use super::{Scene, St};
use glow::HasContext;

const SILK: &str = include_str!("shaders/silk.glsl");
/// dB at the floor.
const FLOOR: f32 = -66.0;
const PINK: f32 = 3.0103;
/// History, 1/60 s a row.
const ROWS: usize = 512;
/// Rows each side of one, for its two smoothed copies.
const NEAR: i64 = 3;
const WIDE: i64 = 9;
/// Most rows of the mesh.
const LINES: f32 = 240.0;

struct Geo {
    hx: f32,
    hy: f32,
    cy: f32,
    bottom: f32,
    height: f32,
    eye_y: f32,
    eye_z: f32,
    depth: f32,
}

fn layout(w: i32, h: i32) -> Geo {
    let aspect = w as f32 / h as f32;
    let hx = if aspect > 1.0 { 1.10 } else { 1.14 };
    let hy = hx / aspect;
    let bottom = -0.34 * hy;
    // 0 square, 1 wide
    let t = clamp01((aspect - 1.0) / 0.78);
    Geo {
        hx,
        hy,
        cy: bottom + hy,
        bottom,
        height: (0.92 * t + 1.55 * (1.0 - t)) * (hy / (1.10 / 1.78 * t + 1.14 * (1.0 - t))) * (t + (1.0 - t) * 0.92),
        eye_y: 1.02 * t + 1.75 * (1.0 - t),
        eye_z: 2.1,
        depth: 2.9 * t + 4.2 * (1.0 - t),
    }
}

pub struct Silk {
    sheet: Prog,
    edge: Prog,
    front: Prog,
    text: Canvas,
    blend: PaletteBlend,
    oct: Vec<f32>,
    past: Vec<f32>,
    row: Vec<f32>,
    was: Vec<f32>,
    hist: Option<glow::Texture>,
    now_tex: Option<glow::Texture>,
    cap_tex: Option<glow::Texture>,
    bars: BandSprings,
    caps: GravityCaps,
    target: Vec<f32>,
    style: Spring,
    light: Spring,
    head: f64,
    written: i64,
    born: f32,
    quiet_for: f32,
    geo: Option<Geo>,
    key: (i32, i32),
    /// Its textures were let go of: the history goes up again whole.
    reupload: bool,
}

impl Silk {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let n = BANDS;
        unsafe {
            Ok(Silk {
                sheet: Prog::new(gl, &["PASS_SHEET", "CUSTOM_VERTEX"], &[SILK])?,
                edge: Prog::new(gl, &["PASS_EDGE", "CUSTOM_VERTEX"], &[SILK])?,
                front: Prog::new(gl, &["PASS_FRONT", "CUSTOM_VERTEX"], &[SILK])?,
                text: Canvas::new(false),
                blend: PaletteBlend::new(),
                oct: (0..n).map(|i| (centre(i) / 1000.0).log2()).collect(),
                past: vec![0.0; n * ROWS],
                row: vec![0.0; 4 * n],
                was: vec![0.0; n],
                hist: None,
                now_tex: None,
                cap_tex: None,
                bars: BandSprings::new(n),
                caps: GravityCaps::new(n),
                target: vec![0.0; n],
                style: Spring::new(0.0, 8.0),
                light: Spring::new(0.7, 5.0),
                head: (2 * ROWS) as f64,
                written: (2 * ROWS) as i64,
                born: 0.0,
                quiet_for: 0.0,
                geo: None,
                key: (0, 0),
                reupload: false,
            })
        }
    }

    /// Row r of the cloth into `row`: exact, and smoothed over its
    /// neighbours up to `last`.
    fn soften(&mut self, r: i64, last: i64) {
        let n = BANDS;
        let at = |r: i64| (r.rem_euclid(ROWS as i64)) as usize * n;
        for i in 0..n {
            let (mut a, mut aw, mut b, mut bw) = (0f32, 0f32, 0f32, 0f32);
            for d in -WIDE..=WIDE {
                let v = self.past[at((r + d).min(last)) + i];
                let k = (WIDE + 1 - d.abs()) as f32;
                let j = (NEAR + 1 - d.abs()) as f32;
                b += k * v;
                bw += k;
                if j > 0.0 {
                    a += j * v;
                    aw += j;
                }
            }
            self.row[4 * i] = self.past[at(r) + i];
            self.row[4 * i + 1] = a / aw;
            self.row[4 * i + 2] = b / bw;
        }
    }

    fn fx(&self, f: f32) -> f32 {
        let n = BANDS as f32;
        ((((f / 1000.0).log2() - self.oct[0]) / (self.oct[BANDS - 1] - self.oct[0])) * (n - 1.0) + 0.5) / n
    }

    /// The frequencies under the edge.
    fn labels(&mut self, w: i32, h: i32, dpr: f32) {
        let g = self.geo.as_ref().unwrap();
        let (wf, hf) = (w as f32, h as f32);
        let size = (hf * 0.019).clamp(10.5 * dpr, 16.0 * dpr);
        let py = |y: f32| hf - ((y - g.bottom) / (2.0 * g.hy)) * hf;
        let (hx, y0) = (g.hx, py(0.0));
        let px = |x: f32| ((x * 2.0 - 1.0 + hx) / (2.0 * hx)) * wf;
        let marks: Vec<(f32, &str)> = vec![(50.0, "50"), (200.0, "200"), (1000.0, "1k"), (5000.0, "5k"), (15000.0, "15k")];
        let ticks = [50.0, 100.0, 200.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 15000.0];
        let xs: Vec<f32> = marks.iter().map(|(f, _)| px(self.fx(*f))).collect();
        let txs: Vec<f32> = ticks.iter().map(|f| px(self.fx(*f))).collect();
        self.text.begin(w as u32, h as u32);
        for ((_, s), x) in marks.iter().zip(&xs) {
            self.text.text(s, *x, y0 + size * 0.7, size.round(), 500, rgba(160, 160, 162, 0.7), Align::Centre, Base::Top);
        }
        for x in txs {
            self.text.fill_rect(x.round(), y0 + 1.0, dpr.max(1.0), size * 0.35, rgba(212, 177, 131, 0.35));
        }
    }
}

impl Scene for Silk {
    unsafe fn draw(&mut self, st: &St, post: &mut Post) -> Result<(), String> {
        let gl = st.gl;
        let p = st.p;
        let (w, h, dt) = (st.w, st.h, st.dt);
        let n = BANDS;
        if self.hist.is_none() {
            unsafe {
                let t = texture(gl, n as i32, ROWS as i32, glow::RGBA16F, glow::RGBA, glow::FLOAT, Tex { wrap_t: glow::REPEAT, ..Default::default() });
                upload(gl, t, n as i32, ROWS as i32, glow::RGBA, glow::FLOAT, bytes(&vec![0f32; 4 * n * ROWS]));
                self.hist = Some(t);
                for slot in [&mut self.now_tex, &mut self.cap_tex] {
                    let t = texture(gl, n as i32, 1, glow::R16F, glow::RED, glow::FLOAT, Tex::default());
                    upload(gl, t, n as i32, 1, glow::RED, glow::FLOAT, bytes(&vec![0f32; n]));
                    *slot = Some(t);
                }
                // (made again from the rows kept on the processor)
                self.reupload = true;
            }
        }
        if self.key != (w, h) || self.geo.is_none() || self.text.tex.is_none() {
            self.key = (w, h);
            self.geo = Some(layout(w, h));
            self.labels(w, h, st.dpr);
            unsafe { self.text.upload(gl) };
        }
        let extra = p.get("tilt") as f32 - PINK;
        for i in 0..n {
            // (paused, the cloth hears nothing: its edge falls and it runs empty)
            let db = st.now.filter(|_| st.playing).map_or(-150.0, |c| c.f.bands[i] + extra * self.oct[i]);
            self.target[i] = ((db - FLOOR) / -FLOOR).clamp(0.0, 1.08).powf(1.45);
        }
        self.bars.step(&self.target, dt, 85.0, 6.6 / p.get("release") as f32);
        self.caps.step(&self.bars.x, dt, 0.05, 1.6, 0.04);
        let top = self.bars.x.iter().copied().fold(0.0, f32::max);
        self.quiet_for = if top > 0.01 { 0.0 } else { self.quiet_for + dt };

        // the cloth moves on: a row every 1/60 s, as the level was then
        let from = self.head;
        self.head += dt as f64 * 60.0;
        self.born += dt;
        unsafe {
            gl.bind_texture(glow::TEXTURE_2D, self.now_tex);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, n as i32, 1, glow::RED, glow::FLOAT, glow::PixelUnpackData::Slice(Some(bytes(&self.bars.x))));
        }
        let last = self.head.floor() as i64;
        if last > self.written || self.reupload {
            for r in self.written + 1..=last {
                let t = clamp01(((r as f64 - from) / (self.head - from)) as f32);
                let o = r.rem_euclid(ROWS as i64) as usize * n;
                for i in 0..n {
                    self.past[o + i] = self.was[i] + (self.bars.x[i] - self.was[i]) * t;
                }
            }
            // (a long gap writes the whole history once, not row by row)
            let first = if std::mem::take(&mut self.reupload) { last - ROWS as i64 + 1 } else { (self.written + 1 - WIDE).max(last - ROWS as i64 + 1) };
            for r in first..=last {
                self.soften(r, last);
                unsafe {
                    gl.bind_texture(glow::TEXTURE_2D, self.hist);
                    gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, r.rem_euclid(ROWS as i64) as i32, n as i32, 1, glow::RGBA, glow::FLOAT, glow::PixelUnpackData::Slice(Some(bytes(&self.row))));
                }
            }
            self.written = last;
        }
        self.was.copy_from_slice(&self.bars.x);
        let ghost = p.get("ghost") as f32;
        if ghost > 0.0 {
            unsafe {
                gl.bind_texture(glow::TEXTURE_2D, self.cap_tex);
                gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, n as i32, 1, glow::RED, glow::FLOAT, glow::PixelUnpackData::Slice(Some(bytes(&self.caps.y))));
            }
        }

        let g = self.geo.as_ref().unwrap();
        self.style.step(p.get("style") as f32, dt);
        let sty = clamp01(self.style.x);
        self.light.step(0.62 + 0.55 * st.music.loud.x, dt);
        let d = st.music.drift(29.0, 41.0);
        let eye = [d[0] * 0.34, g.eye_y + d[1] * 0.10, g.eye_z];
        let vp = window_camera(g.hx, g.hy, g.cy, eye);
        let rows = p.get("span") as f32 * 60.0;
        // a line of the mesh on every row of the history, or every 2nd or 4th
        let mut every = 1.0f32;
        while rows / every > LINES {
            every *= 2.0;
        }
        let anchor = (self.head / every as f64).floor() * every as f64;
        let base = anchor - anchor.rem_euclid(ROWS as f64);
        let grid = [(n * 4) as f32, (rows / every).ceil() + 1.0];
        let pal = self.blend.step(p.get("colour") as usize, dt);
        let head = (self.head - base) as f32;
        let anchor = (anchor - base) as f32;
        let hist_size = [n as f32, ROWS as f32];
        let set_common = |pr: &Prog| unsafe {
            pr.set(gl, &[
                ("u_palette", U::F(pal[0])),
                ("u_palLow", U::V(&pal[1..4])),
                ("u_palMid", U::V(&pal[4..7])),
                ("u_palHigh", U::V(&pal[7..10])),
                ("u_vp", U::V(&vp)),
                ("u_histSize", U::V(&hist_size)),
                ("u_head", U::F(head)),
                ("u_anchor", U::F(anchor)),
                ("u_step", U::F(every)),
                ("u_len", U::F(rows)),
                ("u_depth", U::F(g.depth)),
                ("u_height", U::F(g.height)),
                ("u_style", U::F(sty)),
                ("u_grid", U::V(&grid)),
            ]);
        };
        let strip = ((grid[0] + 1.0) * 2.0) as i32;
        unsafe {
            post.begin(gl, true)?;
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            // the cloth hanging from the edge, opaque: it hides what is behind it
            set_common(&self.front);
            self.front.tex(gl, "u_now", 0, self.now_tex.unwrap());
            self.front.set(gl, &[("u_bands", U::F(n as f32)), ("u_floorY", U::F(0.0)), ("u_gain", U::F(1.0))]);
            gl.draw_arrays(glow::TRIANGLE_STRIP, 0, strip);
            set_common(&self.sheet);
            self.sheet.tex(gl, "u_hist", 0, self.hist.unwrap());
            self.sheet.tex(gl, "u_now", 1, self.now_tex.unwrap());
            self.sheet.set(gl, &[
                ("u_eye", U::V(&eye)),
                ("u_born", U::F(self.born)),
                ("u_bands", U::F(n as f32)),
                ("u_style2", U::F(sty)),
                ("u_light", U::F(self.light.x)),
            ]);
            gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, strip, grid[1] as i32);
            gl.disable(glow::DEPTH_TEST);

            // its mirror in the floor, then the edge
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE);
            let reflect = p.get("reflect") as f32;
            if reflect > 0.0 {
                self.front.tex(gl, "u_now", 0, self.now_tex.unwrap());
                self.front.set(gl, &[("u_floorY", U::F(0.5 * g.hy)), ("u_gain", U::F((reflect / 100.0) * (2.2 - sty)))]);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, strip);
            }
            set_common(&self.edge);
            self.edge.tex(gl, "u_now", 0, self.now_tex.unwrap());
            self.edge.tex(gl, "u_caps", 1, self.cap_tex.unwrap());
            let px = (post.h as f32 / 420.0).max(1.4);
            let res = [post.w as f32, post.h as f32];
            if sty < 0.98 {
                let k = 1.0 - sty;
                self.edge.set(gl, &[("u_useCaps", U::F(0.0)), ("u_res", U::V(&res)), ("u_width", U::F(px)), ("u_tint", U::V(&[2.1 * k, 1.45 * k, 0.82 * k]))]);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, strip);
            }
            if ghost > 0.0 {
                let g = ghost / 100.0;
                self.edge.set(gl, &[("u_useCaps", U::F(1.0)), ("u_res", U::V(&res)), ("u_width", U::F(px * 0.7)), ("u_tint", U::V(&[0.75 * g, 0.62 * g, 0.48 * g]))]);
                gl.draw_arrays(glow::TRIANGLE_STRIP, 0, strip);
            }
            gl.disable(glow::BLEND);
            gl.active_texture(glow::TEXTURE0);
        }
        Ok(())
    }

    fn settled(&self, st: &St) -> bool {
        self.quiet_for > st.p.get("span") as f32 + 0.3 && self.blend.done
    }

    fn look(&self) -> (Look, bool) {
        (Look { bloom: 0.5, spread: 0.62, ..Look::default() }, true)
    }

    fn text(&self) -> Option<glow::Texture> {
        self.text.tex
    }

    unsafe fn let_go(&mut self, gl: &glow::Context) {
        unsafe {
            self.text.let_go(gl);
            for t in [self.hist.take(), self.now_tex.take(), self.cap_tex.take()].into_iter().flatten() {
                gl.delete_texture(t);
            }
        }
    }

    fn held(&self) -> u64 {
        self.text.held() + if self.hist.is_some() { (BANDS * ROWS * 8 + BANDS * 4) as u64 } else { 0 }
    }

    unsafe fn free(self: Box<Self>, gl: &glow::Context) {
        unsafe {
            let mut me = *self;
            me.let_go(gl);
            me.sheet.free(gl);
            me.edge.free(gl);
            me.front.free(gl);
        }
    }
}
