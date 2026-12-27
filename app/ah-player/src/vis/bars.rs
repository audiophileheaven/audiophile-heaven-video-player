// SPDX-License-Identifier: GPL-3.0-or-later
//! Soundstage Bars: a field of bars on the stage floor. Left to right is the
//! place between the speakers, front to back the pitch (bass in front); a
//! bar is as tall as the sound that stands there.

use super::gl::{Look, Post, Prog, Tex, U, bytes, texture, upload};
use super::music::{BandSprings, GravityCaps, PaletteBlend};
use super::stage::{Stage, StageField, fine_share, fine_steps, share_out, stack};
use super::{Scene, St};
use glow::HasContext;

const STAGE: &str = include_str!("shaders/stage.glsl");
const BARS: &str = include_str!("shaders/stage-bars.glsl");

const LO: f32 = 30.0;
const HI: f32 = 16500.0;
const FRONT: f32 = -0.10;
/// With the fine analysis: the depth of the rows below 260 Hz.
const BASS: f32 = 0.342;
const DEEP: f32 = 2.2;

pub struct Bars {
    prog: Prog,
    stage: Stage,
    blend: PaletteBlend,
    steps: Vec<(usize, usize)>,
    data: Option<StageField>,
    low_fine: usize,
    bars: BandSprings,
    want: Vec<f32>,
    caps: GravityCaps,
    cells: Vec<f32>,
    tex: Option<glow::Texture>,
    key: (usize, usize, bool),
}

impl Bars {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        Ok(Bars {
            prog: unsafe { Prog::new(gl, &["CUSTOM_VERTEX"], &[STAGE, BARS])? },
            stage: Stage::new(1.0, 3.6, 0.15),
            blend: PaletteBlend::new(),
            steps: fine_steps(super::feed::fine_edges(), LO, HI),
            data: None,
            low_fine: 0,
            bars: BandSprings::new(0),
            want: vec![],
            caps: GravityCaps::new(0),
            cells: vec![],
            tex: None,
            key: (0, 0, false),
        })
    }

    /// How far back pitch f stands, 0 the front row .. 1 the last.
    fn back(&self, f: f32) -> f32 {
        let Some(d) = self.data.as_ref().filter(|d| d.fine()) else { return (f / LO).ln() / (HI / LO).ln() };
        let hz = &d.hz;
        let j = match hz.iter().position(|h| *h > f) {
            None => (hz.len() - 1) as f32,
            Some(0) => 0.0,
            Some(j) => (j - 1) as f32 + (f / hz[j - 1]).ln() / (hz[j] / hz[j - 1]).ln(),
        };
        stack(j + 0.5, d.n as f32, self.low_fine as f32, BASS)
    }
}

impl Scene for Bars {
    unsafe fn draw(&mut self, st: &St, post: &mut Post) -> Result<(), String> {
        let gl = st.gl;
        let p = st.p;
        let fine = p.fine();
        let cols = p.get("across") as usize;
        let rows_want = if fine { p.get("deepFine") } else { p.get("deep") } as usize;
        let step = 2.0 / (cols - 1) as f32;
        if self.key != (cols, rows_want, fine) || self.data.is_none() {
            self.key = (cols, rows_want, fine);
            if let Some(d) = self.data.take() {
                unsafe { d.free(gl) };
            }
            let d = if fine {
                let e = super::feed::fine_edges();
                let pitches = fine_share(e, &self.steps, rows_want.min(self.steps.len()));
                self.low_fine = pitches.iter().filter(|r| e[r[r.len() - 1] + 1] <= 262.0).count();
                unsafe { StageField::new(None, None, Some(pitches), 60.0, 30.0) }
            } else {
                unsafe { StageField::new(None, Some(share_out(LO, HI, rows_want)), None, 60.0, 30.0) }
            };
            let rows = d.n;
            self.data = Some(d);
            self.bars = BandSprings::new(cols * rows);
            self.want = vec![0.0; cols * rows];
            self.caps = GravityCaps::new(cols * rows);
            self.cells = vec![0.0; cols * rows * 2];
            if let Some(t) = self.tex.take() {
                unsafe { gl.delete_texture(t) };
            }
            self.tex = Some(unsafe { texture(gl, cols as i32, rows as i32, glow::RG16F, glow::RG, glow::FLOAT, Tex { filter: glow::NEAREST, ..Default::default() }) });
        }
        let view = p.get("view") as f32;
        self.stage.eye_up = 1.5 + 1.5 * view / 100.0;
        self.stage.words_key = format!("{view} {:?}", self.key);
        let words: Vec<(f32, &'static str)> = vec![(60.0, "Bass"), (700.0, "Voices"), (8000.0, "Treble")];
        let backs: Vec<f32> = words.iter().map(|(f, _)| self.back(*f)).collect();
        unsafe {
            self.stage.step(gl, st.w, st.h, st.dpr, st.music, |s| {
                words.iter().zip(&backs).map(|((_, t), y)| (*t, s.spot([-1.0, 0.0, FRONT - DEEP * y])[1], "")).collect()
            })
        };
        let data = self.data.as_mut().unwrap();
        let now = st.now;
        unsafe { data.step(gl, now.map(|n| &n.map[..]), now.and_then(|n| n.fine.as_ref()), st.playing, st.music, p.get("bend") as f32 / 100.0, st.dt) };
        let rows = data.n;
        // a bar is as tall as the loudest sound on the ground it stands on
        let half = step / 2.0;
        let tries = ((half / if fine { 0.006 } else { 0.03 }).ceil() as i32).max(1);
        for r in 0..rows {
            for c in 0..cols {
                let x = -1.0 + step * c as f32;
                let v = (-tries..=tries).map(|k| data.at(r, x + half * 0.9 * k as f32 / tries as f32)).fold(0.0, f32::max);
                self.want[r * cols + c] = v.powf(1.3);
            }
        }
        self.bars.step(&self.want, st.dt, 34.0, 7.0);
        let cap = p.get("cap") as f32;
        self.caps.step(&self.bars.x, st.dt, cap, 0.9, 0.06);
        for i in 0..cols * rows {
            self.cells[2 * i] = self.bars.x[i];
            self.cells[2 * i + 1] = if cap > 0.0 { self.caps.y[i] } else { 0.0 };
        }
        let tex = self.tex.unwrap();
        unsafe { upload(gl, tex, cols as i32, rows as i32, glow::RG, glow::FLOAT, bytes(&self.cells)) };

        let s = &self.stage;
        let room = {
            let y = s.eye[1];
            0.97 * [-FRONT, DEEP - FRONT].iter().map(|z| y + (s.tall - y) * (s.far + z) / s.far).fold(f32::MAX, f32::min)
        };
        let pal = self.blend.step(p.get("colour") as usize, st.dt);
        unsafe {
            post.begin(gl, true)?;
            gl.enable(glow::DEPTH_TEST);
            gl.depth_func(glow::LEQUAL);
            self.prog.tex(gl, "u_cells", 0, tex);
            let pr = &self.prog;
            pr.set(gl, &[
                ("u_palette", U::F(pal[0])),
                ("u_palLow", U::V(&pal[1..4])),
                ("u_palMid", U::V(&pal[4..7])),
                ("u_palHigh", U::V(&pal[7..10])),
                ("u_low", U::F(if fine { self.low_fine as f32 } else { rows as f32 })),
                ("u_share", U::F(if fine { BASS } else { 1.0 })),
                ("u_depth", U::F(DEEP)),
                ("u_vp", U::V(&s.vp)),
                ("u_grid", U::V(&[cols as f32, rows as f32])),
                ("u_span", U::V(&[step, DEEP / rows as f32])),
                ("u_front", U::F(FRONT)),
                ("u_eye", U::V(&s.eye)),
                ("u_high", U::F((s.tall * 0.52 * p.get("high") as f32 / 100.0).min(room))),
                ("u_inner", U::F(1.001)),
                ("u_cap", U::F(0.0)),
            ]);
            gl.draw_arrays_instanced(glow::TRIANGLES, 0, 18, (cols * rows) as i32);
            if cap > 0.0 {
                pr.set(gl, &[("u_cap", U::F(1.0))]);
                gl.draw_arrays_instanced(glow::TRIANGLES, 0, 18, (cols * rows) as i32);
            }
            gl.disable(glow::DEPTH_TEST);
        }
        Ok(())
    }

    fn settled(&self, _st: &St) -> bool {
        self.data.as_ref().is_none_or(|d| d.still > 4.0) && self.blend.done
    }

    fn look(&self) -> (Look, bool) {
        (Look { bloom: 0.08, ..Look::default() }, true)
    }

    fn text(&self) -> Option<glow::Texture> {
        self.stage.text.tex
    }

    unsafe fn let_go(&mut self, gl: &glow::Context) {
        unsafe { self.stage.text.let_go(gl) };
        self.stage.invalidate();
    }

    fn held(&self) -> u64 {
        self.stage.text.held()
    }

    unsafe fn free(self: Box<Self>, gl: &glow::Context) {
        unsafe {
            let mut me = *self;
            me.prog.free(gl);
            me.stage.text.let_go(gl);
            if let Some(d) = me.data {
                d.free(gl);
            }
            if let Some(t) = me.tex {
                gl.delete_texture(t);
            }
        }
    }
}
