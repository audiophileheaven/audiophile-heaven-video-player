// SPDX-License-Identifier: GPL-3.0-or-later
//! Dolby Vision without a fallback picture (profile 5; AV1's profile 10 when
//! its file says so): the picture is stored in colours of its own, and only
//! the numbers beside each frame say what they are. mpv's `gpu` renderer
//! drops them, and the film comes out green and red.
//!
//! The picture stays where it is, on the graphics card. Its numbers come to us
//! through FFmpeg's `showinfo` filter, which changes nothing and writes what
//! stands beside each frame into mpv's log. A shader (dolby.glsl) at the very
//! beginning of mpv's drawing applies them, with those of the frame that is
//! drawn, and what mpv gets is an ordinary HDR10 picture: everything after
//! that is as for any other.
//!
//! Filter and shader have to be in before the first picture, so mpv is stopped
//! for a moment when a file is open and none of it decoded yet (its hook
//! "on_preloaded"). That is answered by a client of its own on a thread of its
//! own, which also reads the log: the window's thread may never wait for mpv
//! while it draws. Any other film costs a few questions there, and nothing
//! after.

use super::*;
use std::collections::VecDeque;
use std::io::{Read, Seek as _, SeekFrom};
use std::sync::atomic::AtomicU32;
use std::sync::{Condvar, Mutex, MutexGuard, Weak};

/// The numbers written out, under this player's own name; then the picture
/// declared as what the shader makes of it.
fn filter(id: u32) -> String {
    format!("@ahdolby:lavfi=[{TAG}{id}=checksum=0],format=colormatrix=bt.2020-ncl:colorlevels=full:primaries=bt.2020:gamma=pq:dolbyvision=no")
}
const TAG: &str = "showinfo@ah";
const SHADER: &str = include_str!("dolby.glsl");
/// Where the shader finds its numbers (mpv's own blocks are numbered from 0).
const BINDING: u32 = 13;
/// Four numbers each; dolby.glsl says which.
const LENGTH: usize = 182;
pub(super) type Numbers = [[f32; 4]; LENGTH];

/// What is known of the file that is open, and the numbers of its frames.
#[derive(Default)]
pub(super) struct Found {
    pub dolby: Option<crate::DolbyVision>,
    /// The filters it was given ("" for any other film).
    pub vf: String,
    /// In the order they came.
    frames: VecDeque<Frame>,
    /// Counted at every new start of the filters, on through all files: mpv
    /// makes them anew at each jump, so what comes after is what it picks the
    /// first picture from.
    run: u64,
    /// Counted at every file.
    file: u64,
    /// How it picks: said just before, and for this run.
    jump: Option<(Jump, Instant)>,
    this_jump: Option<Jump>,
    /// when mpv last said that it jumps
    jumped: Option<Instant>,
    /// the time of the frame the log is speaking of; its factors are whole
    /// numbers of this many bits behind the point, and its picture has this many
    at: Option<f64>,
    bits: (u32, u32),
    /// The newest film time mpv told: that of the frame it handed over last.
    newest: Option<f64>,
    told: Option<Instant>,
}

/// A shot's frames share their numbers.
struct Frame {
    at: f64,
    run: u64,
    numbers: Arc<Numbers>,
}

/// An exact jump: to the first frame that is not before `to`, or, a step back,
/// to the one before that.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Jump {
    to: f64,
    back: bool,
}

#[derive(Default)]
pub(super) struct Shared {
    /// This player's number (`ALL`).
    id: u32,
    found: Mutex<Found>,
    came: Condvar,
    /// Held while the list of shaders is changed: by this file when a film
    /// opens, by the window's thread for a picture choice.
    pub list: Mutex<()>,
    /// The next jump was asked for by the player. (A part or a file that begins
    /// again does it by itself, and its last pictures are still shown.)
    pub asked: AtomicBool,
    /// How many times in a row nothing came in time.
    missed: AtomicU32,
    /// this OpenGL cannot take the numbers (`Block::new`)
    pub too_old: AtomicBool,
}
impl Shared {
    pub fn get(&self) -> MutexGuard<'_, Found> {
        self.found.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// What `pick` finds. The numbers were written before mpv had the frame, so
    /// they are here or come within a moment. (If they do not come at all, the
    /// window is not held up for it more than three times.)
    fn wait<T>(&self, mut pick: impl FnMut(&Found) -> Option<T>) -> Option<T> {
        let mut f = self.get();
        let patient = self.missed.load(Ordering::Relaxed) < 3;
        for _ in 0..if patient { 8 } else { 0 } {
            if let Some(t) = pick(&f) {
                self.missed.store(0, Ordering::Relaxed);
                return Some(t);
            }
            f = self.came.wait_timeout(f, Duration::from_millis(1)).unwrap_or_else(|e| e.into_inner()).0;
        }
        let t = pick(&f);
        if t.is_some() {
            self.missed.store(0, Ordering::Relaxed);
        } else {
            self.missed.fetch_add(1, Ordering::Relaxed);
        }
        t
    }

    /// The frame at `t`; far from all that are known, the nearest.
    fn of(&self, t: f64) -> Option<(f64, Arc<Numbers>)> {
        let nearest = |f: &Found| f.frames.iter().min_by(|a, b| (a.at - t).abs().total_cmp(&(b.at - t).abs())).map(Frame::both);
        self.wait(|f| nearest(f).filter(|n| (n.0 - t).abs() < 0.021)).or_else(|| nearest(&self.get()))
    }

    /// The time of the frame that is nearest to `t`, no farther than `by`.
    fn near(&self, t: f64, by: f64) -> Option<f64> {
        self.get().frames.iter().map(|f| f.at).min_by(|a, b| (a - t).abs().total_cmp(&(b - t).abs())).filter(|a| (a - t).abs() < by)
    }

    /// The first picture after a jump: mpv tells its time only once it has been
    /// drawn, so this follows mpv's rules (`video_output_image` in video.c).
    fn landed(&self, seen: &mut u64) -> Option<(f64, Arc<Numbers>)> {
        let known = |f: &Found, seen: &mut u64, one: Option<(f64, Arc<Numbers>)>| one.filter(|_| f.run > *seen).inspect(|_| *seen = f.run);
        self.wait(|f| known(f, seen, f.landed())).or_else(|| {
            // (past the end: the last frame there is)
            let f = self.get();
            known(&f, seen, f.frames.back().filter(|l| l.run == f.run).map(Frame::both))
        })
    }

    /// The frame before the one mpv has told of, if both are of this run and
    /// behind the one at `t`.
    fn gone_on(&self, run: u64, t: f64) -> Option<(f64, Arc<Numbers>)> {
        let f = self.get();
        let newest = f.newest?;
        let of = || f.frames.iter().filter(|x| x.run == run);
        of().find(|x| (x.at - newest).abs() < 1e-4)?;
        of().filter(|x| x.at < newest - 1e-4 && x.at > t + 1e-4).max_by(|a, b| a.at.total_cmp(&b.at)).map(Frame::both)
    }

    /// The numbers of the frame that is at exactly `t`, if there is one.
    fn exactly(&self, t: f64) -> Option<Arc<Numbers>> {
        self.get().frames.iter().find(|f| (f.at - t).abs() < 1e-4).map(|f| f.numbers.clone())
    }

    /// The frame after the one at `t`.
    fn after(&self, t: f64) -> Option<(f64, Arc<Numbers>)> {
        self.wait(|f| f.after(f.run, t))
    }

    /// A frame from before a jump that is only drawn now (mpv lets one through
    /// that was handed over already, and all of them where a part or the file
    /// begins again by itself). `t` is its time by the clock as it ran: that
    /// falls on one of the frames after `last` to less than a millisecond, or
    /// the frame is not from there. `told`: what mpv had told of before; one
    /// more may have been on its way.
    fn left(&self, run: u64, last: Option<f64>, told: f64, t: f64) -> Option<(f64, Arc<Numbers>)> {
        let (last, f) = (last?, self.get());
        let end = f.after(run, told).map_or(told, |n| n.0) + 1e-3;
        f.frames.iter().find(|x| x.run == run && x.at > last + 1e-4 && x.at < end && (x.at - t).abs() < 1.2e-3).map(Frame::both)
    }
}

impl Frame {
    fn both(&self) -> (f64, Arc<Numbers>) {
        (self.at, self.numbers.clone())
    }
}

/// The shader as a file, beside mpv's own cache (mpv takes files only).
pub(super) fn shader_file() -> PathBuf {
    default_shader_cache().with_file_name("dolby.glsl")
}

/// How long before a frame is due mpv hands it over at most (its option
/// `video-timing-offset`, untouched).
const LEAD: f64 = 0.05;

/// Which frame is drawn. mpv does not say. But it hands them over in their
/// order, so it is the one after the last, unless some were dropped; that the
/// time shows at which it is due: between due and film time lies one number
/// that stays the same, to less than a millisecond, until the film stumbles.
/// And mpv tells, late or early, the film time of the frame it handed over
/// last: that is this one or the next, and shows when the count went wrong.
/// (Tried on a film whose frames carry their number, read back from what was
/// drawn.)
#[derive(Default)]
pub(super) struct Clock {
    /// Due time minus film time, as of the last frame.
    best: Option<f64>,
    speed: f64,
    /// Above 0: when a frame is drawn, mpv has mostly told of the next already.
    early: i32,
    /// How much more often than not the count was ahead of what mpv told (above
    /// 0) or behind it.
    off: i32,
    /// The frame drawn last, its run, and what mpv had told of by then.
    last: Option<f64>,
    told: f64,
    run: u64,
    /// What the next one is: the first after a jump, or simply the next one (a
    /// step, or the film goes on after a pause).
    next: Next,
    /// New frames since a jump was announced that were not its own.
    others: u8,
    /// mpv may offer the last picture once more as a new one: when a jump's own
    /// was drawn before mpv had said when it is due, and after a pause.
    twice: bool,
    paused: bool,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum Next {
    #[default]
    Landed,
    After,
    Flows,
}

impl Clock {
    pub fn new_start(&mut self) {
        // (the clock stays till it lands: it tells the last pictures from before)
        (self.next, self.others) = (Next::Landed, 0);
    }

    /// A jump was announced and has not landed.
    pub fn jumps(&self) -> bool {
        self.next == Next::Landed
    }

    pub fn step(&mut self) {
        (self.next, self.best, self.twice) = (Next::After, None, false);
    }

    /// A jump's first picture is known and not drawn yet.
    fn lands(&self, shared: &Shared) -> bool {
        let f = shared.get();
        f.run > self.run && shared.asked.load(Ordering::Relaxed) && f.landed().is_some()
    }

    /// The frame that is drawn now, and its numbers.
    fn frame(&mut self, shared: &Shared, now: f64, due: f64, speed: f64, paused: bool) -> Option<(f64, Arc<Numbers>)> {
        let (run, newest, before) = {
            let f = shared.get();
            let n = f.newest;
            (f.run, n, n.and_then(|n| f.frames.iter().map(|f| f.at).filter(|t| *t < n - 1e-3).max_by(f64::total_cmp)))
        };
        if self.paused && !paused {
            // (the film goes on after a pause: with another clock)
            (self.best, self.twice) = (None, self.next != Next::After);
        }
        self.paused = paused;
        let jumps = run != self.run || self.next == Next::Landed;
        // (when the player asked for the jump, one at most is still on its way)
        if jumps
            && due > 0.0
            && (self.others == 0 || !shared.asked.load(Ordering::Relaxed))
            && let Some(left) = self.as_before(due, speed).and_then(|t| shared.left(self.run, self.last, self.told, t))
        {
            (self.last, self.others) = (Some(left.0), self.others.saturating_add(1));
            return Some(left);
        }
        let twice = std::mem::take(&mut self.twice) && !jumps && due > 0.0 && newest.is_some_and(|n| self.last.is_some_and(|l| n < l + 1e-3));
        let known = if twice {
            self.last.and_then(|l| shared.of(l))
        } else if jumps {
            // (where nothing was drawn for long, as when a film opens on a busy
            // computer, mpv has gone on: it has told of a later one by then)
            let landed = shared.landed(&mut self.run).inspect(|_| shared.asked.store(false, Ordering::Relaxed));
            landed.map(|l| shared.gone_on(self.run, l.0).unwrap_or(l))
        } else if self.next == Next::After && paused {
            self.last.and_then(|l| shared.after(l))
        } else {
            None
        };
        if known.is_none() && self.next == Next::Landed && run == self.run && self.others < 2 {
            // (nothing of the jump yet: a picture from before it. More than two
            // of them there are not: then the jump was heard of too late)
            self.others += 1;
            return None;
        }
        // (the clock does not start with a landing: mpv shows that one at once
        // and starts its own clock only then)
        if known.is_some() {
            (self.speed, self.off, self.best, self.others) = (speed.max(0.01), 0, None, 0);
            self.twice = jumps && due <= 0.0;
        }
        self.next = Next::Flows;
        let found = known.or_else(|| {
            let t = match newest {
                // (paused: one that was on its way still belongs to the clock)
                Some(n) if paused || due <= 0.0 => {
                    let clock = self.as_before(due, speed).filter(|t| due > 0.0 && (t - n).abs() < 0.1);
                    // (nor does it say when a frame is due that goes with the
                    // screen's own beat; those come one by one)
                    let next = || self.last.and_then(|l| shared.after(l)).map(|a| a.0).filter(|t| (t - n).abs() < 0.2);
                    clock.or_else(next).unwrap_or(n)
                }
                Some(n) => self.count(shared, now, due, n, before, speed),
                None => 0.0,
            };
            shared.of(t)
        });
        self.last = found.as_ref().map(|f| f.0).or(self.last);
        found
    }

    /// `now` and `due` in seconds of mpv's clock, just before the frame is
    /// drawn; `newest`: mpv's last notice, `before`: the frame before that one.
    fn count(&mut self, shared: &Shared, now: f64, due: f64, newest: f64, before: Option<f64>, speed: f64) -> f64 {
        const SAME: f64 = 1e-3;
        let speed = speed.max(0.01);
        self.told = newest;
        if self.speed != speed {
            (self.speed, self.best) = (speed, None);
        }
        let next = self.last.and_then(|l| shared.after(l)).map(|n| n.0);
        let long = match (next, self.last, before) {
            (Some(n), Some(l), _) => n - l,
            (_, _, Some(b)) => newest - b,
            _ => 0.04,
        }
        .clamp(0.001, 0.2);
        // (the next one, roughly at its time; or a later one, but that to the
        // millisecond, and mpv must have told of it or of the one before:
        // dropped frames do not move the clock, a stumble does)
        let by_clock = self.best.map(|b| (due - b) * speed).and_then(|t| {
            let next = next.filter(|n| (n - t).abs() < 0.34 * long);
            next.or_else(|| shared.near(t, 1e-3).filter(|t| *t < newest + 1.5 * long && self.last.is_none_or(|l| *t > l + SAME)))
        });
        // (mpv told of this one or of the next: of this one, if the next cannot
        // be out yet; else by what it did before, or by the time)
        let next_out = due + long / speed - LEAD;
        let out = now > next_out - 4e-3 && if self.early.abs() < 3 { now >= next_out } else { self.early > 0 };
        let told = before.filter(|_| out).unwrap_or(newest);
        let least = if now > next_out - 4e-3 { before } else { Some(newest) };
        // (a stumble: still the next one, unless mpv has told of one so much
        // later that some must have been dropped: only one waits at a time)
        let behind = |t: f64| least.is_some_and(|b| t < b - SAME);
        let by_clock = by_clock.filter(|t| least.is_none_or(|b| *t > b - 1.5 * long));
        let steady = by_clock.is_some();
        let mut t = by_clock.or(next.filter(|n| !behind(*n))).unwrap_or(told);
        // (mpv tells of this one or of the next; now and then it is late)
        if t > newest + SAME {
            self.off += 1;
        } else if behind(t) {
            self.off -= 1;
        } else {
            self.off -= self.off.signum();
        }
        if self.off.abs() >= 4 {
            (t, self.off) = (told, 0);
        } else if steady && self.off == 0 {
            self.early = (self.early + if newest > t + SAME { 1 } else { -1 }).clamp(-8, 8);
        }
        self.best = Some(due - t / speed);
        t
    }

    /// The film time of a frame that belongs to the clock as it ran.
    fn as_before(&self, due: f64, speed: f64) -> Option<f64> {
        self.best.filter(|_| self.speed == speed).map(|b| (due - b) * speed)
    }
}

struct Client(*mut ffi::mpv_handle);
unsafe impl Send for Client {}

/// Every player there is. FFmpeg has one log for the whole program, and mpv
/// gives it to the player that was made first: the others' frames are heard
/// there, by the name of their filter. When that one ends nobody has it, until
/// a new player is made.
struct All {
    made: u32,
    players: Vec<Player>,
    /// who has FFmpeg's log
    first: Option<u32>,
}
struct Player {
    id: u32,
    client: Client,
    shared: Weak<Shared>,
    /// it has such a film
    on: bool,
}
static ALL: Mutex<All> = Mutex::new(All { made: 0, players: Vec::new(), first: None });

fn all() -> MutexGuard<'static, All> {
    ALL.lock().unwrap_or_else(|e| e.into_inner())
}

impl All {
    fn enter(&mut self, client: Client, shared: Weak<Shared>, id: u32) {
        self.first.get_or_insert(id);
        self.players.push(Player { id, client, shared, on: false });
    }

    /// Player `id` has such a film now, or has none any more.
    fn set(&mut self, id: u32, on: bool) {
        self.players.iter_mut().filter(|p| p.id == id).for_each(|p| p.on = on);
        self.listen();
    }

    /// Who has to listen: a player with such a film, for its jumps, and the one
    /// with FFmpeg's log; if nobody has it, one is made that does nothing else
    /// (at once, film or not: the next to come would be a reader of films that
    /// takes it along when it goes).
    fn listen(&mut self) {
        let any = self.players.iter().any(|p| p.on);
        if self.first.is_none() {
            let h = unsafe { ffi::mpv_create() };
            if !h.is_null() {
                self.made += 1;
                let id = self.made;
                self.enter(Client(h), Weak::new(), id);
                let client = Client(h);
                let _ = std::thread::Builder::new().name("ah-dolby-log".into()).spawn(move || {
                    let client = client;
                    loop {
                        let ev = unsafe { &*ffi::mpv_wait_event(client.0, -1.0) };
                        if ev.event_id == ffi::MPV_EVENT_LOG_MESSAGE {
                            hear(ev, None);
                        }
                    }
                });
            }
        }
        for p in &self.players {
            let level = if p.on || (any && self.first == Some(p.id)) { c"v" } else { c"no" };
            unsafe { ffi::mpv_request_log_messages(p.client.0, level.as_ptr()) };
        }
    }
}

/// A line of the log that `own` listens to.
fn hear(ev: &ffi::mpv_event, own: Option<&Shared>) {
    let m = unsafe { &*(ev.data as *const ffi::mpv_event_log_message) };
    let (from, text) = unsafe { (CStr::from_ptr(m.prefix), CStr::from_ptr(m.text)) };
    if from == c"cplayer" {
        if let Some(s) = own {
            s.get().jumps(&text.to_string_lossy());
        }
    } else if from == c"ffmpeg" {
        let text = text.to_string_lossy();
        let Some(id) = whose(&text) else { return };
        let shared = all().players.iter().find(|p| p.id == id).and_then(|p| p.shared.upgrade());
        if let Some(s) = shared
            && s.get().hear(&text)
        {
            s.came.notify_all();
        }
    }
}

/// The player that wrote this line; None for a line two of them wrote into. (A
/// filter writes its lines in pieces, and only what begins a line has the
/// name: such a line begins like one and goes on like another.)
fn whose(text: &str) -> Option<u32> {
    let id = text.strip_prefix(TAG)?.split(|c: char| !c.is_ascii_digit()).next()?.parse().ok()?;
    let mixed = text.matches(TAG).count() > 1 || text.matches("channel 0:").count() > 1 || (text.contains("channel 0:") && text.contains("pts_time:"));
    (!mixed).then_some(id)
}

/// After the player has ended.
pub(super) fn gone(shared: &Shared) {
    let mut a = all();
    if a.first == Some(shared.id) {
        a.first = None;
        a.listen();
    }
}

/// Listens as long as this player lives (`mpv_terminate_destroy` ends all its
/// clients and waits for them).
pub(super) fn listen(main: *mut ffi::mpv_handle) -> Arc<Shared> {
    let mut a = all();
    a.made += 1;
    let shared = Arc::new(Shared { id: a.made, ..Default::default() });
    let h = unsafe { ffi::mpv_create_client(main, c"ahdolby".as_ptr()) };
    if h.is_null() {
        a.first.get_or_insert(shared.id);
        return shared;
    }
    a.enter(Client(h), Arc::downgrade(&shared), shared.id);
    drop(a);
    if unsafe { ffi::mpv_hook_add(h, 0, c"on_preloaded".as_ptr(), 0) } < 0 {
        leave(h, shared.id);
        return shared;
    }
    let (client, told) = (Client(h), shared.clone());
    let started = std::thread::Builder::new().name("ah-dolby".into()).spawn(move || {
        let client = client;
        let h = client.0;
        let shader = shader_file();
        loop {
            let ev = unsafe { &*ffi::mpv_wait_event(h, -1.0) };
            match ev.event_id {
                ffi::MPV_EVENT_SHUTDOWN => break,
                ffi::MPV_EVENT_HOOK => {
                    let hook = unsafe { (*(ev.data as *const ffi::mpv_event_hook)).id };
                    let (was, on);
                    {
                        // (not under `found`, which the window's thread takes
                        // for every picture: mpv may wait for that very thread)
                        let _list = told.list.lock().unwrap_or_else(|e| e.into_inner());
                        let now = look(h, &shader, told.id, !told.too_old.load(Ordering::Relaxed));
                        let mut f = told.get();
                        (was, on) = (!f.vf.is_empty(), !now.vf.is_empty());
                        *f = Found { run: f.run, file: f.file + 1, ..now };
                        told.missed.store(0, Ordering::Relaxed);
                    }
                    if on || was {
                        all().set(told.id, on);
                        unsafe { ffi::mpv_unobserve_property(h, 1) };
                    }
                    if on {
                        unsafe { ffi::mpv_observe_property(h, 1, c"time-pos".as_ptr(), ffi::MPV_FORMAT_DOUBLE) };
                    }
                    unsafe { ffi::mpv_hook_continue(h, hook) };
                }
                ffi::MPV_EVENT_SEEK => told.get().jumped = Some(Instant::now()),
                ffi::MPV_EVENT_LOG_MESSAGE => hear(ev, Some(&*told)),
                ffi::MPV_EVENT_PROPERTY_CHANGE => {
                    let p = unsafe { &*(ev.data as *const ffi::mpv_event_property) };
                    if p.format == ffi::MPV_FORMAT_DOUBLE && !p.data.is_null() {
                        let mut f = told.get();
                        (f.newest, f.told) = (Some(unsafe { *(p.data as *const f64) }), Some(Instant::now()));
                    }
                }
                _ => {}
            }
        }
        leave(h, told.id);
    });
    if started.is_err() {
        // (a hook nobody answers would hold up every file)
        leave(h, shared.id);
    }
    shared
}

/// This client ends: nobody speaks to it any more.
fn leave(h: *mut ffi::mpv_handle, id: u32) {
    all().players.retain(|p| p.id != id);
    unsafe { ffi::mpv_destroy(h) };
}

impl Found {
    /// mpv's own line for an exact jump ("hr-seek, skipping to 3.300000", with
    /// "(backstep)" for a step back); it says nothing for one to a keyframe.
    fn jumps(&mut self, text: &str) {
        if let Some((_, t)) = text.split_once("hr-seek, skipping to ") {
            self.jump = t.split_whitespace().next().and_then(|to| to.parse().ok()).map(|to| (Jump { to, back: t.contains("(backstep)") }, Instant::now()));
        }
    }

    fn after(&self, run: u64, t: f64) -> Option<(f64, Arc<Numbers>)> {
        self.frames.iter().filter(|x| x.run == run && x.at > t + 1e-4).min_by(|a, b| a.at.total_cmp(&b.at)).map(Frame::both)
    }

    /// The first picture of this run, once its frame is known.
    fn landed(&self) -> Option<(f64, Arc<Numbers>)> {
        let mut run = self.frames.iter().filter(|f| f.run == self.run);
        match self.this_jump {
            None => run.next(),
            Some(Jump { to, back: false }) => run.find(|f| f.at >= to - 0.005),
            Some(Jump { to, back: true }) => {
                let mut one = None;
                run.find(|f| f.at >= to || { one = Some(*f); false }).and(one)
            }
        }
        .map(Frame::both)
    }

    /// The first frame's numbers in what the program ffmpeg said.
    pub fn first_in(words: &str) -> Option<Arc<Numbers>> {
        let mut f = Found { dolby: Some(crate::DolbyVision { profile: 5, own_colours: true }), bits: (23, 10), ..Default::default() };
        words.lines().any(|l| f.hear(l)).then(|| f.frames.pop_front().map(|f| f.numbers)).flatten()
    }

    /// One line of the log; true when it brought a frame's numbers.
    fn hear(&mut self, text: &str) -> bool {
        if self.dolby.is_none() {
            return false;
        }
        if text.contains("config in time_base") {
            // (one that came to nothing because another followed at once, which
            // was to a keyframe: mpv has said "jump" once more since)
            let old = |said: &Instant| self.jumped.is_some_and(|j| j > *said + Duration::from_millis(20));
            self.this_jump = self.jump.take().filter(|(_, said)| !old(said)).map(|j| j.0);
            self.run += 1;
        }
        if let Some((_, t)) = text.split_once("pts_time:") {
            self.at = t.split_whitespace().next().and_then(|t| t.parse().ok());
        }
        // (its lines: the frame; the header; "data mapping"; the three curves
        // and the matrices)
        if let (Some(a), Some(b)) = (after(text, "coef_log2_denom="), after(text, "bl_bit_depth=")) {
            self.bits = (a.parse().unwrap_or(23), b.parse().unwrap_or(10));
        }
        if text.contains("channel 0:")
            && let (Some(at), Some(n)) = (self.at.take(), numbers(text, self.bits))
        {
            // (after a seek backwards: what was read ahead before it)
            self.frames.retain(|f| (f.at - at).abs() > 1e-4);
            let numbers = self.frames.back().filter(|f| *f.numbers == n).map_or_else(|| Arc::new(n), |f| f.numbers.clone());
            self.frames.push_back(Frame { at, run: self.run, numbers });
            if self.frames.len() > 240 {
                self.frames.pop_front();
            }
            return true;
        }
        false
    }
}

/// What follows `key`, up to the next ";".
fn after<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    let t = &text[text.find(key)? + key.len()..];
    Some(t[..t.find(';').unwrap_or(t.len())].trim())
}

/// The numbers between the braces after `key`, inner braces or not.
fn list(text: &str, key: &str) -> Vec<f64> {
    let Some(t) = text.find(key).map(|i| &text[i + key.len()..]) else { return Vec::new() };
    let mut deep = 0;
    let end = t.find(|c| {
        deep += (c == '{') as i32 - (c == '}') as i32;
        c == '}' && deep == 0
    });
    t[..end.unwrap_or(t.len())].split(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.')).filter_map(|n| n.parse().ok()).collect()
}

/// LMS (Hunt, Pointer, Estevez) to BT.2020, as Dolby's data is always meant.
const TO_BT2020: [[f64; 3]; 3] = [[3.06441879, -2.16597676, 0.10155818], [-0.65612108, 1.78554118, -0.12943749], [0.01736321, -0.04725154, 1.03004253]];

/// The curves and matrices of one frame, as the shader takes them.
fn numbers(text: &str, (denom, depth): (u32, u32)) -> Option<Numbers> {
    let mut d: Numbers = [[0.0; 4]; LENGTH];
    let (m, off, lms) = (list(text, "ycc_to_rgb_matrix="), list(text, "ycc_to_rgb_offset="), list(text, "rgb_to_lms_matrix="));
    if m.len() != 9 || off.len() != 3 || lms.len() != 9 {
        return None;
    }
    for i in 0..3 {
        for j in 0..3 {
            d[i][j] = m[i * 3 + j] as f32;
            d[3 + i][j] = (0..3).map(|k| TO_BT2020[i][k] * lms[k * 3 + j]).sum::<f64>() as f32;
        }
        d[i][3] = -(0..3).map(|j| m[i * 3 + j] * off[j]).sum::<f64>() as f32;
    }
    let (one, all) = ((1u64 << denom.min(62)) as f64, (1u64 << depth.min(16)) as f64);
    for c in 0..3 {
        let t = &text[text.find(&format!("channel {c}:"))?..];
        let t = &t[..t.find("vdr_in_max=").unwrap_or(t.len())];
        let (pivots, kinds) = (list(t, "pivots="), list(t, "mapping_idc="));
        let (orders, poly) = (list(t, "poly_order="), list(t, "poly_coef="));
        let (mmr_orders, constants, mmr) = (list(t, "mmr_order="), list(t, "mmr_constant="), list(t, "mmr_coef="));
        let pieces = pivots.len().checked_sub(1).filter(|n| (1..=8).contains(n))?;
        if kinds.len() != pieces || orders.len() != pieces || poly.len() != 3 * pieces || mmr_orders.len() != pieces || constants.len() != pieces {
            return None;
        }
        let b = 8 + c * 58;
        (d[6][c], d[7][c]) = ((pivots[0] / all) as f32, (pivots[pieces] / all) as f32);
        for k in 0..7 {
            d[b + k / 4][k % 4] = if k + 1 < pieces { (pivots[k + 1] / all) as f32 } else { 1e9 };
        }
        let (mut place, mut from) = (0, 0);
        for i in 0..pieces {
            let order = mmr_orders[i] as usize;
            if kinds[i] == 0.0 {
                for k in 0..3 {
                    d[b + 2 + i][k] = if k as f64 <= orders[i] { (poly[3 * i + k] / one) as f32 } else { 0.0 };
                }
            } else {
                d[b + 2 + i] = [(constants[i] / one) as f32, place as f32, 0.0, order as f32];
                let f = mmr.get(from..from + 7 * order).filter(|_| (1..=3).contains(&order))?;
                for (j, f) in f.chunks(7).enumerate() {
                    let f: Vec<f32> = f.iter().map(|v| (v / one) as f32).collect();
                    d[b + 10 + place + 2 * j][..3].copy_from_slice(&f[..3]);
                    d[b + 11 + place + 2 * j].copy_from_slice(&f[3..]);
                }
                place += 2 * order;
            }
            from += 7 * order;
        }
        if from != mmr.len() {
            return None;
        }
    }
    Some(d)
}

/// What most films in profile 5 have for all their frames: no curves, Dolby's
/// own matrices. For a frame whose numbers are not known.
pub(super) fn usual() -> Arc<Numbers> {
    static USUAL: std::sync::OnceLock<Arc<Numbers>> = std::sync::OnceLock::new();
    USUAL
        .get_or_init(|| {
            let plain = |c| format!("channel {c}: pivots={{ 0 1023 }}; mapping_idc={{ 0 }}; poly_order={{ 1 }}; poly_coef={{ {{0, 1, 0}} }}; mmr_order={{ 0 }}; mmr_constant={{ 0 }}; mmr_coef={{ {{}} }}; vdr_in_max=0; ");
            let matrices = "ycc_to_rgb_matrix={ 1 0.097534 0.205200 1 -0.113892 0.133179 1 0.032593 -0.676880 }; ycc_to_rgb_offset={ 0 0.5 0.5 }; \
                            rgb_to_lms_matrix={ 1.042542 -0.021301 -0.021301 -0.021301 1.042542 -0.021301 -0.021301 -0.021301 1.042542 };";
            let line = [plain(0), plain(1), plain(2), matrices.into()].concat();
            Arc::new(numbers(&line, (0, 10)).unwrap_or([[0.0; 4]; LENGTH]))
        })
        .clone()
}

/// The block of numbers on the graphics card.
pub(super) struct Block {
    gen_buffers: unsafe extern "system" fn(i32, *mut u32),
    bind_buffer: unsafe extern "system" fn(u32, u32),
    buffer_data: unsafe extern "system" fn(u32, isize, *const c_void, u32),
    bind_base: unsafe extern "system" fn(u32, u32, u32),
    buffer: u32,
    in_it: Option<Arc<Numbers>>,
    /// the file it is from
    file: u64,
    /// What the picture on screen should have had (`stands_at`).
    correct: Option<Arc<Numbers>>,
}

impl Block {
    /// None where OpenGL is too old for it (before 4.2, or 3.1 on a phone).
    pub fn new(get: &dyn Fn(&CStr) -> *const c_void) -> Option<Self> {
        unsafe fn typed<T>(p: *const c_void) -> Option<T> {
            (!p.is_null()).then(|| unsafe { std::mem::transmute_copy::<*const c_void, T>(&p) })
        }
        unsafe {
            let version: unsafe extern "system" fn(u32) -> *const c_char = typed(get(c"glGetString"))?;
            let v = version(0x1F02);
            let v = if v.is_null() { String::new() } else { CStr::from_ptr(v).to_string_lossy().into_owned() };
            let es = v.contains("OpenGL ES");
            let n: Vec<u32> = v.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse().ok()).take(2).collect();
            if n.len() < 2 || (n[0], n[1]) < if es { (3, 1) } else { (4, 2) } {
                return None;
            }
            Some(Self {
                gen_buffers: typed(get(c"glGenBuffers"))?,
                bind_buffer: typed(get(c"glBindBuffer"))?,
                buffer_data: typed(get(c"glBufferData"))?,
                bind_base: typed(get(c"glBindBufferBase"))?,
                buffer: 0,
                in_it: None,
                file: 0,
                correct: None,
            })
        }
    }

    /// The film stands, and mpv has said at which frame: true if what was drawn
    /// had another one's numbers (it is drawn again then, with its own). None:
    /// there is no frame at `t` (where it was sent, not where it stands).
    pub fn stands_at(&mut self, shared: &Shared, clock: &mut Clock, t: f64) -> Option<bool> {
        let n = shared.exactly(t)?;
        clock.last = Some(t);
        let wrong = self.in_it.as_ref().is_some_and(|i| *i != n);
        self.correct = Some(n).filter(|_| wrong);
        Some(wrong)
    }

    /// The same for one that has been standing for a while though the film
    /// plays: then it is the frame mpv handed over last.
    pub fn stands_now(&mut self, shared: &Shared, clock: &mut Clock) -> bool {
        // (one it has spoken of just now may still be on its way)
        let newest = {
            let f = shared.get();
            f.newest.filter(|_| f.told.is_some_and(|t| t.elapsed() > Duration::from_millis(15)))
        };
        let Some(t) = newest else { return false };
        let wrong = self.stands_at(shared, clock, t) == Some(true);
        if wrong {
            clock.step();
        }
        wrong
    }

    /// The next picture is the first of a file, and its numbers are not here
    /// yet: they come through the log, late on a busy computer. (It was drawn
    /// with the usual ones, and stood in false colours till the next: a quarter
    /// of a second where the film's sound was slow to start, 27 Dec.)
    pub fn awaits(&self, shared: &Shared) -> bool {
        let f = shared.get();
        self.file != f.file && f.dolby.is_some_and(|d| d.own_colours) && f.landed().is_none()
    }

    /// Before mpv draws a frame; `now` in seconds of mpv's clock.
    pub fn give(&mut self, shared: &Shared, clock: &mut Clock, now: f64, (frame, new): (crate::FrameTiming, bool), speed: f64, paused: bool) {
        const UNIFORM: u32 = 0x8A11;
        const DYNAMIC: u32 = 0x88E8;
        // (the same frame once more keeps its numbers; but mpv may put a redraw
        // in the place of a new frame that nobody has drawn yet: a jump has
        // landed, and its picture has not been here)
        let new = new || clock.lands(shared);
        let again = self.correct.take().or_else(|| self.in_it.clone()).filter(|_| !new);
        let n = again.or_else(|| clock.frame(shared, now, frame.target_us as f64 / 1e6, speed, paused).map(|f| f.1));
        let file = shared.get().file;
        // (none known: what stands there, if it is of this film)
        let n = n.or_else(|| self.in_it.clone().filter(|_| self.file == file)).unwrap_or_else(usual);
        self.file = file;
        unsafe {
            if self.buffer == 0 {
                (self.gen_buffers)(1, &mut self.buffer);
            }
            if self.in_it.as_ref().is_none_or(|i| !Arc::ptr_eq(i, &n)) {
                (self.bind_buffer)(UNIFORM, self.buffer);
                (self.buffer_data)(UNIFORM, size_of::<Numbers>() as isize, n.as_ptr() as *const c_void, DYNAMIC);
                (self.bind_buffer)(UNIFORM, 0);
                self.in_it = Some(n);
            }
            (self.bind_base)(UNIFORM, BINDING, self.buffer);
        }
    }
}

fn get(h: *mut ffi::mpv_handle, name: &str) -> Option<String> {
    let p = unsafe { ffi::mpv_get_property_string(h, cstr(name).as_ptr()) };
    if p.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
    unsafe { ffi::mpv_free(p as *mut c_void) };
    Some(s)
}

fn list_command(h: *mut ffi::mpv_handle, what: &CStr, value: &CStr) {
    let mut a = [c"change-list".as_ptr(), c"glsl-shaders".as_ptr(), what.as_ptr(), value.as_ptr(), ptr::null()];
    unsafe { ffi::mpv_command(h, a.as_mut_ptr()) };
}

/// The file that is open now: its first video track that is no cover.
fn look(h: *mut ffi::mpv_handle, shader: &Path, id: u32, can: bool) -> Found {
    let n: usize = get(h, "track-list/count").and_then(|s| s.parse().ok()).unwrap_or(0);
    let of = |i: usize, what: &str| get(h, &format!("track-list/{i}/{what}"));
    let film = (0..n).find(|&i| of(i, "type").as_deref() == Some("video") && of(i, "albumart").as_deref() != Some("yes"));
    let profile = film.and_then(|i| of(i, "dolby-vision-profile")).and_then(|s| s.parse::<u8>().ok());
    let alone = match profile {
        Some(5) => true,
        Some(10) => get(h, "path").and_then(|p| record(Path::new(&p))) == Some((10, 0)),
        _ => false,
    };
    let file = cstr(&shader.to_string_lossy());
    let there = get(h, "glsl-shaders").is_some_and(|s| s.contains(&*shader.to_string_lossy()));
    let away = || {
        if there {
            list_command(h, c"remove", &file);
        }
    };
    let Some(profile) = profile.filter(|_| alone) else {
        away();
        return Found::default();
    };
    let written = can && write(shader, id);
    let before = get(h, "vf").unwrap_or_default();
    let vf = filter(id);
    let all = if before.is_empty() { vf.clone() } else { format!("{vf},{before}") };
    // (for this file alone; by its bare name first: that mpv refuses at once
    // where FFmpeg has no such filter)
    let taken = written && [c"showinfo", &cstr(&all)].iter().all(|v| unsafe { ffi::mpv_set_property_string(h, c"file-local-options/vf".as_ptr(), v.as_ptr()) } >= 0);
    // (left alone where it is there already: each change draws the last film's
    // picture once more)
    if !taken {
        away();
    } else if !there {
        list_command(h, c"pre", &file);
    }
    Found { dolby: Some(crate::DolbyVision { profile, own_colours: taken }), vf: if taken { vf } else { String::new() }, bits: (23, 10), ..Found::default() }
}

/// The shader as a file, whole at every moment: another player may be reading it.
fn write(to: &Path, id: u32) -> bool {
    if std::fs::read(to).is_ok_and(|b| b == SHADER.as_bytes()) {
        return true;
    }
    let part = to.with_extension(format!("{}-{id}.part", std::process::id()));
    to.parent().is_none_or(|d| std::fs::create_dir_all(d).is_ok()) && std::fs::write(&part, SHADER).is_ok() && std::fs::rename(&part, to).is_ok()
}

/// A film that has false colours wherever its numbers are not applied, by its
/// header alone (MP4 and Matroska).
pub fn needs_own_colours(path: &Path) -> bool {
    matches!(record(path), Some((5, _) | (10, 0)))
}

/// The profile, and what the file says its base picture can be shown as (0: as
/// nothing), from Dolby's own record in its header, which mpv does not pass on
/// whole.
fn record(path: &Path) -> Option<(u8, u8)> {
    const PART: u64 = 4 << 20;
    let mut f = std::fs::File::open(path).ok()?;
    let long = f.metadata().ok()?.len();
    for from in [0, long.saturating_sub(PART)] {
        let mut b = Vec::new();
        f.seek(SeekFrom::Start(from)).ok()?;
        f.by_ref().take(PART).read_to_end(&mut b).ok()?;
        if let Some(c) = in_header(&b) {
            return Some(c);
        }
    }
    None
}

/// The record: two bytes of version, 7 bits profile, 6 level, 3 flags, 4 bits
/// of what it is compatible with. In MP4 right behind the box's name, in
/// Matroska some bytes after it (the element that holds it).
fn in_header(b: &[u8]) -> Option<(u8, u8)> {
    let names: [&[u8]; 3] = [b"dvvC", b"dvcC", b"dvwC"];
    (0..b.len().saturating_sub(24)).filter(|&i| names.contains(&&b[i..i + 4])).find_map(|i| {
        (i + 4..(i + 20).min(b.len() - 5)).find(|&k| b[k] == 1 && b[k + 1] <= 1 && (4..=10).contains(&(b[k + 2] >> 1))).map(|k| (b[k + 2] >> 1, b[k + 4] >> 4))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const LINE: &str = "filter:       channel 0: pivots={ 0 256 1023 }; mapping_idc={ 0 0 }; poly_order={ 1 2 }; poly_coef={ {0, 8388608, 0} {4194304, -2097152, 8388608} }; mmr_order={ 0 0 }; mmr_constant={ 0 0 }; mmr_coef={ {} {} }; nlq_offset=0; vdr_in_max=0;       channel 1: pivots={ 0 1023 }; mapping_idc={ 1 }; poly_order={ 0 }; poly_coef={ {0, 0, 0} }; mmr_order={ 2 }; mmr_constant={ 838861 }; mmr_coef={ {8388608 0 0 0 0 0 4194304 0 8388608 0 0 0 0 -8388608 } }; nlq_offset=0; vdr_in_max=0;       channel 2: pivots={ 0 1023 }; mapping_idc={ 0 }; poly_order={ 1 }; poly_coef={ {0, 8388608, 0} }; mmr_order={ 0 }; mmr_constant={ 0 }; mmr_coef={ {} }; nlq_offset=0; vdr_in_max=0;     color metadata: dm_metadata_id=0; scene_refresh_flag=1; ycc_to_rgb_matrix={ 1.000000 0.097534 0.205200 1.000000 -0.113892 0.133179 1.000000 0.032593 -0.676880 }; ycc_to_rgb_offset={ 0.000000 0.500000 0.500000 }; rgb_to_lms_matrix={ 1.000000 0.000000 0.000000 0.000000 1.000000 0.000000 0.000000 0.000000 1.000000 }; signal_eotf=39322; signal_bit_depth=12;";

    #[test]
    fn a_frames_numbers_are_read() {
        let d = numbers(LINE, (23, 10)).unwrap();
        assert_eq!(d[0], [1.0, 0.097534, 0.2052, -(0.097534f64 * 0.5 + 0.2052 * 0.5) as f32]);
        assert_eq!(d[3][..3], [3.06441879f32, -2.16597676, 0.10155818]);
        assert_eq!((d[6][0], d[7][0]), (0.0, 1023.0 / 1024.0));
        // the first: two pieces, from a quarter on the second
        assert_eq!((d[8][0], d[8][1]), (0.25, 1e9));
        assert_eq!((d[10], d[11]), ([0.0, 1.0, 0.0, 0.0], [0.5, -0.25, 1.0, 0.0]));
        // the second: of the other kind, two orders
        let b = 8 + 58;
        assert_eq!((d[b + 2][1], d[b + 2][3]), (0.0, 2.0));
        assert!((d[b + 2][0] - 0.1).abs() < 1e-6);
        assert_eq!((d[b + 10], d[b + 11]), ([1.0, 0.0, 0.0, 0.0], [0.0, 0.0, 0.0, 0.5]));
        assert_eq!((d[b + 12], d[b + 13]), ([0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 0.0, -1.0]));
        assert!(numbers(&LINE.replace("ycc_to_rgb_offset", "x"), (23, 10)).is_none());
        assert!(numbers(&LINE[..300], (23, 10)).is_none());
    }

    /// Which frame is drawn, from a landing on: at all rates and speeds, mpv's
    /// notices always early, always late or now and then, a stumble, and two
    /// frames dropped.
    #[test]
    fn the_frame_that_is_drawn_is_known() {
        for (fps, speed) in [(24.0, 1.0), (23.976, 1.0), (50.0, 1.0), (60.0, 1.0), (24.0, 1.6), (60.0, 0.6), (30.0, 2.0), (25.0, 0.25)] {
            for early in [0, 3, 7, 10] {
                let shared = Shared::default();
                let at = |n: i32| (n as f64 / fps * 1e3).round() / 1e3;
                {
                    let mut f = shared.get();
                    f.run = 1;
                    f.frames.extend((0..240).map(|n| Frame { at: at(n), run: 1, numbers: usual() }));
                }
                let (mut clock, mut wrong) = (Clock::default(), Vec::new());
                // (one is lost right behind the first where that can be seen)
                let lost = if 1.0 / fps / speed < LEAD - 0.012 { -1 } else { 1 };
                for n in (0..230).filter(|n| !(150..152).contains(n) && *n != lost) {
                    let base = if n < 80 { 7.31 } else { 7.31 + 0.137 };
                    let due = base + n as f64 / fps / speed;
                    // (never of the next one before that may be out)
                    let may = 1.0 / fps / speed < LEAD - 0.012;
                    let mut told = if may && n * 7 % 10 < early { n + 1 } else { n };
                    told -= (n % 23 == 9) as i32;
                    shared.get().newest = Some(at(told.max(0)));
                    let got = clock.frame(&shared, due - 0.012, due, speed, false).map(|f| f.0);
                    if got != Some(at(n)) {
                        wrong.push(n);
                    }
                }
                assert!(wrong.len() <= 3, "{fps} at {speed}, {early} of 10 early: {wrong:?}");
            }
        }
    }

    /// The first picture after a jump, by mpv's rules.
    #[test]
    fn a_jump_lands_on_its_frame() {
        let numbers = Arc::new([[0.0; 4]; LENGTH]);
        let after = |line: &str, frames: &[f64]| {
            let mut f = Found { dolby: Some(crate::DolbyVision { profile: 5, own_colours: true }), ..Default::default() };
            f.frames.push_back(Frame { at: 9.0, run: 0, numbers: numbers.clone() });
            f.jumps(line);
            f.hear("filter: config in time_base: 1/1000000, frame_rate: 60/1");
            f.frames.extend(frames.iter().map(|at| Frame { at: *at, run: f.run, numbers: numbers.clone() }));
            f.landed().map(|l| l.0)
        };
        assert_eq!(after("", &[3.0, 3.04]), Some(3.0));
        assert_eq!(after("hr-seek, skipping to 3.080000", &[3.0, 3.04, 3.076, 3.12]), Some(3.076));
        assert_eq!(after("hr-seek, skipping to 3.080000", &[3.0, 3.04]), None);
        assert_eq!(after("hr-seek, skipping to 3.080000 (no framedrop) (backstep)", &[3.0, 3.04, 3.08]), Some(3.04));
        assert_eq!(after("hr-seek, skipping to 3.080000", &[]), None);
    }

    /// Whose line it is, and what stands in for a frame's numbers.
    #[test]
    fn lines_find_their_player() {
        assert_eq!(whose("showinfo@ah12: n:   0 pts:0 pts_time:0"), Some(12));
        assert_eq!(whose("showinfo@ah1: n:   0 pts:0 pts_time:0      channel 0: pivots={ 0 1023 };"), None);
        assert_eq!(whose("filter: n:   0 pts:0"), None);
        assert_ne!(usual()[0], [0.0; 4]);
    }

    /// Three players; the first, which has FFmpeg's log, ends: before a film is
    /// opened in the second and while one is open there. AH_DOLBY_FILM=FILE
    /// (profile 5); without it nothing is tried.
    #[test]
    fn the_log_is_not_lost_with_its_player() {
        use crate::VideoEngine;
        let Some(film) = std::env::var_os("AH_DOLBY_FILM") else { return };
        let new = || MpvEngine::new(&[("vo", "null"), ("ao", "null"), ("aid", "no"), ("hwdec", "no")]).unwrap();
        let known = |e: &mut MpvEngine, more: usize| {
            let t0 = Instant::now();
            while t0.elapsed() < Duration::from_secs(8) {
                e.poll();
                if e.dolby_found.get().frames.len() > more {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            false
        };
        let (first, mut second, mut third) = (new(), new(), new());
        second.load(Path::new(&film), None).unwrap();
        assert!(known(&mut second, 0), "a second player's film");
        drop(first);
        let so_far = second.dolby_found.get().frames.len();
        assert!(known(&mut second, so_far + 5), "it goes on when the first one ends");
        third.load(Path::new(&film), Some(2.0)).unwrap();
        assert!(known(&mut third, 0), "another one's");
        assert!(third.dolby_found.get().frames.iter().all(|f| f.at > 1.0), "only its own frames");
    }

    /// The lines as they come: a frame's time, its header, its numbers.
    #[test]
    fn frames_share_what_is_the_same() {
        let mut f = Found { dolby: Some(crate::DolbyVision { profile: 5, own_colours: true }), ..Default::default() };
        for t in ["1.5", "1.54167", "1.5"] {
            assert!(!f.hear(&format!("filter: n:   0 pts:  9 pts_time:{t} duration: 1")));
            assert!(!f.hear("filter:   side data - Dolby Vision Metadata:     rpu_type=2; coef_log2_denom=23; bl_bit_depth=10; el_bit_depth=10;"));
            assert!(f.hear(LINE));
        }
        assert_eq!(f.frames.iter().map(|f| f.at).collect::<Vec<_>>(), [1.54167, 1.5]);
        assert!(Arc::ptr_eq(&f.frames[0].numbers, &f.frames[1].numbers));
        assert!(!f.hear("filter: channel 0: something else"));
    }

    /// profile 10, level 6, flags rpu and bl; compatible with `c`
    fn record(c: u8) -> [u8; 5] {
        [1, 0, 10 << 1, 6 << 3 | 0b101, c << 4]
    }

    #[test]
    fn dolbys_record_is_read() {
        for c in [0, 1, 2, 4] {
            let mut mp4 = vec![0u8; 40];
            mp4.extend(b"\0\0\0\x20dvvC");
            mp4.extend(record(c));
            mp4.extend([0u8; 30]);
            assert_eq!(in_header(&mp4), Some((10, c)));
            let mut mkv = vec![7u8; 11];
            mkv.extend(b"\x41\xe7\x84dvvC\x41\xed\x98");
            mkv.extend(record(c));
            mkv.extend([0u8; 30]);
            assert_eq!(in_header(&mkv), Some((10, c)));
        }
        assert_eq!(in_header(b"dvvC"), None);
        assert_eq!(in_header(&[0u8; 100]), None);
    }
}
