// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Soundstages share: the scale that bends with pitch, what sounds
//! where between the speakers (`StageField`), and the frame it is drawn in
//! (`Stage`): the two edges, the words, the camera.

use super::canvas::{Align, Base, Canvas, rgba};
use super::feed::{FinePair, RATE};
use super::gl::{Mat, Tex, project, texture, upload, bytes, window_camera};
use super::music::{BandSprings, Music, centre, clamp01, smooth};
use glow::HasContext;
use heaven_vis::{STAGE_BANDS, STAGE_PLACES, STAGE_SPAN};

pub const COLS: usize = 161;
pub const FINE_COLS: usize = 321;

/// Where a place (-1 the left speaker .. +1 the right) is drawn for a pitch
/// of f Hz: the bass stretched outward, the rest drawn in to `inner`; `k`
/// 0..1 how much it bends.
pub fn bend(x: f32, f: f32, k: f32, inner: f32) -> f32 {
    let bass = 1.0 - smooth(90f32.log2(), 420f32.log2(), f.log2());
    let out = (2.2 * x).tanh() / 2.2f32.tanh();
    let drawn = inner * x + (1.0 - inner) * x.powi(5);
    x + (bass * out + (1.0 - bass) * drawn - x) * k
}

/// The place drawn at `to`.
pub fn unbend(to: f32, f: f32, k: f32) -> f32 {
    let (mut lo, mut hi) = (0f32, 1f32);
    for _ in 0..14 {
        let m = (lo + hi) / 2.0;
        if bend(m, f, k, 0.5) < to.abs() {
            lo = m
        } else {
            hi = m
        }
    }
    to.signum() * if to.abs() >= 1.0 { 1.0 } else { lo }
}

/// How high a pitch stands: bending gives the bass more room.
pub fn rise(u: f32, k: f32) -> f32 {
    u.max(0.0).powf(1.0 - 0.20 * k)
}

/// The bands between two frequencies, shared out evenly among `count` groups.
pub fn share_out(lo: f32, hi: f32, count: usize) -> Vec<Vec<usize>> {
    let all: Vec<usize> = (0..STAGE_BANDS).filter(|&i| centre(i) >= lo && centre(i) < hi).collect();
    (0..count)
        .map(|g| {
            let a = g * all.len() / count;
            let b = ((g + 1) * all.len() / count).max(a + 1).min(all.len());
            all[a.min(all.len().saturating_sub(1))..b].to_vec()
        })
        .collect()
}

/// The fine map's rows in steps that can really be told apart (a row, or as
/// many as two bins of the window that reads them): [first, end) each.
pub fn fine_steps(e: &[f32], lo: f32, hi: f32) -> Vec<(usize, usize)> {
    let fs = RATE as f32;
    let rows = e.len() - 1;
    let apart = |f: f32| {
        let t = (f >= 420.0) as usize + (f >= 3200.0) as usize;
        2.0 * fs / 2f32.powf((fs * [0.1707, 0.0854, 0.0427][t]).log2().round())
    };
    let mut out = vec![];
    let mut r = 0;
    while r < rows && (e[r] * e[r + 1]).sqrt() < lo {
        r += 1;
    }
    while r < rows && (e[r] * e[r + 1]).sqrt() < hi {
        let need = apart(e[r]).max(e[r + 1] - e[r]) * 0.98;
        let mut end = r + 1;
        while end < rows && e[end] - e[r] < need {
            end += 1;
        }
        out.push((r, end));
        r = end;
    }
    out
}

/// `count` pitches of whole steps, as even on a log scale as they allow.
pub fn fine_share(e: &[f32], steps: &[(usize, usize)], count: usize) -> Vec<Vec<usize>> {
    let a_n = steps.len();
    if a_n == 0 {
        return vec![];
    }
    let top = e[steps[a_n - 1].1];
    let mut out = vec![];
    let (mut a, mut g) = (0, 0);
    while g < count && a < a_n {
        let r_left = (count - g) as f32;
        let start = e[steps[a].0];
        let target = (top / start).ln() / r_left;
        let width = |b: usize| (e[steps[b - 1].1] / start).ln();
        let mut b = a + 1;
        while (a_n - b) as f32 > r_left - 1.0 && width(b + 1) - target < target - width(b) {
            b += 1;
        }
        out.push((steps[a].0..steps[b - 1].1).collect());
        a = b;
        g += 1;
    }
    out
}

/// A pitch's place in a stack whose first `low` pitches take `share` of it.
pub fn stack(r: f32, n: f32, low: f32, share: f32) -> f32 {
    if r < low { r / low * share } else { share + (r - low) / (n - low).max(1.0) * (1.0 - share) }
}

const SPREAD: usize = 6;
const FINE_DB: f32 = -1.9;

fn power(v: u8) -> f32 {
    if v == 0 { 0.0 } else { 10f32.powf((v as f32 * 110.0 / 255.0 - 110.0) / 10.0) }
}

/// What sounds where: the stage map on the bent scale, as levels 0..1 per
/// pitch and column, each on a spring (`lv[g * cols + c]`).
pub struct StageField {
    pub cols: usize,
    places: usize,
    reach: f32,
    centres: Vec<f32>,
    oct: Vec<f32>,
    groups: Vec<Vec<usize>>,
    /// Fine: the rows of each pitch, the group of each row.
    rows_of: Option<Vec<Vec<usize>>>,
    group_of: Vec<i16>,
    db: Vec<f32>,
    pw: Vec<f32>,
    sm: Vec<f32>,
    pub n: usize,
    pub hz: Vec<f32>,
    pub up: f32,
    pub down: f32,
    span: f32,
    tilt: f32,
    focus: f32,
    want: Vec<f32>,
    pub springs: BandSprings,
    top: Vec<f32>,
    pub still: f32,
    k: f32,
    idx: Vec<f32>,
    pub tex: Option<glow::Texture>,
}

impl StageField {
    /// Standard: groups of the 60 bands; fine: lists of the fine map's rows.
    pub unsafe fn new(gl: Option<&glow::Context>, groups: Option<Vec<Vec<usize>>>, fine: Option<Vec<Vec<usize>>>, up: f32, down: f32) -> Self {
        let (centres, places, reach, cols, groups, rows_of) = match fine {
            Some(rows) => {
                let e = super::feed::fine_edges();
                let c: Vec<f32> = rows.iter().map(|r| (e[r[0]] * e[r[r.len() - 1] + 1]).sqrt()).collect();
                let g = (0..c.len()).map(|i| vec![i]).collect();
                (c, heaven_vis::FINE_PLACES, 1.0, FINE_COLS, g, Some(rows))
            }
            None => {
                let c: Vec<f32> = (0..STAGE_BANDS).map(centre).collect();
                let g = groups.unwrap_or_else(|| (0..STAGE_BANDS).map(|i| vec![i]).collect());
                (c, STAGE_PLACES, STAGE_SPAN, COLS, g, None)
            }
        };
        let n = groups.len();
        let hz = groups.iter().map(|g| centres[g[g.len() >> 1]]).collect();
        let mut group_of = vec![];
        if let Some(r) = &rows_of {
            group_of = vec![-1i16; super::feed::fine_edges().len() - 1];
            for (g, rows) in r.iter().enumerate() {
                for &row in rows {
                    group_of[row] = g as i16;
                }
            }
        }
        let size = n * cols;
        let tex = gl.map(|gl| unsafe {
            let t = texture(gl, cols as i32, n as i32, glow::R16F, glow::RED, glow::FLOAT, Tex::default());
            upload(gl, t, cols as i32, n as i32, glow::RED, glow::FLOAT, bytes(&vec![0f32; size]));
            t
        });
        StageField {
            cols,
            places,
            reach,
            oct: centres.iter().map(|f| (f / 1000.0).log2()).collect(),
            centres,
            db: vec![-150.0; rows_of.as_ref().map_or(0, |r| r.len() * places)],
            pw: vec![0.0; rows_of.as_ref().map_or(0, |r| r.len() * places)],
            sm: vec![0.0; places],
            groups,
            rows_of,
            group_of,
            n,
            hz,
            up,
            down,
            span: 34.0,
            tilt: 4.2,
            focus: 0.4,
            want: vec![0.0; size],
            springs: BandSprings::new(size),
            top: vec![0.0; n],
            still: 0.0,
            k: -1.0,
            idx: vec![],
            tex,
        }
    }

    pub fn fine(&self) -> bool {
        self.rows_of.is_some()
    }

    fn bend_to(&mut self, k: f32) {
        if self.k == k {
            return;
        }
        self.k = k;
        let (bands, cols) = (self.centres.len(), self.cols);
        self.idx = vec![0.0; bands * cols];
        for b in 0..bands {
            for c in 0..cols {
                self.idx[b * cols + c] = (unbend(-1.0 + 2.0 * c as f32 / (cols - 1) as f32, self.centres[b], k) / self.reach + 1.0) * 0.5 * (self.places - 1) as f32;
            }
        }
    }

    /// The fine map as dB per pitch and place: the power of a pitch's rows
    /// added up in each place, read between the two maps around the moment.
    fn fine_db(&mut self, fine: &FinePair) {
        let (a, b, t) = (&fine.0, &fine.1, fine.2);
        let places = self.places;
        self.pw.fill(0.0);
        for (r, g) in self.group_of.iter().enumerate() {
            if *g < 0 {
                continue;
            }
            let (i, o) = (r * places, *g as usize * places);
            for k in 0..places {
                let (x, y) = (a[i + k], b[i + k]);
                if x | y != 0 {
                    let px = power(x);
                    self.pw[o + k] += px + (power(y) - px) * t;
                }
            }
        }
        let h = SPREAD;
        for g in 0..self.n {
            let o = g * places;
            for k in 0..places {
                let mut sum = self.pw[o + k];
                for d in 1..=h {
                    let w = 1.0 - d as f32 / (h + 1) as f32;
                    if k >= d {
                        sum += w * self.pw[o + k - d];
                    }
                    if k + d < places {
                        sum += w * self.pw[o + k + d];
                    }
                }
                self.sm[k] = sum;
            }
            for k in 0..places {
                self.db[o + k] = if self.sm[k] > 1e-15 { 4.342_944_8 * self.sm[k].ln() + FINE_DB } else { -150.0 };
            }
        }
    }

    /// One step: `map` the standard stage map, `fine` the fine one.
    pub unsafe fn step(&mut self, gl: &glow::Context, map: Option<&[f32]>, fine: Option<&FinePair>, playing: bool, music: &Music, bend: f32, dt: f32) {
        let cols = self.cols;
        let places = self.places;
        let fine_now = match (self.rows_of.is_some(), fine) {
            (true, Some(f)) => {
                self.fine_db(f);
                true
            }
            _ => false,
        };
        self.bend_to(bend);
        self.want.fill(0.0);
        let map: Option<&[f32]> = if self.rows_of.is_some() { fine_now.then_some(&self.db[..]) } else { map };
        if let (Some(map), true) = (map, playing) {
            for g in 0..self.n {
                for &b in &self.groups[g] {
                    let lift = (self.tilt - 3.0103) * self.oct[b] - (music.ceil - self.span + 2.0);
                    let m = b * places;
                    let top = map[m..m + places].iter().copied().fold(-150.0, f32::max);
                    if top + lift <= 0.0 {
                        continue;
                    }
                    for c in 0..cols {
                        let f = self.idx[b * cols + c];
                        let i = (f.floor() as isize).clamp(1, places as isize - 3) as usize;
                        let t = f - i as f32;
                        let (p0, p1, p2, p3) = (map[m + i - 1], map[m + i], map[m + i + 1], map[m + i + 2]);
                        let db = p1 + 0.5 * t * (p2 - p0 + t * (2.0 * p0 - 5.0 * p1 + 4.0 * p2 - p3 + t * (3.0 * (p1 - p2) + p3 - p0)));
                        let v = (db + lift - self.focus * (top - db)) / self.span;
                        let w = &mut self.want[g * cols + c];
                        if v > *w {
                            *w = v.min(1.0);
                        }
                    }
                }
            }
        }
        for g in 0..self.n {
            self.top[g] = self.want[g * cols..(g + 1) * cols].iter().copied().fold(0.0, f32::max);
        }
        // one bass note is one sound: a pitch beside a louder one gives way
        for g in 0..self.n {
            let low = clamp01((520.0 / self.hz[g]).log2());
            if low == 0.0 || self.top[g] == 0.0 {
                continue;
            }
            let mut beside = 0f32;
            for d in [-2isize, -1, 1, 2] {
                let j = g as isize + d;
                if j >= 0 && (j as usize) < self.n {
                    beside = beside.max(self.top[j as usize]);
                }
            }
            let less = 1.6 * low * (beside - self.top[g]).max(0.0);
            if less > 0.0 {
                self.want[g * cols..(g + 1) * cols].iter_mut().for_each(|w| *w = (*w - less).max(0.0));
            }
        }
        self.springs.step(&self.want, dt, self.up, self.down);
        let loudest = self.springs.x.iter().copied().fold(0.0, f32::max);
        self.still = if loudest > 0.02 { 0.0 } else { self.still + dt };
        if let Some(t) = self.tex {
            unsafe { upload(gl, t, cols as i32, self.n as i32, glow::RED, glow::FLOAT, bytes(&self.springs.x)) };
        }
    }

    /// The level of pitch g at x (-1 the left speaker, +1 the right), as drawn.
    pub fn at(&self, g: usize, x: f32) -> f32 {
        let cols = self.cols;
        let f = (x + 1.0) / 2.0 * (cols - 1) as f32;
        if f < 0.0 || f > (cols - 1) as f32 {
            return 0.0;
        }
        let i = (f.floor() as usize).min(cols - 2);
        let t = f - i as f32;
        let lv = &self.springs.x;
        lv[g * cols + i] * (1.0 - t) + lv[g * cols + i + 1] * t
    }

    pub unsafe fn free(self, gl: &glow::Context) {
        if let Some(t) = self.tex {
            unsafe { gl.delete_texture(t) };
        }
    }
}

/// A word beside the stage: text, height in the plane of the edges, the
/// pitch in Hz written on the right (or nothing).
pub type Word = (&'static str, f32, &'static str);

/// The frame: the left speaker's edge at x = -1, the right one's at +1, the
/// ground at y = 0 and `tall` the height there is.
pub struct Stage {
    pub eye_up: f32,
    pub far: f32,
    pub sway: f32,
    pub text: Canvas,
    key: String,
    pub words_key: String,
    pub size: f32,
    pub inside: bool,
    pub hx: f32,
    pub hy: f32,
    pub bottom: f32,
    pub cy: f32,
    pub tall: f32,
    pub eye: [f32; 3],
    pub vp: Mat,
}

impl Stage {
    pub fn new(eye_up: f32, far: f32, sway: f32) -> Self {
        Stage {
            eye_up,
            far,
            sway,
            text: Canvas::new(false),
            key: String::new(),
            words_key: String::new(),
            size: 0.0,
            inside: false,
            hx: 1.0,
            hy: 1.0,
            bottom: 0.0,
            cy: 0.0,
            tall: 1.0,
            eye: [0.0, 0.0, far],
            vp: [0.0; 16],
        }
    }

    /// Lay out and letter it again at the next step.
    pub fn invalidate(&mut self) {
        self.key.clear();
    }

    /// Lay it out for this view and set the camera. `words`: called when the
    /// layout changed, with the stage laid out.
    pub unsafe fn step(&mut self, gl: &glow::Context, w: i32, h: i32, dpr: f32, music: &Music, words: impl FnOnce(&Stage) -> Vec<Word>) {
        let key = format!("{w}x{h}@{dpr}:{}", self.words_key);
        if key != self.key {
            self.key = key;
            let (wf, hf) = (w as f32, h as f32);
            let aspect = wf / hf;
            let size = (hf * 0.021).clamp(10.5 * dpr, 40.0 * dpr);
            self.size = size;
            // the words stand beside the picture where there is room, else in it
            self.inside = aspect < 1.3;
            let side = if self.inside { 0.25 * size } else { 3.9 * size };
            self.hx = 1.0 / (1.0 - 2.0 * side / wf);
            self.hy = self.hx / aspect;
            let unit = 2.0 * self.hy / hf;
            self.bottom = -2.0 * size * unit;
            self.cy = self.bottom + self.hy;
            self.tall = 2.0 * self.hy + self.bottom - 0.5 * size * unit;
            self.camera(music);
            let list = words(self);
            unsafe { self.label(gl, w, h, &list) };
        }
        self.camera(music);
    }

    fn camera(&mut self, music: &Music) {
        let d = music.drift(28.0, 39.0);
        let s = if self.sway != 0.0 { 1.0 } else { 0.0 };
        self.eye = [d[0] * self.sway, self.hy * self.eye_up + d[1] * 0.08 * self.hy * s, self.far];
        self.vp = window_camera(self.hx, self.hy, self.cy, self.eye);
    }

    /// A place in the room as [x, y] in the plane of the edges, seen from
    /// the camera at rest.
    pub fn spot(&self, p: [f32; 3]) -> [f32; 2] {
        let vp = window_camera(self.hx, self.hy, self.cy, [0.0, self.hy * self.eye_up, self.far]);
        let [x, y] = project(&vp, p, 1.0, 1.0);
        [(x * 2.0 - 1.0) * self.hx, self.bottom + y * 2.0 * self.hy]
    }

    unsafe fn label(&mut self, gl: &glow::Context, w: i32, h: i32, words: &[Word]) {
        let (wf, hf) = (w as f32, h as f32);
        let c = &mut self.text;
        c.begin(w as u32, h as u32);
        let size = self.size;
        let (hx, hy, bottom) = (self.hx, self.hy, self.bottom);
        let px = |x: f32| (x + hx) / (2.0 * hx) * wf;
        let py = |y: f32| hf - (y - bottom) / (2.0 * hy) * hf;
        let line = (hf / 1100.0).round().max(1.0);
        // the two edges, and the middle
        for (x, a) in [(-1.0f32, 0.30f32), (0.0, 0.07), (1.0, 0.30)] {
            c.fill_rect((px(x) - (x + 1.0) * 0.5 * line).round(), py(self.tall).round(), line, (py(0.0) - py(self.tall) + size * 0.35).round(), rgba(212, 177, 131, a));
        }
        let ink = rgba(176, 166, 150, 1.0);
        for (s, x, al) in [("Left", -1.0, Align::Left), ("Centre", 0.0, Align::Centre), ("Right", 1.0, Align::Right)] {
            c.text(s, px(x), hf - size * 0.45, size, 500, ink, al, Base::Alphabetic);
        }
        for (s, y, hz) in words {
            if self.inside {
                // on the picture: a dark plate keeps the word readable
                let tw = c.measure(s, size, 500);
                c.fill_rect(px(-1.0) + line, py(*y) - size * 0.75, tw + size * 0.8, size * 1.5, rgba(0, 0, 0, 0.72));
                c.text(s, px(-1.0) + size * 0.4, py(*y), size, 500, ink, Align::Left, Base::Middle);
            } else {
                c.text(s, px(-1.0) - size * 0.45, py(*y), size, 500, ink, Align::Right, Base::Middle);
                if !hz.is_empty() {
                    c.text(hz, px(1.0) + size * 0.45, py(*y), size, 500, ink, Align::Left, Base::Middle);
                }
            }
        }
        unsafe { c.upload(gl) };
    }
}
