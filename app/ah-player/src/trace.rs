// SPDX-License-Identifier: GPL-3.0-or-later
//! Diagnostics the user can switch on and send back:
//! - `--trace-input`: every pointer, button, key and drop event, with what
//!   the controls were doing at that moment, to
//!   ~/.local/state/audiophile-heaven-video-player/input-trace.log
//! - `--frame-log`: one CSV row per drawn frame (CPU and GPU times, whether
//!   a video frame landed, the reveal springs, dropped frames), to
//!   ~/.local/state/audiophile-heaven-video-player/frames.csv
//! - `AH_TRACE=1` also prints the input trace to stderr.

use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Instant;

struct Sink {
    file: Option<std::io::BufWriter<std::fs::File>>,
    stderr: bool,
    t0: Instant,
}

static SINK: OnceLock<Mutex<Sink>> = OnceLock::new();
static FRAMES: OnceLock<Mutex<Option<std::io::BufWriter<std::fs::File>>>> = OnceLock::new();

fn open(path: &PathBuf) -> Option<std::io::BufWriter<std::fs::File>> {
    if let Some(d) = path.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    std::fs::File::create(path).ok().map(std::io::BufWriter::new)
}

pub fn init(input_log: Option<PathBuf>, frame_log: Option<PathBuf>) {
    let stderr = std::env::var_os("AH_TRACE").is_some();
    let file = input_log.as_ref().and_then(open);
    if let Some(p) = input_log.as_ref() {
        eprintln!("ah-player: input trace -> {}", p.display());
    }
    let _ = SINK.set(Mutex::new(Sink { file, stderr, t0: Instant::now() }));
    let frames = frame_log.as_ref().and_then(open).map(|mut f| {
        let _ = writeln!(
            f,
            "t_ms,interval_ms,before_cpu_ms,mpv_cpu_ms,thumb_cpu_ms,compose_cpu_ms,slint_cpu_ms,video_frame,\
             reveal_bottom,reveal_top_max,gpu_video_ms,gpu_glass_ms,gpu_ui_ms,drops,width,height,scale"
        );
        f
    });
    if let Some(p) = frame_log.as_ref() {
        eprintln!("ah-player: frame log -> {}", p.display());
    }
    let _ = FRAMES.set(Mutex::new(frames));
}

pub fn enabled() -> bool {
    SINK.get().and_then(|s| s.lock().ok()).map(|s| s.stderr || s.file.is_some()).unwrap_or(false)
}

pub fn trace(msg: &str) {
    let Some(sink) = SINK.get() else { return };
    let Ok(mut s) = sink.lock() else { return };
    if !s.stderr && s.file.is_none() {
        return;
    }
    let line = format!("{:10.1} {msg}", s.t0.elapsed().as_secs_f64() * 1000.0);
    if s.stderr {
        eprintln!("trace {line}");
    }
    if let Some(f) = s.file.as_mut() {
        let _ = writeln!(f, "{line}");
        let _ = f.flush();
    }
}

pub fn frames_enabled() -> bool {
    FRAMES.get().and_then(|m| m.lock().ok()).map(|f| f.is_some()).unwrap_or(false)
}

pub fn frame_row(row: &str) {
    if let Some(m) = FRAMES.get() {
        if let Ok(mut g) = m.lock() {
            if let Some(f) = g.as_mut() {
                let _ = writeln!(f, "{row}");
            }
        }
    }
}

pub fn flush() {
    if let Some(m) = FRAMES.get() {
        if let Ok(mut g) = m.lock() {
            if let Some(f) = g.as_mut() {
                let _ = f.flush();
            }
        }
    }
}
