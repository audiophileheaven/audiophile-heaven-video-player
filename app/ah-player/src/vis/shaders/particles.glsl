// SPDX-License-Identifier: GPL-3.0-or-later
// particles.glsl: sparks, motes and droplets. Each is a record (place, speed,
// birth, life); this works out where it is now.
//   PASS_SPARK  a glowing streak that cools from white gold to dark red
//   PASS_MOTE   a soft floating speck, fading in and out
//   PASS_DROP   a bead of black metal with warm reflections

#ifdef VERTEX
layout(location = 0) in vec4 a_p; // place, birth
layout(location = 1) in vec4 a_v; // speed, life
layout(location = 2) in vec4 a_m; // size, heat, seed, aux
uniform mat4 u_vp;
uniform vec2 u_res;      // target size, pixels
uniform float u_time;
uniform vec3 u_accel;    // gravity or lift
uniform float u_drag;    // 1/s
uniform float u_swirl;   // turbulence, world units
uniform float u_streak;  // seconds of motion drawn as a tail
uniform float u_minPx;   // a speck is never thinner than this
uniform vec2 u_focus;    // depth in focus (clip w), blur per unit of depth
out vec2 v_q;            // pixels from the head, along and across
flat out float v_len;    // tail, pixels
flat out float v_rad;    // radius, pixels
flat out vec4 v_s;       // age 0..1, heat, seed, aux
flat out float v_dim;    // brightness kept when the radius is clamped

vec3 place(float age) {
  age = max(age, 0.0);
  float k = max(u_drag, 0.01);
  float e = (1.0 - exp(-k * age)) / k;
  vec3 p = a_p.xyz + a_v.xyz * e + u_accel * (age - e) / k;
  float s = a_m.z * 43.0;
  float w = u_swirl * age / (age + 0.35);
  p += w * vec3(sin(age * 2.3 + s) + 0.5 * sin(age * 4.9 + s * 2.1),
                0.4 * sin(age * 3.1 + s * 1.7),
                cos(age * 2.0 + s * 1.3));
#ifdef PASS_DROP
  p.y = max(p.y, -0.2);
#endif
  return p;
}

void main() {
  float age = u_time - a_p.w;
  float life = a_v.w;
  v_s = vec4(age / max(life, 1e-3), a_m.y, a_m.z, a_m.w);
  gl_Position = vec4(2.0, 2.0, 2.0, 1.0);
  v_q = vec2(0.0); v_len = 0.0; v_rad = 1.0; v_dim = 0.0;
  if (age < 0.0 || age > life) return;
  vec4 c0 = u_vp * vec4(place(age), 1.0);
  vec4 c1 = u_vp * vec4(place(age - u_streak), 1.0);
  if (c0.w < 0.06 || c1.w < 0.06) return;
  vec2 h = c0.xy / c0.w * 0.5 * u_res;
  vec2 t = c1.xy / c1.w * 0.5 * u_res;
  vec2 d = t - h;
  float len = length(d);
  vec2 dir = len > 1e-3 ? d / len : vec2(1.0, 0.0);
  vec2 nrm = vec2(-dir.y, dir.x);
  // Size in pixels: u_vp's vertical scale turns world units into half-heights.
  float px = a_m.x * length(vec3(u_vp[0][1], u_vp[1][1], u_vp[2][1])) * 0.5 * u_res.y / c0.w;
  float blur = abs(c0.w - u_focus.x) * u_focus.y * u_res.y;
  float r = px + blur;
  v_rad = max(r, u_minPx);
  v_dim = (px / v_rad) * (px / v_rad);
  v_dim = mix(v_dim, sqrt(v_dim), step(blur, px)); // tiny but sharp: keep more light
  v_len = len;
  float ext = v_rad * 1.8;
  float along = (gl_VertexID & 1) == 0 ? -ext : len + ext;
  float across = (gl_VertexID & 2) == 0 ? -ext : ext;
  v_q = vec2(along, across);
  vec2 pos = h + dir * along + nrm * across;
  gl_Position = vec4(pos / (0.5 * u_res) * c0.w, c0.z, c0.w);
}
#endif

#ifdef FRAGMENT
in vec2 v_q;
flat in float v_len;
flat in float v_rad;
flat in vec4 v_s;
flat in float v_dim;
uniform float u_gain;
uniform float u_twinkle; // how strongly a mote flickers, 0..1

void main() {
  float a = v_s.x;
  float along = clamp(v_q.x, 0.0, v_len);
  float d = length(v_q - vec2(along, 0.0)) / v_rad;
  if (d > 1.8) discard;
#ifdef PASS_SPARK
  float tail = 1.0 - along / (v_len + 0.5 * v_rad + 1e-3);
  float body = exp(-d * d * 2.2) * tail * tail;
  float T = v_s.y * (1.0 - a) * (1.0 - 0.45 * a);
  // Cooling iron: white gold, orange, dark red.
  vec3 c = vec3(1.0, 0.16 + 0.62 * smoothstep(0.1, 0.9, T), 0.02 + 0.42 * smoothstep(0.45, 1.1, T));
  float flick = 0.8 + 0.2 * sin(a * 60.0 + v_s.z * 40.0);
  o_color = vec4(c * (body * v_dim * u_gain * flick * (6.0 * T * T + 0.25 * (1.0 - a))), 0.0);
#endif
#ifdef PASS_MOTE
  float body = exp(-d * d * 2.4);
  float life = smoothstep(0.0, 0.18, a) * (1.0 - smoothstep(0.45, 1.0, a));
  float twinkle = 1.0 - u_twinkle + u_twinkle * sin(a * 17.0 + v_s.z * 60.0);
  vec3 c = mix(vec3(1.0, 0.56, 0.20), vec3(1.0, 0.86, 0.62), clamp(v_s.w, 0.0, 1.0));
  o_color = vec4(c * (body * life * twinkle * v_dim * u_gain * v_s.y), 0.0);
#endif
#ifdef PASS_DROP
  float r2 = d * d;
  if (r2 > 1.0) discard;
  vec3 n = vec3(v_q / v_rad, sqrt(max(0.0, 1.0 - r2)));
  float top = smoothstep(0.35, 0.8, n.y);
  float rim = pow(1.0 - n.z, 3.0);
  vec3 c = vec3(1.0, 0.80, 0.55) * (top * 0.9 + rim * 0.35) + vec3(1.0, 0.97, 0.9) * 3.0 * smoothstep(0.93, 0.99, dot(n, normalize(vec3(-0.35, 0.6, 0.7))));
  float al = (1.0 - smoothstep(0.82, 1.0, sqrt(r2))) * (1.0 - smoothstep(0.85, 1.0, a));
  o_color = vec4(c * al * u_gain, al);
#endif
}
#endif
