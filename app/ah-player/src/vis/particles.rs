// SPDX-License-Identifier: GPL-3.0-or-later
//! Particles with no per-picture work on the processor: a particle is one
//! record (where, how fast, when, for how long) written once, when the music
//! causes it; the vertex shader works out where it is now in closed form, so
//! the motion is the same at any frame rate.

use super::gl::{Prog, U, bytes};
use glow::HasContext;

const PARTICLES: &str = include_str!("shaders/particles.glsl");
/// pos3 birth | vel3 life | size heat seed aux
const STRIDE: usize = 12;

pub struct Emitter {
    cap: usize,
    data: Vec<f32>,
    next: usize,
    used: usize,
    dirty_from: usize,
    dirty_n: usize,
    t: f32,
    until: f32,
    vao: glow::VertexArray,
    buf: glow::Buffer,
    prog: Prog,
    rng: u64,
}

impl Emitter {
    /// `kind`: SPARK, MOTE or DROP (particles.glsl).
    pub unsafe fn new(gl: &glow::Context, cap: usize, kind: &str) -> Result<Self, String> {
        unsafe {
            let mut data = vec![0f32; cap * STRIDE];
            for i in 0..cap {
                data[i * STRIDE + 3] = -1e6;
            }
            let vao = gl.create_vertex_array()?;
            let buf = gl.create_buffer()?;
            gl.bind_vertex_array(Some(vao));
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(buf));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes(&data), glow::DYNAMIC_DRAW);
            for a in 0..3u32 {
                gl.enable_vertex_attrib_array(a);
                gl.vertex_attrib_pointer_f32(a, 4, glow::FLOAT, false, (STRIDE * 4) as i32, (a * 16) as i32);
                gl.vertex_attrib_divisor(a, 1);
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            let pass = format!("PASS_{kind}");
            Ok(Emitter {
                cap,
                data,
                next: 0,
                used: 0,
                dirty_from: 0,
                dirty_n: 0,
                t: 0.0,
                until: -1.0,
                vao,
                buf,
                prog: Prog::new(gl, &["CUSTOM_VERTEX", &pass], &[PARTICLES])?,
                rng: 0x9E37_79B9_7F4A_7C15,
            })
        }
    }

    pub fn step(&mut self, dt: f32) {
        self.t += dt;
    }

    /// A random number in 0..1 (the emitters' own, so a test run repeats).
    pub fn random(&mut self) -> f32 {
        self.rng ^= self.rng << 13;
        self.rng ^= self.rng >> 7;
        self.rng ^= self.rng << 17;
        (self.rng >> 40) as f32 / (1u64 << 24) as f32
    }

    /// p, v: place and speed; life in seconds; size in world units; heat 0..1+.
    #[allow(clippy::too_many_arguments)]
    pub fn spawn(&mut self, p: [f32; 3], v: [f32; 3], life: f32, size: f32, heat: f32, aux: f32, delay: f32) {
        let seed = self.random();
        let o = self.next * STRIDE;
        let d = &mut self.data[o..o + STRIDE];
        d.copy_from_slice(&[p[0], p[1], p[2], self.t + delay, v[0], v[1], v[2], life, size, heat, seed, aux]);
        if self.dirty_n == 0 {
            self.dirty_from = self.next;
        }
        self.dirty_n = (self.dirty_n + 1).min(self.cap);
        self.next = (self.next + 1) % self.cap;
        self.used = (self.used + 1).min(self.cap);
        self.until = self.until.max(self.t + delay + life);
    }

    pub fn alive(&self) -> bool {
        self.t < self.until
    }

    unsafe fn flush(&mut self, gl: &glow::Context) {
        if self.dirty_n == 0 {
            return;
        }
        unsafe {
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(self.buf));
            let a = self.dirty_from;
            let n1 = self.dirty_n.min(self.cap - a);
            gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, (a * STRIDE * 4) as i32, bytes(&self.data[a * STRIDE..(a + n1) * STRIDE]));
            if self.dirty_n > n1 {
                gl.buffer_sub_data_u8_slice(glow::ARRAY_BUFFER, 0, bytes(&self.data[..(self.dirty_n - n1) * STRIDE]));
            }
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
        }
        self.dirty_n = 0;
    }

    /// Additive draw into the bound target; `more` sets the pass's own
    /// uniforms over the defaults.
    pub unsafe fn draw(&mut self, gl: &glow::Context, vp: &[f32; 16], res: [f32; 2], more: &[(&'static str, U)]) {
        unsafe {
            self.flush(gl);
            if !self.alive() {
                return;
            }
            self.prog.use_(gl);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE);
            self.prog.set(gl, &[
                ("u_vp", U::V(vp)),
                ("u_res", U::V(&res)),
                ("u_time", U::F(self.t)),
                ("u_accel", U::V(&[0.0, 0.0, 0.0])),
                ("u_drag", U::F(1.0)),
                ("u_swirl", U::F(0.0)),
                ("u_streak", U::F(0.0)),
                ("u_gain", U::F(1.0)),
                ("u_twinkle", U::F(0.25)),
                ("u_minPx", U::F(0.9)),
                ("u_focus", U::V(&[0.0, 0.0])),
            ]);
            self.prog.set(gl, more);
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_arrays_instanced(glow::TRIANGLE_STRIP, 0, 4, self.used as i32);
            gl.disable(glow::BLEND);
        }
    }

    pub unsafe fn free(self, gl: &glow::Context) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            gl.delete_buffer(self.buf);
            self.prog.free(gl);
        }
    }
}
