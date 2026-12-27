// SPDX-License-Identifier: GPL-3.0-or-later
// silk.glsl: the spectrum as a sheet of silk. Its front edge is the sound
// now (measured, in the plane of the screen); behind it the last seconds
// recede, lit like cloth.
//   PASS_SHEET  the cloth (a grid displaced by the history texture)
//   PASS_EDGE   the bright front edge, or the caps ("ghost")
//   PASS_FRONT  the light falling from the edge to the floor, and its mirror

#ifdef VERTEX
uniform mat4 u_vp;
uniform sampler2D u_hist;   // bands x rows, one row per 1/60 s: the level 0..1 (g, b: it smoothed, unused)
uniform sampler2D u_now;    // bands x 1: the level now
uniform vec2 u_histSize;
uniform float u_head;       // row of now (fractional)
uniform float u_anchor;     // the newest row a line of the mesh lies on
uniform float u_step;       // rows from one line of the mesh to the next
uniform float u_len;        // rows from the front edge to the far one
uniform float u_depth;      // world length of the sheet
uniform float u_height;
uniform float u_style;      // 0 curve, 1 fine bars
uniform vec2 u_grid;        // columns, rows of the mesh

// A row of cloth at x (0..1 across the bands): cubic across the bands.
vec3 across(sampler2D t, float x, float v) {
  float n = u_histSize.x;
  float st = x * n - 0.5;
  float i = floor(st);
  float f = st - i;
  float f2 = f * f, f3 = f2 * f;
  float w0 = (1.0 - 3.0 * f + 3.0 * f2 - f3) / 6.0;
  float w1 = (4.0 - 6.0 * f2 + 3.0 * f3) / 6.0;
  float w3 = f3 / 6.0;
  float w2 = 1.0 - w0 - w1 - w3;
  float a = w0 + w1, b = w2 + w3;
  vec3 soft = a * texture(t, vec2((i - 0.5 + w1 / a) / n, v)).rgb + b * texture(t, vec2((i + 1.5 + w3 / b) / n, v)).rgb;
  if (u_style < 0.002) return soft;
  vec3 hard = texture(t, vec2((floor(clamp(x, 0.0, 0.9999) * n) + 0.5) / n, v)).rgb;
  return mix(soft, hard, u_style);
}
// The level at the front edge.
float level(float x) { return across(u_now, x, 0.5).r; }
// The level on line `row` of the mesh (0 the front edge). Every other line
// lies on one row of the history and stays on it while the cloth moves back,
// so nothing on the cloth changes height as it goes: every line keeps exactly
// the shape it was drawn with.
float line(float x, float row, float age) {
  if (row < 0.5) return level(x);
  vec3 h = across(u_hist, x, (u_anchor - (row - 1.0) * u_step + 0.5) / u_histSize.y);
  return h.r; // exactly as it was drawn, however far back
}
float ageOf(float row) { return row < 0.5 ? 0.0 : u_head - u_anchor + (row - 1.0) * u_step; }
#endif

#if defined(PASS_SHEET) && defined(VERTEX)
out vec3 v_p;
out vec3 v_dx;   // slopes along x and z
out vec4 v_s;    // x 0..1, age 0..1, level, rows of age

void main() {
  // Rows drawn from the far one forward, each a strip.
  float row = u_grid.y - 1.0 - float(gl_InstanceID) + (1.0 - float(gl_VertexID & 1));
  float x = float(gl_VertexID >> 1) / u_grid.x;
  float age = ageOf(row);
  float a = age / u_len;
  float h = line(x, row, age);
  float ex = 0.5 / u_histSize.x;
  float hx = (line(min(x + ex, 1.0), row, age) - line(max(x - ex, 0.0), row, age)) / (2.0 * ex * 2.0);
  // The slope along it is taken over a tenth of a second, so the light on it is calm too.
  float r0 = max(row - ceil(2.0 / u_step), 0.0), r1 = row + ceil(2.0 / u_step);
  float a0 = ageOf(r0), a1 = ageOf(r1);
  float hz = (line(x, r1, a1) - line(x, r0, a0)) / ((a1 - a0) / u_len * u_depth);
  float sink = 1.0 - 0.35 * a;
  v_p = vec3(x * 2.0 - 1.0, h * u_height * sink, -a * u_depth);
  v_dx = vec3(hx * u_height * (1.0 - u_style), hz * u_height, 0.0);
  v_s = vec4(x, a, h, age);
  gl_Position = u_vp * vec4(v_p, 1.0);
}
#endif

#if defined(PASS_SHEET) && defined(FRAGMENT)
in vec3 v_p;
in vec3 v_dx;
in vec4 v_s;
uniform vec3 u_eye;
uniform float u_born;   // seconds: cloth time at the front edge
uniform float u_bands;
uniform float u_style2;
uniform float u_light;  // breathes with the music

float hash(vec2 p) { return rnd2(ivec2(floor(p + 0.5))); }
// Value noise with its slopes.
vec3 noised(vec2 p) {
  vec2 i = floor(p), f = fract(p);
  vec2 u = f * f * (3.0 - 2.0 * f), du = 6.0 * f * (1.0 - f);
  float a = hash(i), b = hash(i + vec2(1, 0)), c = hash(i + vec2(0, 1)), d = hash(i + vec2(1, 1));
  return vec3(a + (b - a) * u.x + (c - a) * u.y + (a - b - c + d) * u.x * u.y,
              du * (vec2(b - a, c - a) + (a - b - c + d) * u.yx));
}

void main() {
  float c = fract(v_s.x * u_bands) * 2.0 - 1.0;
  float gap = u_style2 * 0.30;
  if (abs(c) > 1.0 - gap && u_style2 > 0.02) discard;
  vec2 slope = v_dx.xy;
  // The weave: fine creases that travel with the cloth.
  vec2 q = vec2(v_s.x * 26.0, (u_born - v_s.w / 60.0) * 5.0);
  vec3 n1 = noised(q + vec2(0.0, 0.6 * sin(v_s.x * 9.0)));
  vec3 n2 = noised(q * vec2(2.3, 1.7) + 17.0);
  float soft = 0.06 + 0.30 * v_s.z;
  slope.x += (n1.y * 0.55 + n2.y * 0.35) * soft * (1.0 - u_style2);
  slope.y += (n1.z * 0.20 + n2.z * 0.12) * soft;
  // A ribbon (fine bars) has a round back.
  slope.x += u_style2 * c * 1.6;
  vec3 N = normalize(vec3(-slope.x, 1.0, slope.y));
  vec3 V = normalize(u_eye - v_p);
  // Seen from below, the cloth is in its own shadow.
  float under = dot(N, V);
  if (under < 0.0) N = normalize(N - 1.02 * under * V);
  under = smoothstep(0.02, -0.10, under);
  vec3 T = normalize(vec3(1.0, slope.x, 0.0));
  vec3 B = normalize(vec3(0.0, slope.y, -1.0));
  float nv = max(dot(N, V), 0.0);

  vec3 col = vec3(0.0);
  // Two lamps: a warm one behind, over the far left; a soft ivory one near, right.
  for (int i = 0; i < 2; i++) {
    vec3 L = i == 0 ? normalize(vec3(-0.75, 0.85, -0.85)) : normalize(vec3(0.9, 0.75, 0.55));
    vec3 tint = i == 0 ? hue(vec3(1.0, 0.86, 0.70)) : vec3(0.86, 0.92, 1.0);
    float power = i == 0 ? 1.25 : 0.40;
    vec3 H = normalize(L + V);
    float nl = dot(N, L);
    float wrap = clamp(nl * 0.75 + 0.25, 0.0, 1.0);
    float th = dot(T, H), bh = dot(B, H);
    float s1 = pow(sqrt(max(0.0, 1.0 - th * th)), 60.0) * smoothstep(-0.15, 0.5, nl);
    float s2 = pow(sqrt(max(0.0, 1.0 - bh * bh)), 90.0) * smoothstep(0.0, 0.5, nl);
    col += tint * power * (vec3(0.0055, 0.0045, 0.0040) * wrap * wrap + 0.075 * s1 * s1 * s1 + 0.95 * s2 * s1);
  }
  // Light through the edge of the cloth, and glow where the sound is loud.
  float rim = pow(1.0 - nv, 5.0);
  col += hue(vec3(1.0, 0.72, 0.44)) * rim * 0.34 * smoothstep(0.15, 0.9, length(slope));
  col *= 1.0 - 0.97 * under;
  float hot = smoothstep(0.40, 1.0, v_s.z);
  col += hue(mix(vec3(1.0, 0.30, 0.06), vec3(1.0, 0.64, 0.26), hot)) * hot * (0.10 + 0.55 * hot);
  col *= mix(1.0, 0.55 + 0.45 * (1.0 - c * c), u_style2);
  col *= 0.10 + 0.90 * smoothstep(0.0, 0.10, v_s.z); // silence lies flat and dark
  // It recedes into the dark.
  float far = 1.0 - v_s.y;
  far = max(far, 0.0);
  float fade = far * far * (0.35 + 0.65 * far);
  float side = smoothstep(0.0, 0.02, v_s.x) * smoothstep(1.0, 0.98, v_s.x);
  col *= fade * u_light * mix(0.25, 1.0, side);
  o_color = vec4(col, 1.0);
}
#endif

#if defined(PASS_EDGE)
#ifdef VERTEX
uniform sampler2D u_caps;
uniform float u_useCaps;
uniform vec2 u_res;
uniform float u_width;  // pixels
out float v_c;
out float v_x;
out float v_h;

vec2 at(float x) {
  float h = u_useCaps > 0.5 ? texture(u_caps, vec2(x, 0.5)).r : level(x);
  vec4 c = u_vp * vec4(x * 2.0 - 1.0, h * u_height, 0.0, 1.0);
  return c.xy / c.w * 0.5 * u_res;
}
void main() {
  float x = float(gl_VertexID >> 1) / u_grid.x;
  float e = 1.0 / u_grid.x;
  vec2 p = at(x);
  vec2 d = at(min(x + e, 1.0)) - at(max(x - e, 0.0));
  vec2 n = normalize(vec2(-d.y, d.x));
  v_c = (gl_VertexID & 1) == 0 ? -1.0 : 1.0;
  v_x = x;
  v_h = u_useCaps > 0.5 ? 0.0 : level(x);
  p += n * v_c * u_width;
  gl_Position = vec4(p / (0.5 * u_res), 0.0, 1.0);
}
#else
in float v_c;
in float v_x;
in float v_h;
uniform vec3 u_tint;
void main() {
  float s = smoothstep(0.0, 0.015, v_x) * smoothstep(1.0, 0.985, v_x);
  float core = exp(-v_c * v_c * 5.0);
  o_color = vec4(hue(u_tint) * core * s * (0.30 + 1.5 * v_h), 0.0);
}
#endif
#endif

#if defined(PASS_FRONT)
#ifdef VERTEX
uniform float u_floorY; // how far the mirror reaches down, world units
out vec2 v_xy;          // x 0..1, height in world units
flat out float v_dummy;
out float v_top;
void main() {
  float x = float(gl_VertexID >> 1) / u_grid.x;
  float h = level(x) * u_height;
  bool up = (gl_VertexID & 1) == 0;
  // Two sheets in one: from the floor to the edge, and its mirror below.
  float y = u_floorY > 0.0 ? (up ? 0.0 : -u_floorY) : (up ? h : 0.0);
  if (u_style > 0.5 && u_floorY <= 0.0 && up) y = h;
  v_xy = vec2(x, y);
  v_top = h;
  v_dummy = 0.0;
  gl_Position = u_vp * vec4(x * 2.0 - 1.0, y, 0.0, 1.0);
}
#else
in vec2 v_xy;
in float v_top;
flat in float v_dummy;
uniform sampler2D u_now;
uniform float u_height;
uniform float u_style;
uniform float u_floorY;
uniform float u_gain;
uniform float u_bands;
uniform float u_aspectBar; // world width of a band / its rounding
void main() {
  float x = v_xy.x;
  float y = v_xy.y;
  float top = v_top;
  float k = 1.0;
  if (u_floorY > 0.0) {
    y = -y * 1.25;
    k = exp(-y * 11.0) * 0.9 * smoothstep(u_floorY * 1.25, 0.0, y);
  }
  float c = fract(x * u_bands) * 2.0 - 1.0;
  float bar = 1.0;
  if (u_style > 0.01) {
    float hard = texture(u_now, vec2((floor(clamp(x, 0.0, 0.9999) * u_bands) + 0.5) / u_bands, 0.5)).r * u_height;
    top = mix(top, hard, u_style);
    float halfw = 1.0 / u_bands;             // world half width of a band
    float w = halfw * 0.66;
    // A round-topped bar.
    vec2 q = vec2(abs(c) * halfw, y - (top - w));
    float d = q.y > 0.0 ? length(q) - w : q.x - w;
    float aa = fwidth(c) * halfw;
    bar = mix(1.0, clamp(0.5 - d / max(aa, 1e-4), 0.0, 1.0), u_style);
  }
  if (y > top + 1e-4 || bar < 0.02) discard;
  float rel = y / max(top, 1e-3);
  float drop = (top - y) / u_height;
  float hot = clamp(top / u_height, 0.0, 1.0);
  // Drapery: the cloth hangs in folds that shift as the edge above them moves.
  float s = x * u_bands * 0.62 + 1.3 * sin(x * 23.0) + 0.8 * sin(x * 61.0 + 2.0);
  float open = s + hot * 1.8 + 0.5 * sin(x * 37.0) * drop;
  float ridge = pow(0.5 + 0.5 * cos(open * 3.1416), 7.0);
  float broad = pow(0.5 + 0.5 * cos(open * 3.1416 * 0.37 + 1.1), 3.0);
  vec3 cloth = mix(hue(vec3(1.0, 0.80, 0.56)), vec3(0.90, 0.93, 1.0), 0.35 * broad) * (0.20 * ridge * (0.25 + 0.75 * broad) + 0.012 * broad) * exp(-drop * 3.4);
  vec3 glow = hue(mix(vec3(1.0, 0.34, 0.08), vec3(1.0, 0.66, 0.30), hot)) * (0.20 * exp(-drop * 17.0) + 0.012 * exp(-drop * 4.0));
  vec3 soft = (cloth + glow) * (0.10 + hot);
  // Fine bars: rods of light.
  vec3 tint = hue(mix(vec3(1.0, 0.26, 0.05), vec3(1.0, 0.70, 0.36), clamp(hot * 1.2 - 0.25 + rel * 0.45, 0.0, 1.0)));
  vec3 rod = tint * (0.016 + 0.16 * rel * rel * rel + 1.5 * exp(-drop * 15.0)) * (0.2 + hot) * (0.45 + 0.55 * sqrt(max(0.0, 1.0 - c * c)));
  float side = smoothstep(0.0, 0.015, x) * smoothstep(1.0, 0.985, x);
  vec3 col = mix(soft, rod, u_style) * k * bar * side * u_gain;
  o_color = vec4(col, u_floorY > 0.0 ? 0.0 : 1.0);
}
#endif
#endif
