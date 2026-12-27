// SPDX-License-Identifier: GPL-3.0-or-later
//! A few pictures of a video, read beside the one that plays: brightness
//! only, some columns made one, every line as it is in the file, decoded on
//! the processor. Used to look whether it has comb lines. Everything here
//! waits, so it belongs on a thread of its own.

use std::ffi::{CStr, c_void};
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use super::{check, cstr, ffi};
use crate::{EngineError, Result};

/// A video that says nothing for this long is not read (a network folder
/// that is gone).
const PATIENCE: Duration = Duration::from_secs(20);

/// What `Reader::open` says of a video whose rate was not wanted.
pub const OTHER_RATE: &str = "another rate";

struct Bell(Mutex<bool>, Condvar);

unsafe extern "C" fn ring(d: *mut c_void) {
    let b = unsafe { &*(d as *const Bell) };
    *b.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
    b.1.notify_one();
}

/// One picture, brightness only.
pub struct Picture<'a> {
    pub data: &'a [u8],
    pub width: usize,
    pub height: usize,
    pub stride: usize,
    /// So many columns of the file are one here.
    pub columns: usize,
    /// The file says that it is woven of two fields; true: the top one is first.
    pub marked: Option<bool>,
}

pub struct Reader {
    handle: *mut ffi::mpv_handle,
    render: *mut ffi::mpv_render_context,
    // (boxed: mpv holds its address)
    bell: Box<Bell>,
    stop: Arc<AtomicBool>,
    tallest: usize,
    buf: Vec<u8>,
    columns: usize,
    hook: u64,
    pub width: usize,
    pub height: usize,
    pub duration: f64,
    pub fps: f64,
    /// its pictures' format in memory, as mpv names it
    pub format: String,
}

// (only ever used by the thread that has it)
unsafe impl Send for Reader {}

impl Reader {
    /// Open it and learn its size. None of it is shown, and no sound is
    /// touched. `stop` ends every wait. One that has more lines than
    /// `tallest` is not read at all (not one picture of it is decoded), nor is
    /// one whose frames a second `rate` does not want.
    pub fn open(path: &Path, threads: usize, tallest: usize, rate: impl Fn(f64) -> bool, stop: Arc<AtomicBool>) -> Result<Reader> {
        let handle = unsafe { ffi::mpv_create() };
        if handle.is_null() {
            return Err(EngineError("mpv_create failed".into()));
        }
        let mut r = Reader {
            handle,
            render: ptr::null_mut(),
            bell: Box::new(Bell(Mutex::new(false), Condvar::new())),
            stop,
            tallest,
            buf: Vec::new(),
            columns: 1,
            hook: 0,
            width: 0,
            height: 0,
            duration: 0.0,
            fps: 0.0,
            format: String::new(),
        };
        let threads = threads.to_string();
        for (k, v) in [
            ("vo", "libmpv"),
            ("hwdec", "no"),
            ("audio", "no"),
            ("ao", "null"),
            ("sid", "no"),
            ("sub-auto", "no"),
            ("audio-file-auto", "no"),
            ("cover-art-auto", "no"),
            ("audio-display", "no"),
            ("pause", "yes"),
            ("idle", "yes"),
            ("keep-open", "always"),
            ("untimed", "yes"),
            ("framedrop", "no"),
            ("cache", "no"),
            ("demuxer-readahead-secs", "0"),
            ("vd-lavc-threads", &threads),
            ("hr-seek-framedrop", "no"),
            ("deinterlace", "no"),
            ("osd-level", "0"),
            ("video-rotate", "no"),
            // (every line of the file is one line of the picture)
            ("keepaspect", "no"),
            ("resume-playback", "no"),
            ("terminal", "no"),
            ("osc", "no"),
            ("ytdl", "no"),
            ("load-stats-overlay", "no"),
            ("load-console", "no"),
            ("load-auto-profiles", "no"),
            ("load-select", "no"),
            ("load-positioning", "no"),
            ("load-commands", "no"),
            ("load-context-menu", "no"),
        ] {
            // (one an older mpv does not have is no loss)
            unsafe { ffi::mpv_set_option_string(handle, cstr(k).as_ptr(), cstr(v).as_ptr()) };
        }
        check(unsafe { ffi::mpv_initialize(handle) }, "mpv_initialize")?;
        let mut params = [
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_API_TYPE, data: c"sw".as_ptr() as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_INVALID, data: ptr::null_mut() },
        ];
        check(unsafe { ffi::mpv_render_context_create(&mut r.render, handle, params.as_mut_ptr()) }, "render context")?;
        let bell = &*r.bell as *const Bell as *mut c_void;
        unsafe {
            ffi::mpv_render_context_set_update_callback(r.render, Some(ring), bell);
            ffi::mpv_set_wakeup_callback(handle, Some(ring), bell);
        }
        // (its tracks are known there, and no decoder is made yet)
        check(unsafe { ffi::mpv_hook_add(handle, 0, c"on_preloaded".as_ptr(), 0) }, "hook")?;
        r.command(&["loadfile", &path.to_string_lossy()])?;
        r.opened()?;
        if !rate(r.fps) {
            return Err(EngineError(OTHER_RATE.into()));
        }
        check(unsafe { ffi::mpv_hook_continue(handle, r.hook) }, "hook")?;
        // (its first picture says how large it is)
        r.until_there()?;
        let number = |n: &str| r.text(n).and_then(|t| t.parse::<f64>().ok()).unwrap_or(0.0);
        let (w, h) = ((number("video-params/w") / r.columns as f64).floor(), number("video-params/h"));
        let duration = number("duration");
        r.format = r.text("video-dec-params/pixelformat").unwrap_or_default();
        if w < 1.0 || h < 1.0 {
            return Err(EngineError("no picture".into()));
        }
        (r.width, r.height, r.duration) = (w as usize, h as usize, duration);
        Ok(r)
    }

    fn command(&self, args: &[&str]) -> Result<()> {
        let c: Vec<_> = args.iter().map(|a| cstr(a)).collect();
        let mut p: Vec<_> = c.iter().map(|a| a.as_ptr()).collect();
        p.push(ptr::null());
        check(unsafe { ffi::mpv_command(self.handle, p.as_mut_ptr()) }, args[0])
    }

    fn text(&self, name: &str) -> Option<String> {
        let p = unsafe { ffi::mpv_get_property_string(self.handle, cstr(name).as_ptr()) };
        if p.is_null() {
            return None;
        }
        let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
        unsafe { ffi::mpv_free(p as *mut c_void) };
        Some(s)
    }

    /// Something happened, or a moment passed.
    fn wait(&self, since: Instant) -> Result<()> {
        if self.stop.load(Ordering::Relaxed) || since.elapsed() > PATIENCE {
            return Err(EngineError("stopped".into()));
        }
        let mut rung = self.bell.0.lock().unwrap_or_else(|e| e.into_inner());
        if !*rung {
            rung = self.bell.1.wait_timeout(rung, Duration::from_millis(50)).unwrap_or_else(|e| e.into_inner()).0;
        }
        *rung = false;
        Ok(())
    }

    /// The picture mpv has ready, into `buf`. True: a new one of the video.
    fn draw(&mut self) -> bool {
        if unsafe { ffi::mpv_render_context_update(self.render) } & ffi::MPV_RENDER_UPDATE_FRAME == 0 {
            return false;
        }
        let mut info = ffi::mpv_render_frame_info::default();
        let p = ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_NEXT_FRAME_INFO, data: &mut info as *mut _ as *mut c_void };
        unsafe { ffi::mpv_render_context_get_info(self.render, p) };
        let there = self.width > 0;
        let new = info.flags & ffi::MPV_RENDER_FRAME_INFO_PRESENT != 0 && info.flags & (ffi::MPV_RENDER_FRAME_INFO_REDRAW | ffi::MPV_RENDER_FRAME_INFO_REPEAT) == 0;
        // (let go of, before its size is known and when it is none)
        let mut skip: i32 = !(there && new) as i32;
        let (w, h) = if there { (self.width, self.height) } else { (16, 16) };
        let mut stride = (w * 4).next_multiple_of(64);
        if self.buf.len() < stride * h + 64 {
            self.buf = vec![0; stride * h + 64];
        }
        let at = self.buf.as_ptr().align_offset(64);
        let mut size = [w as i32, h as i32];
        let mut block: i32 = 0;
        let mut params = [
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_SW_SIZE, data: size.as_mut_ptr() as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_SW_FORMAT, data: c"rgb0".as_ptr() as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_SW_STRIDE, data: &mut stride as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_SW_POINTER, data: unsafe { self.buf.as_mut_ptr().add(at) } as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME, data: &mut block as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_SKIP_RENDERING, data: &mut skip as *mut _ as *mut c_void },
            ffi::mpv_render_param { type_: ffi::MPV_RENDER_PARAM_INVALID, data: ptr::null_mut() },
        ];
        let ok = unsafe { ffi::mpv_render_context_render(self.render, params.as_mut_ptr()) } >= 0;
        if !(ok && there && new) {
            return false;
        }
        // one byte a pixel, in place
        let b = &mut self.buf[at..];
        for y in 0..h {
            for x in 0..w {
                b[y * w + x] = b[y * stride + x * 4];
            }
        }
        if at > 0 {
            self.buf.copy_within(at..at + w * h, 0);
        }
        true
    }

    /// Until its tracks are known: Err for one without a film's picture, or
    /// with one that is too tall.
    fn opened(&mut self) -> Result<()> {
        let t0 = Instant::now();
        let hook = loop {
            let ev = unsafe { &*ffi::mpv_wait_event(self.handle, 0.0) };
            match ev.event_id {
                ffi::MPV_EVENT_NONE => self.wait(t0)?,
                ffi::MPV_EVENT_HOOK => break ev.data as *const ffi::mpv_event_hook,
                ffi::MPV_EVENT_END_FILE | ffi::MPV_EVENT_SHUTDOWN => return Err(EngineError("it can't be read".into())),
                _ => {}
            }
        };
        self.hook = unsafe { (*hook).id };
        let n = self.text("track-list/count").and_then(|t| t.parse::<usize>().ok()).unwrap_or(0);
        let of = |i: usize, what: &str| self.text(&format!("track-list/{i}/{what}")).unwrap_or_default();
        let Some(i) = (0..n).find(|i| of(*i, "type") == "video" && of(*i, "albumart") != "yes") else {
            return Err(EngineError("no film in it".into()));
        };
        let number = |what: &str| of(i, what).parse::<f64>().unwrap_or(0.0);
        let (w, h, fps) = (number("demux-w"), number("demux-h"), number("demux-fps"));
        if h > self.tallest as f64 {
            return Err(EngineError("too tall".into()));
        }
        // brightness is all it needs, and a quarter or a half of the columns
        // (all of this in one go, before anything else touches the picture)
        (self.columns, self.fps) = (if w > 1024.0 { 4 } else { 2 }, fps);
        self.set("vf", &format!("lavfi=[scale=trunc(iw/{}):ih:flags=area,format=gray]", self.columns))
    }

    /// Until mpv stands where it was sent (paused). True: a picture came.
    fn until_there(&mut self) -> Result<bool> {
        let t0 = Instant::now();
        let mut drawn = false;
        let mut there = false;
        loop {
            drawn |= self.draw();
            loop {
                let ev = unsafe { &*ffi::mpv_wait_event(self.handle, 0.0) };
                match ev.event_id {
                    ffi::MPV_EVENT_NONE => break,
                    ffi::MPV_EVENT_PLAYBACK_RESTART => there = true,
                    // (its pictures so far were those of the place before)
                    ffi::MPV_EVENT_SEEK => drawn = false,
                    ffi::MPV_EVENT_END_FILE | ffi::MPV_EVENT_SHUTDOWN => return Err(EngineError("it can't be read".into())),
                    _ => {}
                }
            }
            if there {
                return Ok(drawn | self.draw());
            }
            self.wait(t0)?;
        }
    }

    fn marked(&self) -> Option<bool> {
        let yes = |n: &str| self.text(n).as_deref() == Some("yes");
        yes("video-frame-info/interlaced").then(|| yes("video-frame-info/tff"))
    }

    /// The pictures from `at` on, one after the other, until `each` says
    /// false. `exact`: from the very picture there, else from the nearest one
    /// that can be read by itself. The times of the first and of the last.
    pub fn look(&mut self, at: f64, exact: bool, mut each: impl FnMut(Picture) -> bool) -> Result<(f64, f64)> {
        self.set("pause", "yes")?;
        self.command(&["seek", &format!("{at:.3}"), if exact { "absolute+exact" } else { "absolute+keyframes" }])?;
        let mut first = self.until_there()?;
        let now = |r: &Reader| r.text("time-pos").and_then(|t| t.parse::<f64>().ok());
        let from = now(self).unwrap_or(at);
        let t0 = Instant::now();
        let (mut playing, mut n) = (false, 0);
        loop {
            if std::mem::take(&mut first) || self.draw() {
                let marked = self.marked();
                n += 1;
                if !each(Picture { data: &self.buf[..self.width * self.height], width: self.width, height: self.height, stride: self.width, columns: self.columns, marked }) {
                    break;
                }
            } else if playing {
                self.wait(t0)?;
            }
            if !playing {
                playing = true;
                self.set("pause", "no")?;
            }
            loop {
                let ev = unsafe { &*ffi::mpv_wait_event(self.handle, 0.0) };
                if ev.event_id == ffi::MPV_EVENT_NONE {
                    break;
                }
            }
            // (its end)
            if self.text("eof-reached").as_deref() == Some("yes") && !self.draw() {
                break;
            }
        }
        self.set("pause", "yes")?;
        let to = now(self).unwrap_or(from).max(from);
        // (some files count their fields: 50 or 60 a second, and give 25 or
        // 30 frames. mpv's time is a picture or two ahead of the last one)
        if (45.0..65.0).contains(&self.fps) && n >= 7 && (1.7..3.0).contains(&((to - from) / (n - 1) as f64 * self.fps)) {
            self.fps /= 2.0;
        }
        Ok((from, to))
    }

    fn set(&self, key: &str, value: &str) -> Result<()> {
        check(unsafe { ffi::mpv_set_property_string(self.handle, cstr(key).as_ptr(), cstr(value).as_ptr()) }, key)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        unsafe {
            if !self.render.is_null() {
                ffi::mpv_render_context_set_update_callback(self.render, None, ptr::null_mut());
                ffi::mpv_render_context_free(self.render);
            }
            ffi::mpv_set_wakeup_callback(self.handle, None, ptr::null_mut());
            ffi::mpv_terminate_destroy(self.handle);
        }
    }
}
