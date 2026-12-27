// SPDX-License-Identifier: GPL-3.0-or-later
// room.glsl: the dark room the hi-fi objects stand in, shared by them all. One
// lamp at the left, a long dim strip of cool light behind at the right;
// polished things show both.
#ifdef FRAGMENT
uniform vec3 u_eye;    // where the picture is taken from
uniform vec3 u_key;    // the lamp
uniform vec3 u_strip;  // the strip light
uniform float u_lamp;  // the lamp's strength, about 1

const vec3 KEY = vec3(1.0, 0.95, 0.88);
const vec3 STRIP = vec3(0.93, 0.97, 1.0);
const vec3 GOLD = vec3(1.0, 0.66, 0.28);

float sq(float x) { return x * x; }

// A soft-edged box of light in direction a, seen in direction d.
float softbox(vec3 d, vec3 a, vec2 hs, float soft) {
  vec3 r = normalize(cross(vec3(0.0, 1.0, 0.0), a));
  vec3 u = cross(a, r);
  float k = dot(d, a);
  vec2 q = vec2(dot(d, r), dot(d, u)) / max(k, 0.02);
  float s = sdRoundBox(q, hs, min(hs.x, hs.y) * 0.5);
  return smoothstep(soft, -soft, s) * smoothstep(0.0, 0.15, k);
}

// What a polished surface sees in direction d; rough: 0 mirror, 1 satin.
vec3 room(vec3 d, float rough) {
  vec3 c = vec3(0.011, 0.012, 0.013) * (0.25 + 0.75 * smoothstep(-0.1, 0.9, d.y));
  c += KEY * u_lamp * 5.0 * softbox(d, normalize(u_key), vec2(0.42, 0.26), 0.04 + 0.45 * rough) / (1.0 + 2.0 * rough);
  c += STRIP * 2.2 * softbox(d, normalize(u_strip), vec2(0.95, 0.07), 0.03 + 0.25 * rough) / (1.0 + 2.5 * rough);
  return c;
}

// The same for metal, which needs something to mirror all round: a dim wall.
vec3 roomMetal(vec3 d, float rough) {
  vec3 c = room(d, rough);
  float wall = smoothstep(-0.25, 0.30, d.y) * smoothstep(1.02, 0.35, d.y);
  // Brighter towards the lamp, with a dark doorway or two: metal lives on contrast.
  float az = atan(d.x, -d.z);
  float turn = mix(0.5 + 0.5 * cos(az * 3.0 + 1.1), 0.5, min(rough, 1.0));
  c += vec3(0.25, 0.265, 0.285) * wall * turn * (0.45 + 0.55 * u_lamp);
  c += vec3(0.018, 0.018, 0.019) * u_lamp * smoothstep(-0.1, -0.9, d.y);
  return c;
}

float fresnel(float f0, float c) { return f0 + (1.0 - f0) * pow(1.0 - clamp(c, 0.0, 1.0), 5.0); }
#endif
