// SPDX-License-Identifier: GPL-3.0-or-later
//! Seek-bar hover thumbnails, thumbfast-style: a second, silent mpv that
//! decodes on the CPU (no second GPU decoder, little memory), seeks where
//! the pointer is, and renders through the same GL context into a small
//! texture the compositor draws above the seek bar. One seek in flight at a
//! time; only the newest wanted time is kept, so fast pointer moves never
//! queue up.

use std::path::{Path, PathBuf};
use std::time::Instant;

use ah_video::mpv::MpvEngine;
use ah_video::{EngineEvent, NativeDisplay, Seek, SeekPrecision, VideoEngine, Wakeup};

/// mpv's downscaler for the preview. The preview is almost always a big
/// picture made small (4K to 400 px is a tenth): bilinear then reads 2x2 of
/// every 10x10 source pixels, and thin lines break into stairs and dashes
/// (sharp, but badly aliased). mpv refuses correct downscaling with bilinear,
/// so that choice shrinks with Hermite (mpv's own default downscaler); the
/// others are wide filters already. With correct-downscaling each filter widens
/// to the step, in linear light.
pub fn dscale(scaler: &str) -> &str {
    if scaler == "bilinear" { "hermite" } else { scaler }
}

pub struct Thumbnailer {
    pub engine: MpvEngine,
    attached: bool,
    file: Option<PathBuf>,
    /// mpv has the file open: a seek sent before that is dropped
    loaded: bool,
    wanted: Option<f64>,
    in_flight: Option<f64>,
    /// time of the frame now in the texture
    pub shown: Option<f64>,
    exact: bool,
    last_request: Instant,
}

impl Thumbnailer {
    pub fn new(scaler: &str, exact: bool, wakeup: Wakeup) -> Option<Self> {
        let opts: [(&str, &str); 19] = [
            ("hwdec", "no"),
            // (its renderer would try every graphics interop there is, for
            // nothing, and the film stood still for it at the first hover)
            ("gpu-hwdec-interop", "no"),
            ("aid", "no"),
            ("sid", "no"),
            ("audio", "no"),
            ("ao", "null"),
            ("pause", "yes"),
            ("keep-open", "always"),
            ("cache", "no"),
            ("demuxer-readahead-secs", "0"),
            ("vd-lavc-skiploopfilter", "all"),
            ("vd-lavc-threads", "2"),
            ("hr-seek", if exact { "yes" } else { "no" }),
            ("scale", scaler),
            ("dscale", dscale(scaler)),
            ("correct-downscaling", "yes"),
            ("linear-downscaling", "yes"),
            ("osd-level", "0"),
            ("sub-visibility", "no"),
        ];
        let mut engine = MpvEngine::new(&opts).ok()?;
        engine.set_wakeup(wakeup);
        Some(Self {
            engine,
            attached: false,
            file: None,
            loaded: false,
            wanted: None,
            in_flight: None,
            shown: None,
            exact,
            last_request: Instant::now(),
        })
    }

    pub fn set_exact(&mut self, exact: bool) {
        self.exact = exact;
        let _ = self.engine.expert_option("hr-seek", if exact { "yes" } else { "no" });
    }

    pub fn set_scaler(&mut self, scaler: &str) {
        let _ = self.engine.expert_option("scale", scaler);
        let _ = self.engine.expert_option("dscale", dscale(scaler));
    }

    pub fn ensure_gl(&mut self, get_proc: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void) {
        if !self.attached {
            self.attached = self.engine.attach_gl(get_proc, NativeDisplay::None).is_ok();
        }
    }

    pub fn open(&mut self, path: &Path) {
        if self.file.as_deref() == Some(path) {
            return;
        }
        self.file = Some(path.to_path_buf());
        self.loaded = false;
        self.shown = None;
        self.in_flight = None;
        let _ = self.engine.load(path, None);
    }

    /// The pointer is over `t` seconds: remember it, seek when free.
    pub fn want(&mut self, t: f64) {
        self.wanted = Some(t);
        self.pump();
    }

    fn pump(&mut self) {
        // the first hover on a file comes while it still loads: mpv drops a
        // seek then, and its first frame was marked as the hovered time
        // (often black) until the pointer moved; keep the time until it opens
        if !self.loaded {
            return;
        }
        let Some(t) = self.wanted else { return };
        if self.in_flight.is_some() && self.last_request.elapsed().as_millis() < 500 {
            return;
        }
        if self.shown.map(|s| (s - t).abs() < 0.05).unwrap_or(false) {
            self.wanted = None;
            return;
        }
        let p = if self.exact { SeekPrecision::Exact } else { SeekPrecision::Keyframe };
        self.engine.seek(Seek::Absolute(t), p);
        self.in_flight = Some(t);
        self.wanted = None;
        self.last_request = Instant::now();
    }

    pub fn poll(&mut self) {
        for ev in self.engine.poll() {
            match ev {
                EngineEvent::FileLoaded => {
                    self.loaded = true;
                    self.pump();
                }
                EngineEvent::PlaybackRestart => {
                    if let Some(t) = self.in_flight.take() {
                        self.shown = Some(t);
                    }
                    self.pump();
                }
                _ => {}
            }
        }
    }

    pub fn detach(&mut self) {
        self.engine.detach_gl();
        self.attached = false;
    }
}

#[cfg(test)]
mod tests {
    use super::dscale;

    #[test]
    fn the_preview_never_shrinks_with_bilinear() {
        // mpv refuses correct downscaling with bilinear: the stair-stepped preview
        assert_eq!(dscale("bilinear"), "hermite");
        assert_eq!(dscale("lanczos"), "lanczos");
        assert_eq!(dscale("ewa_lanczossharp"), "ewa_lanczossharp");
    }
}
