// SPDX-License-Identifier: GPL-3.0-or-later
// stage-spectrum.glsl (after stage.glsl): the strings between the speakers.
// One strip per pitch, the treble at the back drawn first; each is black
// below its line, so it hides what is behind it.
#ifdef VERTEX
uniform mat4 u_vp;
uniform float u_n, u_cols;
uniform float u_low, u_share; // the first u_low strings (the bass) take u_share of the height
uniform float u_wide, u_tall, u_deep, u_high, u_lift;
uniform float u_far;       // how far the eye is from the speakers
uniform float u_px;        // world size of a pixel at the speakers
uniform float u_line;      // the line's half width, pixels
out vec2 v_p;              // place (-1..1 between the speakers), height above the string at rest
out float v_h;             // how high the string is here
flat out float v_y;        // 0 bass .. 1 treble
flat out float v_rest;     // how bright the string is at rest
const float REACH = 1.06; // the strings run a little past the speakers
float share(float r) { return r < u_low ? r / u_low * u_share : u_share + (r - u_low) / max(u_n - u_low, 1.0) * (1.0 - u_share); }
float high(float x, float i) { return pow(max(stageAt(x, i), 0.0), 1.25) * u_high * mix(1.35, 0.85, share(i)); }
void main() {
  float i = u_n - 1.0 - float(gl_InstanceID);
  float y = u_low < u_n ? (share(i + 0.5) - share(0.5)) / (share(u_n - 0.5) - share(0.5)) : i / max(u_n - 1.0, 1.0);
  float x = mix(-REACH, REACH, float(gl_VertexID >> 1) / u_cols);
  float e = 0.006;
  float h = high(x, i);
  float slope = (high(x + e, i) - high(x - e, i)) / (2.0 * e * u_wide);
  bool top = (gl_VertexID & 1) == 0;
  float room = u_px * u_line * 5.0;
  float v = top ? h + room * sqrt(1.0 + slope * slope) : -room;
  v_p = vec2(x, v);
  v_h = h;
  v_y = y;
  // Strings closer together than the standard's 44 rest fainter, or the fine treble's would fill in as a plate.
  float near = min(1.0, (share(i + 1.0) - share(i)) * 44.0);
  v_rest = u_low < u_n ? 0.055 * near * near : 0.055;
  // It goes back into the room, but every string stays as wide as the speakers
  // stand: straight over the left speaker is the left speaker at any pitch.
  float d = u_deep * y;
  gl_Position = u_vp * vec4(x * u_wide * (u_far + d) / u_far, u_tall * (0.01 + 0.80 * pow(share(i + 0.5), u_lift)) + v, -d, 1.0);
}
#else
in vec2 v_p;
in float v_h;
flat in float v_y;
flat in float v_rest;
uniform float u_high, u_line, u_glow;
void main() {
  float f = v_p.y - v_h;
  float d = f / max(length(vec2(dFdx(f), dFdy(f))), 1e-6); // pixels from the line
  float amp = clamp(v_h / u_high, 0.0, 1.2);
  // The string: one sharp line, brighter the higher it stands.
  float core = clamp(u_line + 0.5 - abs(d), 0.0, 1.0);
  vec3 tint = stageTint(0.12 + 0.88 * v_y);
  tint = mix(tint, hue(vec3(1.0, 0.86, 0.66)), 0.55 * smoothstep(0.25, 0.9, amp));
  vec3 c = tint * core * (v_rest + 2.6 * amp);
  // Below it the black of the hill, lit a little from its string.
  float below = clamp(0.5 - d, 0.0, 1.0);
  float drop = max(-f, 0.0) / u_high;
  c += tint * below * (1.0 - core) * amp * u_glow * 0.11 * exp(-drop * 4.0);
  o_color = vec4(c, below);
}
#endif
