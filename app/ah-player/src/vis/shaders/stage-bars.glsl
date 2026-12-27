// SPDX-License-Identifier: GPL-3.0-or-later
// stage-bars.glsl (after stage.glsl): the field of bars, and their caps. Each
// is a box of which the eye sees at most the top, the front and one side.
#ifdef VERTEX
uniform mat4 u_vp;
uniform sampler2D u_cells; // columns x rows: the bar's height, its cap's
uniform vec2 u_grid;       // columns, rows
uniform vec2 u_span;       // world size of a cell
uniform float u_front;     // z of the front of the first row
uniform float u_high;      // world height of 1
uniform float u_inner;     // x of the speakers
uniform float u_cap;       // 1: the caps
uniform vec3 u_eye;
uniform float u_low, u_share, u_depth; // the first u_low rows (the bass) take u_share of the depth u_depth
out vec2 v_f;              // place on the face, world units from its middle
flat out vec2 v_half;      // the face's half size
flat out int v_face;       // 0 top, 1 front, 2 side
flat out vec4 v_s;         // height, 0 bass .. 1 treble, inside the speakers, the cap's height
out float v_up;            // height above the floor
float back(float r) { return r < u_low ? r / u_low * u_share : u_share + (r - u_low) / max(u_grid.y - u_low, 1.0) * (1.0 - u_share); }
void main() {
  int col = gl_InstanceID % int(u_grid.x), row = gl_InstanceID / int(u_grid.x);
  vec2 cell = texelFetch(u_cells, ivec2(col, row), 0).rg;
  float x = (float(col) - 0.5 * (u_grid.x - 1.0)) * u_span.x;
  float r = float(row);
  float z = u_low < u_grid.y ? u_front - back(r + 0.5) * u_depth : u_front - (r + 0.5) * u_span.y;
  float deep = u_low < u_grid.y ? (back(r + 1.0) - back(r)) * u_depth : u_span.y;
  vec2 half2 = vec2(min(u_span.x * 0.36, 0.06), min(deep * 0.30, 0.06));
  float lo = 0.0, hi = max(cell.x * u_high, 0.004);
  if (u_cap > 0.5) {
    lo = cell.y * u_high + 0.014 * smoothstep(0.0, 0.06, cell.y - cell.x);
    hi = lo + 0.007;
    lo = max(lo, 0.004);
  }
  int face = gl_VertexID / 6, k = gl_VertexID % 6;
  vec2 q = vec2(k == 1 || k == 2 || k == 4 ? 1.0 : -1.0, k == 2 || k == 4 || k == 5 ? 1.0 : -1.0);
  float my = 0.5 * (lo + hi), hy = 0.5 * (hi - lo);
  float side = u_eye.x > x ? 1.0 : -1.0;
  vec3 p = vec3(x, my, z);
  if (face == 0) { p += vec3(q.x * half2.x, hy, -q.y * half2.y); v_half = half2; }
  else if (face == 1) { p += vec3(q.x * half2.x, q.y * hy, half2.y); v_half = vec2(half2.x, hy); }
  else { p += vec3(side * half2.x, q.y * hy, -q.x * half2.y); v_half = vec2(half2.y, hy); }
  v_f = q * v_half;
  v_face = face;
  v_up = p.y;
  v_s = vec4(cell.x, u_low < u_grid.y ? back(r + 0.5) : (r + 0.5) / u_grid.y, abs(x) <= u_inner ? 1.0 : 0.0, cell.y);
  gl_Position = u_vp * vec4(p, 1.0);
  if (u_cap > 0.5 && cell.y < 0.012) gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
}
#else
in vec2 v_f;
flat in vec2 v_half;
flat in int v_face;
flat in vec4 v_s;
in float v_up;
uniform float u_high, u_cap;
void main() {
  float h = v_s.x;
  float lit = smoothstep(0.0, 0.9, h);
  vec3 tint = mix(stageTint(v_s.y), hue(vec3(1.0, 0.56, 0.14)), 0.5);
  vec2 e = (v_half - abs(v_f));
  float edge = exp(-min(e.x, e.y) / max(0.0035, fwidth(v_f.x)));
  vec3 c;
  if (v_face == 0 || u_cap > 0.5) {
    // The top: a dark slab on the floor in silence, gold as it rises.
    float rest = v_s.z * (0.010 + 0.030 * edge);
    c = tint * (rest + smoothstep(0.01, 0.10, h) * (0.07 + 1.9 * lit * lit + 0.35 * edge * (0.3 + lit)));
    c = mix(c, hue(vec3(1.0, 0.80, 0.50)) * (0.4 + 2.2 * lit), 0.5 * smoothstep(0.35, 0.95, h));
    // A cap: a thin plate of gold, which near the floor melts into the slab.
    vec3 gold = mix(tint, hue(vec3(1.0, 0.60, 0.18)), 0.6) * (v_face == 0 ? 0.28 + 0.5 * edge : 0.95);
    if (u_cap > 0.5) c = mix(c, max(c * 0.6, gold), smoothstep(0.02, 0.09, v_s.w));
  } else {
    float drop = max(h * u_high - v_up, 0.0); // (an edge-on face may be sampled past its end)
    float face = v_face == 1 ? 1.0 : 0.45;
    c = tint * face * smoothstep(0.01, 0.10, h) * ((0.10 + 0.75 * lit) * exp(-drop * 6.0) + 0.015 + (0.15 + 0.9 * lit) * exp(-drop * 70.0));
  }
  o_color = vec4(c, 1.0);
}
#endif
