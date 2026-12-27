// SPDX-License-Identifier: GPL-3.0-or-later
//! Quality measures, written to match tools/interp-proto.py (OpenCV):
//! luma = cv2 BGR2YCrCb Y (8-bit fixed point), PSNR on it, SSIM with an
//! 11 x 11 Gaussian (sigma 1.5, reflect-101 border) in float64, and the
//! prototype's scene-cut score (the CPU reference for the GPU detector).

/// cv2's 8-bit RGB -> Y: (R*4899 + G*9617 + B*1868 + 8192) >> 14.
pub fn luma(rgb: &[u8]) -> Vec<u8> {
    rgb.chunks_exact(3)
        .map(|c| ((c[0] as u32 * 4899 + c[1] as u32 * 9617 + c[2] as u32 * 1868 + 8192) >> 14) as u8)
        .collect()
}

pub fn psnr_y(a: &[u8], b: &[u8]) -> f64 {
    let n = a.len() as f64;
    let mse: f64 = a.iter().zip(b).map(|(&x, &y)| (x as f64 - y as f64).powi(2)).sum::<f64>() / n;
    if mse == 0.0 { 99.0 } else { (10.0 * (255.0f64 * 255.0 / mse).log10()).min(99.0) }
}

fn gauss_kernel() -> [f64; 11] {
    let mut k = [0.0; 11];
    let s2 = 2.0 * 1.5 * 1.5;
    for (i, v) in k.iter_mut().enumerate() {
        let x = i as f64 - 5.0;
        *v = (-x * x / s2).exp();
    }
    let sum: f64 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= sum);
    k
}

fn reflect101(i: i64, n: i64) -> usize {
    let mut i = i;
    if n == 1 {
        return 0;
    }
    while i < 0 || i >= n {
        if i < 0 {
            i = -i;
        }
        if i >= n {
            i = 2 * n - 2 - i;
        }
    }
    i as usize
}

/// Separable 11-tap Gaussian blur, rows in parallel.
fn blur(src: &[f64], w: usize, h: usize) -> Vec<f64> {
    let k = gauss_kernel();
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(8).min(32);
    let rows_per = h.div_ceil(threads);
    let mut tmp = vec![0.0; w * h];
    std::thread::scope(|s| {
        for (ci, chunk) in tmp.chunks_mut(rows_per * w).enumerate() {
            s.spawn(move || {
                for (ri, row) in chunk.chunks_mut(w).enumerate() {
                    let y = ci * rows_per + ri;
                    let line = &src[y * w..(y + 1) * w];
                    for x in 0..w {
                        let mut acc = 0.0;
                        for (j, kv) in k.iter().enumerate() {
                            acc += kv * line[reflect101(x as i64 + j as i64 - 5, w as i64)];
                        }
                        row[x] = acc;
                    }
                }
            });
        }
    });
    let mut out = vec![0.0; w * h];
    let tmp = &tmp;
    std::thread::scope(|s| {
        for (ci, chunk) in out.chunks_mut(rows_per * w).enumerate() {
            s.spawn(move || {
                for (ri, row) in chunk.chunks_mut(w).enumerate() {
                    let y = ci * rows_per + ri;
                    let rows: Vec<usize> = (0..11).map(|j| reflect101(y as i64 + j as i64 - 5, h as i64)).collect();
                    for x in 0..w {
                        let mut acc = 0.0;
                        for (j, kv) in k.iter().enumerate() {
                            acc += kv * tmp[rows[j] * w + x];
                        }
                        row[x] = acc;
                    }
                }
            });
        }
    });
    out
}

pub fn ssim_y(a: &[u8], b: &[u8], w: usize, h: usize) -> f64 {
    let fa: Vec<f64> = a.iter().map(|&v| v as f64).collect();
    let fb: Vec<f64> = b.iter().map(|&v| v as f64).collect();
    let aa: Vec<f64> = fa.iter().map(|v| v * v).collect();
    let bb: Vec<f64> = fb.iter().map(|v| v * v).collect();
    let ab: Vec<f64> = fa.iter().zip(&fb).map(|(x, y)| x * y).collect();
    let (ma, mb) = (blur(&fa, w, h), blur(&fb, w, h));
    let (saa, sbb, sab) = (blur(&aa, w, h), blur(&bb, w, h), blur(&ab, w, h));
    let c1 = (0.01f64 * 255.0).powi(2);
    let c2 = (0.03f64 * 255.0).powi(2);
    let mut sum = 0.0;
    for i in 0..w * h {
        let (mx, my) = (ma[i], mb[i]);
        let va = saa[i] - mx * mx;
        let vb = sbb[i] - my * my;
        let cov = sab[i] - mx * my;
        sum += ((2.0 * mx * my + c1) * (2.0 * cov + c2)) / ((mx * mx + my * my + c1) * (va + vb + c2));
    }
    sum / (w * h) as f64
}

/// The prototype's small grey copy: cv2 grey, then INTER_AREA to 1/8.
fn grey_small(rgb: &[u8], w: usize, h: usize) -> (Vec<f32>, usize, usize) {
    let y = luma(rgb);
    let (sw, sh) = (w / 8, h / 8);
    let mut out = vec![0f32; sw * sh];
    for sy in 0..sh {
        for sx in 0..sw {
            let mut s = 0u32;
            for dy in 0..8 {
                for dx in 0..8 {
                    s += y[(sy * 8 + dy) * w + sx * 8 + dx] as u32;
                }
            }
            out[sy * sw + sx] = ((s + 32) / 64) as f32;
        }
    }
    (out, sw, sh)
}

/// The prototype's cut score: 0.5 * MAD / 0.12 + 0.5 * Bhattacharyya / 0.35
/// (above 1.0 = a cut). Also returns (mad in 8-bit levels, hist distance).
pub fn cut_score(a: &[u8], b: &[u8], w: usize, h: usize) -> (f64, f64, f64) {
    let (sa, _, _) = grey_small(a, w, h);
    let (sb, _, _) = grey_small(b, w, h);
    let n = sa.len() as f64;
    let mad: f64 = sa.iter().zip(&sb).map(|(x, y)| (x - y).abs() as f64).sum::<f64>() / n;
    let mut ha = [0f64; 32];
    let mut hb = [0f64; 32];
    for (&x, &y) in sa.iter().zip(&sb) {
        ha[(x as usize) >> 3] += 1.0;
        hb[(y as usize) >> 3] += 1.0;
    }
    let (s1, s2): (f64, f64) = (ha.iter().sum(), hb.iter().sum());
    let bc: f64 = ha.iter().zip(&hb).map(|(x, y)| (x * y).sqrt()).sum();
    let hd = (1.0 - bc / (s1 * s2).sqrt()).max(0.0).sqrt();
    (0.5 * (mad / 255.0) / 0.12 + 0.5 * hd / 0.35, mad, hd)
}

/// cv2.addWeighted(a, 1-t, b, t, 0): rounding half to even, as cvRound.
pub fn blend(a: &[u8], b: &[u8], t: f64) -> Vec<u8> {
    a.iter()
        .zip(b)
        .map(|(&x, &y)| {
            let v = x as f64 * (1.0 - t) + y as f64 * t;
            v.round_ties_even().clamp(0.0, 255.0) as u8
        })
        .collect()
}

/// CPU reference of the GPU repeat pass: luma box-filtered to about
/// 960 wide, then the mean |a - b| and the largest 16 x 16-block mean
/// (8-bit levels).
pub fn repeat_stats(a: &[u8], b: &[u8], w: usize, h: usize) -> (f64, f64) {
    let f = (w / 960).max(1);
    let (sw, sh) = (w / f, h / f);
    let (ya, yb) = (luma(a), luma(b));
    let small = |y: &[u8]| -> Vec<f64> {
        let mut o = vec![0.0; sw * sh];
        for sy in 0..sh {
            for sx in 0..sw {
                let mut s = 0u32;
                for dy in 0..f {
                    for dx in 0..f {
                        s += y[(sy * f + dy) * w + sx * f + dx] as u32;
                    }
                }
                o[sy * sw + sx] = s as f64 / (f * f) as f64;
            }
        }
        o
    };
    let (sa, sb) = (small(&ya), small(&yb));
    let d: Vec<f64> = sa.iter().zip(&sb).map(|(x, y)| (x - y).abs()).collect();
    let mean = d.iter().sum::<f64>() / d.len() as f64;
    let mut blk = 0.0f64;
    for by in (0..sh).step_by(16) {
        for bx in (0..sw).step_by(16) {
            let (mut s, mut n) = (0.0, 0.0);
            for y in by..(by + 16).min(sh) {
                for x in bx..(bx + 16).min(sw) {
                    s += d[y * sw + x];
                    n += 1.0;
                }
            }
            blk = blk.max(s / n);
        }
    }
    (mean, blk)
}
