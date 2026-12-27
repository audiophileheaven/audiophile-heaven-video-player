//!HOOK NATIVE
//!BIND HOOKED
//!DESC Dolby Vision (its own colours to BT.2020 PQ)

// SPDX-License-Identifier: GPL-3.0-or-later AND LGPL-2.1-or-later
// The steps and their constants as in libplacebo 7.387 (pl_shader_dovi_reshape,
// pl_shader_decode_color; LGPL-2.1-or-later, (c) Niklas Haas and others),
// written anew for mpv's shader hooks in December 2026.
//
// ah_d, by fours: 0..2 the rows of "ycc_to_rgb" with their offset last; 3..5
// the rows from LMS to BT.2020; 6 and 7 the lowest and the highest value of
// each of the three; then 58 for each of them: 2 with the seven inner pivots,
// 8 with a piece each (three factors, 0; or constant, place, -, order), 48
// with the factors of the pieces of the second kind.
layout(std140, binding = 13) uniform AhDolby { vec4 ah_d[182]; };

float ah_shape(int c, vec3 sig) {
    int b = 8 + c * 58;
    float s = sig[c];
    int piece = 0;
    for (int k = 0; k < 7; k++) {
        if (s >= ah_d[b + k / 4][k % 4])
            piece = k + 1;
    }
    vec4 q = ah_d[b + 2 + piece];
    if (q.w < 0.5)
        return (q.z * s + q.y) * s + q.x;
    int m = b + 10 + int(q.y + 0.5);
    vec4 x = vec4(sig.xxy * sig.yzz, 0.0);
    x.w = x.x * sig.z;
    s = q.x + dot(ah_d[m].xyz, sig) + dot(ah_d[m + 1], x);
    if (q.w > 1.5)
        s += dot(ah_d[m + 2].xyz, sig * sig) + dot(ah_d[m + 3], x * x);
    if (q.w > 2.5)
        s += dot(ah_d[m + 4].xyz, sig * sig * sig) + dot(ah_d[m + 5], x * x * x);
    return s;
}

const float ah_m1 = 2610.0 / 16384.0, ah_m2 = 2523.0 / 32.0;
const float ah_c1 = 3424.0 / 4096.0, ah_c2 = 2413.0 / 128.0, ah_c3 = 2392.0 / 128.0;

vec4 hook() {
    vec4 color = HOOKED_tex(HOOKED_pos);
    // (mpv's ten bits: 1.0 is 1020)
    vec3 sig = clamp(color.rgb * (1020.0 / 1023.0), ah_d[6].xyz, ah_d[7].xyz);
    vec3 v = clamp(vec3(ah_shape(0, sig), ah_shape(1, sig), ah_shape(2, sig)), 0.0, 1.0);
    v = vec3(dot(ah_d[0], vec4(v, 1.0)), dot(ah_d[1], vec4(v, 1.0)), dot(ah_d[2], vec4(v, 1.0)));
    // PQ to light, LMS to BT.2020, light to PQ
    v = pow(clamp(v, 0.0, 1.0), vec3(1.0 / ah_m2));
    v = pow(max(v - ah_c1, 0.0) / (ah_c2 - ah_c3 * v), vec3(1.0 / ah_m1));
    v = max(vec3(dot(ah_d[3].xyz, v), dot(ah_d[4].xyz, v), dot(ah_d[5].xyz, v)), 0.0);
    v = pow(v, vec3(ah_m1));
    v = pow((ah_c1 + ah_c2 * v) / (1.0 + ah_c3 * v), vec3(ah_m2));
    // as mpv expects a full-range BT.2020 picture before its own conversion
    float y = dot(v, vec3(0.2627, 0.6780, 0.0593));
    color.rgb = vec3(y, vec2((v.b - y) / 1.8814, (v.r - y) / 1.4746) * (254.0 / 255.0) + 128.0 / 255.0);
    return color;
}
