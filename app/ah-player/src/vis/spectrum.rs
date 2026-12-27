// SPDX-License-Identifier: GPL-3.0-or-later
//! Soundstage Spectrum: strings stretched between the two speakers, one per
//! pitch, bass in front and treble at the back. A string rises where a sound
//! is, as high as it is loud: a hill over the left speaker is a sound in the
//! left speaker.

use super::gl::{Look, Post, Prog, U};
use super::music::PaletteBlend;
use super::stage::{Stage, StageField, fine_share, fine_steps, rise, share_out, stack};
use super::{Scene, St};
use glow::HasContext;

const STAGE: &str = include_str!("shaders/stage.glsl");
const SPECTRUM: &str = include_str!("shaders/stage-spectrum.glsl");

/// Below MID every pitch of the analysis has its own string.
const LO: f32 = 30.0;
const MID: f32 = 260.0;
const HI: f32 = 16500.0;
/// Columns of a string.
const FINE: usize = 640;
/// With the fine analysis: the bass's share of the height (as at the
/// standard's 44 strings).
const BASS: f32 = 0.43;

pub struct Spectrum {
    prog: Prog,
    stage: Stage,
    blend: PaletteBlend,
    steps: Vec<(usize, usize)>,
    low_fine: usize,
    /// Bands from LO to MID (standard: each its own string).
    low: usize,
    data: Option<StageField>,
    key: (usize, bool),
}

impl Spectrum {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        let e = super::feed::fine_edges();
        let steps = fine_steps(e, LO, HI);
        let low_fine = steps.iter().filter(|(r, _)| e[*r] < MID).count();
        let low = (0..super::music::BANDS).map(super::music::centre).filter(|f| *f >= LO && *f < MID).count();
        Ok(Spectrum {
            prog: unsafe { Prog::new(gl, &["CUSTOM_VERTEX", "FIELD 1"], &[STAGE, SPECTRUM])? },
            stage: Stage::new(0.75, 2.7, 0.0),
            blend: PaletteBlend::new(),
            steps,
            low_fine,
            low,
            data: None,
            key: (0, false),
        })
    }

    /// How high pitch f's string stands, 0 the lowest .. 1 the highest.
    fn pitch(&self, f: f32, n: usize, k: f32) -> f32 {
        let n = n as f32;
        match self.data.as_ref().filter(|d| d.fine()) {
            None => {
                let low = self.low as f32;
                let own = (f / LO).log2() / (MID / LO).log2();
                let u = if f < MID { own * low } else { low + (n - low) * (f / MID).ln() / (HI / MID).ln() };
                rise(u / n, 0.35 * k)
            }
            Some(d) => {
                let hz = &d.hz;
                let j = match hz.iter().position(|h| *h > f) {
                    None => (hz.len() - 1) as f32,
                    Some(0) => 0.0,
                    Some(j) => (j - 1) as f32 + (f / hz[j - 1]).ln() / (hz[j] / hz[j - 1]).ln(),
                };
                rise(stack(j + 0.5, n, self.low_fine as f32, BASS), 0.35 * k)
            }
        }
    }
}

impl Scene for Spectrum {
    unsafe fn draw(&mut self, st: &St, post: &mut Post) -> Result<(), String> {
        let gl = st.gl;
        let p = st.p;
        let fine = p.fine();
        let n = if fine { (p.get("linesFine") as usize).min(self.steps.len()) } else { p.get("lines") as usize };
        if self.key != (n, fine) || self.data.is_none() {
            self.key = (n, fine);
            if let Some(d) = self.data.take() {
                unsafe { d.free(gl) };
            }
            let d = if fine {
                let e = super::feed::fine_edges();
                let mut rows: Vec<Vec<usize>> = self.steps[..self.low_fine].iter().map(|(a, b)| (*a..*b).collect()).collect();
                rows.extend(fine_share(e, &self.steps[self.low_fine..], n - self.low_fine));
                unsafe { StageField::new(Some(gl), None, Some(rows), 36.0, 10.0) }
            } else {
                let mut g = share_out(LO, MID, self.low);
                g.extend(share_out(MID, HI, n.saturating_sub(self.low).max(1)));
                unsafe { StageField::new(Some(gl), Some(g), None, 36.0, 10.0) }
            };
            self.data = Some(d);
        }
        let release = p.get("release") as f32;
        let k = p.get("bend") as f32 / 100.0;
        let depth = p.get("depth") as f32;
        let deep = 2.4 * depth / 100.0;
        let rows = self.data.as_ref().unwrap().n;
        self.data.as_mut().unwrap().down = 4.6 / release;
        self.stage.words_key = format!("{depth} {k} {rows} {fine}");
        let words: Vec<(f32, &'static str, &'static str)> = vec![(62.0, "Bass", "60 Hz"), (1000.0, "Voices", "1 kHz"), (8000.0, "Treble", "8 kHz")];
        let ys: Vec<f32> = words.iter().map(|(f, _, _)| self.pitch(*f, rows, k)).collect();
        unsafe {
            self.stage.step(gl, st.w, st.h, st.dpr, st.music, |s| {
                words.iter().zip(&ys).map(|((_, t, hz), y)| (*t, s.spot([0.0, s.tall * (0.01 + 0.80 * y), -deep * y])[1], *hz)).collect()
            })
        };
        let data = self.data.as_mut().unwrap();
        let now = st.now;
        unsafe { data.step(gl, now.map(|n| &n.map[..]), now.and_then(|n| n.fine.as_ref()), st.playing, st.music, k, st.dt) };
        let pal = self.blend.step(p.get("colour") as usize, st.dt);
        let s = &self.stage;
        unsafe {
            post.begin(gl, false)?;
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            let pr = &self.prog;
            pr.tex(gl, "u_field", 0, data.tex.unwrap());
            pr.set(gl, &[
                ("u_palette", U::F(pal[0])),
                ("u_palLow", U::V(&pal[1..4])),
                ("u_palMid", U::V(&pal[4..7])),
                ("u_palHigh", U::V(&pal[7..10])),
                ("u_vp", U::V(&s.vp)),
                ("u_n", U::F(data.n as f32)),
                ("u_low", U::F(if fine { self.low_fine as f32 } else { data.n as f32 })),
                ("u_share", U::F(if fine { BASS } else { 1.0 })),
                ("u_cols", U::F(FINE as f32)),
                ("u_wide", U::F(1.0 / 1.06)),
                ("u_tall", U::F(s.tall)),
                ("u_deep", U::F(deep)),
                ("u_far", U::F(s.far)),
                ("u_lift", U::F(1.0 - 0.105 * k)),
                ("u_high", U::F(s.tall * 0.16 * p.get("high") as f32 / 100.0)),
                ("u_px", U::F(2.0 * s.hy / post.h as f32)),
                ("u_line", U::F((post.h as f32 / 1100.0).max(0.75))),
                ("u_glow", U::F(p.get("glow") as f32 / 100.0)),
            ]);
            gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, ((FINE + 1) * 2) as i32, data.n as i32);
            gl.disable(glow::BLEND);
        }
        Ok(())
    }

    fn settled(&self, _st: &St) -> bool {
        self.data.as_ref().is_none_or(|d| d.still > 2.0) && self.blend.done
    }

    fn look(&self) -> (Look, bool) {
        (Look { bloom: 0.0, ..Look::default() }, false)
    }

    fn text(&self) -> Option<glow::Texture> {
        self.stage.text.tex
    }

    unsafe fn let_go(&mut self, gl: &glow::Context) {
        unsafe { self.stage.text.let_go(gl) };
        self.stage.invalidate();
    }

    fn held(&self) -> u64 {
        self.stage.text.held() + self.data.as_ref().map_or(0, |d| (d.cols * d.n * 2) as u64)
    }

    unsafe fn free(self: Box<Self>, gl: &glow::Context) {
        unsafe {
            let mut me = *self;
            me.prog.free(gl);
            me.stage.text.let_go(gl);
            if let Some(d) = me.data {
                d.free(gl);
            }
        }
    }
}
