// SPDX-License-Identifier: GPL-3.0-or-later
//! Timing of one file change, from the request (next, previous, a playlist
//! row, a drop) to the first frame of the new file on screen, split into
//! stages: our own code, mpv opening the file, the decoder, the first render
//! (shader compiles land there), the first swap. Always on and cheap; the
//! result goes to the input trace (`--trace-input`), to `--metrics` and, with
//! `AH_SWITCH_LOG=1`, to stderr together with mpv's verbose log lines
//! stamped with the same clock.

use std::time::Instant;

pub struct SwitchProbe {
    pub t0: Instant,
    pub why: &'static str,
    pub file: String,
    pub marks: Vec<(&'static str, f64)>,
    pub loaded: bool,
    pub restarted: bool,
    pub rendered_at: Option<Instant>,
    pub first_render_ms: f64,
    /// worst mpv render call and worst frame interval in the 1.5 s after
    /// the first frame (recompiles and decoder warm-up show up here)
    pub max_render_ms: f64,
    pub max_interval_ms: f64,
    pub drops_before: f64,
}

pub fn verbose() -> bool {
    std::env::var_os("AH_SWITCH_LOG").is_some()
}

impl SwitchProbe {
    pub fn new(why: &'static str, file: String, drops_before: f64) -> Self {
        let p = Self {
            t0: Instant::now(),
            why,
            file,
            marks: Vec::new(),
            loaded: false,
            restarted: false,
            rendered_at: None,
            first_render_ms: 0.0,
            max_render_ms: 0.0,
            max_interval_ms: 0.0,
            drops_before,
        };
        if verbose() {
            eprintln!("switch [{why}] -> {}", p.file);
        }
        p
    }

    pub fn ms(&self) -> f64 {
        self.t0.elapsed().as_secs_f64() * 1000.0
    }

    pub fn mark(&mut self, stage: &'static str) {
        let t = self.ms();
        if verbose() {
            eprintln!("switch {t:8.1} ms  {stage}");
        }
        self.marks.push((stage, t));
    }

    pub fn at(&self, stage: &str) -> Option<f64> {
        self.marks.iter().find(|(s, _)| *s == stage).map(|(_, t)| *t)
    }

    /// Finished once the first frame has been on screen for 1.5 s.
    pub fn finished(&self) -> bool {
        self.rendered_at.is_some_and(|t| t.elapsed().as_secs_f64() >= 1.5)
    }

    pub fn summary(&self, drops_after: f64) -> serde_json::Value {
        let stages: serde_json::Map<String, serde_json::Value> =
            self.marks.iter().map(|(s, t)| (s.to_string(), serde_json::json!((t * 10.0).round() / 10.0))).collect();
        serde_json::json!({
            "why": self.why,
            "file": self.file,
            "stages_ms": stages,
            "to_screen_ms": self.at("on screen"),
            "first_render_ms": (self.first_render_ms * 10.0).round() / 10.0,
            "max_render_ms_after": (self.max_render_ms * 10.0).round() / 10.0,
            "max_interval_ms_after": (self.max_interval_ms * 10.0).round() / 10.0,
            "drops_after": drops_after - self.drops_before,
        })
    }

    pub fn line(&self, drops_after: f64) -> String {
        let s = |k: &str| self.at(k).map(|t| format!("{t:.0}")).unwrap_or_else(|| "-".into());
        format!(
            "switch [{}] on screen {} ms (ours {} · loaded {} · restart {} · rendered {} · first render {:.0} ms · worst render after {:.0} ms · worst frame {:.0} ms · drops {}) {}",
            self.why,
            s("on screen"),
            s("our code done"),
            s("file loaded"),
            s("playback restart"),
            s("first frame rendered"),
            self.first_render_ms,
            self.max_render_ms,
            self.max_interval_ms,
            drops_after - self.drops_before,
            self.file
        )
    }
}
