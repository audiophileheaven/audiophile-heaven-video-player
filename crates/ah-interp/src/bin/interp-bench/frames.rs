// SPDX-License-Identifier: GPL-3.0-or-later
//! Frames in: a folder of PNGs (the prototype's windows), or a clip decoded
//! by the system ffmpeg to raw RGB through a pipe (nothing written to disk).

use std::io::Read;
use std::process::{Command, Stdio};

#[derive(Clone)]
pub struct Frame {
    pub w: i32,
    pub h: i32,
    /// RGB8, row-major, top row first.
    pub rgb: Vec<u8>,
}

pub fn load_dir(dir: &str, max: usize) -> Result<Vec<Frame>, String> {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .map_err(|e| format!("{dir}: {e}"))?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x.eq_ignore_ascii_case("png")))
        .collect();
    files.sort();
    files.truncate(max);
    files.iter().map(|p| load_png(p.to_str().unwrap())).collect()
}

pub fn load_png(path: &str) -> Result<Frame, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{path}: {e}"))?;
    let mut dec = png::Decoder::new(std::io::BufReader::new(f));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut r = dec.read_info().map_err(|e| e.to_string())?;
    let mut buf = vec![0; r.output_buffer_size().unwrap()];
    let info = r.next_frame(&mut buf).map_err(|e| e.to_string())?;
    let (w, h) = (info.width as i32, info.height as i32);
    let rgb = match info.color_type {
        png::ColorType::Rgb => buf[..(w * h * 3) as usize].to_vec(),
        png::ColorType::Rgba => buf.chunks(4).take((w * h) as usize).flat_map(|c| [c[0], c[1], c[2]]).collect(),
        png::ColorType::Grayscale => buf.iter().take((w * h) as usize).flat_map(|&g| [g, g, g]).collect(),
        c => return Err(format!("{path}: unsupported colour type {c:?}")),
    };
    Ok(Frame { w, h, rgb })
}

/// Decode `n` frames from `start` seconds with the system ffmpeg.
pub fn load_clip(path: &str, start: f64, n: usize) -> Result<Vec<Frame>, String> {
    load_clip_at(path, start, n, None)
}

/// The same, scaled down to `height` lines at most.
pub fn load_clip_at(path: &str, start: f64, n: usize, height: Option<i32>) -> Result<Vec<Frame>, String> {
    let probe = Command::new("ffprobe")
        .args(["-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0", path])
        .output()
        .map_err(|e| format!("ffprobe: {e}"))?;
    let s = String::from_utf8_lossy(&probe.stdout);
    let mut it = s.trim().split(',');
    let w: i32 = it.next().and_then(|x| x.trim().parse().ok()).ok_or("ffprobe: no width")?;
    let h: i32 = it.next().and_then(|x| x.trim().parse().ok()).ok_or("ffprobe: no height")?;
    let (sw, sh) = (w, h);
    let (w, h) = match height {
        Some(x) if x < h => ((w as f64 * x as f64 / h as f64 / 2.0).round() as i32 * 2, x),
        _ => (w, h),
    };
    let scale = if h == sh && w == sw { "null".to_string() } else { format!("scale={w}:{h}:flags=area") };
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-ss", &format!("{start}"), "-i", path, "-an", "-sn", "-frames:v", &n.to_string()])
        .args(["-vf", &scale, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffmpeg: {e}"))?;
    let mut out = child.stdout.take().unwrap();
    let size = (w * h * 3) as usize;
    let mut frames = Vec::new();
    for _ in 0..n {
        let mut rgb = vec![0u8; size];
        if out.read_exact(&mut rgb).is_err() {
            break;
        }
        frames.push(Frame { w, h, rgb });
    }
    let _ = child.wait();
    if frames.is_empty() {
        return Err(format!("{path}: no frames decoded"));
    }
    Ok(frames)
}

pub fn save_png(path: &str, w: i32, h: i32, rgb: &[u8]) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| format!("{path}: {e}"))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), w as u32, h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.set_compression(png::Compression::Fast);
    let mut wr = enc.write_header().map_err(|e| e.to_string())?;
    wr.write_image_data(rgb).map_err(|e| e.to_string())
}
