// SPDX-License-Identifier: GPL-3.0-or-later
//! The GL layer under the Slint UI: the video frame, and frosted glass where
//! the UI asks for it. Slint has no backdrop blur, so this is our own pass:
//!
//! 1. the engine renders a new video frame into `video` (only when mpv says a
//!    new frame is due, never per UI frame);
//! 2. dual-Kawase blur (Marius Bjørge's way, SIGGRAPH 2015) of that frame into a half-size texture (once per video
//!    frame, ~0.05 ms on the 4090);
//! 3. every UI frame: blit the video to the window, then draw each glass
//!    panel as one SDF rounded rectangle (fill + 1 px inner line in the same
//!    layer, so no two layers share an edge: light would leak at the rounded
//!    corners).
//!
//! Everything here is in OpenGL's bottom-left pixel convention.

use glow::HasContext;

const VS: &str = r#"#version 330 core
out vec2 uv;
void main() {
    // one oversized triangle covering the viewport
    vec2 p = vec2((gl_VertexID << 1) & 2, gl_VertexID & 2);
    uv = p;
    gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}"#;

const FS_DOWN: &str = r#"#version 330 core
in vec2 uv; out vec4 o;
uniform sampler2D src; uniform vec2 hp; // half pixel of the source * offset
void main() {
    vec4 s = texture(src, uv) * 4.0;
    s += texture(src, uv - hp);
    s += texture(src, uv + hp);
    s += texture(src, uv + vec2(hp.x, -hp.y));
    s += texture(src, uv - vec2(hp.x, -hp.y));
    o = s / 8.0;
}"#;

const FS_UP: &str = r#"#version 330 core
in vec2 uv; out vec4 o;
uniform sampler2D src; uniform vec2 hp;
void main() {
    vec4 s = texture(src, uv + vec2(-hp.x * 2.0, 0.0));
    s += texture(src, uv + vec2(-hp.x, hp.y)) * 2.0;
    s += texture(src, uv + vec2(0.0, hp.y * 2.0));
    s += texture(src, uv + vec2(hp.x, hp.y)) * 2.0;
    s += texture(src, uv + vec2(hp.x * 2.0, 0.0));
    s += texture(src, uv + vec2(hp.x, -hp.y)) * 2.0;
    s += texture(src, uv + vec2(0.0, -hp.y * 2.0));
    s += texture(src, uv + vec2(-hp.x, -hp.y)) * 2.0;
    o = s / 12.0;
}"#;

const FS_GLASS: &str = r#"#version 330 core
out vec4 o;
uniform sampler2D blur;
uniform vec2 screen;
uniform vec4 rect;      // x, y (bottom-left), w, h in pixels
uniform float radius;
uniform float opacity;
uniform float line_w;
uniform vec4 tint;      // straight alpha
uniform vec4 line;      // straight alpha
float sd_round_rect(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}
float hash(vec2 p) { return fract(sin(dot(p, vec2(12.9898, 78.233))) * 43758.5453); }
void main() {
    vec2 p = gl_FragCoord.xy - (rect.xy + rect.zw * 0.5);
    float d = sd_round_rect(p, rect.zw * 0.5, radius);
    float cover = clamp(0.5 - d, 0.0, 1.0);
    if (cover <= 0.0) discard;
    vec3 b = texture(blur, gl_FragCoord.xy / screen).rgb;
    // frost: a touch of saturation keeps colour alive under the tint
    float l = dot(b, vec3(0.2126, 0.7152, 0.0722));
    b = mix(vec3(l), b, 1.15);
    vec3 c = mix(b, tint.rgb, tint.a);
    float ring = clamp(d + line_w + 0.5, 0.0, 1.0);
    // a touch brighter along the top edge (light from above), same layer
    float top = smoothstep(0.2, 1.0, p.y / (rect.w * 0.5));
    c = mix(c, line.rgb, line.a * ring * (0.75 + 0.9 * top));
    c += (hash(gl_FragCoord.xy) - 0.5) / 255.0; // dither the soft gradient
    float a = cover * opacity;
    o = vec4(c * a, a);
}"#;

/// Soft drop shadow under a glass panel: dark only (no light can leak at
/// the rounded corners), offset down, narrower than the panel.
const FS_SHADOW: &str = r#"#version 330 core
out vec4 o;
uniform vec4 rect;      // the panel: x, y (bottom-left), w, h in pixels
uniform float radius;
uniform float opacity;
uniform float blur;
uniform float offset;
uniform float strength;
float sd_round_rect(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}
void main() {
    vec2 p = gl_FragCoord.xy - (rect.xy + rect.zw * 0.5) + vec2(0.0, offset);
    float d = sd_round_rect(p, rect.zw * 0.5 - vec2(blur * 0.35), radius);
    float a = (1.0 - smoothstep(-blur, blur, d)) * strength * opacity;
    o = vec4(0.0, 0.0, 0.0, a);
}"#;

const FS_TEX: &str = r#"#version 330 core
out vec4 o;
uniform sampler2D tex;
uniform vec4 rect;      // x, y (bottom-left), w, h in pixels
uniform float radius;
uniform float opacity;
uniform vec4 line;
float sd_round_rect(vec2 p, vec2 b, float r) {
    vec2 q = abs(p) - b + r;
    return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}
void main() {
    vec2 p = gl_FragCoord.xy - (rect.xy + rect.zw * 0.5);
    float d = sd_round_rect(p, rect.zw * 0.5, radius);
    float cover = clamp(0.5 - d, 0.0, 1.0);
    if (cover <= 0.0) discard;
    vec3 c = texture(tex, (gl_FragCoord.xy - rect.xy) / rect.zw).rgb;
    float ring = clamp(d + 1.5, 0.0, 1.0);
    c = mix(c, line.rgb, line.a * ring);
    float a = cover * opacity;
    o = vec4(c * a, a);
}"#;

/// Black over a picture's four corners: a song's cover has round ones, as
/// every picture on the website.
const FS_CORNERS: &str = r#"#version 330 core
out vec4 o;
uniform vec4 rect;      // x, y (bottom-left), w, h in pixels
uniform float radius;
void main() {
    vec2 q = abs(gl_FragCoord.xy - (rect.xy + rect.zw * 0.5)) - rect.zw * 0.5 + radius;
    // (outwards without an end: the edge beside a corner may be rounded to
    // the next pixel)
    if (min(q.x, q.y) <= 0.0) discard;
    o = vec4(0.0, 0.0, 0.0, clamp(length(q) - radius + 0.5, 0.0, 1.0));
}"#;

#[derive(Clone, Copy, Debug)]
pub struct GlassRect {
    /// Top-left origin, physical pixels (as Slint reports them).
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub radius: f32,
    pub opacity: f32,
}

struct Target {
    fbo: glow::Framebuffer,
    tex: glow::Texture,
    w: i32,
    h: i32,
}

/// GPU time between two points, from GL_TIMESTAMP counters. Timestamps
/// (not TIME_ELAPSED) because mpv runs its own TIME_ELAPSED queries inside
/// its render call and GL forbids nesting them. Results are read two frames
/// later, so the CPU never waits for the GPU.
struct Timer {
    queries: [[glow::Query; 2]; 3],
    used: [bool; 3],
    idx: usize,
    /// median of the recent window, ns
    avg_ns: f64,
    window: std::collections::VecDeque<f64>,
    all: Vec<f64>,
}

impl Timer {
    fn push(&mut self, ns: f64) {
        self.window.push_back(ns);
        if self.window.len() > 120 {
            self.window.pop_front();
        }
        if self.all.len() < 100_000 {
            self.all.push(ns);
        }
        let mut v: Vec<f64> = self.window.iter().copied().collect();
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        self.avg_ns = v[v.len() / 2];
    }
    /// (median, p95) in ms over every sample, skipping the first `skip`.
    fn summary_ms(&self, skip: usize) -> Option<(f64, f64)> {
        let mut v: Vec<f64> = self.all.iter().skip(skip).copied().collect();
        if v.is_empty() {
            return None;
        }
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        Some((v[v.len() / 2] / 1e6, v[((v.len() - 1) as f64 * 0.95) as usize] / 1e6))
    }
}

impl Timer {
    unsafe fn new(gl: &glow::Context) -> Self {
        unsafe {
            let q = || [gl.create_query().unwrap(), gl.create_query().unwrap()];
            Self {
                queries: [q(), q(), q()],
                used: [false; 3],
                idx: 0,
                avg_ns: 0.0,
                window: Default::default(),
                all: Vec::new(),
            }
        }
    }
    unsafe fn read(gl: &glow::Context, q: glow::Query) -> u64 {
        let mut v: u64 = 0;
        unsafe { gl.get_query_parameter_u64_with_offset(q, glow::QUERY_RESULT, &mut v as *mut u64 as usize) };
        v
    }
    unsafe fn begin(&mut self, gl: &glow::Context) {
        unsafe {
            let [q0, q1] = self.queries[self.idx];
            if self.used[self.idx] && gl.get_query_parameter_u32(q1, glow::QUERY_RESULT_AVAILABLE) != 0 {
                let ns = Self::read(gl, q1).saturating_sub(Self::read(gl, q0)) as f64;
                self.push(ns);
            }
            gl.query_counter(q0, glow::TIMESTAMP);
        }
    }
    unsafe fn end(&mut self, gl: &glow::Context) {
        unsafe { gl.query_counter(self.queries[self.idx][1], glow::TIMESTAMP) };
        self.used[self.idx] = true;
        self.idx = (self.idx + 1) % 3;
    }
}

pub struct Compositor {
    pub gl: glow::Context,
    vao: glow::VertexArray,
    p_down: glow::Program,
    p_up: glow::Program,
    p_glass: glow::Program,
    p_tex: glow::Program,
    p_corners: glow::Program,
    p_shadow: glow::Program,
    /// Shadow strength (0 = none); lighter in light mode.
    pub shadow: f32,
    /// The picture before a clarity change, faded out over the new one
    /// (the new look fades in, playback never stops).
    fade: Option<Target>,
    /// A song's cover as last drawn, kept while a visualizer shows in its
    /// place (`keep_video`, `put_kept`): our ring has no new frame of a
    /// still to give when the cover comes back.
    kept: Option<Target>,
    pub fade_alpha: f32,
    video: Option<Target>,
    thumb: Option<Target>,
    levels: Vec<Target>,
    blur_dirty: bool,
    pub glass_timer_ms: f64,
    pub blur_timer_ms: f64,
    pub ui_timer_ms: f64,
    pub video_timer_ms: f64,
    t_glass: Timer,
    t_blur: Timer,
    t_ui: Timer,
    t_video: Timer,
    ui_timing_open: bool,
    pub gl_version: String,
    pub gl_renderer: String,
    pub gl_vendor: String,
}

unsafe fn program(gl: &glow::Context, fs: &str) -> glow::Program {
    unsafe {
        let p = gl.create_program().unwrap();
        let mut shaders = Vec::new();
        for (kind, src) in [(glow::VERTEX_SHADER, VS), (glow::FRAGMENT_SHADER, fs)] {
            let s = gl.create_shader(kind).unwrap();
            gl.shader_source(s, src);
            gl.compile_shader(s);
            assert!(gl.get_shader_compile_status(s), "shader: {}", gl.get_shader_info_log(s));
            gl.attach_shader(p, s);
            shaders.push(s);
        }
        gl.link_program(p);
        assert!(gl.get_program_link_status(p), "link: {}", gl.get_program_info_log(p));
        for s in shaders {
            gl.detach_shader(p, s);
            gl.delete_shader(s);
        }
        p
    }
}

unsafe fn target(gl: &glow::Context, w: i32, h: i32, filter: u32) -> Target {
    unsafe {
        let tex = gl.create_texture().unwrap();
        gl.bind_texture(glow::TEXTURE_2D, Some(tex));
        gl.tex_image_2d(
            glow::TEXTURE_2D,
            0,
            glow::RGBA8 as i32,
            w,
            h,
            0,
            glow::RGBA,
            glow::UNSIGNED_BYTE,
            glow::PixelUnpackData::Slice(None),
        );
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MIN_FILTER, filter as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAG_FILTER, filter as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_S, glow::CLAMP_TO_EDGE as i32);
        gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_WRAP_T, glow::CLAMP_TO_EDGE as i32);
        let fbo = gl.create_framebuffer().unwrap();
        gl.bind_framebuffer(glow::FRAMEBUFFER, Some(fbo));
        gl.framebuffer_texture_2d(glow::FRAMEBUFFER, glow::COLOR_ATTACHMENT0, glow::TEXTURE_2D, Some(tex), 0);
        assert_eq!(gl.check_framebuffer_status(glow::FRAMEBUFFER), glow::FRAMEBUFFER_COMPLETE);
        Target { fbo, tex, w, h }
    }
}

unsafe fn free(gl: &glow::Context, t: Target) {
    unsafe {
        gl.delete_framebuffer(t.fbo);
        gl.delete_texture(t.tex);
    }
}

/// GL state we touch and must hand back to femtovg.
pub struct Saved {
    draw_fbo: i32,
    read_fbo: i32,
    viewport: [i32; 4],
    program: i32,
    vao: i32,
    active_tex: i32,
    tex0: i32,
    blend: bool,
    scissor: bool,
}

impl Compositor {
    pub unsafe fn new(get_proc_address: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void) -> Self {
        unsafe {
            let gl = glow::Context::from_loader_function_cstr(|s| get_proc_address(s));
            let gl_version = gl.get_parameter_string(glow::VERSION);
            let gl_renderer = gl.get_parameter_string(glow::RENDERER);
            let gl_vendor = gl.get_parameter_string(glow::VENDOR);
            crate::fault::card(&gl_version, &gl_renderer);
            if !crate::fault::new_enough(&gl_version) {
                crate::fault::no_start("the graphics driver's OpenGL is too old");
            }
            let vao = gl.create_vertex_array().unwrap();
            let p_down = program(&gl, FS_DOWN);
            let p_up = program(&gl, FS_UP);
            let p_glass = program(&gl, FS_GLASS);
            let p_tex = program(&gl, FS_TEX);
            let p_corners = program(&gl, FS_CORNERS);
            let p_shadow = program(&gl, FS_SHADOW);
            let t_glass = Timer::new(&gl);
            let t_blur = Timer::new(&gl);
            let t_ui = Timer::new(&gl);
            let t_video = Timer::new(&gl);
            Self {
                gl,
                vao,
                p_down,
                p_up,
                p_glass,
                p_tex,
                p_corners,
                p_shadow,
                shadow: 0.5,
                fade: None,
                kept: None,
                fade_alpha: 0.0,
                video: None,
                thumb: None,
                levels: Vec::new(),
                blur_dirty: true,
                glass_timer_ms: 0.0,
                blur_timer_ms: 0.0,
                ui_timer_ms: 0.0,
                video_timer_ms: 0.0,
                t_glass,
                t_blur,
                t_ui,
                t_video,
                ui_timing_open: false,
                gl_version,
                gl_renderer,
                gl_vendor,
            }
        }
    }

    pub unsafe fn save(&self) -> Saved {
        unsafe {
            let gl = &self.gl;
            let mut viewport = [0; 4];
            gl.get_parameter_i32_slice(glow::VIEWPORT, &mut viewport);
            Saved {
                draw_fbo: gl.get_parameter_i32(glow::DRAW_FRAMEBUFFER_BINDING),
                read_fbo: gl.get_parameter_i32(glow::READ_FRAMEBUFFER_BINDING),
                viewport,
                program: gl.get_parameter_i32(glow::CURRENT_PROGRAM),
                vao: gl.get_parameter_i32(glow::VERTEX_ARRAY_BINDING),
                active_tex: gl.get_parameter_i32(glow::ACTIVE_TEXTURE),
                tex0: {
                    gl.active_texture(glow::TEXTURE0);
                    gl.get_parameter_i32(glow::TEXTURE_BINDING_2D)
                },
                blend: gl.is_enabled(glow::BLEND),
                scissor: gl.is_enabled(glow::SCISSOR_TEST),
            }
        }
    }

    pub unsafe fn restore(&self, s: &Saved) {
        unsafe {
            let gl = &self.gl;
            let fb = |id: i32| std::num::NonZeroU32::new(id as u32).map(glow::NativeFramebuffer);
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, fb(s.draw_fbo));
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, fb(s.read_fbo));
            gl.viewport(s.viewport[0], s.viewport[1], s.viewport[2], s.viewport[3]);
            gl.use_program(std::num::NonZeroU32::new(s.program as u32).map(glow::NativeProgram));
            gl.bind_vertex_array(std::num::NonZeroU32::new(s.vao as u32).map(glow::NativeVertexArray));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, std::num::NonZeroU32::new(s.tex0 as u32).map(glow::NativeTexture));
            gl.active_texture(s.active_tex as u32);
            if s.blend { gl.enable(glow::BLEND) } else { gl.disable(glow::BLEND) }
            if s.scissor { gl.enable(glow::SCISSOR_TEST) } else { gl.disable(glow::SCISSOR_TEST) }
            // mpv may leave unpack state behind; femtovg uploads glyphs with defaults
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            gl.pixel_store_i32(glow::UNPACK_ROW_LENGTH, 0);
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
        }
    }

    /// Put GL into its default state before handing the context to another
    /// renderer (mpv). femtovg leaves GL_BLEND enabled after every frame and
    /// mpv's legacy renderer assumes it is off: its intermediate scaler passes
    /// then blend with stale texture content (seen as streaks at edges with
    /// lanczos on 4:2:0 two-plane video). Qt Quick does the same reset for
    /// Haruna (resetOpenGLState).
    pub unsafe fn reset_to_defaults(&self) {
        unsafe {
            let gl = &self.gl;
            gl.disable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ZERO);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::STENCIL_TEST);
            gl.disable(glow::DEPTH_TEST);
            gl.disable(glow::CULL_FACE);
            gl.color_mask(true, true, true, true);
            gl.use_program(None);
            gl.bind_vertex_array(None);
            gl.bind_buffer(glow::ARRAY_BUFFER, None);
            gl.bind_buffer(glow::PIXEL_UNPACK_BUFFER, None);
            gl.bind_buffer(glow::PIXEL_PACK_BUFFER, None);
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, None);
            for (k, v) in [
                (glow::UNPACK_ALIGNMENT, 4),
                (glow::UNPACK_ROW_LENGTH, 0),
                (glow::UNPACK_SKIP_PIXELS, 0),
                (glow::UNPACK_SKIP_ROWS, 0),
                (glow::PACK_ALIGNMENT, 4),
                (glow::PACK_ROW_LENGTH, 0),
            ] {
                gl.pixel_store_i32(k, v);
            }
        }
    }

    /// Make sure the video target matches the window. Returns its FBO id and
    /// whether it was (re)created (the frame must then be rendered again).
    pub unsafe fn video_target(&mut self, w: i32, h: i32) -> (u32, bool) {
        unsafe {
            let fresh = match &self.video {
                Some(t) if t.w == w && t.h == h => false,
                _ => {
                    if let Some(t) = self.video.take() {
                        free(&self.gl, t);
                    }
                    for t in self.levels.drain(..) {
                        free(&self.gl, t);
                    }
                    self.video = Some(target(&self.gl, w, h, glow::LINEAR));
                    self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
                    self.gl.clear(glow::COLOR_BUFFER_BIT);
                    let (mut lw, mut lh) = (w, h);
                    for _ in 0..4 {
                        lw = (lw / 2).max(1);
                        lh = (lh / 2).max(1);
                        self.levels.push(target(&self.gl, lw, lh, glow::LINEAR));
                    }
                    true
                }
            };
            (self.video.as_ref().unwrap().fbo.0.get(), fresh)
        }
    }

    /// The video target's texture (our motion engine writes into it).
    /// Free video memory (MB) where the driver tells it:
    /// GL_NVX_gpu_memory_info (NVIDIA, Mesa) or GL_ATI_meminfo (AMD).
    pub unsafe fn free_vram_mb(&self) -> Option<u64> {
        unsafe {
            let ext = self.gl.supported_extensions();
            for _ in 0..16 {
                if self.gl.get_error() == glow::NO_ERROR {
                    break;
                }
            }
            if ext.contains("GL_NVX_gpu_memory_info") {
                // GPU_MEMORY_INFO_CURRENT_AVAILABLE_VIDMEM_NVX, in KB
                let kb = self.gl.get_parameter_i32(0x9049);
                if self.gl.get_error() == glow::NO_ERROR && kb > 0 {
                    return Some(kb as u64 / 1024);
                }
            }
            if ext.contains("GL_ATI_meminfo") {
                // TEXTURE_FREE_MEMORY_ATI: [free pool KB, largest block, ...]
                let mut v = [0i32; 4];
                self.gl.get_parameter_i32_slice(0x87FC, &mut v);
                if self.gl.get_error() == glow::NO_ERROR && v[0] > 0 {
                    return Some(v[0] as u64 / 1024);
                }
            }
            None
        }
    }

    pub fn video_size(&self) -> Option<(i32, i32)> {
        self.video.as_ref().map(|t| (t.w, t.h))
    }

    pub fn video_tex(&self) -> Option<glow::Texture> {
        self.video.as_ref().map(|t| t.tex)
    }

    /// The thumbnail target (seek-bar preview), resized on demand.
    pub unsafe fn thumb_target(&mut self, w: i32, h: i32) -> (u32, bool) {
        unsafe {
            let fresh = match &self.thumb {
                Some(t) if t.w == w && t.h == h => false,
                _ => {
                    if let Some(t) = self.thumb.take() {
                        free(&self.gl, t);
                    }
                    self.thumb = Some(target(&self.gl, w.max(1), h.max(1), glow::LINEAR));
                    self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
                    self.gl.clear(glow::COLOR_BUFFER_BIT);
                    true
                }
            };
            (self.thumb.as_ref().unwrap().fbo.0.get(), fresh)
        }
    }

    /// A new video frame landed in the video target: the blur is stale.
    pub fn video_changed(&mut self) {
        self.blur_dirty = true;
    }

    /// Keep the picture as it is now, to fade it out over what comes next.
    pub unsafe fn snapshot_video(&mut self) -> bool {
        unsafe {
            let Some(v) = self.video.as_ref() else { return false };
            let (w, h) = (v.w, v.h);
            if self.fade.as_ref().map(|f| f.w != w || f.h != h).unwrap_or(true) {
                if let Some(t) = self.fade.take() {
                    free(&self.gl, t);
                }
                self.fade = Some(target(&self.gl, w, h, glow::LINEAR));
            }
            let (src, dst) = (self.video.as_ref().unwrap().fbo, self.fade.as_ref().unwrap().fbo);
            let gl = &self.gl;
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(src));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(dst));
            gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
            true
        }
    }

    /// Keep the video target's picture (`kept`).
    pub unsafe fn keep_video(&mut self) {
        unsafe {
            let Some(v) = self.video.as_ref() else { return };
            let (w, h) = (v.w, v.h);
            if self.kept.as_ref().is_none_or(|k| k.w != w || k.h != h) {
                if let Some(t) = self.kept.take() {
                    free(&self.gl, t);
                }
                self.kept = Some(target(&self.gl, w, h, glow::LINEAR));
            }
            let (src, dst) = (self.video.as_ref().unwrap().fbo, self.kept.as_ref().unwrap().fbo);
            self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(src));
            self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(dst));
            self.gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
        }
    }

    /// The kept picture back into the video target (false: none of this
    /// size); it is let go of.
    pub unsafe fn put_kept(&mut self) -> bool {
        unsafe {
            let (Some(v), Some(k)) = (self.video.as_ref(), self.kept.take()) else { return false };
            let ok = k.w == v.w && k.h == v.h;
            if ok {
                self.gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(k.fbo));
                self.gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, Some(v.fbo));
                self.gl.blit_framebuffer(0, 0, k.w, k.h, 0, 0, k.w, k.h, glow::COLOR_BUFFER_BIT, glow::NEAREST);
                self.video_changed();
            }
            free(&self.gl, k);
            ok
        }
    }

    /// Black video area (a file without a picture, or one that failed):
    /// never leave the previous file's frame on screen.
    pub unsafe fn clear_video(&mut self) {
        unsafe {
            if let Some(v) = self.video.as_ref() {
                self.gl.bind_framebuffer(glow::FRAMEBUFFER, Some(v.fbo));
                self.gl.clear_color(0.0, 0.0, 0.0, 1.0);
                self.gl.clear(glow::COLOR_BUFFER_BIT);
                self.blur_dirty = true;
            }
        }
    }

    unsafe fn pass(&self, prog: glow::Program, src: &Target, dst: &Target, offset: f32) {
        unsafe {
            let gl = &self.gl;
            gl.bind_framebuffer(glow::FRAMEBUFFER, Some(dst.fbo));
            gl.viewport(0, 0, dst.w, dst.h);
            gl.use_program(Some(prog));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(src.tex));
            gl.uniform_1_i32(gl.get_uniform_location(prog, "src").as_ref(), 0);
            gl.uniform_2_f32(
                gl.get_uniform_location(prog, "hp").as_ref(),
                0.5 / src.w as f32 * offset,
                0.5 / src.h as f32 * offset,
            );
            gl.draw_arrays(glow::TRIANGLES, 0, 3);
        }
    }

    /// Draw the video and the glass panels into the framebuffer that was
    /// bound when `saved` was taken. Call between `save` and `restore`.
    /// `cover`: the picture is one with round corners, where it stands (x, y
    /// from the top, w, h, the radius).
    pub unsafe fn compose(
        &mut self,
        saved: &Saved,
        panels: &[GlassRect],
        tint: [f32; 4],
        line: [f32; 4],
        line_w: f32,
        thumb: Option<GlassRect>,
        cover: Option<(f32, f32, f32, f32, f32)>,
    ) {
        unsafe {
            let Some(video) = &self.video else { return };
            let (w, h) = (video.w, video.h);
            {
                let gl = &self.gl;
                gl.bind_vertex_array(Some(self.vao));
                gl.disable(glow::BLEND);
                gl.disable(glow::SCISSOR_TEST);
                gl.disable(glow::STENCIL_TEST);
                gl.disable(glow::DEPTH_TEST);
                gl.disable(glow::CULL_FACE);
                gl.color_mask(true, true, true, true);
            }
            if self.blur_dirty && panels.iter().any(|p| p.opacity > 0.0) {
                // once per video frame. down: video -> L0..L3 ; up: L3 -> L0
                self.t_blur.begin(&self.gl);
                self.pass(self.p_down, video, &self.levels[0], 1.0);
                for i in 1..self.levels.len() {
                    self.pass(self.p_down, &self.levels[i - 1], &self.levels[i], 1.0);
                }
                for i in (1..self.levels.len()).rev() {
                    self.pass(self.p_up, &self.levels[i], &self.levels[i - 1], 1.0);
                }
                self.t_blur.end(&self.gl);
                self.blur_timer_ms = self.t_blur.avg_ns / 1e6;
                self.blur_dirty = false;
            }
            self.t_glass.begin(&self.gl);
            let gl = &self.gl;

            // video to the window, 1:1 (mpv already dithered to 8 bits)
            let dst = std::num::NonZeroU32::new(saved.draw_fbo as u32).map(glow::NativeFramebuffer);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(video.fbo));
            gl.bind_framebuffer(glow::DRAW_FRAMEBUFFER, dst);
            gl.blit_framebuffer(0, 0, w, h, 0, 0, w, h, glow::COLOR_BUFFER_BIT, glow::NEAREST);

            // glass
            gl.bind_framebuffer(glow::FRAMEBUFFER, dst);
            gl.viewport(0, 0, w, h);
            gl.enable(glow::BLEND);
            gl.blend_func(glow::ONE, glow::ONE_MINUS_SRC_ALPHA);
            // the old look fading out over the new one
            if let Some(f) = self.fade.as_ref().filter(|f| self.fade_alpha > 0.002 && f.w == w && f.h == h) {
                gl.use_program(Some(self.p_tex));
                gl.active_texture(glow::TEXTURE0);
                gl.bind_texture(glow::TEXTURE_2D, Some(f.tex));
                let ut = |n: &str| gl.get_uniform_location(self.p_tex, n);
                gl.uniform_1_i32(ut("tex").as_ref(), 0);
                gl.uniform_4_f32(ut("rect").as_ref(), 0.0, 0.0, w as f32, h as f32);
                gl.uniform_1_f32(ut("radius").as_ref(), 0.0);
                gl.uniform_1_f32(ut("opacity").as_ref(), self.fade_alpha);
                gl.uniform_4_f32(ut("line").as_ref(), 0.0, 0.0, 0.0, 0.0);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
            if let Some((x, y, pw, ph, radius)) = cover {
                gl.use_program(Some(self.p_corners));
                let u = |n: &str| gl.get_uniform_location(self.p_corners, n);
                gl.uniform_4_f32(u("rect").as_ref(), x, h as f32 - y - ph, pw, ph);
                gl.uniform_1_f32(u("radius").as_ref(), radius);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
            gl.use_program(Some(self.p_glass));
            gl.active_texture(glow::TEXTURE0);
            gl.bind_texture(glow::TEXTURE_2D, Some(self.levels[0].tex));
            let u = |n: &str| gl.get_uniform_location(self.p_glass, n);
            gl.uniform_1_i32(u("blur").as_ref(), 0);
            gl.uniform_2_f32(u("screen").as_ref(), w as f32, h as f32);
            gl.uniform_4_f32(u("tint").as_ref(), tint[0], tint[1], tint[2], tint[3]);
            gl.uniform_4_f32(u("line").as_ref(), line[0], line[1], line[2], line[3]);
            gl.uniform_1_f32(u("line_w").as_ref(), line_w);
            gl.enable(glow::SCISSOR_TEST);
            let us = |n: &str| gl.get_uniform_location(self.p_shadow, n);
            let px = line_w.max(1.0); // device pixels per logical pixel
            gl.use_program(Some(self.p_shadow));
            gl.uniform_1_f32(us("blur").as_ref(), 22.0 * px);
            gl.uniform_1_f32(us("offset").as_ref(), 12.0 * px);
            gl.uniform_1_f32(us("strength").as_ref(), self.shadow);
            for p in panels.iter().filter(|p| p.opacity > 0.001) {
                let gy = h as f32 - (p.y + p.h);
                // shadow first (z-order: each panel's shadow falls on what is under it)
                if self.shadow > 0.0 {
                    let m = 40.0 * px;
                    gl.use_program(Some(self.p_shadow));
                    gl.uniform_4_f32(us("rect").as_ref(), p.x, gy, p.w, p.h);
                    gl.uniform_1_f32(us("radius").as_ref(), p.radius);
                    gl.uniform_1_f32(us("opacity").as_ref(), p.opacity);
                    gl.scissor((p.x - m).floor() as i32, (gy - m).floor() as i32, (p.w + 2.0 * m).ceil() as i32, (p.h + 2.0 * m).ceil() as i32);
                    gl.draw_arrays(glow::TRIANGLES, 0, 3);
                    gl.use_program(Some(self.p_glass));
                }
                gl.uniform_4_f32(u("rect").as_ref(), p.x, gy, p.w, p.h);
                gl.uniform_1_f32(u("radius").as_ref(), p.radius);
                gl.uniform_1_f32(u("opacity").as_ref(), p.opacity);
                gl.scissor(p.x.floor() as i32 - 1, gy.floor() as i32 - 1, p.w.ceil() as i32 + 2, p.h.ceil() as i32 + 2);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
            // seek-bar thumbnail: the picture itself, rounded, same line
            if let (Some(p), Some(t)) = (thumb.filter(|p| p.opacity > 0.001), self.thumb.as_ref()) {
                let gy = h as f32 - (p.y + p.h);
                gl.use_program(Some(self.p_tex));
                gl.bind_texture(glow::TEXTURE_2D, Some(t.tex));
                let u = |n: &str| gl.get_uniform_location(self.p_tex, n);
                gl.uniform_1_i32(u("tex").as_ref(), 0);
                gl.uniform_4_f32(u("rect").as_ref(), p.x, gy, p.w, p.h);
                gl.uniform_1_f32(u("radius").as_ref(), p.radius);
                gl.uniform_1_f32(u("opacity").as_ref(), p.opacity);
                gl.uniform_4_f32(u("line").as_ref(), line[0], line[1], line[2], line[3]);
                gl.scissor(p.x.floor() as i32 - 1, gy.floor() as i32 - 1, p.w.ceil() as i32 + 2, p.h.ceil() as i32 + 2);
                gl.draw_arrays(glow::TRIANGLES, 0, 3);
            }
            gl.disable(glow::SCISSOR_TEST);
            self.t_glass.end(&self.gl);
            self.glass_timer_ms = self.t_glass.avg_ns / 1e6;
        }
    }

    /// Bracket the engine's render call with a GPU timer (mpv's own per-pass
    /// timings are not available through the render API in mpv 0.42).
    pub unsafe fn video_timing_begin(&mut self) {
        unsafe { self.t_video.begin(&self.gl) };
    }
    pub unsafe fn video_timing_end(&mut self) {
        unsafe {
            self.t_video.end(&self.gl);
            self.video_timer_ms = self.t_video.avg_ns / 1e6;
        }
    }

    /// Forget the times so far: another picture is drawn from here on.
    pub fn video_time_afresh(&mut self) {
        self.t_video.window.clear();
        (self.t_video.avg_ns, self.video_timer_ms) = (0.0, 0.0);
    }

    /// GPU time summaries for the metrics file: (median, p95) ms, first
    /// `skip` samples ignored (shader compiles, warm-up).
    pub fn timer_summaries(&self, skip: usize) -> serde_json::Value {
        let f = |t: &Timer| t.summary_ms(skip).map(|(m, p)| serde_json::json!({"median_ms": m, "p95_ms": p, "samples": t.all.len().saturating_sub(skip)}));
        serde_json::json!({
            "video_render": f(&self.t_video),
            "blur": f(&self.t_blur),
            "glass_and_blit": f(&self.t_glass),
            "ui": f(&self.t_ui),
        })
    }

    /// Bracket femtovg's UI drawing with a GPU timer.
    pub unsafe fn ui_timing_begin(&mut self) {
        unsafe {
            self.t_ui.begin(&self.gl);
            self.ui_timing_open = true;
        }
    }
    pub unsafe fn ui_timing_end(&mut self) {
        unsafe {
            if self.ui_timing_open {
                self.t_ui.end(&self.gl);
                self.ui_timing_open = false;
                self.ui_timer_ms = self.t_ui.avg_ns / 1e6;
            }
        }
    }

    /// Read the finished frame (before swap) as top-down RGBA.
    pub unsafe fn read_frame(&self, w: i32, h: i32) -> Vec<u8> {
        unsafe {
            let gl = &self.gl;
            let mut buf = vec![0u8; (w * h * 4) as usize];
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut buf)));
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            let row = (w * 4) as usize;
            let mut out = vec![0u8; buf.len()];
            for y in 0..h as usize {
                out[y * row..(y + 1) * row].copy_from_slice(&buf[(h as usize - 1 - y) * row..(h as usize - y) * row]);
            }
            // the window is opaque: force alpha (the GL back buffer may carry 0)
            for px in out.chunks_exact_mut(4) {
                px[3] = 255;
            }
            out
        }
    }

    /// The brightness of a part of the finished frame (before swap), top row
    /// first: what a test records, frame by frame.
    pub unsafe fn read_part(&self, h: i32, part: [i32; 4]) -> Vec<u8> {
        unsafe {
            let (gl, [x, y, pw, ph]) = (&self.gl, part);
            let mut buf = vec![0u8; (pw * ph * 4) as usize];
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            gl.read_pixels(x, h - y - ph, pw, ph, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut buf)));
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            let luma = |p: &[u8]| ((p[0] as u32 * 77 + p[1] as u32 * 151 + p[2] as u32 * 28) >> 8) as u8;
            buf.chunks_exact((pw * 4) as usize).rev().flat_map(|r| r.chunks_exact(4).map(luma)).collect()
        }
    }

    /// The video FBO as drawn (clarity shaders, scaling, deband), top row
    /// first: the "screenshot with clarity".
    pub unsafe fn read_video(&self) -> Option<(i32, i32, Vec<u8>)> {
        let t = self.video.as_ref()?;
        unsafe {
            let gl = &self.gl;
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, Some(t.fbo));
            let (w, h) = (t.w, t.h);
            let mut buf = vec![0u8; (w * h * 4) as usize];
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 1);
            gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(&mut buf)));
            gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
            gl.bind_framebuffer(glow::READ_FRAMEBUFFER, None);
            // mpv renders this FBO flipped for us (flip_y): rows come bottom-up
            let row = (w * 4) as usize;
            let mut out = vec![0u8; buf.len()];
            for y in 0..h as usize {
                out[y * row..(y + 1) * row].copy_from_slice(&buf[(h as usize - 1 - y) * row..(h as usize - y) * row]);
            }
            for px in out.chunks_exact_mut(4) {
                px[3] = 255;
            }
            Some((w, h, out))
        }
    }

    pub unsafe fn destroy(&mut self) {
        unsafe {
            if let Some(t) = self.video.take() {
                free(&self.gl, t);
            }
            if let Some(t) = self.fade.take() {
                free(&self.gl, t);
            }
            if let Some(t) = self.thumb.take() {
                free(&self.gl, t);
            }
            for t in self.levels.drain(..) {
                free(&self.gl, t);
            }
            self.gl.delete_program(self.p_tex);
            self.gl.delete_program(self.p_corners);
            self.gl.delete_program(self.p_shadow);
            self.gl.delete_program(self.p_down);
            self.gl.delete_program(self.p_up);
            self.gl.delete_program(self.p_glass);
            self.gl.delete_vertex_array(self.vao);
        }
    }
}
