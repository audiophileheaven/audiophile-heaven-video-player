// SPDX-License-Identifier: GPL-3.0-or-later
// vu.glsl: the VU pair, drawn as an object. Coordinates: y from -1 to 1 up
// the view, x by the aspect. Two recessed dials of warm-lit paper behind
// glass; the needle and its shadow stand at their own depths, so the slow
// drift of the eye (u_eye) parts them. Under each dial a filament in a glass
// tube is the PPM; a jewel, in the tube's own gold, lights when the music truly clips (a true
// peak over 0 dBFS).
//   PASS_FACE  the instrument
//   PASS_DUST  motes in the lamp light, stirred by the bass

#if defined(PASS_FACE) && defined(FRAGMENT)
uniform vec2 u_size;      // target, pixels
uniform float u_aspect;
uniform vec2 u_eye;       // where the eye has drifted, design units
uniform vec4 u_m0, u_m1;  // each dial: centre, half size
uniform vec2 u_tubeY;     // filament tube height, L and R
uniform vec4 u_geom;      // pivot y, radius, half angle, dial aspect (units of the half height)
uniform vec2 u_needle;    // 0..1 along the scale
uniform vec2 u_ppm;       // 0..1 along the tube
uniform vec2 u_tp;        // held true peak along the tube
// (the desktop app's own addition: the held tick fades out and in, 0..1)
uniform float u_tpFade;
uniform vec2 u_jewel;     // overs lamp, 0..1
uniform float u_lamp;     // the lamp, about 1, breathing with the level
uniform float u_glass;
uniform sampler2D u_art;  // printed dial: r ink, g overload zone, b fine print

const vec3 LAMP = vec3(1.0, 0.70, 0.36);

float hash(vec2 p) { return rnd2(ivec2(floor(p + 0.5))); }

// One dial, its needle and its tube, at point p.
vec3 meter(vec2 p, vec4 m, float tubeY, float needle, float ppm, float tp, float jewel, float side, float px) {
  vec2 c = m.xy, hs = m.zw;
  float r = 0.16 * hs.y;
  float sd = sdRoundBox(p - c, hs, r);
  vec3 col = vec3(0.0);

  // The lamp sits behind the dial's upper lip; its light on the dial plane.
  vec2 eye = u_eye;
  float depth = 0.55 * hs.y;
  vec2 sh = -eye * depth;                    // how far the dial plane has slid
  vec2 q = (p - c - sh) / hs.y * 1.02;       // dial coordinates, -1..1 up
  float asp = u_geom.w;
  vec2 ld = (q - vec2(0.0, 1.32)) * vec2(0.62 * 1.7 / asp, 1.0);
  float E = 2.5 / (1.0 + 3.3 * dot(ld, ld));
  E += 0.10 * exp(-dot(q - vec2(0.0, -0.9), q - vec2(0.0, -0.9)) * 1.2);
  E *= u_lamp;

  float inside = cover(sd / px);
  if (inside > 0.0) {
    // Inner wall and dial.
    float wall = sdRoundBox(p - c - sh, hs * 0.975, r * 0.9);
    vec2 uv = vec2(q.x / asp, q.y) * 0.5 + 0.5;
    vec3 art = texture(u_art, uv).rgb;
    vec3 grain = vec3(0.985 + 0.03 * hash(floor(q * 420.0)));
    vec3 paper = vec3(0.96, 0.84, 0.62) * grain;
    paper = mix(paper, vec3(0.030, 0.020, 0.012), art.r * 0.94);
    paper = mix(paper, vec3(0.62, 0.10, 0.028), art.g * 0.92);
    paper = mix(paper, vec3(0.34, 0.20, 0.09), art.b * 0.8);
    vec3 light = mix(vec3(0.95, 0.47, 0.17), vec3(1.0, 0.80, 0.52), smoothstep(0.15, 1.5, E)) * E;
    // The recess shades the paper near its walls, most under the top lip.
    float ao = smoothstep(0.0, 0.34 * hs.y, -wall) * 0.6 + 0.4;
    vec3 dial = paper * light * ao;

    // The needle: shadow on the paper, then the blade in front of it.
    float th = (needle * 2.0 - 1.0) * u_geom.z;
    vec2 dir = vec2(sin(th), cos(th));
    vec2 piv = vec2(0.0, u_geom.x);
    vec2 qs = q - vec2(0.045 + 0.02 * sin(th), -0.075);
    float lenN = u_geom.y - 0.03;
    float ds = sdTaper(qs, piv, piv + dir * lenN, 0.034, 0.014);
    dial *= 1.0 - 0.72 * smoothstep(0.050, -0.012, ds);
    dial *= smoothstep(0.0, 0.02 * hs.y, -wall);

    vec2 qn = (p - c + eye * (-0.28 * hs.y)) / hs.y * 1.01;
    float dn = sdTaper(qn, piv, piv + dir * lenN, 0.030, 0.0105);
    vec2 nn = vec2(dir.y, -dir.x);
    float across = dot(qn - piv, nn);
    vec3 blade = vec3(0.006, 0.004, 0.003) + vec3(1.0, 0.72, 0.42) * 0.22 * E * smoothstep(0.007, 0.0, abs(across + 0.008)) * smoothstep(0.0, 0.5, dot(qn - piv, dir) / lenN);
    dial = mix(dial, blade, cover(dn * hs.y / px));

    // The cover over the pivot: a shallow black dome at the bottom.
    vec2 qc = (p - c + eye * (-0.18 * hs.y)) / hs.y;
    float dome = length(qc - vec2(0.0, -2.62)) - 1.84;
    float dm = cover(dome * hs.y / px);
    vec3 cap = vec3(0.004) + LAMP * 0.30 * E * exp(-pow((dome + 0.035) / 0.022, 2.0)) + vec3(0.02, 0.017, 0.014) * smoothstep(-0.5, 0.0, dome);
    dial = mix(dial * mix(0.55, 1.0, smoothstep(0.0, 0.16, dome)), cap, dm);

    // Inner wall, lit by what it faces.
    vec3 wallC = LAMP * 0.10 * E * smoothstep(-0.02, 0.05, wall / hs.y) * (0.35 + 0.65 * smoothstep(0.6, -1.0, q.y));
    dial = mix(wallC, dial, cover(wall / px));

    // Glass: one soft window reflected across the upper left, sliding with the eye.
    vec2 g = (p - c) / hs.y + eye * vec2(1.6, 1.1);
    float band = g.x * 0.62 / asp * 1.6 - g.y;
    float refl = smoothstep(-0.95, -0.35, band) * smoothstep(0.02, -0.06, band) * smoothstep(-1.0, 0.9, g.y);
    refl *= 0.65 + 0.35 * smoothstep(0.02, 0.05, abs(band + 0.42));
    dial += vec3(1.0, 0.93, 0.82) * refl * 0.045 * u_glass;
    float edge = smoothstep(0.06 * hs.y, 0.0, -sd);
    dial += vec3(1.0, 0.92, 0.8) * 0.04 * u_glass * edge * edge * smoothstep(-0.2, 1.0, (p - c).y / hs.y);
    col = mix(col, dial, inside);
  }

  // Bezel: a chamfered ring; its upper face takes the room, its inner lip the dial.
  float bw = 0.075 * hs.y;
  float ring = max(sd - bw, -sd);
  if (ring < 2.0 * px) {
    vec2 e = vec2(px, 0.0);
    vec2 n = normalize(vec2(sdRoundBox(p - c + e.xy, hs, r) - sdRoundBox(p - c - e.xy, hs, r),
                            sdRoundBox(p - c + e.yx, hs, r) - sdRoundBox(p - c - e.yx, hs, r)) + 1e-6);
    float k = clamp(sd / bw, 0.0, 1.0);
    vec3 metal = vec3(0.060, 0.056, 0.052) * (0.18 + 0.95 * smoothstep(-0.2, 1.0, n.y) * (1.0 - k));
    metal += vec3(0.50, 0.46, 0.42) * smoothstep(0.80, 0.97, k) * (0.05 + 0.35 * smoothstep(0.2, 1.0, n.y));
    metal += LAMP * 0.34 * u_lamp * smoothstep(0.32, 0.0, k) * (0.35 + 0.65 * smoothstep(0.3, -1.0, n.y));
    col = mix(col, metal, cover(ring / px));
  }

  // The filament: PPM.
  float hl = hs.x * 0.86;
  vec2 t = p - vec2(c.x - 0.03 * hs.x, tubeY);
  float tr = 0.060 * min(hs.y, 0.5);
  float dt = sdRoundBox(t, vec2(hl, tr), tr);
  float x01 = (t.x + hl) / (2.0 * hl);
  float y = t.y / tr;
  float lit = smoothstep(0.004, -0.004, x01 - ppm) * step(0.0, x01) * smoothstep(0.0, 0.012, ppm);
  vec3 hot = mix(vec3(1.0, 0.30, 0.06), vec3(1.0, 0.66, 0.26), smoothstep(0.1, 0.75, x01));
  hot = mix(hot, vec3(1.0, 0.86, 0.62), smoothstep(0.75, 0.96, x01));
  float power = 0.35 + 1.5 * x01 * x01;
  float coil = 0.82 + 0.18 * sin(x01 * hl * 900.0);
  vec3 tube = vec3(0.012, 0.011, 0.010) * cover(dt / px);
  tube += vec3(0.16, 0.15, 0.14) * cover(dt / px) * exp(-pow((y - 0.55) / 0.16, 2.0)) * 0.5;
  tube += vec3(0.05, 0.012, 0.004) * exp(-pow(y / 0.18, 2.0)) * cover(dt / px);
  tube += hot * power * lit * (3.2 * coil * exp(-pow(y / 0.16, 2.0)) + 0.55 * exp(-y * y * 0.9)) * cover(dt / px);
  float xe = min(t.x, (ppm * 2.0 - 1.0) * hl);
  float away = length(vec2(t.x - max(xe, -hl), t.y));
  tube += mix(vec3(1.0, 0.30, 0.06), hot, 0.6) * 0.06 * (0.3 + power) * exp(-away / (1.8 * tr)) * smoothstep(0.0, 0.03, ppm);
  float tipd = length(vec2((x01 - ppm) * 2.0 * hl, t.y)) / tr;
  tube += vec3(1.0, 0.80, 0.48) * power * 1.6 * exp(-tipd * tipd * 1.4) * smoothstep(0.0, 0.03, ppm);
  // Held true peak.
  float tx = (tp * 2.0 - 1.0) * hl;
  float dtp = max(abs(t.x - tx) - clamp(px * 0.8, 0.0030, 0.005), abs(t.y) - tr * 1.15);
  tube += vec3(1.0, 0.86, 0.60) * 0.95 * cover(dtp / px) * step(0.001, tp) * u_tpFade;
  col += tube;
  // The jewel: overs.
  vec2 j = p - vec2(c.x + hs.x * 0.95, tubeY);
  float jr = tr * 1.5;
  float dj = length(j) - jr;
  vec3 jc = vec3(0.03, 0.024, 0.018) + vec3(1.0, 0.80, 0.48) * jewel * (0.5 + 1.1 * exp(-dot(j, j) / (jr * jr * 0.35)));
  jc += vec3(0.5) * exp(-dot(j - vec2(-0.35, 0.4) * jr, j - vec2(-0.35, 0.4) * jr) / (jr * jr * 0.06));
  col = mix(col, jc, cover(dj / px));
  col += vec3(1.0, 0.80, 0.48) * jewel * 0.07 * exp(-max(dj, 0.0) / (1.2 * jr));
  return col;
}

vec3 scene(vec2 p, float px) {
  vec3 a = vec3(0.0);
  // Only the nearer dial is worked out, plus the far one's spill (zero there).
  bool second = (abs(u_m0.x - u_m1.x) > 0.1) ? p.x > 0.5 * (u_m0.x + u_m1.x) : p.y < u_m0.y - u_m0.w - 0.21 * u_m0.w * 2.0;
  if (second) a = meter(p, u_m1, u_tubeY.y, u_needle.y, u_ppm.y, u_tp.y, u_jewel.y, 1.0, px);
  else a = meter(p, u_m0, u_tubeY.x, u_needle.x, u_ppm.x, u_tp.x, u_jewel.x, -1.0, px);
  if (abs(u_m0.x - u_m1.x) > 0.1) a *= smoothstep(0.0, 0.05, abs(p.x));
  // The dials' light spilling on the black lacquer.
  float d0 = max(sdRoundBox(p - u_m0.xy, u_m0.zw, 0.16 * u_m0.w) - 0.075 * u_m0.w, 0.0) / u_m0.w;
  float d1 = max(sdRoundBox(p - u_m1.xy, u_m1.zw, 0.16 * u_m1.w) - 0.075 * u_m1.w, 0.0) / u_m1.w;
  a += vec3(1.0, 0.58, 0.24) * 0.028 * u_lamp * (step(1e-5, d0) * exp(-d0 * 6.0) + step(1e-5, d1) * exp(-d1 * 6.0));
  return a;
}

void main() {
  vec2 p = (v_uv * 2.0 - 1.0) * vec2(u_aspect, 1.0);
  float px = 2.0 / u_size.y;
  vec3 c = scene(p, px);
  o_color = vec4(c, 1.0);
}
#endif

#ifdef PASS_DUST
#ifdef VERTEX
uniform float u_aspect;
uniform vec2 u_size;
uniform vec2 u_eye;
uniform vec4 u_m0, u_m1;
uniform float u_wind;   // grows with the bass: how far the air has moved
uniform float u_gust;   // the push of the bass now
uniform float u_lamp;
uniform float u_gain;
out float v_b;
flat out float v_soft;
out vec3 v_tint;

float h1(float n) { return rnd1(int(n * 10.0 + 0.5)); }
float boxd(vec2 p, vec4 m) { vec2 q = abs(p - m.xy) - m.zw; return length(max(q, 0.0)) + min(max(q.x, q.y), 0.0); }

void main() {
  float id = float(gl_VertexID);
  float z = h1(id + 0.7);
  vec2 base = vec2(h1(id + 0.1), h1(id + 0.3));
  float s = 6.2832 * h1(id + 0.5);
  // The air turns over slowly and only as the music moves it.
  vec2 fl = vec2(0.018 * (h1(id + 0.9) - 0.5), 0.014 + 0.02 * h1(id + 1.1)) * u_wind;
  vec2 p = fract(base + fl * 0.5);
  p = (p * 2.0 - 1.0) * vec2(u_aspect * 1.05, 1.05);
  p += 0.05 * vec2(sin(u_wind * 0.35 + s), cos(u_wind * 0.29 + s * 2.0));
  p.y += u_gust * 0.06 * (0.3 + z) * sin(s * 3.0 + p.x * 2.0);
  p.x += u_gust * 0.03 * (z - 0.4);
  p -= u_eye * (0.25 + 1.1 * z);
  // Seen where a dial lights them.
  float d0 = boxd(p, u_m0), d1 = boxd(p, u_m1);
  float b = exp(-max(d0, 0.0) * 4.5) + exp(-max(d1, 0.0) * 4.5);
  float top0 = (p.y - u_m0.y) / u_m0.w, top1 = (p.y - u_m1.y) / u_m1.w;
  b *= 0.45 + 0.55 * smoothstep(-1.0, 1.0, d0 < d1 ? top0 : top1);
  float edge = smoothstep(1.0, 0.86, abs(base.y * 2.0 - 1.0)) * smoothstep(1.0, 0.9, abs(base.x * 2.0 - 1.0));
  float blur = pow(abs(z - 0.45) / 0.55, 2.0) * step(0.55, h1(id + 1.7));
  float size = (0.0032 + 0.0030 * h1(id + 2.1) + 0.030 * blur) * u_size.y;
  v_soft = blur;
  float keep = 1.0 / (1.0 + 34.0 * blur);
  v_b = b * u_lamp * u_gain * keep * (0.35 + 0.65 * h1(id + 2.7)) * (0.7 + 0.3 * sin(u_wind * 0.8 + s * 5.0)) * edge;
  v_tint = mix(vec3(1.0, 0.72, 0.40), vec3(1.0, 0.90, 0.74), h1(id + 3.3));
  gl_Position = vec4(p / vec2(u_aspect, 1.0), 0.0, 1.0);
  gl_PointSize = max(size, 2.0);
}
#endif
#ifdef FRAGMENT
in float v_b;
flat in float v_soft;
in vec3 v_tint;
void main() {
  vec2 q = gl_PointCoord * 2.0 - 1.0;
  float d = dot(q, q);
  if (d > 1.0) discard;
  float sharp = exp(-d * 4.0);
  float disc = smoothstep(1.0, 0.75, d) * (0.75 + 0.25 * d);
  o_color = vec4(v_tint * v_b * mix(sharp, disc, smoothstep(0.1, 0.5, v_soft)), 0.0);
}
#endif
#endif
