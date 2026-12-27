// SPDX-License-Identifier: GPL-3.0-or-later
//! Solid shapes for the hi-fi objects, worked out in code (no model files):
//! profiles swept round an outline (turned parts, bevelled boxes) and tubes
//! along a path. A vertex is position, normal and a material number.

use super::gl::bytes;
use glow::HasContext;
use std::f32::consts::{FRAC_PI_2, TAU};

/// Moves a point (w 1) or a direction (w 0) into place.
pub type At<'a> = Option<&'a dyn Fn([f32; 3], f32) -> [f32; 3]>;

#[derive(Default)]
pub struct Mesh {
    v: Vec<f32>,
    i: Vec<u32>,
}

pub struct Drawn {
    vao: glow::VertexArray,
    bufs: [glow::Buffer; 2],
    count: i32,
}

impl Drawn {
    pub unsafe fn draw(&self, gl: &glow::Context) {
        unsafe {
            gl.bind_vertex_array(Some(self.vao));
            gl.draw_elements(glow::TRIANGLES, self.count, glow::UNSIGNED_INT, 0);
        }
    }

    pub unsafe fn free(self, gl: &glow::Context) {
        unsafe {
            gl.delete_vertex_array(self.vao);
            self.bufs.into_iter().for_each(|b| gl.delete_buffer(b));
        }
    }
}

impl Mesh {
    fn vert(&mut self, p: [f32; 3], n: [f32; 3], m: f32, at: At) -> u32 {
        let (p, n) = match at {
            Some(f) => (f(p, 1.0), f(n, 0.0)),
            None => (p, n),
        };
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        let l = if l > 0.0 { l } else { 1.0 };
        self.v.extend_from_slice(&[p[0], p[1], p[2], n[0] / l, n[1] / l, n[2] / l, m]);
        (self.v.len() / 7 - 1) as u32
    }

    /// `outline`: [cx, cz, dx, dz] all the way round; `profile`: [rho, y]
    /// from top to bottom, rho out from (cx, cz) along (dx, dz). Corners of
    /// the profile sharper than 40 degrees stay sharp. `cap`: close the top.
    pub fn sweep(&mut self, outline: &[[f32; 4]], profile: &[[f32; 2]], m: f32, cap: bool, at: At) -> &mut Self {
        let n = outline.len();
        let seg: Vec<[f32; 2]> = profile
            .windows(2)
            .map(|w| {
                let ([r0, y0], [r1, y1]) = (w[0], w[1]);
                let l = ((r1 - r0).powi(2) + (y1 - y0).powi(2)).sqrt();
                let l = if l > 0.0 { l } else { 1.0 };
                [(y0 - y1) / l, (r1 - r0) / l]
            })
            .collect();
        let soft = |a: Option<&[f32; 2]>, b: Option<&[f32; 2]>| match (a, b) {
            (Some(a), Some(b)) if a[0] * b[0] + a[1] * b[1] > 0.76 => Some([a[0] + b[0], a[1] + b[1]]),
            _ => None,
        };
        for k in 0..seg.len() {
            let prev = if k > 0 { seg.get(k - 1) } else { None };
            let na = soft(Some(&seg[k]), prev).unwrap_or(seg[k]);
            let nb = soft(Some(&seg[k]), seg.get(k + 1)).unwrap_or(seg[k]);
            let base = (self.v.len() / 7) as u32;
            let ([r0, y0], [r1, y1]) = (profile[k], profile[k + 1]);
            for j in 0..=n {
                let [cx, cz, dx, dz] = outline[j % n];
                self.vert([cx + dx * r0, y0, cz + dz * r0], [dx * na[0], na[1], dz * na[0]], m, at);
                self.vert([cx + dx * r1, y1, cz + dz * r1], [dx * nb[0], nb[1], dz * nb[0]], m, at);
            }
            for j in 0..n as u32 {
                let a = base + j * 2;
                self.i.extend_from_slice(&[a, a + 1, a + 2, a + 2, a + 1, a + 3]);
            }
        }
        if cap {
            let [r0, y0] = profile[0];
            let (sx, sz) = outline.iter().fold((0.0, 0.0), |(x, z), o| (x + o[0], z + o[1]));
            let c = self.vert([sx / n as f32, y0, sz / n as f32], [0.0, 1.0, 0.0], m, at);
            let ring: Vec<u32> = outline.iter().map(|&[cx, cz, dx, dz]| self.vert([cx + dx * r0, y0, cz + dz * r0], [0.0, 1.0, 0.0], m, at)).collect();
            for j in 0..n {
                self.i.extend_from_slice(&[c, ring[j], ring[(j + 1) % n]]);
            }
        }
        self
    }

    /// A profile turned round (x, z), `n` steps.
    pub fn turned(&mut self, profile: &[[f32; 2]], m: f32, x: f32, z: f32, n: usize, cap: bool, at: At) -> &mut Self {
        let o: Vec<[f32; 4]> = (0..n).map(|j| {
            let a = j as f32 / n as f32 * TAU;
            [x, z, a.cos(), a.sin()]
        }).collect();
        self.sweep(&o, profile, m, cap, at)
    }

    /// A box with round corners (radius r) and a bevel (b) along its top edge.
    #[allow(clippy::too_many_arguments)]
    pub fn boxed(&mut self, x: f32, z: f32, hx: f32, hz: f32, r: f32, top: f32, bottom: f32, b: f32, m: f32, at: At) -> &mut Self {
        let mut o = Vec::new();
        for c in 0..4 {
            let sx = if c == 0 || c == 3 { 1.0 } else { -1.0 };
            let sz = if c < 2 { 1.0 } else { -1.0 };
            for j in 0..=10 {
                let a = (c as f32 + j as f32 / 10.0) * FRAC_PI_2;
                o.push([x + sx * (hx - r), z + sz * (hz - r), a.cos(), a.sin()]);
            }
        }
        let mut p: Vec<[f32; 2]> = (0..=5)
            .map(|j| {
                let a = (1.0 - j as f32 / 5.0) * FRAC_PI_2;
                [r - b + b * a.cos(), top - b + b * a.sin()]
            })
            .collect();
        p.push([r, bottom]);
        self.sweep(&o, &p, m, true, at)
    }

    /// A round tube along points, of one radius.
    pub fn tube(&mut self, path: &[[f32; 3]], radius: f32, m: f32, sides: usize) -> &mut Self {
        let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
        let unit = |a: [f32; 3]| {
            let l = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt();
            let l = if l > 0.0 { l } else { 1.0 };
            [a[0] / l, a[1] / l, a[2] / l]
        };
        let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
        let base = (self.v.len() / 7) as u32;
        let last = path.len() - 1;
        for (k, p) in path.iter().enumerate() {
            let t = unit(sub(path[(k + 1).min(last)], path[k.saturating_sub(1)]));
            let s = unit(cross(t, [0.0, 1.0, 0.0]));
            let u = cross(s, t);
            for j in 0..=sides {
                let a = j as f32 / sides as f32 * TAU;
                let n = [s[0] * a.cos() + u[0] * a.sin(), s[1] * a.cos() + u[1] * a.sin(), s[2] * a.cos() + u[2] * a.sin()];
                self.vert([p[0] + n[0] * radius, p[1] + n[1] * radius, p[2] + n[2] * radius], n, m, None);
            }
        }
        let sides = sides as u32;
        for k in 0..last as u32 {
            for j in 0..sides {
                let a = base + k * (sides + 1) + j;
                let b = a + sides + 1;
                self.i.extend_from_slice(&[a, b, a + 1, a + 1, b, b + 1]);
            }
        }
        self
    }

    pub unsafe fn upload(&self, gl: &glow::Context) -> Result<Drawn, String> {
        unsafe {
            let vao = gl.create_vertex_array()?;
            gl.bind_vertex_array(Some(vao));
            let vb = gl.create_buffer()?;
            gl.bind_buffer(glow::ARRAY_BUFFER, Some(vb));
            gl.buffer_data_u8_slice(glow::ARRAY_BUFFER, bytes(&self.v), glow::STATIC_DRAW);
            let ib = gl.create_buffer()?;
            gl.bind_buffer(glow::ELEMENT_ARRAY_BUFFER, Some(ib));
            gl.buffer_data_u8_slice(glow::ELEMENT_ARRAY_BUFFER, bytes(&self.i), glow::STATIC_DRAW);
            for (k, (n, off)) in [(3, 0), (3, 12), (1, 24)].into_iter().enumerate() {
                gl.enable_vertex_attrib_array(k as u32);
                gl.vertex_attrib_pointer_f32(k as u32, n, glow::FLOAT, false, 28, off);
            }
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            Ok(Drawn { vao, bufs: [vb, ib], count: self.i.len() as i32 })
        }
    }
}
