// SPDX-License-Identifier: GPL-3.0-or-later
// post.glsl: bloom and the final picture.
#ifdef FRAGMENT
uniform sampler2D u_tex;
uniform vec2 u_texel;

#if defined(PASS_DOWN)
uniform float u_first;
// Five bilinear taps. The first step weighs each by 1 / (1 + brightness), so
// a single hot pixel cannot make the glow shimmer.
void main() {
  vec2 d = u_texel;
  vec3 a = texture(u_tex, v_uv).rgb;
  vec3 b = texture(u_tex, v_uv + vec2(-d.x, -d.y)).rgb;
  vec3 c = texture(u_tex, v_uv + vec2(d.x, -d.y)).rgb;
  vec3 e = texture(u_tex, v_uv + vec2(-d.x, d.y)).rgb;
  vec3 f = texture(u_tex, v_uv + vec2(d.x, d.y)).rgb;
  vec3 s;
  if (u_first > 0.5) {
    vec4 w = 1.0 / (1.0 + vec4(dot(b, vec3(0.333)), dot(c, vec3(0.333)), dot(e, vec3(0.333)), dot(f, vec3(0.333))));
    float wa = 2.0 / (1.0 + dot(a, vec3(0.333)));
    s = (a * wa + b * w.x + c * w.y + e * w.z + f * w.w) / (wa + w.x + w.y + w.z + w.w);
  } else {
    s = a * 0.36 + (b + c + e + f) * 0.16;
  }
  // A bad value anywhere would spread over the whole picture: stop it here.
  if (!(dot(s, vec3(1.0)) < 1e5)) s = vec3(0.0);
  o_color = vec4(max(s, 0.0), 1.0);
}
#endif

#if defined(PASS_UP)
uniform float u_gain;
// A tent over the next smaller level, added to this one.
void main() {
  vec2 d = u_texel;
  vec3 s = texture(u_tex, v_uv).rgb * 4.0;
  s += (texture(u_tex, v_uv + vec2(d.x, 0.0)).rgb + texture(u_tex, v_uv - vec2(d.x, 0.0)).rgb
      + texture(u_tex, v_uv + vec2(0.0, d.y)).rgb + texture(u_tex, v_uv - vec2(0.0, d.y)).rgb) * 2.0;
  s += texture(u_tex, v_uv + d).rgb + texture(u_tex, v_uv - d).rgb
     + texture(u_tex, v_uv + vec2(d.x, -d.y)).rgb + texture(u_tex, v_uv + vec2(-d.x, d.y)).rgb;
  o_color = vec4(s * (u_gain / 16.0), 1.0);
}
#endif

#if defined(PASS_OUT)
uniform sampler2D u_bloom;
uniform sampler2D u_text;
uniform float u_bloomGain, u_exposure, u_fade, u_hasText;
void main() {
  vec3 c = texture(u_tex, v_uv).rgb;
  // The scene and its glow share the light (no veil over the blacks).
  c += texture(u_bloom, v_uv).rgb * u_bloomGain * 0.22;
  if (!(dot(c, vec3(1.0)) < 1e6)) c = vec3(0.0);
  c = 1.0 - exp(-max(c, 0.0) * u_exposure);
  if (u_hasText > 0.5) {
    vec4 tx = texture(u_text, v_uv);
    if (tx.a > 0.0) c = c * (1.0 - tx.a) + lin(tx.rgb / tx.a) * tx.a;
  }
  o_color = finish(c, u_fade);
}
#endif
#endif
