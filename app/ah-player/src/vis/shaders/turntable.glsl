// SPDX-License-Identifier: GPL-3.0-or-later
// turntable.glsl: a record being played. World: the record lies at y = 0,
// radius 1, centred; x right, z towards us.
//   PASS_BAKE  the song's loudness -> the record's groove, unrolled (angle x radius)
//   PASS_DISC  the record: lacquer, groove, label, the light at the needle
//   PASS_MESH  everything solid: plinth, platter, arm

const float R_IN = 0.40, R_OUT = 0.965;  // the groove: where the song ends and starts
const float R_LABEL = 0.335;

#if defined(PASS_BAKE) && defined(FRAGMENT)
uniform sampler2D u_curve;  // r left, g right; start to end
uniform vec2 u_size;
uniform float u_turns;      // how often the record goes round during the song
// r: how wide the groove swings here; g: its slant (glints); b: how the cutting varies.
void main() {
  float u = fract(-v_uv.x);
  float pitch = (R_OUT - R_IN) / u_turns;
  float rowsPerTurn = pitch / ((1.0 - R_LABEL) / u_size.y);
  float seen = smoothstep(2.5, 6.0, rowsPerTurn);
  float val = 0.0, slant = 0.0;
  for (int k = 0; k < 4; k++) {
    float r = mix(R_LABEL, 1.0, v_uv.y + (float(k) - 1.5) / (4.0 * u_size.y));
    float x = (R_OUT - r) / pitch;
    float n = floor(x - u + 0.5);
    float across = x - u - n;              // over the groove: inner wall positive
    float t = (n + u) / u_turns;
    vec2 lr = texture(u_curve, vec2(t, 0.5)).rg;
    float lv = across > 0.0 ? lr.r : lr.g; // the left channel is cut in the inner wall
    float hw = 0.10 + 0.36 * lv;
    float wall = smoothstep(hw + 0.08, hw - 0.08, abs(across));
    float inside = step(0.0, t) * step(t, 1.0);
    val += 0.25 * lv * mix(1.0, wall * 1.25, seen) * inside;
    float a = u * 900.0;
    float lane = floor(x * max(1.0, floor(rowsPerTurn / 2.0)));
    int i = int(floor(a));
    float f = fract(a);
    slant += 0.25 * mix(rnd2(ivec2(i, int(lane))), rnd2(ivec2((i + 1) % 900, int(lane))), f * f * (3.0 - 2.0 * f));
  }
  float rr = v_uv.y * 560.0, r2 = v_uv.y * 170.0;
  float line = 0.45 * mix(rnd1(int(floor(rr))), rnd1(int(floor(rr)) + 1), fract(rr)) + 0.55 * smoothstep(0.15, 0.85, rnd1(int(floor(r2)) + 7000));
  o_color = vec4(val, slant, line, 1.0);
}
#endif

#if defined(PASS_DISC) || defined(PASS_MESH)
uniform mat4 u_vp;
#ifdef VERTEX
layout(location = 0) in vec3 a_pos;
layout(location = 1) in vec3 a_nor;
layout(location = 2) in float a_mat;
uniform mat4 u_model;
uniform float u_flip;  // -1: the mirror image in the record
out vec3 v_p;
out vec3 v_n;
flat out float v_m;
void main() {
  vec4 w = u_model * vec4(a_pos, 1.0);
  v_p = w.xyz;
  v_n = mat3(u_model) * a_nor;
  v_m = a_mat;
  gl_Position = u_vp * vec4(w.x, w.y * u_flip, w.z, 1.0);
}
#else
in vec3 v_p;
in vec3 v_n;
flat in float v_m;

uniform vec4 u_s0, u_s1, u_s2, u_s3, u_s4;  // the arm's shadow on the record: x, z, width, softness
uniform vec2 u_needle;  // where the needle stands, x z
uniform vec2 u_now;     // how loud it is now, left and right
uniform float u_light;  // the light at the needle

float shadowPart(vec2 p, vec4 a, vec4 b) {
  vec2 pa = p - a.xy, ba = b.xy - a.xy;
  float h = clamp(dot(pa, ba) / max(dot(ba, ba), 1e-6), 0.0, 1.0);
  vec2 ws = mix(a.zw, b.zw, h);
  return smoothstep(-ws.y, ws.y, length(pa - ba * h) - ws.x);
}
// The lamp's light left by the arm, on the plane of the record.
float armShadow(vec2 p) {
  float s = min(shadowPart(p, u_s0, u_s1), shadowPart(p, u_s1, u_s2));
  return min(s, min(shadowPart(p, u_s2, u_s3), shadowPart(p, u_s3, u_s4)));
}
#endif
#endif

#if defined(PASS_DISC) && defined(FRAGMENT)
uniform sampler2D u_groove, u_label, u_trail;
uniform float u_phi;    // how far the record has turned
uniform float u_rn;     // the needle's distance from the centre
uniform float u_sheen;
uniform float u_cut;    // 1 once the song's groove is cut
uniform float u_blank;  // 1 while there is no song

// A groove shines where it runs across the light: the two wedges of sheen of
// every record. The wider it swings, the wider it catches the lamp.
float wedge(vec3 toLight, vec3 V, vec3 T, float slant, float w) {
  return exp(-sq((dot(normalize(toLight + V), T) + slant) / w));
}

void main() {
  vec2 p = v_p.xz;
  float r = length(p);
  vec2 rd = p / max(r, 1e-4), td = vec2(-rd.y, rd.x);
  float c = cos(u_phi), s = sin(u_phi);
  vec2 q = vec2(c * p.x + s * p.y, c * p.y - s * p.x);  // on the record
  vec3 V = normalize(u_eye - v_p);
  vec3 Lk = normalize(u_key - v_p), Ls = normalize(u_strip - v_p);
  // No record is quite flat: the sheen sways once a turn.
  vec3 N = normalize(vec3(0.011 * cos(u_phi + 0.6), 1.0, 0.011 * sin(u_phi + 0.6)));
  vec3 T = vec3(td.x, 0.0, td.y);
  T = normalize(T - N * dot(T, N));

  // The groove under this pixel.
  vec2 ddx = dFdx(p), ddy = dFdy(p);
  float k1 = 1.0 / (2.0 * PI * max(r, 0.05)), k2 = 1.0 / (1.0 - R_LABEL);
  vec2 uv = vec2(atan(q.y, q.x) / (2.0 * PI), (r - R_LABEL) * k2);
  vec4 g = textureGrad(u_groove, uv, vec2(dot(td, ddx) * k1, dot(rd, ddx) * k2), vec2(dot(td, ddy) * k1, dot(rd, ddy) * k2));
  float zone = smoothstep(R_IN - 0.004, R_IN + 0.004, r) * smoothstep(R_OUT + 0.004, R_OUT - 0.004, r);
  float loud = g.r * zone * u_cut;
  float slant = (g.g - 0.5) * loud;
  float line = 0.22 + 1.55 * g.b;
  float px = length(vec2(dot(rd, ddx), dot(rd, ddy)));

  float lampAt = u_lamp * 1.5 / (0.6 + 0.12 * dot(u_key - v_p, u_key - v_p));
  float shade = armShadow(p);

  // Sheen: a narrow dull wedge where it is quiet, a wide bright one where loud.
  float width = 0.030 + 0.155 * pow(loud, 1.2);
  float power = 0.09 + 1.35 * pow(loud, 1.4);
  float edges = mix(0.45, 1.0, zone);
  float key = wedge(Lk, V, T, slant * 0.20, width) * lampAt * shade;
  float rim = wedge(Ls, V, T, slant * 0.18, width * 0.8) * 0.42;
  // Played: gold. To come: the bare lacquer.
  float played = smoothstep(u_rn - 0.004, u_rn + 0.004, r) * zone * (1.0 - u_blank);
  vec3 tint = mix(vec3(0.53, 0.545, 0.565), vec3(1.20, 0.60, 0.14), played);
  vec3 col = vec3(0.0010);
  col += tint * (KEY * key * 1.25 + STRIP * rim) * power * line * edges * u_sheen;
  // Away from the lamp the played groove keeps a little of its warmth.
  col += GOLD * played * loud * line * 0.040 * (0.35 + 0.65 * u_lamp);
  col += vec3(0.44, 0.47, 0.52) * (1.0 - played) * loud * line * 0.006;

  // The lacquer itself: the room, mirrored.
  float fr = fresnel(0.045, dot(V, N));
  col += room(reflect(-V, N), 0.25) * fr * mix(0.9, 0.5, zone);

  // The light at the needle: the turn of groove just played, the left channel
  // inwards and the right outwards, as wide as it is loud.
  vec2 lr = texture(u_trail, vec2(uv.x, 0.5)).rg;
  float x = (r - u_rn) / 0.075;
  float v = mix(lr.r, lr.g, smoothstep(-0.04, 0.04, x));
  float e = abs(x) / max(v, 0.03);
  // Lit grooves, not a smear: the lines of the record show in it, its edge is sharp.
  float body = clamp(0.5 + (max(v, 0.03) - abs(x)) * 0.075 / px, 0.0, 1.0) * (0.22 + 0.78 * sq(1.0 - min(e, 1.0))) * (0.15 + 1.7 * g.b);
  float core = clamp(0.5 + (0.0030 - abs(r - u_rn)) / px, 0.0, 1.0) * 1.3;
  float trail = (body + core) * v;
  col += mix(vec3(1.0, 0.34, 0.07), vec3(1.0, 0.60, 0.20), v) * trail * u_light * 1.7;
  float dn = length(p - u_needle);
  float now = max(u_now.x, u_now.y);
  col += vec3(1.0, 0.62, 0.26) * now * u_light * (0.45 * loud * line * exp(-dn * dn * 60.0) + 1.2 * exp(-dn * dn * 3600.0));

  // The edge of the vinyl, the ring before the label.
  col += KEY * 0.05 * lampAt * exp(-sq((r - 0.985) / 0.006)) * (0.3 + 0.7 * wedge(Lk, V, T, 0.0, 0.5));
  if (r < R_LABEL + 0.02) {
    vec2 luv = vec2(q.x, -q.y) / (2.0 * R_LABEL) + 0.5;
    vec2 lx = vec2(c * ddx.x + s * ddx.y, -(c * ddx.y - s * ddx.x)) / (2.0 * R_LABEL);
    vec2 ly = vec2(c * ddy.x + s * ddy.y, -(c * ddy.y - s * ddy.x)) / (2.0 * R_LABEL);
    vec3 ink = textureGrad(u_label, luv, lx, ly).rgb;
    float lit = 0.20 + 0.85 * lampAt * shade * max(Lk.y, 0.0);
    vec3 H = normalize(Lk + V);
    vec3 lab = vec3(0.0014) + KEY * 0.016 * pow(max(H.y, 0.0), 24.0) * lampAt * shade;
    lab += lin(ink) * lit;
    col = mix(col, lab, smoothstep(R_LABEL + 0.75 * px, R_LABEL - 0.75 * px, r));
  }
  o_color = vec4(col, 1.0);
}
#endif

#if defined(PASS_MESH) && defined(FRAGMENT)
uniform float u_flip2;
uniform float u_dots;    // the strobe dots on the platter's rim
uniform sampler2D u_name;   // the song's name, engraved in the plinth
uniform vec4 u_nameAt;      // where: left, back, width, depth (0: nowhere)
// (the desktop app's own addition: another song's name fades in, 0..1)
uniform float u_nameFade;
void main() {
  vec3 eye = vec3(u_eye.x, u_eye.y * u_flip2, u_eye.z);
  if (u_flip2 < 0.0) {
    // The image is seen only in the record.
    vec2 at = mix(u_eye.xz, v_p.xz, u_eye.y / (u_eye.y + v_p.y));
    if (v_p.y < 0.0 || dot(at, at) > 0.97) discard;
  }
  vec3 V = normalize(eye - v_p);
  vec3 N = normalize(v_n);
  if (dot(N, V) < 0.0) N = -N;
  vec3 Lk = u_key - v_p;
  float lampAt = u_lamp * 1.5 / (0.6 + 0.12 * dot(Lk, Lk));
  Lk = normalize(Lk);
  float nl = max(dot(N, Lk), 0.0);
  vec3 R = reflect(-V, N);
  float nv = max(dot(N, V), 0.0);
  int m = int(v_m + 0.5);
  // Where the surface turns within a pixel its shine spreads, or it would break up.
  float bend = 0.9 * min(length(fwidth(N)), 0.8);
  float r = length(v_p.xz);
  vec3 col;
  // The needle's light on what stands near it.
  vec3 dn = v_p - vec3(u_needle.x, 0.03, u_needle.y);
  vec3 spill = GOLD * max(u_now.x, u_now.y) * u_light * exp(-dot(dn, dn) * 60.0);
  if (m == 0) {
    // The plinth: piano lacquer, with the lamp's pool and the platter's shade.
    float top = smoothstep(0.7, 0.99, N.y);
    float ao = mix(1.0, smoothstep(1.02, 1.42, r), top);
    float drop = smoothstep(0.96, 1.16, length(v_p.xz + Lk.xz / max(Lk.y, 0.2) * 0.15));
    float shade = mix(1.0, min(drop, armShadow(v_p.xz + Lk.xz / max(Lk.y, 0.2) * 0.16)), top);
    col = KEY * 0.0020 * lampAt * nl * ao * (0.15 + 0.85 * shade);
    col += room(R, 0.7) * fresnel(0.04, nv) * mix(3.5, 0.10 * ao, top);
    if (u_nameAt.z > 0.0 && top > 0.5) {
      vec2 at = (v_p.xz - u_nameAt.xy) / u_nameAt.zw;
      vec2 uv = vec2(at.x, 1.0 - at.y);
      vec2 px = fwidth(uv);
      if (at.x > 0.0 && at.x < 1.0 && at.y > 0.0 && at.y < 1.0) {
        vec4 t = texture(u_name, uv, -0.6) * u_nameFade;
        // Cut in: its upper left edge dark, its lower right one catching the lamp.
        float in2 = (texture(u_name, uv + vec2(-0.9, 0.9) * px, -0.6).a - texture(u_name, uv + vec2(0.9, -0.9) * px, -0.6).a) * u_nameFade;
        col = mix(col, lin(t.rgb / max(t.a, 0.01)) * (0.45 + 0.6 * lampAt * nl), t.a);
        col += vec3(0.16, 0.15, 0.13) * lampAt * max(in2, 0.0) * (1.0 - t.a);
      }
    }
  } else if (m == 1) {
    // Turned aluminium.
    col = vec3(0.78, 0.79, 0.81) * (roomMetal(R, 0.22 + bend) + 0.05 * KEY * lampAt * nl);
  } else if (m == 2) {
    // The arm: satin chrome (a mirror this thin would break up into dots).
    col = vec3(0.90, 0.91, 0.93) * (roomMetal(R, 0.42 + bend) * 1.25 + 0.06 * KEY * lampAt * nl) + spill * 0.5;
  } else if (m == 3) {
    col = vec3(0.0095) * (0.25 + 1.6 * KEY * lampAt * nl) + roomMetal(R, 0.45 + bend) * fresnel(0.09, nv) + spill * 0.10;
  } else if (m == 4) {
    col = vec3(0.50, 0.51, 0.53) * (roomMetal(R, 0.3 + bend) * 1.0 + 0.10 * KEY * lampAt * nl) + spill * 0.35;
  } else if (m == 5) {
    col = vec3(0.003) + room(R, 0.15) * fresnel(0.05, nv) * 1.4;
  } else {
    // The platter's rim: a dark band with bright dots, for seeing the speed.
    vec3 alu = vec3(0.78, 0.79, 0.81) * (roomMetal(R, 0.35 + bend) + 0.08 * KEY * lampAt * nl);
    float a = (atan(v_p.z, v_p.x) - u_dots) / (2.0 * PI) * 150.0;
    vec2 cell = vec2((fract(a) - 0.5) * 2.0 * PI * r / 150.0, v_p.y + 0.0955);
    float d = length(cell) - 0.0125;
    float w = max(fwidth(v_p.y), 1e-4);
    col = mix(vec3(0.002) + room(R, 0.5) * fresnel(0.05, nv), alu * 1.2 + vec3(0.050, 0.051, 0.053) * (0.4 + u_lamp), clamp(0.5 - d / w, 0.0, 1.0));
  }
  o_color = vec4(clamp(col, 0.0, 2.4), 1.0);
}
#endif
