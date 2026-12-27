// SPDX-License-Identifier: GPL-3.0-or-later
//! The visualizers: what a file with no picture (no video, no cover) shows.
//! Each is a port of a version for the browser (WebGL; "the lab" in these
//! files): the same shaders, the same settings and defaults. The sound comes
//! from a second, quiet decode of the playing file (feed.rs), clocked by
//! mpv's `audio-pts`; in a blend both songs feed it. One picture glides into
//! the next on a spring; paused, the picture comes to rest and then nothing
//! more is drawn.


mod bars;
mod particles;
mod silk;
mod mesh;
pub mod song;
mod turntable;
mod spectrum;
mod vu;
pub mod canvas;
pub mod feed;
pub mod gl;
pub mod music;
pub mod params;
mod stage;
#[cfg(test)]
mod tests;

use feed::{Feed, Now};
use gl::{Look, Post};
use music::{Music, Spring};
use params::{KINDS, Values};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub use ah_video::AudioStream;

/// One sound heard now: a player's file, its audio stream, mpv's place in
/// the sound heard, its gain in a blend. The file and the place are one
/// moment's (`VideoEngine::heard_sounds`).
pub struct Sound {
    pub path: PathBuf,
    pub stream: AudioStream,
    pub pts: f64,
    pub gain: f32,
}

/// The song on screen, for the visualizers that show it whole.
#[derive(Clone, Default)]
pub struct SongInfo {
    pub path: PathBuf,
    /// Its audio stream, once heard (None: not heard yet: nothing is read).
    pub stream: Option<AudioStream>,
    pub title: String,
    pub position: f64,
    pub duration: f64,
}

/// The song the visualizers show: the one really heard. A moment with no
/// answer from mpv (its end, a seek, a picture after a long pause) is not
/// another song: the last one heard stays. When the file on screen changes,
/// the song before stays until the new one is heard (in a blend it is still
/// heard), for at most `WAIT` seconds; then nothing is shown until it is.
#[derive(Default)]
pub struct Hold {
    current: PathBuf,
    last: Option<(PathBuf, AudioStream)>,
    /// Seconds since the file on screen changed with nothing of it heard.
    waiting: f32,
    at: Option<Instant>,
}

impl Hold {
    pub const WAIT: f32 = 3.0;

    /// `song`, timed by the clock.
    pub fn song_now(&mut self, current: &Path, heard: Option<(PathBuf, AudioStream)>) -> Option<(PathBuf, AudioStream)> {
        let now = Instant::now();
        let dt = self.at.map_or(0.0, |t| (now - t).as_secs_f32());
        self.at = Some(now);
        self.song(current, heard, dt)
    }

    /// `current`: the file on screen; `heard`: the sound on screen this
    /// picture, if mpv answered; `dt`: since the last picture.
    pub fn song(&mut self, current: &Path, heard: Option<(PathBuf, AudioStream)>, dt: f32) -> Option<(PathBuf, AudioStream)> {
        if self.current != current {
            self.current = current.to_path_buf();
            self.waiting = 0.0;
        }
        match heard {
            Some(h) => {
                self.waiting = f32::NAN;
                self.last = Some(h);
            }
            // (NaN: something of this file has been heard)
            None if !self.waiting.is_nan() => {
                self.waiting += dt;
                if self.waiting > Self::WAIT {
                    self.last = None;
                }
            }
            None => {}
        }
        self.last.clone()
    }
}

pub struct Input {
    pub sounds: Vec<Sound>,
    /// How long reading mpv's clock took, ms (tests' log).
    pub read_ms: f64,
    pub paused: bool,
    pub speed: f64,
    pub dpr: f32,
    pub song: SongInfo,
}

/// What a scene draws from, this picture.
pub struct St<'a> {
    pub gl: &'a glow::Context,
    pub w: i32,
    pub h: i32,
    pub dpr: f32,
    pub dt: f32,
    pub now: Option<&'a Now>,
    pub music: &'a Music,
    pub p: &'a Values,
    pub playing: bool,
    pub silent_for: f32,
    pub song: &'a SongInfo,
    /// The sound jumped (a seek, another song): holds start again.
    pub jumped: bool,
}

pub trait Scene {
    unsafe fn draw(&mut self, st: &St, post: &mut Post) -> Result<(), String>;
    /// Nothing moves any more (paused and come to rest).
    fn settled(&self, st: &St) -> bool;
    /// How the picture is finished, and whether it is solid (multisampled).
    fn look(&self) -> (Look, bool);
    /// The words drawn under the glass, if any.
    fn text(&self) -> Option<glow::Texture>;
    /// What its meters show (the tests' probe): needles and PPM.
    fn probe(&self) -> Option<[f32; 4]> {
        None
    }
    /// Drawn this much finer than the window (a small window: thin metal).
    fn scale(&self, _w: i32) -> f32 {
        1.0
    }
    /// Let go of its video memory (it comes back when drawn again).
    unsafe fn let_go(&mut self, gl: &glow::Context);
    fn held(&self) -> u64;
    unsafe fn free(self: Box<Self>, gl: &glow::Context);
}

unsafe fn make(gl: &glow::Context, i: usize) -> Result<Box<dyn Scene>, String> {
    // (tests: AH_VIS_BREAK=<id> fails that one's build, as a driver might)
    if std::env::var("AH_VIS_BREAK").is_ok_and(|b| b == KINDS[i].id) {
        return Err("its shaders did not build (AH_VIS_BREAK)".into());
    }
    unsafe {
        Ok(match i {
            params::BARS => Box::new(bars::Bars::new(gl)?),
            params::SPECTRUM => Box::new(spectrum::Spectrum::new(gl)?),
            params::VU => Box::new(vu::Vu::new(gl)?),
            params::SILK => Box::new(silk::Silk::new(gl)?),
            params::TURNTABLE => Box::new(turntable::Turntable::new(gl)?),
            _ => Box::new(bars::Bars::new(gl)?),
        })
    }
}

/// One player's sound, followed: its feed and our clock of it.
struct Follow {
    feed: Feed,
    path: PathBuf,
    stream: AudioStream,
    heard: f64,
    used: bool,
    /// Not heard for this long, s.
    gone: f32,
}

pub struct Vis {
    follow: [Follow; 2],
    post: Post,
    scenes: Vec<Option<Box<dyn Scene>>>,
    fades: Vec<Spring>,
    pub active: usize,
    pub values: Vec<Values>,
    music: Music,
    last: Instant,
    silent_for: f32,
    /// Paused, and the picture has come to rest.
    pub settled: bool,
    /// The video memory was short: no multisampling until there is room.
    lean: bool,
    /// Nothing drawn since this long (its memory let go).
    pub idle: bool,
    log: Option<std::fs::File>,
    /// Visualizers this graphics driver could not build (shown as Bars),
    /// and those not yet told of.
    broken: Vec<bool>,
    newly_broken: Vec<usize>,
    /// No room for the targets: when, and how long until the next try.
    room_wait: Option<(Instant, std::time::Duration)>,
    /// Each visualizer's sliders as the picture shows them (`shown_values`).
    shown: Vec<std::collections::BTreeMap<&'static str, Spring>>,
    /// The tests' probe (AH_VIS_PROBE): each picture's meters and feed.
    probe: Option<std::fs::File>,
    /// Tests (AH_VIS_FLASH): every picture's light in 32 x 18 blocks, as
    /// the lab's flash check reads it.
    flash: Option<(std::io::BufWriter<std::fs::File>, Vec<u8>, Instant)>,
    /// The last picture's processor time, ms (tests).
    pub draw_ms: f64,
    /// How many sounds fed the last picture (2 in a blend).
    heard_now: usize,
}

impl Vis {
    pub unsafe fn new(gl: &glow::Context, active: usize, values: Vec<Values>) -> Result<Self, String> {
        let follow = || Follow { feed: Feed::new(), path: PathBuf::new(), stream: AudioStream::Nth(0), heard: 0.0, used: false, gone: 0.0 };
        let mut fades: Vec<Spring> = (0..KINDS.len()).map(|_| Spring::new(0.0, 9.0)).collect();
        // the first picture comes up from black, too
        fades[active] = Spring::new(0.0, 9.0);
        Ok(Vis {
            follow: [follow(), follow()],
            post: unsafe { Post::new(gl)? },
            scenes: (0..KINDS.len()).map(|_| None).collect(),
            fades,
            active,
            values,
            music: Music::new(),
            last: Instant::now(),
            silent_for: 0.0,
            settled: false,
            lean: false,
            idle: false,
            log: std::env::var_os("AH_VIS_LOG").and_then(|p| std::fs::File::create(p).ok()),
            probe: std::env::var_os("AH_VIS_PROBE").and_then(|p| std::fs::File::create(p).ok()),
            shown: vec![Default::default(); KINDS.len()],
            broken: vec![false; KINDS.len()],
            newly_broken: Vec::new(),
            room_wait: None,
            flash: std::env::var_os("AH_VIS_FLASH")
                .and_then(|p| std::fs::File::create(p).ok())
                .map(|f| (std::io::BufWriter::new(f), Vec::new(), Instant::now())),
            draw_ms: 0.0,
            heard_now: 0,
        })
    }

    /// Glide to another visualizer.
    pub fn choose(&mut self, i: usize) {
        if i < KINDS.len() {
            self.active = if self.broken[i] { params::BARS } else { i };
            self.settled = false;
        }
    }

    /// Shown at full from its first picture: the picture before it fades out
    /// over it (main.rs, `vis_refresh`), so it does not rise from black too.
    pub fn at_full(&mut self) {
        self.fades[self.active] = Spring::new(1.0, 9.0);
        self.settled = false;
    }

    /// Whether the fine analysis runs (Spectrum and Bars on Fine).
    fn fine_wanted(&self) -> bool {
        matches!(self.active, params::BARS | params::SPECTRUM) && self.values[self.active].fine()
    }

    /// The video memory is short: let go of everything that comes back by
    /// itself, and draw without multisampling until there is room again.
    pub unsafe fn let_go(&mut self, gl: &glow::Context) {
        unsafe {
            self.post.let_go(gl);
            for s in self.scenes.iter_mut().flatten() {
                s.let_go(gl);
            }
        }
        self.lean = true;
        self.post.samples = 0;
    }

    /// A picture's targets did not fit: tried again after 1 s, then 2, 4, up
    /// to 30; the picture comes back up from black, as after a rest.
    fn no_room(&mut self) {
        let wait = self.room_wait.map_or(Duration::from_secs(1), |(_, d)| (d * 2).min(Duration::from_secs(30)));
        self.room_wait = Some((Instant::now(), wait));
        for f in &mut self.fades {
            *f = Spring::new(0.0, 9.0);
        }
    }

    /// There is room again.
    pub fn room_again(&mut self) {
        self.room_wait = None;
        if self.lean {
            self.lean = false;
            self.post.samples = 4;
            self.post.stale = true;
        }
    }

    /// Not shown (a file with a picture): its memory and its decoders go.
    pub unsafe fn rest(&mut self, gl: &glow::Context) {
        if self.idle {
            return;
        }
        self.idle = true;
        unsafe {
            self.post.let_go(gl);
            for s in self.scenes.iter_mut().flatten() {
                s.let_go(gl);
            }
        }
        for f in &mut self.follow {
            f.feed.close();
            f.path = PathBuf::new();
        }
        // (shown again, it comes up from black)
        for f in &mut self.fades {
            *f = Spring::new(0.0, 9.0);
        }
    }

    /// A visualizer's settings as its picture shows them: a slider's new value
    /// (a stop in Settings, a reset, the panel) is glided to on a critically
    /// damped spring, so a camera or a height never jumps. Counts that build
    /// the picture anew (bars across and deep, lines) and choices change at
    /// once. Also whether one is still on its way.
    fn shown_values(&mut self, i: usize, dt: f32) -> (Values, bool) {
        const AT_ONCE: [&str; 5] = ["across", "deep", "deepFine", "lines", "linesFine"];
        let mut v = self.values[i].clone();
        let mut moving = false;
        for p in KINDS[i].params.iter().filter(|p| p.options.is_empty() && !AT_ONCE.contains(&p.id)) {
            let to = self.values[i].get(p.id) as f32;
            let s = self.shown[i].entry(p.id).or_insert_with(|| Spring::new(to, 12.0));
            s.step(to, dt);
            let near = (p.max - p.min) as f32 * 1e-4;
            if (s.x - to).abs() < near && s.v.abs() < near * 10.0 {
                (s.x, s.v) = (to, 0.0);
            } else {
                moving = true;
            }
            v.0.insert(p.id, s.x as f64);
        }
        (v, moving)
    }

    /// Visualizers found unbuildable since the last call (to be told once).
    pub fn take_broken(&mut self) -> Vec<usize> {
        std::mem::take(&mut self.newly_broken)
    }

    /// Whether this one can be shown (it was built, or not tried yet).
    pub fn can_show(&self, i: usize) -> bool {
        !self.broken.get(i).copied().unwrap_or(true)
    }

    /// One line for the tests: which, its memory, its last picture's time.
    pub fn report(&self) -> String {
        format!(
            "vis {} held {:.1} MB draw {:.2} ms settled {} lean {} idle {} sounds {} at {:.3}",
            KINDS[self.active].id,
            self.held() as f64 / 1048576.0,
            self.draw_ms,
            self.settled,
            self.lean,
            self.idle,
            self.heard_now,
            self.follow.iter().find(|f| f.used).map_or(f64::NAN, |f| f.heard)
        )
    }

    /// Video memory held now, bytes.
    pub fn held(&self) -> u64 {
        self.post.held() + self.scenes.iter().flatten().map(|s| s.held()).sum::<u64>()
    }

    /// One picture into `fbo` (w x h).
    pub unsafe fn draw(&mut self, gl: &glow::Context, fbo: u32, w: i32, h: i32, input: &Input) -> Result<(), String> {
        let t0 = Instant::now();
        let dt = self.last.elapsed().as_secs_f64().clamp(0.0005, 0.1);
        self.last = t0;
        self.idle = false;
        // each sound on a feed of its own, kept by its file
        for f in &mut self.follow {
            f.used = false;
        }
        let mut heard: Vec<(Now, f32)> = Vec::new();
        let mut jumped = false;
        // (the feed of the song on screen, for the log)
        let mut first: Option<usize> = None;
        // (the song on screen was heard this picture: the tests' probe)
        let mut first_heard = false;
        for s in &input.sounds {
            // its own feed; else an idle one; else one whose sound has gone
            // (a song change: the old song keeps its feed while it is heard)
            let k = self
                .follow
                .iter()
                .position(|f| !f.used && f.path == s.path)
                .or_else(|| self.follow.iter().position(|f| !f.used && f.path.as_os_str().is_empty()))
                .or_else(|| {
                    (0..self.follow.len())
                        .filter(|&k| !self.follow[k].used && !input.sounds.iter().any(|o| o.path == self.follow[k].path))
                        .max_by(|&a, &b| self.follow[a].gone.total_cmp(&self.follow[b].gone))
                });
            let Some(k) = k else { continue };
            first.get_or_insert(k);
            let f = &mut self.follow[k];
            f.used = true;
            f.gone = 0.0;
            if f.path != s.path || f.stream != s.stream {
                jumped |= k == first.unwrap_or(k);
                crate::trace::trace(&format!("visualizer: listening to {} at {:.3} s (stream {:?}, feed {k}, gain {:.2})", s.path.display(), s.pts, s.stream, s.gain));
                f.path = s.path.clone();
                f.stream = s.stream;
                f.heard = s.pts;
                f.feed.open(&s.path, s.stream, f.heard);
            }
            let p = s.pts;
            if !input.paused {
                f.heard += dt * input.speed;
            }
            // mpv's clock moves in small steps: followed, not copied (paused,
            // the moment paused on stays: only a seek moves it)
            let off = p - f.heard;
            if off.abs() > 0.12 {
                f.heard = p;
                jumped |= first == Some(k);
            } else if !input.paused {
                f.heard += off * (1.0 - (-dt / 0.15).exp());
            }
            if let Some(n) = f.feed.at(f.heard) {
                first_heard |= first == Some(k);
                heard.push((n, s.gain));
            }
        }
        // a sound no longer heard: its feed goes after half a second (in a
        // song change the old one may be missing for a picture or two)
        let fine = self.fine_wanted();
        for f in &mut self.follow {
            if !f.used && !f.path.as_os_str().is_empty() {
                f.gone += dt as f32;
                if f.gone > 0.5 {
                    f.feed.close();
                    f.path = PathBuf::new();
                }
            }
            f.feed.set_fine(fine);
        }
        self.heard_now = heard.len();
        let mut it = heard.into_iter();
        // paused, the moment paused on is kept (as the lab does: the meters
        // stay where they are); what flows with time (the music's springs,
        // the stage, Silk, the record's light) hears nothing
        let now = Now::blend(it.next(), it.next());
        let live = if input.paused { None } else { now.clone() };
        let dtf = dt as f32;
        let loud = live.as_ref().is_some_and(|n| n.f.vu.iter().chain(&n.f.rms).any(|v| *v > 1e-5));
        self.silent_for = if loud { 0.0 } else { self.silent_for + dtf };
        self.music.step(live.as_ref(), dtf, self.silent_for > 0.25);

        unsafe {
            use glow::HasContext;
            gl.bind_framebuffer(glow::FRAMEBUFFER, std::num::NonZeroU32::new(fbo).map(glow::NativeFramebuffer));
            gl.viewport(0, 0, w, h);
            gl.disable(glow::SCISSOR_TEST);
            gl.disable(glow::BLEND);
            gl.clear_color(0.0, 0.0, 0.0, 1.0);
            gl.clear(glow::COLOR_BUFFER_BIT);
        }
        // no room for the picture's targets: tried again after a while, not
        // every picture (the player made room meanwhile: main.rs, make_room);
        // the wait doubles until a whole picture is drawn
        if let Some((at, wait)) = self.room_wait {
            if at.elapsed() < wait {
                return Ok(());
            }
        }
        let tried = self.room_wait.is_some();
        // one scale for every visualizer in this picture (in a glide the
        // Turntable's finer one): the targets are not made again each time
        let scale = (0..KINDS.len())
            .filter(|&i| i == self.active || self.fades[i].x >= 0.004)
            .filter_map(|i| self.scenes[i].as_ref().map(|s| s.scale(w)))
            .fold(1.0f32, f32::max)
            .min((8.3e6 / (w as f32 * h as f32)).sqrt());
        if let Err(e) = unsafe { self.post.resize(gl, w, h, scale) } {
            self.no_room();
            return Err(e);
        }
        let mut busy = false;
        let mut any_solid = false;
        for i in 0..KINDS.len() {
            let want = if i == self.active { 1.0 } else { 0.0 };
            // (a long picture, the first build of a visualizer, slows the
            // glide down rather than letting it jump)
            let fade = self.fades[i].step(want, dtf.min(1.0 / 30.0));
            if (fade - want).abs() > 0.002 || self.fades[i].v.abs() > 0.002 {
                busy = true;
            }
            if fade < 0.004 && i != self.active {
                // gone from the picture: its video memory goes back (the
                // scene itself stays, so a pick back glides without a stall)
                if let Some(s) = self.scenes[i].as_mut()
                    && s.held() > 0
                {
                    unsafe { s.let_go(gl) };
                }
                continue;
            }
            if self.broken[i] {
                continue;
            }
            if self.scenes[i].is_none() {
                let t = Instant::now();
                match unsafe { make(gl, i) } {
                    Ok(s) => {
                        self.scenes[i] = Some(s);
                        crate::trace::trace(&format!("visualizer: {} made in {:.1} ms", KINDS[i].id, t.elapsed().as_secs_f64() * 1000.0));
                    }
                    // (this graphics driver cannot build it: never tried
                    // again; Soundstage Bars shows in its place)
                    Err(e) if i != params::BARS => {
                        crate::trace::trace(&format!("visualizer: {} cannot be built: {e}", KINDS[i].title));
                        self.broken[i] = true;
                        self.newly_broken.push(i);
                        if self.active == i {
                            self.active = params::BARS;
                        }
                        continue;
                    }
                    Err(e) => return Err(format!("{}: {e}", KINDS[i].title)),
                }
            }
            let (shown, moving) = self.shown_values(i, dtf);
            busy |= moving;
            let scene = self.scenes[i].as_mut().unwrap();
            let st = St {
                gl,
                w,
                h,
                dpr: input.dpr,
                dt: dtf,
                now: now.as_ref(),
                music: &self.music,
                p: &shown,
                playing: !input.paused,
                silent_for: self.silent_for,
                song: &input.song,
                jumped,
            };
            let (look, solid) = scene.look();
            any_solid |= solid;
            unsafe {
                let t = Instant::now();
                if let Err(e) = scene.draw(&st, &mut self.post) {
                    if e == gl::NO_ROOM {
                        self.no_room();
                    }
                    return Err(e);
                }
                let ms = t.elapsed().as_secs_f64() * 1000.0;
                if ms > 8.0 {
                    crate::trace::trace(&format!("visualizer: {} drew in {ms:.1} ms", KINDS[i].id));
                }
                self.post.end(gl, fbo, w, h, fade.clamp(0.0, 1.0), look, scene.text());
            }
            if i == self.active && !scene.settled(&st) {
                busy = true;
            }
        }
        if !any_solid {
            unsafe { self.post.let_go_ms(gl) };
        }
        // (a whole picture: the wait for room starts again from a second)
        if tried {
            self.room_wait = None;
        }
        self.settled = input.paused && !busy;
        self.draw_ms = t0.elapsed().as_secs_f64() * 1000.0;
        if let Some((f, px, t)) = self.flash.as_mut() {
            unsafe { flash_blocks(gl, fbo, w, h, px, f, t.elapsed().as_secs_f64()) };
        }
        if let Some(f) = self.log.as_mut() {
            use std::io::Write;
            let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
            let k = first.unwrap_or(0);
            let (n, ms) = self.follow[k].feed.stats();
            let pts = input.sounds.first().map_or(f64::NAN, |s| s.pts);
            let peak = live.as_ref().map_or(f32::NAN, |n| n.f.sample_peak[0].max(n.f.sample_peak[1]));
            let file = input.sounds.first().map(|s| s.path.file_name().unwrap_or_default().to_string_lossy().into_owned()).unwrap_or_default();
            let _ = writeln!(f, "{wall:.4} {pts:.4} {:.4} {peak:.4} {:.2} {:.3} {:.2} {n} {ms:.0} {file}", self.follow[k].heard, dt * 1000.0, input.read_ms, self.draw_ms);
        }
        if let Some(f) = self.probe.as_mut() {
            use std::io::Write;
            let wall = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
            let m = self.scenes[self.active].as_ref().and_then(|s| s.probe()).unwrap_or([f32::NAN; 4]);
            let k = first.unwrap_or(0);
            let pts = input.sounds.first().map_or(f64::NAN, |s| s.pts);
            let file = self.follow[k].path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let _ = writeln!(
                f,
                "{wall:.4} {} {} {:.4} {:.4} {:.3} {:.3} {} {:.4} {pts:.4} {:.5} {file}",
                input.paused as u8,
                KINDS[self.active].id,
                m[0],
                m[1],
                m[2],
                m[3],
                first_heard as u8,
                self.follow[k].heard,
                dt
            );
        }
        Ok(())
    }

    pub unsafe fn free(self, gl: &glow::Context) {
        unsafe {
            for s in self.scenes.into_iter().flatten() {
                s.free(gl);
            }
            self.post.free(gl);
        }
    }
}

/// Tests: the picture's relative luminance in 32 x 18 blocks (every third
/// pixel, sRGB decoded), one line a picture: its time, then the blocks. The
/// same reading as the lab's flash check.
unsafe fn flash_blocks(gl: &glow::Context, fbo: u32, w: i32, h: i32, px: &mut Vec<u8>, f: &mut impl std::io::Write, t: f64) {
    use glow::HasContext;
    let (wu, hu) = (w.max(1) as usize, h.max(1) as usize);
    px.resize(wu * hu * 4, 0);
    unsafe {
        gl.bind_framebuffer(glow::READ_FRAMEBUFFER, std::num::NonZeroU32::new(fbo).map(glow::NativeFramebuffer));
        gl.pixel_store_i32(glow::PACK_ALIGNMENT, 4);
        gl.read_pixels(0, 0, w, h, glow::RGBA, glow::UNSIGNED_BYTE, glow::PixelPackData::Slice(Some(px)));
    }
    let lin: Vec<f32> = (0..256)
        .map(|i| {
            let v = i as f32 / 255.0;
            if v <= 0.04045 { v / 12.92 } else { ((v + 0.055) / 1.055).powf(2.4) }
        })
        .collect();
    let (bx, by) = (32usize, 18usize);
    let mut s = vec![0f32; bx * by];
    let mut n = vec![0f32; bx * by];
    for y in (0..hu).step_by(3) {
        // (GL rows run bottom up; blocks are counted from the top, as on screen)
        let b0 = ((hu - 1 - y) * by / hu) * bx;
        for x in (0..wu).step_by(3) {
            let i = 4 * (y * wu + x);
            let b = b0 + x * bx / wu;
            s[b] += 0.2126 * lin[px[i] as usize] + 0.7152 * lin[px[i + 1] as usize] + 0.0722 * lin[px[i + 2] as usize];
            n[b] += 1.0;
        }
    }
    let _ = write!(f, "{t:.4}");
    for (a, c) in s.iter().zip(&n) {
        let _ = write!(f, " {:.4}", a / c.max(1.0));
    }
    let _ = writeln!(f);
}
