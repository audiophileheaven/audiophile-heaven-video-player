// SPDX-License-Identifier: GPL-3.0-or-later
//! What every visualizer draws with: programs from the lab's shaders (built
//! as the lab builds them, with a GLSL 330 head), the picture in linear light
//! and its glow, then the tone curve with the words under it.

use glow::HasContext;
use std::cell::RefCell;
use std::collections::HashMap;

const COMMON: &str = include_str!("shaders/common.glsl");
const POST: &str = include_str!("shaders/post.glsl");

pub struct Prog {
    pub p: glow::Program,
    at: RefCell<HashMap<&'static str, Option<glow::UniformLocation>>>,
}

/// A uniform's value.
pub enum U<'a> {
    F(f32),
    V(&'a [f32]),
}

impl Prog {
    /// `#version 330 core`, the stage, the defines ("PASS_X", "FIELD 1"),
    /// common.glsl and the files, as the lab builds them for WebGL.
    pub unsafe fn new(gl: &glow::Context, defines: &[&str], files: &[&str]) -> Result<Self, String> {
        unsafe {
            let p = gl.create_program()?;
            for (kind, stage) in [(glow::VERTEX_SHADER, "VERTEX"), (glow::FRAGMENT_SHADER, "FRAGMENT")] {
                let mut src = format!("#version 330 core\n#define {stage}\n");
                defines.iter().for_each(|d| src += &format!("#define {d}\n"));
                // (a line of GLES's own)
                src += &COMMON.replace("precision highp sampler2D;", "");
                files.iter().for_each(|f| {
                    src += "\n";
                    src += f;
                });
                let s = gl.create_shader(kind)?;
                gl.shader_source(s, &src);
                gl.compile_shader(s);
                if !gl.get_shader_compile_status(s) {
                    let log = gl.get_shader_info_log(s);
                    gl.delete_shader(s);
                    gl.delete_program(p);
                    return Err(format!("{defines:?} {stage}: {log}"));
                }
                gl.attach_shader(p, s);
                gl.delete_shader(s);
            }
            gl.link_program(p);
            if !gl.get_program_link_status(p) {
                let log = gl.get_program_info_log(p);
                gl.delete_program(p);
                return Err(log);
            }
            Ok(Prog { p, at: RefCell::default() })
        }
    }

    fn loc(&self, gl: &glow::Context, name: &'static str) -> Option<glow::UniformLocation> {
        self.at.borrow_mut().entry(name).or_insert_with(|| unsafe { gl.get_uniform_location(self.p, name) }).clone()
    }

    pub unsafe fn use_(&self, gl: &glow::Context) {
        unsafe { gl.use_program(Some(self.p)) }
    }

    /// Set uniforms (the program in use).
    pub unsafe fn set(&self, gl: &glow::Context, values: &[(&'static str, U)]) {
        unsafe {
            gl.use_program(Some(self.p));
            for (name, v) in values {
                let Some(l) = self.loc(gl, name) else { continue };
                match v {
                    U::F(x) => gl.uniform_1_f32(Some(&l), *x),
                    U::V(x) => match x.len() {
                        1 => gl.uniform_1_f32(Some(&l), x[0]),
                        2 => gl.uniform_2_f32_slice(Some(&l), x),
                        3 => gl.uniform_3_f32_slice(Some(&l), x),
                        4 => gl.uniform_4_f32_slice(Some(&l), x),
                        _ => gl.uniform_matrix_4_f32_slice(Some(&l), false, x),
                    },
                }
            }
        }
    }

    pub unsafe fn tex(&self, gl: &glow::Context, name: &'static str, unit: u32, t: glow::Texture) {
        unsafe {
            gl.use_program(Some(self.p));
            gl.active_texture(glow::TEXTURE0 + unit);
            gl.bind_texture(glow::TEXTURE_2D, Some(t));
            if let Some(l) = self.loc(gl, name) {
                gl.uniform_1_i32(Some(&l), unit as i32);
            }
        }
    }

    pub unsafe fn free(self, gl: &glow::Context) {
        unsafe { gl.delete_program(self.p) }
    }
}

pub fn bytes<T: Copy>(x: &[T]) -> &[u8] {
    unsafe { std::slice::from_raw_parts(x.as_ptr().cast(), std::mem::size_of_val(x)) }
}

pub struct Tex {
    pub filter: u32,
    pub wrap_s: u32,
    pub wrap_t: u32,
    pub mip: bool,
}

impl Default for Tex {
    fn default() -> Self {
        Tex { filter: glow::LINEAR, wrap_s: glow::CLAMP_TO_EDGE, wrap_t: glow::CLAMP_TO_EDGE, mip: false }
    }
}

pub unsafe fn texture(gl: &glow::Context, w: i32, h: i32, internal: u32, format: u32, kind: u32, o: Tex) -> glow::Texture {
    unsafe {
        let t = gl.create_texture().expect("a texture");
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        gl.tex_image_2d(glow::TEXTURE_2D, 0, internal as i32, w, h, 0, format, kind, glow::PixelUnpackData::Slice(None));
        for (k, v) in [
            (glow::TEXTURE_MIN_FILTER, if o.mip { glow::LINEAR_MIPMAP_LINEAR } else { o.filter }),
            (glow::TEXTURE_MAG_FILTER, o.filter),
            (glow::TEXTURE_WRAP_S, o.wrap_s),
            (glow::TEXTURE_WRAP_T, o.wrap_t),
        ] {
            gl.tex_parameter_i32(glow::TEXTURE_2D, k, v as i32);
        }
        t
    }
}

/// A 2D texture's pixels, written whole.
pub unsafe fn upload(gl: &glow::Context, t: glow::Texture, w: i32, h: i32, format: u32, kind: u32, data: &[u8]) {
    unsafe {
        gl.bind_texture(glow::TEXTURE_2D, Some(t));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
        gl.tex_sub_image_2d(glow::TEXTURE_2D, 0, 0, 0, w, h, format, kind, glow::PixelUnpackData::Slice(Some(data)));
        gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
    }
}

/// The colour of the picture's targets: half floats without an alpha
/// (R11G11B10F, half the memory of RGBA16F; nothing here blends with the
/// target's alpha).
const COLOUR: u32 = glow::R11F_G11F_B10F;

/// The error of a target that did not fit into the video memory.
pub const NO_ROOM: &str = "no room for the picture";

pub struct Target {
    pub fbo: glow::Framebuffer,
    pub tex: Option<glow::Texture>,
    rbs: Vec<glow::Renderbuffer>,
    pub w: i32,
    pub h: i32,
}

impl Target {
    unsafe fn new(gl: &glow::Context, w: i32, h: i32, samples: i32, depth: bool) -> Result<Self, String> {
        unsafe {
            let fbo = gl.create_framebuffer()?;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
            let mut t = Target { fbo, tex: None, rbs: vec![], w, h };
            if samples > 1 {
                let rb = gl.create_renderbuffer()?;
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(rb));
                gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, samples, COLOUR, w, h);
                gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::RENDERBUFFER, Some(rb));
                t.rbs.push(rb);
            } else {
                let x = texture(gl, w, h, COLOUR, glow::RGB, glow::HALF_FLOAT, Tex::default());
                gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(x), 0);
                t.tex = Some(x);
            }
            if depth {
                let rb = gl.create_renderbuffer()?;
                gl.bind_renderbuffer(glow::RENDERBUFFER, Some(rb));
                if samples > 1 {
                    gl.renderbuffer_storage_multisample(glow::RENDERBUFFER, samples, glow::DEPTH_COMPONENT24, w, h);
                } else {
                    gl.renderbuffer_storage(glow::RENDERBUFFER, glow::DEPTH_COMPONENT24, w, h);
                }
                gl.framebuffer_renderbuffer(glow::FRAMEBUFFER, glow::DEPTH_ATTACHMENT, glow::RENDERBUFFER, Some(rb));
                t.rbs.push(rb);
            }
            let ok = gl.check_framebuffer_status(glow::FRAMEBUFFER) == glow::FRAMEBUFFER_COMPLETE;
            // (a full video memory shows as an error here; tests:
            // AH_VIS_NO_ROOM makes every target fail so)
            let err = if std::env::var_os("AH_VIS_NO_ROOM").is_some() { glow::OUT_OF_MEMORY } else { gl.get_error() };
            if !ok || err == glow::OUT_OF_MEMORY {
                t.free(gl);
                return Err(NO_ROOM.into());
            }
            Ok(t)
        }
    }
    unsafe fn free(self, gl: &glow::Context) {
        unsafe {
            gl.delete_framebuffer(self.fbo);
            self.tex.into_iter().for_each(|t| gl.delete_texture(t));
            self.rbs.into_iter().for_each(|r| gl.delete_renderbuffer(r));
        }
    }
    fn bytes(&self, samples: i32, depth: bool) -> u64 {
        (self.w as u64 * self.h as u64) * (4 + if depth { 4 } else { 0 }) * samples.max(1) as u64
    }
}

const LEVELS: usize = 6;

/// How a scene's picture is finished.
#[derive(Clone, Copy)]
pub struct Look {
    pub bloom: f32,
    pub spread: f32,
    pub exposure: f32,
}

impl Default for Look {
    fn default() -> Self {
        Look { bloom: 0.6, spread: 0.75, exposure: 1.0 }
    }
}

/// The scene in linear light (4x multisampled for solid scenes); its glow;
/// the tone curve, the words, the dither.
pub struct Post {
    down: Prog,
    up: Prog,
    out: Prog,
    pub vao: glow::VertexArray,
    scene: Option<Target>,
    ms: Option<Target>,
    chain: Vec<Target>,
    /// The size the targets were made for, and the screen's.
    key: (i32, i32),
    pub w: i32,
    pub h: i32,
    solid: bool,
    /// Multisampling (none when the video memory was short).
    pub samples: i32,
    /// Made for other settings: made again at the next picture.
    pub stale: bool,
}

impl Post {
    pub unsafe fn new(gl: &glow::Context) -> Result<Self, String> {
        unsafe {
            let p = |d| Prog::new(gl, &[d], &[POST]);
            Ok(Post {
                down: p("PASS_DOWN")?,
                up: p("PASS_UP")?,
                out: p("PASS_OUT")?,
                vao: gl.create_vertex_array()?,
                scene: None,
                ms: None,
                chain: vec![],
                key: (0, 0),
                w: 0,
                h: 0,
                solid: false,
                samples: 4,
                stale: false,
            })
        }
    }

    /// Let go of every target (the video memory is wanted, or nothing is
    /// drawn for a while); they come back at the next picture.
    pub unsafe fn let_go(&mut self, gl: &glow::Context) {
        unsafe {
            for t in self.scene.take().into_iter().chain(self.ms.take()).chain(self.chain.drain(..)) {
                t.free(gl);
            }
            self.key = (0, 0);
        }
    }

    /// The multisampled target only, when no solid scene is shown.
    pub unsafe fn let_go_ms(&mut self, gl: &glow::Context) {
        if let Some(t) = self.ms.take() {
            unsafe { t.free(gl) };
        }
    }

    /// Video memory held now, bytes.
    pub fn held(&self) -> u64 {
        self.scene.as_ref().map_or(0, |t| t.bytes(1, false))
            + self.ms.as_ref().map_or(0, |t| t.bytes(self.samples, true))
            + self.chain.iter().map(|t| t.bytes(1, false)).sum::<u64>()
    }

    /// Size the targets for w x h at render scale `scale`.
    pub unsafe fn resize(&mut self, gl: &glow::Context, w: i32, h: i32, scale: f32) -> Result<(), String> {
        unsafe {
            let sw = ((w as f32 * scale).round() as i32).max(2);
            let sh = ((h as f32 * scale).round() as i32).max(2);
            if self.key != (sw, sh) || self.scene.is_none() || self.stale {
                self.stale = false;
                self.let_go(gl);
                self.key = (sw, sh);
                self.scene = Some(Target::new(gl, sw, sh, 0, self.samples < 2)?);
                let (mut bw, mut bh) = (sw, sh);
                for _ in 0..LEVELS {
                    (bw, bh) = ((bw / 2).max(1), (bh / 2).max(1));
                    match Target::new(gl, bw, bh, 0, false) {
                        Ok(t) => self.chain.push(t),
                        Err(e) => {
                            self.let_go(gl);
                            return Err(e);
                        }
                    }
                }
            }
            self.w = sw;
            self.h = sh;
            Ok(())
        }
    }

    /// Draw the scene from here on. `solid`: meshes, multisampled.
    pub unsafe fn begin(&mut self, gl: &glow::Context, solid: bool) -> Result<(), String> {
        unsafe {
            if solid && self.samples > 1 && self.ms.is_none() {
                self.ms = Some(Target::new(gl, self.w, self.h, self.samples, true)?);
            }
            self.solid = solid && self.samples > 1 && self.ms.is_some();
            let t = if self.solid { self.ms.as_ref() } else { self.scene.as_ref() };
            let Some(t) = t else { return Err("no picture target".into()) };
            gl.bind_vertex_array(Some(self.vao));
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(t.fbo));
            gl.viewport(0, 0, self.w, self.h);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.disable(glow::CULL_FACE);
            gl.depth_mask(true);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear_depth_f32(1.0);
            gl.clear(glow::COLOR_BUFFER_BIT | glow::DEPTH_BUFFER_BIT);
            Ok(())
        }
    }

    /// The glow, then the picture added into `fbo` (w x h) at `fade`.
    #[allow(clippy::too_many_arguments)]
    pub unsafe fn end(&self, gl: &glow::Context, fbo: u32, w: i32, h: i32, fade: f32, look: Look, text: Option<glow::Texture>) {
        unsafe {
            let Some(scene) = &self.scene else { return };
            let full = || gl.draw_arrays(glow::TRIANGLES, 0, 3);
            gl.bind_vertex_array(Some(self.vao));
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::BLEND);
            gl.depth_mask(true);
            if self.solid {
                if let Some(m) = &self.ms {
                    gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(m.fbo));
                    gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(scene.fbo));
                    gl.blit_framebuffer(0, 0, m.w, m.h, 0, 0, m.w, m.h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
                }
            }
            if look.bloom > 0.0 {
                let mut src = scene;
                for (i, t) in self.chain.iter().enumerate() {
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(t.fbo));
                    gl.viewport(0, 0, t.w, t.h);
                    self.down.tex(gl, "u_tex", 0, src.tex.unwrap());
                    self.down.set(gl, &[("u_texel", U::V(&[1.0 / src.w as f32, 1.0 / src.h as f32])), ("u_first", U::F(if i == 0 { 1.0 } else { 0.0 }))]);
                    full();
                    src = t;
                }
                gl.enable(glow::BLEND);
                gl.blend_func(glow::ONE, glow::ONE);
                for i in (1..self.chain.len()).rev() {
                    let (s, d) = (&self.chain[i], &self.chain[i - 1]);
                    gl.bind_framebuffer(glow::FRAMEBUFFER, Some(d.fbo));
                    gl.viewport(0, 0, d.w, d.h);
                    self.up.tex(gl, "u_tex", 0, s.tex.unwrap());
                    self.up.set(gl, &[("u_texel", U::V(&[1.0 / s.w as f32, 1.0 / s.h as f32])), ("u_gain", U::F(look.spread))]);
                    full();
                }
                gl.disable(glow::BLEND);
            }
            gl.bind_framebuffer(glow::FRAMEBUFFER, std::num::NonZeroU32::new(fbo).map(glow::NativeFramebuffer));
            gl.viewport(0, 0, w, h);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE);
            self.out.tex(gl, "u_tex", 0, scene.tex.unwrap());
            self.out.tex(gl, "u_bloom", 1, self.chain[0].tex.unwrap());
            if let Some(t) = text {
                self.out.tex(gl, "u_text", 2, t);
            }
            self.out.set(gl, &[
                ("u_bloomGain", U::F(look.bloom)),
                ("u_exposure", U::F(look.exposure)),
                ("u_fade", U::F(fade)),
                ("u_hasText", U::F(if text.is_some() { 1.0 } else { 0.0 })),
            ]);
            full();
            gl.disable(glow::BLEND);
            for u in [2, 1, 0] {
                gl.active_texture(glow::TEXTURE0 + u);
                gl.bind_texture(glow::TEXTURE_2D, None);
            }
        }
    }

    pub unsafe fn free(mut self, gl: &glow::Context) {
        unsafe {
            self.let_go(gl);
            for p in [self.down, self.up, self.out] {
                p.free(gl);
            }
            gl.delete_vertex_array(self.vao);
        }
    }
}

// ---------- cameras ----------

pub type Mat = [f32; 16];

pub fn mul(a: &Mat, b: &Mat) -> Mat {
    let mut o = [0f32; 16];
    for c in 0..4 {
        for r in 0..4 {
            o[c * 4 + r] = a[r] * b[c * 4] + a[4 + r] * b[c * 4 + 1] + a[8 + r] * b[c * 4 + 2] + a[12 + r] * b[c * 4 + 3];
        }
    }
    o
}

/// The window camera: the screen is a window (half size hx, hy, centred at
/// cy) in the plane z = 0, seen by an eye at `e`.
pub fn window_camera(hx: f32, hy: f32, cy: f32, e: [f32; 3]) -> Mat {
    let (near, far) = (0.05f32, 30.0f32);
    let k = near / e[2];
    let (l, r) = ((-hx - e[0]) * k, (hx - e[0]) * k);
    let (b, t) = ((cy - hy - e[1]) * k, (cy + hy - e[1]) * k);
    let p = [
        2.0 * near / (r - l), 0.0, 0.0, 0.0,
        0.0, 2.0 * near / (t - b), 0.0, 0.0,
        (r + l) / (r - l), (t + b) / (t - b), -(far + near) / (far - near), -1.0,
        0.0, 0.0, -2.0 * far * near / (far - near), 0.0,
    ];
    let v = [1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, -e[0], -e[1], -e[2], 1.0];
    mul(&p, &v)
}

/// A camera at `eye` looking at `at`; `tan_half`: of the shorter side.
pub fn look_camera(eye: [f32; 3], at: [f32; 3], tan_half: f32, aspect: f32, near: f32, far: f32) -> Mat {
    let sub = |a: [f32; 3], b: [f32; 3]| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let cross = |a: [f32; 3], b: [f32; 3]| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let norm = |a: [f32; 3]| {
        let n = (a[0] * a[0] + a[1] * a[1] + a[2] * a[2]).sqrt().max(1e-9);
        [a[0] / n, a[1] / n, a[2] / n]
    };
    let dot = |a: [f32; 3], b: [f32; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let f = norm(sub(at, eye));
    let s = norm(cross(f, [0.0, 1.0, 0.0]));
    let u = cross(s, f);
    let ty = if aspect >= 1.0 { tan_half } else { tan_half / aspect };
    let tx = ty * aspect;
    let p = [
        1.0 / tx, 0.0, 0.0, 0.0, 0.0, 1.0 / ty, 0.0, 0.0, 0.0, 0.0, -(far + near) / (far - near), -1.0, 0.0, 0.0, -2.0 * far * near / (far - near), 0.0,
    ];
    let v = [s[0], u[0], -f[0], 0.0, s[1], u[1], -f[1], 0.0, s[2], u[2], -f[2], 0.0, -dot(s, eye), -dot(u, eye), dot(f, eye), 1.0];
    mul(&p, &v)
}

/// World point to viewport pixels (y up).
pub fn project(vp: &Mat, p: [f32; 3], w: f32, h: f32) -> [f32; 2] {
    let x = vp[0] * p[0] + vp[4] * p[1] + vp[8] * p[2] + vp[12];
    let y = vp[1] * p[0] + vp[5] * p[1] + vp[9] * p[2] + vp[13];
    let q = vp[3] * p[0] + vp[7] * p[1] + vp[11] * p[2] + vp[15];
    [(x / q * 0.5 + 0.5) * w, (y / q * 0.5 + 0.5) * h]
}
