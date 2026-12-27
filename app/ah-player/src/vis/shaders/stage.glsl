// SPDX-License-Identifier: GPL-3.0-or-later
// stage.glsl: what the Soundstages share: how loud it is where, and a pitch's
// colour.

// A StageField: how loud (0..1) at x (-1 the left speaker, +1 the right) in
// row `row` (0 the lowest pitch). Just past a speaker it sinks to nothing.
#ifdef FIELD
uniform sampler2D u_field;  // columns x pitches
float stageAt(float x, float row) {
  vec2 size = vec2(textureSize(u_field, 0));
  float past = 1.0 - smoothstep(1.0, 1.06, abs(x));
  x = clamp(x, -1.0, 1.0);
  return past * textureLod(u_field, vec2(((x * 0.5 + 0.5) * (size.x - 1.0) + 0.5) / size.x, (row + 0.5) / size.y), 0.0).r;
}
#endif

// Low notes are copper, high ones candlelight. y: 0 bass, 1 treble.
vec3 stageTint(float y) {
  vec3 low = vec3(1.0, 0.20, 0.035), mid = vec3(1.0, 0.56, 0.19), high = vec3(1.0, 0.83, 0.60);
  return hue(y < 0.5 ? mix(low, mid, y * 2.0) : mix(mid, high, y * 2.0 - 1.0));
}
