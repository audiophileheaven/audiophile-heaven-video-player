// SPDX-License-Identifier: GPL-3.0-or-later
//! Words, dial lettering and labels drawn on the processor in Manrope, then
//! uploaded as a texture (premultiplied, bottom row first, as WebGL's
//! FLIP_Y). Shapes are tiny-skia paths; letters are the font's own
//! outlines, so they are as smooth as the shapes at any size and angle.

use ab_glyph::{Font, FontRef, GlyphId, OutlineCurve, VariableFont};
use glow::HasContext;
use tiny_skia::{BlendMode, Color, FillRule, LineCap, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};

static MANROPE: &[u8] = include_bytes!("../../ui/fonts/Manrope-wght.ttf");

pub enum Align {
    Left,
    Centre,
    Right,
}
pub enum Base {
    Alphabetic,
    Middle,
    Top,
}

/// Manrope at a weight.
fn font(weight: f32) -> FontRef<'static> {
    let mut f = FontRef::try_from_slice(MANROPE).expect("Manrope");
    f.set_variation(b"wght", weight);
    f
}

pub struct Canvas {
    pub px: Pixmap,
    pub tex: Option<glow::Texture>,
    tex_size: (u32, u32),
    mip: bool,
    pub blend: BlendMode,
    pub transform: Transform,
    fonts: Vec<(u32, FontRef<'static>)>,
    pub empty: bool,
}

pub fn rgba(r: u8, g: u8, b: u8, a: f32) -> Color {
    Color::from_rgba8(r, g, b, (a.clamp(0.0, 1.0) * 255.0).round() as u8)
}

impl Canvas {
    pub fn new(mip: bool) -> Self {
        Canvas {
            px: Pixmap::new(1, 1).unwrap(),
            tex: None,
            tex_size: (0, 0),
            mip,
            blend: BlendMode::SourceOver,
            transform: Transform::identity(),
            fonts: vec![],
            empty: true,
        }
    }

    /// A fresh, clear page of w x h.
    pub fn begin(&mut self, w: u32, h: u32) {
        let (w, h) = (w.max(1), h.max(1));
        if self.px.width() != w || self.px.height() != h {
            self.px = Pixmap::new(w, h).expect("a page");
        } else {
            self.px.fill(Color::TRANSPARENT);
        }
        self.blend = BlendMode::SourceOver;
        self.transform = Transform::identity();
    }

    fn paint(&self, c: Color) -> Paint<'static> {
        let mut p = Paint::default();
        p.set_color(c);
        p.anti_alias = true;
        p.blend_mode = self.blend;
        p
    }

    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, c: Color) {
        if let Some(r) = Rect::from_xywh(x, y, w.max(0.0), h.max(0.0)) {
            let p = self.paint(c);
            self.px.fill_rect(r, &p, self.transform, None);
        }
    }

    /// Clear a band of rows (to redraw it).
    pub fn clear_rect(&mut self, x: f32, y: f32, w: f32, h: f32) {
        if let Some(r) = Rect::from_xywh(x, y, w, h) {
            let mut p = Paint::default();
            p.set_color(Color::TRANSPARENT);
            p.blend_mode = BlendMode::Source;
            self.px.fill_rect(r, &p, Transform::identity(), None);
        }
    }

    /// A polyline, stroked.
    pub fn stroke(&mut self, pts: &[(f32, f32)], width: f32, c: Color, round: bool) {
        let mut pb = PathBuilder::new();
        for (i, &(x, y)) in pts.iter().enumerate() {
            if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
        }
        let Some(path) = pb.finish() else { return };
        let stroke = Stroke { width, line_cap: if round { LineCap::Round } else { LineCap::Butt }, ..Stroke::default() };
        let p = self.paint(c);
        self.px.stroke_path(&path, &p, &stroke, self.transform, None);
    }

    /// A circle's outline.
    pub fn ring(&mut self, cx: f32, cy: f32, r: f32, width: f32, c: Color) {
        let Some(path) = PathBuilder::from_circle(cx, cy, r) else { return };
        let stroke = Stroke { width, ..Stroke::default() };
        let p = self.paint(c);
        self.px.stroke_path(&path, &p, &stroke, self.transform, None);
    }

    fn font(&mut self, weight: u32) -> FontRef<'static> {
        if let Some((_, f)) = self.fonts.iter().find(|(w, _)| *w == weight) {
            return f.clone();
        }
        let f = font(weight as f32);
        self.fonts.push((weight, f.clone()));
        f
    }

    /// The width of `s` at `size` px.
    pub fn measure(&mut self, s: &str, size: f32, weight: u32) -> f32 {
        let f = self.font(weight);
        let k = size / f.units_per_em().unwrap_or(1000.0);
        let mut w = 0.0;
        let mut last: Option<GlyphId> = None;
        for ch in s.chars() {
            let g = f.glyph_id(ch);
            if let Some(l) = last {
                w += f.kern_unscaled(l, g);
            }
            w += f.h_advance_unscaled(g);
            last = Some(g);
        }
        w * k
    }

    /// Text at (x, y) in the current transform.
    #[allow(clippy::too_many_arguments)]
    pub fn text(&mut self, s: &str, x: f32, y: f32, size: f32, weight: u32, c: Color, align: Align, base: Base) {
        let f = self.font(weight);
        let upem = f.units_per_em().unwrap_or(1000.0);
        let k = size / upem;
        let width = self.measure(s, size, weight);
        let x0 = match align {
            Align::Left => x,
            Align::Centre => x - width / 2.0,
            Align::Right => x - width,
        };
        // (canvas: "middle" is the middle of the em square, "top" its top)
        let (asc, desc) = (f.ascent_unscaled(), f.descent_unscaled());
        let em_top = (asc + (upem - (asc - desc)) / 2.0) * k;
        let y0 = match base {
            Base::Alphabetic => y,
            Base::Middle => y + em_top - size / 2.0,
            Base::Top => y + em_top,
        };
        let mut pb = PathBuilder::new();
        let mut pen = 0.0;
        let mut last: Option<GlyphId> = None;
        for ch in s.chars() {
            let g = f.glyph_id(ch);
            if let Some(l) = last {
                pen += f.kern_unscaled(l, g);
            }
            if let Some(o) = f.outline(g) {
                let at = |p: ab_glyph::Point| (x0 + (pen + p.x) * k, y0 - p.y * k);
                let mut open: Option<(f32, f32)> = None;
                for curve in &o.curves {
                    let (a, end) = match curve {
                        OutlineCurve::Line(a, b) => (*a, *b),
                        OutlineCurve::Quad(a, _, c) => (*a, *c),
                        OutlineCurve::Cubic(a, _, _, d) => (*a, *d),
                    };
                    let a = at(a);
                    if open.is_none_or(|p| (p.0 - a.0).abs() > 1e-3 || (p.1 - a.1).abs() > 1e-3) {
                        if open.is_some() {
                            pb.close();
                        }
                        pb.move_to(a.0, a.1);
                    }
                    match curve {
                        OutlineCurve::Line(_, b) => {
                            let b = at(*b);
                            pb.line_to(b.0, b.1);
                        }
                        OutlineCurve::Quad(_, b, c) => {
                            let (b, c) = (at(*b), at(*c));
                            pb.quad_to(b.0, b.1, c.0, c.1);
                        }
                        OutlineCurve::Cubic(_, b, c, d) => {
                            let (b, c, d) = (at(*b), at(*c), at(*d));
                            pb.cubic_to(b.0, b.1, c.0, c.1, d.0, d.1);
                        }
                    }
                    open = Some(at(end));
                }
                if open.is_some() {
                    pb.close();
                }
            }
            pen += f.h_advance_unscaled(g);
            last = Some(g);
        }
        if let Some(path) = pb.finish() {
            let p = self.paint(c);
            self.px.fill_path(&path, &p, FillRule::Winding, self.transform, None);
        }
    }

    /// Into its texture (made at the page's size), whole.
    pub unsafe fn upload(&mut self, gl: &glow::Context) {
        unsafe { self.upload_rows(gl, 0, self.px.height()) }
    }

    /// Rows y0..y1 of the page (top down) into the texture.
    pub unsafe fn upload_rows(&mut self, gl: &glow::Context, y0: u32, y1: u32) {
        unsafe {
            let (w, h) = (self.px.width(), self.px.height());
            let whole = self.tex.is_none() || self.tex_size != (w, h);
            if whole {
                if let Some(t) = self.tex.take() {
                    gl.delete_texture(t);
                }
                let t = super::gl::texture(gl, w as i32, h as i32, glow::RGBA8, glow::RGBA, glow::UNSIGNED_BYTE, super::gl::Tex { mip: self.mip, ..Default::default() });
                if self.mip {
                    gl.tex_parameter_i32(glow::TEXTURE_2D, glow::TEXTURE_MAX_ANISOTROPY_EXT, 16);
                    let _ = gl.get_error();
                }
                self.tex = Some(t);
                self.tex_size = (w, h);
            }
            let (y0, y1) = if whole { (0, h) } else { (y0.min(h), y1.min(h)) };
            if y1 <= y0 {
                return;
            }
            // bottom row first (the shaders' v runs up)
            let row = (w * 4) as usize;
            let data = self.px.data();
            let mut flipped = Vec::with_capacity(row * (y1 - y0) as usize);
            for y in (y0..y1).rev() {
                flipped.extend_from_slice(&data[y as usize * row..(y as usize + 1) * row]);
            }
            gl.bind_texture(glow::TEXTURE_2D, self.tex);
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 1);
            gl.tex_sub_image_2d(
                glow::TEXTURE_2D,
                0,
                0,
                (h - y1) as i32,
                w as i32,
                (y1 - y0) as i32,
                glow::RGBA,
                glow::UNSIGNED_BYTE,
                glow::PixelUnpackData::Slice(Some(&flipped)),
            );
            gl.pixel_store_i32(glow::UNPACK_ALIGNMENT, 4);
            if self.mip {
                gl.generate_mipmap(glow::TEXTURE_2D);
            }
            self.empty = false;
        }
    }

    /// Video memory held, bytes.
    pub fn held(&self) -> u64 {
        if self.tex.is_some() { self.tex_size.0 as u64 * self.tex_size.1 as u64 * 4 * if self.mip { 4 } else { 3 } / 3 } else { 0 }
    }

    pub unsafe fn let_go(&mut self, gl: &glow::Context) {
        if let Some(t) = self.tex.take() {
            unsafe { gl.delete_texture(t) };
        }
        self.tex_size = (0, 0);
    }
}
