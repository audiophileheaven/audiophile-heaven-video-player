// SPDX-License-Identifier: GPL-3.0-or-later
// common.glsl: helpers shared by every Audiophile Heaven visualizer shader.
// Each visualizer is compiled as:
//   #version 300 es / #define VERTEX or FRAGMENT / [#define PASS_<name>]
//   [#define CUSTOM_VERTEX] / this file / the visualizer's own file.
// The same sources run in a browser (WebGL2), on a phone (GLES 3) and on the
// desktop (a GLSL 330 prelude in place of the first line). Colours are composed
// in linear light and written as dithered sRGB.

// Both stages the same, or a GLES driver refuses to link what they share.
precision highp float;
precision highp int;
precision highp sampler2D;

// The colour choice. Gold is the picture as drawn; another palette moves a gold
// (red the largest) to the same place on its own ramp: copper (green 0.20 of
// red) is its low, amber (0.56) its middle, candlelight (0.83) its high, and
// beyond that towards white; brightness kept. u_palette 0..1: how far (a change
// of colour glides over about half a second).
uniform float u_palette;
uniform vec3 u_palLow, u_palMid, u_palHigh;
vec3 hue(vec3 c) {
  if (u_palette < 0.001) return c;
  float r = max(c.r, 1e-6), g = c.g / r;
  float t = g < 0.56 ? 0.5 * (g - 0.20) / 0.36 : 0.5 + 0.5 * (g - 0.56) / 0.27;
  vec3 p = t < 0.5 ? mix(u_palLow, u_palMid, clamp(2.0 * t, 0.0, 1.0)) : mix(u_palMid, u_palHigh, min(2.0 * t - 1.0, 1.0));
  return mix(c, mix(p, vec3(1.0), clamp((t - 1.0) * 1.2, 0.0, 0.6)) * r, u_palette);
}

// Random numbers from whole numbers, the same on every graphics chip. (The
// usual fract(sin(...)) is not: rounding differs from one pixel to the next.)
// The two factors are from Chris Wellons' hash-prospector (public domain).
highp uint ahMix(highp uint n) {
  n = (n ^ (n >> 16u)) * 0x7feb352du;
  n = (n ^ (n >> 15u)) * 0x846ca68bu;
  return n ^ (n >> 16u);
}
highp float rnd1(highp int i) { return float(ahMix(uint(i) * 747796405u + 2891336453u) >> 8u) / 16777216.0; }
highp float rnd2(highp ivec2 p) { return float(ahMix(uint(p.x) * 1597334677u ^ ahMix(uint(p.y) + 3812015801u)) >> 8u) / 16777216.0; }

#ifdef VERTEX
#ifndef CUSTOM_VERTEX
out vec2 v_uv;
void main() {
  // One triangle covering the viewport.
  vec2 p = vec2(float((gl_VertexID << 1) & 2), float(gl_VertexID & 2));
  v_uv = p;
  gl_Position = vec4(p * 2.0 - 1.0, 0.0, 1.0);
}
#endif
#endif

#ifdef FRAGMENT
#ifndef CUSTOM_VERTEX
in vec2 v_uv;
#endif
out vec4 o_color;

const float PI = 3.14159265358979;

// The website's palette (sRGB).
const vec3 C_INK = vec3(0.9490, 0.9529, 0.9608);    // #f2f3f5
const vec3 C_MUTED = vec3(0.5412, 0.5686, 0.6118);  // #8a919c
const vec3 C_GOLD = vec3(0.8314, 0.6941, 0.5137);   // #d4b183 gold ink
const vec3 C_STAR = vec3(1.0000, 0.8314, 0.4784);   // #ffd47a gold star
const vec3 C_BRONZE = vec3(0.7216, 0.5804, 0.4078); // #b89468
const vec3 C_WARN = vec3(0.8784, 0.6431, 0.2902);   // #e0a44a (warnings: overs)

vec3 lin(vec3 c) {
  return mix(c / 12.92, pow((c + 0.055) / 1.055, vec3(2.4)), step(0.04045, c));
}

vec3 srgb(vec3 c) {
  c = max(c, 0.0);
  return mix(c * 12.92, 1.055 * pow(c, vec3(1.0 / 2.4)) - 0.055, step(0.0031308, c));
}

// Interleaved gradient noise (Jimenez 2014): dither that hides 8-bit banding.
float ign(vec2 p) {
  return fract(52.9829189 * fract(dot(p, vec2(0.06711056, 0.00583715))));
}

// Coverage of a signed distance given in pixels (negative inside): one-pixel
// anti-aliased edge at any size.
float cover(float dpx) {
  return clamp(0.5 - dpx, 0.0, 1.0);
}

float sdRoundBox(vec2 p, vec2 halfSize, float r) {
  vec2 q = abs(p) - halfSize + r;
  return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0) - r;
}

float sdSegment(vec2 p, vec2 a, vec2 b) {
  vec2 pa = p - a, ba = b - a;
  float h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
  return length(pa - ba * h);
}

// Segment whose radius goes from ra at a to rb at b.
float sdTaper(vec2 p, vec2 a, vec2 b, float ra, float rb) {
  vec2 pa = p - a, ba = b - a;
  float h = clamp(dot(pa, ba) / dot(ba, ba), 0.0, 1.0);
  return length(pa - ba * h) - mix(ra, rb, h);
}

// Linear colour to the screen: sRGB, dithered, times the crossfade strength.
vec4 finish(vec3 linear, float fade) {
  vec3 c = srgb(linear);
  c += (ign(gl_FragCoord.xy) - 0.5) / 255.0;
  return vec4(max(c, 0.0) * fade, 1.0);
}

// (Oklab: Björn Ottosson, https://bottosson.github.io/posts/oklab, public domain)
vec3 oklabToLinear(vec3 c) {
  float l_ = c.x + 0.3963377774 * c.y + 0.2158037573 * c.z;
  float m_ = c.x - 0.1055613458 * c.y - 0.0638541728 * c.z;
  float s_ = c.x - 0.0894841775 * c.y - 1.2914855480 * c.z;
  float l = l_ * l_ * l_, m = m_ * m_ * m_, s = s_ * s_ * s_;
  return vec3(
    4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
    -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
    -0.0041960863 * l - 0.7034186147 * m + 1.7076147010 * s);
}

// Ember: black -> ember -> copper -> gold star -> warm white, interpolated in
// OKLab; lightness rises steadily with t. Returns linear RGB.
vec3 emberMap(float t) {
  t = clamp(t, 0.0, 1.0);
  const vec3 k0 = vec3(0.0, 0.0, 0.0);
  const vec3 k1 = vec3(0.1871, 0.0443, 0.0282); // #260804
  const vec3 k2 = vec3(0.3900, 0.1036, 0.0714); // #7a220c
  const vec3 k3 = vec3(0.6223, 0.0873, 0.1132); // #c86a24
  const vec3 k4 = vec3(0.8886, 0.0115, 0.1184); // #ffd47a
  const vec3 k5 = vec3(0.9764, 0.0039, 0.0205); // #fff6e8
  vec3 c;
  if (t < 0.20) c = mix(k0, k1, t / 0.20);
  else if (t < 0.42) c = mix(k1, k2, (t - 0.20) / 0.22);
  else if (t < 0.64) c = mix(k2, k3, (t - 0.42) / 0.22);
  else if (t < 0.84) c = mix(k3, k4, (t - 0.64) / 0.20);
  else c = mix(k4, k5, (t - 0.84) / 0.16);
  return max(oklabToLinear(c), 0.0);
}
#endif
