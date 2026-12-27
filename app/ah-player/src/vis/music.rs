// SPDX-License-Identifier: GPL-3.0-or-later
//! Motion with weight, and what every visualizer knows about the music now.

use super::feed::Now;

/// A critically damped spring in closed form: the same motion at any rate;
/// zero start speed, no overshoot.
pub fn spring(x: f32, v: f32, target: f32, omega: f32, dt: f32) -> (f32, f32) {
    let e = x - target;
    let c = v + omega * e;
    let k = (-omega * dt).exp();
    (target + (e + c * dt) * k, (v - omega * c * dt) * k)
}

#[derive(Clone, Copy, Debug)]
pub struct Spring {
    pub x: f32,
    pub v: f32,
    pub omega: f32,
}

impl Spring {
    pub fn new(x: f32, omega: f32) -> Self {
        Spring { x, v: 0.0, omega }
    }
    pub fn step(&mut self, target: f32, dt: f32) -> f32 {
        (self.x, self.v) = spring(self.x, self.v, target, self.omega, dt);
        self.x
    }
    pub fn step_w(&mut self, target: f32, dt: f32, omega: f32) -> f32 {
        (self.x, self.v) = spring(self.x, self.v, target, omega, dt);
        self.x
    }
}

/// Many springs that rise fast and fall slowly.
pub struct BandSprings {
    pub x: Vec<f32>,
    pub v: Vec<f32>,
}

impl BandSprings {
    pub fn new(n: usize) -> Self {
        BandSprings { x: vec![0.0; n], v: vec![0.0; n] }
    }
    pub fn step(&mut self, targets: &[f32], dt: f32, up: f32, down: f32) {
        let (ku, kd) = ((-up * dt).exp(), (-down * dt).exp());
        for i in 0..self.x.len() {
            let rising = targets[i] > self.x[i];
            let w = if rising { up } else { down };
            let e = self.x[i] - targets[i];
            let c = self.v[i] + w * e;
            let k = if rising { ku } else { kd };
            self.x[i] = targets[i] + (e + c * dt) * k;
            self.v[i] = (self.v[i] - w * c * dt) * k;
        }
    }
}

/// Peak caps: pushed up, held, then falling with gravity; near the bar they
/// ease onto it instead of landing hard.
pub struct GravityCaps {
    pub y: Vec<f32>,
    v: Vec<f32>,
    hold: Vec<f32>,
}

impl GravityCaps {
    pub fn new(n: usize) -> Self {
        GravityCaps { y: vec![0.0; n], v: vec![0.0; n], hold: vec![0.0; n] }
    }
    pub fn step(&mut self, levels: &[f32], dt: f32, hold: f32, gravity: f32, soft: f32) {
        for i in 0..self.y.len() {
            let lv = levels[i];
            if lv >= self.y[i] {
                self.y[i] = lv;
                self.v[i] = 0.0;
                self.hold[i] = hold;
                continue;
            }
            if self.hold[i] > 0.0 {
                self.hold[i] -= dt;
                continue;
            }
            self.v[i] += gravity * dt;
            let gap = self.y[i] - lv;
            let vmax = if gap < soft { gap / soft * self.v[i].max(0.02) + 0.001 } else { self.v[i] };
            self.v[i] = self.v[i].min(vmax);
            self.y[i] = lv.max(self.y[i] - self.v[i] * dt);
        }
    }
}

pub fn clamp01(x: f32) -> f32 {
    x.clamp(0.0, 1.0)
}
pub fn smooth(a: f32, b: f32, x: f32) -> f32 {
    let t = clamp01((x - a) / (b - a));
    t * t * (3.0 - 2.0 * t)
}

pub const BANDS: usize = heaven_vis::STAGE_BANDS;

/// The 1/6-octave band centres of the analysis (centred on 1 kHz).
pub fn centre(i: usize) -> f32 {
    1000.0 * 2f32.powf((i as f32 - 33.0) / 6.0)
}

/// A few springs on top of the analysis: the song's own loud level, how
/// loud it is now, the bass, a kick, the slow drift of the cameras.
pub struct Music {
    pub db: [f32; BANDS],
    pub ceil: f32,
    pub bass: Spring,
    pub mid: Spring,
    pub treble: Spring,
    pub loud: Spring,
    pub alive: Spring,
    pub kick: f32,
    kick_hold: f32,
    bass_fast: f32,
    bass_slow: f32,
    pub onset: u32,
    pub t: f32,
}

impl Music {
    pub fn new() -> Self {
        Music {
            db: [-150.0; BANDS],
            ceil: -20.0,
            bass: Spring::new(0.0, 16.0),
            mid: Spring::new(0.0, 14.0),
            treble: Spring::new(0.0, 16.0),
            loud: Spring::new(0.0, 5.0),
            alive: Spring::new(0.0, 3.0),
            kick: 0.0,
            kick_hold: 0.0,
            bass_fast: -150.0,
            bass_slow: -150.0,
            onset: 0,
            t: 0.0,
        }
    }

    pub fn step(&mut self, now: Option<&Now>, dt: f32, silent: bool) {
        let mut top = -150f32;
        for i in 0..BANDS {
            let d = now.map_or(-150.0, |n| n.f.bands[i]);
            self.db[i] = d;
            top = top.max(d);
        }
        if now.is_some() && top > -70.0 {
            let k = if top > self.ceil { 1.0 - (-dt / 0.5).exp() } else { 1.0 - (-dt / 10.0).exp() };
            self.ceil = (self.ceil + (top - self.ceil) * k).clamp(-48.0, -4.0);
        }
        let peak = |lo: f32, hi: f32| (0..BANDS).filter(|&i| centre(i) >= lo && centre(i) < hi).map(|i| self.db[i]).fold(-150.0, f32::max);
        let ceil = self.ceil;
        let norm = |db: f32, tilt: f32| clamp01((db + tilt - (ceil - 30.0)) / 30.0);
        let bass_db = peak(28.0, 130.0);
        let b = norm(bass_db, 0.0);
        self.bass.step_w(b, dt, if b > self.bass.x { 30.0 } else { 9.0 });
        let m = norm(peak(250.0, 2500.0), 5.0);
        self.mid.step_w(m, dt, if m > self.mid.x { 24.0 } else { 8.0 });
        let t = norm(peak(5000.0, 16000.0), 12.0);
        self.treble.step_w(t, dt, if t > self.treble.x { 30.0 } else { 10.0 });
        self.loud.step(if silent { 0.0 } else { norm(top, 0.0) }, dt);
        self.alive.step(if silent { 0.0 } else { 1.0 }, dt);
        self.t += dt * self.alive.x;
        let b = bass_db.max(-80.0);
        self.bass_fast += (b - self.bass_fast) * (1.0 - (-dt / 0.012).exp());
        self.bass_slow += (b - self.bass_slow) * (1.0 - (-dt / 0.28).exp());
        self.kick_hold -= dt;
        self.kick = 0.0;
        if now.is_some() && b > self.ceil - 22.0 && self.bass_fast - self.bass_slow > 4.5 && self.kick_hold <= 0.0 {
            self.kick = clamp01((self.bass_fast - self.bass_slow) / 12.0);
            self.kick_hold = 0.18;
        }
        self.onset = now.map_or(0, |n| n.onsets);
    }

    /// A slow wander, -1..1 on each axis, for the camera.
    pub fn drift(&self, rx: f32, ry: f32) -> [f32; 2] {
        let w = |p: f32| self.t * std::f32::consts::TAU / p;
        [0.7 * w(rx).sin() + 0.3 * (w(rx * 0.43) + 1.0).sin(), 0.7 * (w(ry) + 2.0).sin() + 0.3 * w(ry * 0.37).sin()]
    }
}

/// The colour choice's ramps: low, middle, high, in linear light.
const PALETTES: [Option<[[f32; 3]; 3]>; 5] = [
    None,
    Some([[0.0, 0.48, 0.22], [0.12, 0.85, 0.3], [0.55, 1.0, 0.62]]),
    Some([[0.06, 0.38, 1.0], [0.3, 0.7, 1.0], [0.74, 0.9, 1.0]]),
    Some([[0.62, 0.22, 1.0], [0.82, 0.55, 1.0], [0.94, 0.82, 1.0]]),
    Some([[0.3, 0.36, 0.44], [0.56, 0.64, 0.72], [0.82, 0.86, 0.9]]),
];

/// The swatch of a colour (sRGB bytes), for the panel: its middle.
pub fn swatch(i: usize) -> [u8; 3] {
    let lin = |c: f32| {
        let c = c.clamp(0.0, 1.0);
        let s = if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
        (s * 255.0).round() as u8
    };
    match PALETTES.get(i).copied().flatten() {
        Some(p) => [lin(p[1][0]), lin(p[1][1]), lin(p[1][2])],
        None => [0xd4, 0xb1, 0x83],
    }
}

/// The uniforms for `hue()`, gliding to a palette on springs: a change of
/// colour never jumps.
pub struct PaletteBlend {
    x: Option<[f32; 10]>,
    v: [f32; 10],
    pub done: bool,
}

impl PaletteBlend {
    pub fn new() -> Self {
        PaletteBlend { x: None, v: [0.0; 10], done: true }
    }

    pub fn step(&mut self, i: usize, dt: f32) -> [f32; 10] {
        let p = PALETTES.get(i).copied().flatten();
        let flat = |p: [[f32; 3]; 3]| -> [f32; 9] { std::array::from_fn(|k| p[k / 3][k % 3]) };
        let x = self.x.get_or_insert_with(|| {
            let mut x = [0f32; 10];
            if let Some(p) = p {
                x[0] = 1.0;
                x[1..].copy_from_slice(&flat(p));
            }
            x
        });
        let mut want = *x;
        match p {
            Some(p) => {
                // faded out entirely, the ramp can stand where it is going
                if x[0] < 1e-3 {
                    x[1..].copy_from_slice(&flat(p));
                    self.v[1..].fill(0.0);
                }
                want[0] = 1.0;
                want[1..].copy_from_slice(&flat(p));
            }
            None => want[0] = 0.0,
        }
        let w = 9.0;
        let mut moving = 0f32;
        for j in 0..10 {
            (x[j], self.v[j]) = spring(x[j], self.v[j], want[j], w, dt);
            moving = moving.max((x[j] - want[j]).abs() + self.v[j].abs() * 0.1);
        }
        if moving < 1e-4 {
            *x = want;
            self.v = [0.0; 10];
        }
        self.done = moving < 1e-4;
        *x
    }
}

