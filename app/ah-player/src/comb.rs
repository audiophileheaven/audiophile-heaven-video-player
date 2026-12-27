// SPDX-License-Identifier: GPL-3.0-or-later
//! Comb lines: what an interlaced video is made of is found out beside the
//! film, on a thread of its own (ah-comb says how to tell), and taken apart
//! or put together accordingly, by itself or as the viewer says. The rule and
//! its thresholds: crates/ah-comb.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use ah_comb::map::{Map, Next, Spot};
use ah_comb::{First, Kind, Look, Plane};
use ah_video::mpv::reader::{OTHER_RATE, Reader};
use ah_video::{Comb, CombPlan, SeekPrecision, VideoEngine};
use serde::{Deserialize, Serialize};

use crate::PlayerWindow;
use crate::app::App;
use crate::trace::trace;

/// Taller than this there is no interlaced video, only made from one.
const TALLEST: usize = 1152;
/// What is remembered was found by this rule; another one looks again.
const RULE: u32 = 2;
const REMEMBERED: usize = 3000;
/// A file nothing was heard of for so long is not waited for.
const GONE: Duration = Duration::from_secs(60);
/// The rest of a film is looked at so long after it was opened: not while it
/// starts.
const LATER: Duration = Duration::from_millis(2000);

/// What the viewer wants done.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Choice {
    #[default]
    Automatic,
    Off,
    Television,
    Film,
}

impl Choice {
    pub const ALL: [Choice; 4] = [Choice::Automatic, Choice::Off, Choice::Television, Choice::Film];

    pub fn name(self) -> &'static str {
        match self {
            Choice::Automatic => "Automatic",
            Choice::Off => "Off",
            Choice::Television => "Television",
            Choice::Film => "Film",
        }
    }

    /// In the menu, with what it does.
    pub fn line(self) -> &'static str {
        match self {
            Choice::Automatic => "automatic",
            Choice::Off => "off (the picture as it is)",
            Choice::Television => "television (50 or 60 pictures a second)",
            Choice::Film => "film (back to its 24 or 25 pictures)",
        }
    }
}

/// What is known of a file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Found {
    /// from when on it is what ("whole", "television top", "film bottom beat")
    #[serde(with = "words")]
    pub parts: Vec<(f64, Kind)>,
    /// the file's own mark: which field is first
    pub marked_top: Option<bool>,
    /// its frames a second, as they are in the file
    pub fps: f64,
    /// its pictures' format in memory
    pub format: String,
}

mod words {
    use super::*;
    use serde::{Deserializer, Serializer};

    pub fn say(k: &Kind) -> String {
        let f = |f: &First| if *f == First::Top { "top" } else { "bottom" };
        match k {
            Kind::Whole => "whole".into(),
            Kind::Television(x) => format!("television {}", f(x)),
            Kind::Film { first, beat } => format!("film {}{}", f(first), if *beat { " beat" } else { "" }),
        }
    }

    pub fn read(s: &str) -> Option<Kind> {
        let w: Vec<&str> = s.split(' ').collect();
        let first = if w.get(1) == Some(&"bottom") { First::Bottom } else { First::Top };
        match w[0] {
            "whole" => Some(Kind::Whole),
            "television" => Some(Kind::Television(first)),
            "film" => Some(Kind::Film { first, beat: w.len() > 2 }),
            _ => None,
        }
    }

    pub fn serialize<S: Serializer>(v: &[(f64, Kind)], s: S) -> Result<S::Ok, S::Error> {
        v.iter().map(|(t, k)| (*t, say(k))).collect::<Vec<_>>().serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<(f64, Kind)>, D::Error> {
        Ok(Vec::<(f64, String)>::deserialize(d)?.iter().filter_map(|(t, s)| Some((*t, read(s)?))).collect())
    }
}

/// What is done with a file: the choice, which field comes first if the viewer
/// said so, what is known of it so far, and what the player sees of it (its
/// frames a second and lines).
pub fn plan(choice: Choice, top_first: Option<bool>, found: Option<&Found>, fps: f64, lines: i64) -> CombPlan {
    let none = Found::default();
    let f = found.unwrap_or(&none);
    let fps = if f.fps > 0.0 { f.fps } else { fps };
    let told = f.parts.iter().find_map(|(_, k)| match k {
        Kind::Television(x) | Kind::Film { first: x, .. } => Some(*x == First::Top),
        Kind::Whole => None,
    });
    // (nobody says: a television picture of 480 lines begins with the bottom
    // field, nearly every other with the top one)
    let first = if top_first.or(told).or(f.marked_top).unwrap_or(!(470..=490).contains(&lines)) { First::Top } else { First::Bottom };
    let parts = match choice {
        Choice::Automatic => f.parts.clone(),
        Choice::Off => Vec::new(),
        Choice::Television => vec![(0.0, Comb::Television(first))],
        Choice::Film => {
            // (30 frames a second hold 24 pictures; at 25 none is there twice)
            let beats: Vec<bool> = f.parts.iter().filter_map(|(_, k)| if let Kind::Film { beat, .. } = k { Some(*beat) } else { None }).collect();
            let beat = if beats.is_empty() { (29.0..31.0).contains(&fps) } else { beats.contains(&true) };
            vec![(0.0, Comb::Film { first, beat })]
        }
    };
    CombPlan { parts, fps, format: f.format.clone() }
}

/// A file's size and date: is it still the same?
type Stamp = (u64, u64);

fn stamp(p: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(p).ok()?;
    Some((m.len(), m.modified().ok()?.duration_since(UNIX_EPOCH).ok()?.as_secs()))
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    rule: u32,
    files: HashMap<PathBuf, (Stamp, u64, Found)>,
}

/// One file to look at, from where it plays, and whether all of it: of one that
/// may come next only the beginning.
type Wish = (PathBuf, f64, bool);

/// The looking, on its own thread, and what is known.
#[derive(Default)]
pub struct Watch {
    wake: Option<ah_video::Wakeup>,
    kept: Kept,
    dirty: bool,
    /// what this run found, or was told of what is kept (some can't be read,
    /// or are too tall)
    done: HashMap<PathBuf, Option<Found>>,
    /// the files as they were when that was found
    of: HashMap<PathBuf, Stamp>,
    /// files whose answer is known to be of the file as it is now
    sure: HashSet<PathBuf>,
    /// what is looked at now: its file, and how to stop it
    now: Option<(PathBuf, Arc<AtomicBool>)>,
    /// all of that file, not only its beginning
    now_all: bool,
    /// when it was last heard of
    heard_at: Option<Instant>,
    wishes: Vec<Wish>,
    heard: Option<Receiver<Heard>>,
    /// paused: where the last change of the choice went, and the moment it
    /// was meant for
    moment: Option<(f64, f64)>,
    /// what the engine was last told of the file on screen
    told: Option<(PathBuf, CombPlan)>,
    /// files it was ever told something of
    ever: HashSet<PathBuf>,
    /// lines and frames a second of the file on screen, as the plan had them
    size: (i64, i64),
}

struct Heard {
    path: PathBuf,
    /// None: it can't be read, or need not be
    found: Option<Found>,
    end: bool,
    /// the file as it is now
    is: Option<Stamp>,
    /// all of it was looked at
    all: bool,
}

impl Watch {
    fn file() -> PathBuf {
        crate::settings::cache_dir().join("comb-lines.json")
    }

    pub fn new() -> Watch {
        let mut kept: Kept = crate::settings::read_json(&Self::file());
        if kept.rule != RULE {
            kept = Kept { rule: RULE, ..Default::default() };
        }
        Watch { kept, ..Default::default() }
    }

    pub fn set_wakeup(&mut self, wake: ah_video::Wakeup) {
        self.wake = Some(wake);
    }

    pub fn save(&mut self) {
        if !std::mem::take(&mut self.dirty) {
            return;
        }
        let over = self.kept.files.len().saturating_sub(REMEMBERED);
        if over > 0 {
            let mut old: Vec<(u64, PathBuf)> = self.kept.files.iter().map(|(p, k)| (k.1, p.clone())).collect();
            old.sort();
            for (_, p) in old.into_iter().take(over) {
                self.kept.files.remove(&p);
            }
        }
        crate::settings::write_json(&Self::file(), &self.kept);
    }

    /// What is known of it now.
    pub fn known(&self, p: &Path) -> Option<&Found> {
        self.done.get(p).and_then(Option::as_ref).or_else(|| self.kept.files.get(p).map(|k| &k.2))
    }

    /// Look at these, the first one first. What was found at another time
    /// stands if the file is still the same (its thread asks the disk).
    fn want(&mut self, wishes: Vec<Wish>) {
        // (one that is looked at and wanted no more is let go)
        if let Some((p, stop)) = &self.now
            && !wishes.iter().any(|w| w.0 == *p)
        {
            stop.store(true, Ordering::Relaxed);
        }
        self.wishes = wishes;
        self.next();
    }

    fn next(&mut self) {
        if self.now.is_some() {
            return;
        }
        let Some(i) = self.wishes.iter().position(|w| !self.sure.contains(&w.0)) else { return };
        let (path, start, all) = self.wishes.remove(i);
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = channel();
        let (p, s, wake) = (path.clone(), stop.clone(), self.wake.clone());
        let tell = move |is: Option<Stamp>, found: Option<Found>, end: bool, all: bool| {
            let _ = tx.send(Heard { path: p.clone(), found, end, is, all });
            if let Some(w) = &wake {
                w();
            }
        };
        let file = path.clone();
        let kept = self.kept.files.get(&path).map(|k| (k.0, k.2.clone()));
        let began = std::thread::Builder::new().name("ah-comb".into()).spawn(move || {
            let t0 = Instant::now();
            let is = stamp(&file);
            if let Some((_, f)) = kept.filter(|k| Some(k.0) == is) {
                return tell(is, Some(f), true, false);
            }
            // (another file under that name: what was found of the old one goes)
            tell(is, None, false, false);
            // where it begins to play: at once, it is about to be seen, where
            // it can be interlaced at all (25 or 30 frames a second)
            let mut map = None;
            let first = match look(&file, start, &s, &mut map, 1, |f, _| tell(is, Some(f.clone()), false, false)) {
                Ok(f) => Some(f),
                Err(e) if e.0 == OTHER_RATE => None,
                Err(_) => return tell(is, None, true, false),
            };
            let name = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
            trace(&format!("comb lines: {first:?} after {:.0} ms ({name})", t0.elapsed().as_secs_f64() * 1e3));
            if !all {
                return tell(is, first, true, false);
            }
            // the rest of it: never in the way of anything
            let tell = Arc::new(Mutex::new(tell));
            let rest = tell.clone();
            let went = std::thread::Builder::new().name("ah-comb-rest".into()).spawn(move || {
                let _ = ah_platform::thread::background(ah_platform::thread::Background::Work);
                while t0.elapsed() < LATER && !s.load(Ordering::Relaxed) {
                    std::thread::sleep(LATER / 40);
                }
                let tell = |f, end, all| (rest.lock().unwrap_or_else(|e| e.into_inner()))(is, f, end, all);
                let all = look(&file, start, &s, &mut map, usize::MAX, |f, _| tell(Some(f.clone()), false, false)).ok();
                trace(&format!("comb lines: all of it: {all:?} after {:.0} ms ({name})", t0.elapsed().as_secs_f64() * 1e3));
                let whole = all.is_some();
                tell(all, true, whole);
            });
            if went.is_err() {
                tell.lock().unwrap_or_else(|e| e.into_inner())(is, first, true, false);
            }
        });
        if began.is_ok() {
            (self.now, self.heard, self.heard_at) = (Some((path, stop)), Some(rx), Some(Instant::now()));
            self.now_all = all;
        }
    }

    /// The answers since the last call; true: something new is known.
    fn listen(&mut self) -> bool {
        let mut new = false;
        loop {
            let h = match self.heard.as_ref().map(|r| r.try_recv()) {
                Some(Ok(h)) => h,
                // (a thread that ended without a word, or stands on a network
                // folder that is gone: others are looked at all the same)
                Some(Err(TryRecvError::Disconnected)) => {
                    (self.now, self.heard) = (None, None);
                    break;
                }
                Some(Err(TryRecvError::Empty)) if self.heard_at.is_some_and(|t| t.elapsed() > GONE) => {
                    if let Some((p, stop)) = self.now.take() {
                        stop.store(true, Ordering::Relaxed);
                        self.sure.insert(p);
                    }
                    self.heard = None;
                    break;
                }
                _ => break,
            };
            self.heard_at = Some(Instant::now());
            let stopped = self.now.as_ref().is_some_and(|n| n.1.load(Ordering::Relaxed));
            if h.end {
                (self.now, self.heard) = (None, None);
                // (it was only its beginning, and it was opened meanwhile: now
                // the rest of it)
                let more = !self.now_all && self.wishes.iter().any(|w| w.0 == h.path && w.2);
                if !stopped && !more {
                    self.sure.insert(h.path.clone());
                }
            }
            if let Some(s) = h.is {
                let old = self.kept.files.get(&h.path).is_some_and(|k| k.0 != s);
                if old || self.of.get(&h.path).is_some_and(|o| *o != s) {
                    self.dirty |= self.kept.files.remove(&h.path).is_some();
                    new |= self.done.remove(&h.path).is_some() || old;
                }
                self.of.insert(h.path.clone(), s);
            }
            if stopped {
                continue;
            }
            if let (Some(s), Some(f), true) = (h.is, &h.found, h.all) {
                let at = std::time::SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
                self.kept.files.insert(h.path.clone(), (s, at, f.clone()));
                self.dirty = true;
            }
            // (what was found stands, also when the rest can't be read)
            if h.found.is_some() || (h.end && !self.done.contains_key(&h.path)) {
                new = true;
                self.done.insert(h.path, h.found);
            }
        }
        if self.now.is_none() {
            self.next();
        }
        new
    }

    pub fn end(&mut self) {
        if let Some((_, stop)) = &self.now {
            stop.store(true, Ordering::Relaxed);
        }
        self.save();
    }
}

/// Look at a file until it is known well enough, or for so many looks;
/// `told` hears what is known after each. `map`: what was seen before, and
/// afterwards all of it. A single look is only for one that can be
/// interlaced by its rate.
fn look(path: &Path, start: f64, stop: &Arc<AtomicBool>, map: &mut Option<Map>, looks: usize, mut told: impl FnMut(&Found, &Map)) -> ah_video::Result<Found> {
    // (the first look is waited for; the rest is not, and takes less memory)
    let threads = if looks == 1 { 2 } else { 1 };
    let can_be = |fps: f64| looks > 1 || (24.5..31.0).contains(&fps);
    let mut r = Reader::open(path, threads, TALLEST, can_be, stop.clone())?;
    let map = map.get_or_insert_with(|| Map::new(r.duration, start));
    let known = |map: &Map, r: &Reader| Found {
        parts: map.parts(),
        marked_top: map.marked().map(|f| f == First::Top),
        fps: r.fps,
        format: r.format.clone(),
    };
    let mut failed = 0;
    for _ in 0..looks {
        let Some(next) = map.next() else { break };
        let (at, exact) = match next {
            Next::At(t) => (t, true),
            Next::Near(t) => (t, false),
        };
        let mut look = Look::default();
        let mut mark = None;
        let read = r.look(at, exact, |p| {
            look.add(Plane { data: p.data, width: p.width, height: p.height, stride: p.stride, columns: p.columns });
            mark = mark.or(p.marked);
            !look.enough()
        });
        // (a place that can't be read says nothing; at the third the file is
        // left at what was told of it, and looked at again another time)
        let read_well = read.is_ok();
        let (from, to) = match read {
            Ok(t) => t,
            Err(e) if stop.load(Ordering::Relaxed) => return Err(e),
            Err(e) => {
                failed += 1;
                if failed > 2 {
                    return Err(e);
                }
                (at, at)
            }
        };
        if let Some(top) = mark {
            map.mark(if top { First::Top } else { First::Bottom });
        }
        // (its rate is right once a look of some length has been taken)
        if read_well && look.seen().len() > 6 && !ah_comb::can_be(r.fps) {
            map.add(Spot { from, to, kind: Some(Kind::Whole) });
            break;
        }
        map.add(Spot { from, to, kind: look.judge() });
        told(&known(map, &r), map);
    }
    Ok(known(map, &r))
}

impl App {
    /// The choice for the file on screen: its own, else the one for all.
    pub fn comb_choice(&self) -> Choice {
        self.current.as_ref().map_or(Choice::Automatic, |p| self.comb_choice_for(p))
    }

    /// Which field comes first, when the viewer said so for this file.
    pub fn comb_order(&self) -> Option<bool> {
        self.current.as_ref().and_then(|p| self.store.get(&p.to_string_lossy())).and_then(|m| m.comb_top_first)
    }

    pub fn comb_plan(&self, path: &Path) -> CombPlan {
        let mem = self.store.get(&path.to_string_lossy());
        let v = &self.engine.state().video;
        let here = self.current.as_deref() == Some(path);
        let (fps, lines) = if here { (v.fps / self.engine.comb().pictures(), v.height) } else { (0.0, 0) };
        plan(self.comb_choice_for(path), mem.and_then(|m| m.comb_top_first), self.comb.known(path), fps, lines)
    }

    fn comb_wish(&self, path: &Path, start: f64) -> Option<Wish> {
        let film = crate::vis::feed::local(path) && !crate::playlist::is_audio(path);
        // (switched off, nothing has to be known)
        (film && self.comb_choice_for(path) != Choice::Off).then(|| (path.to_path_buf(), start, true))
    }

    fn comb_choice_for(&self, path: &Path) -> Choice {
        let own = self.store.get(&path.to_string_lossy()).and_then(|m| m.comb);
        own.unwrap_or(if self.settings.comb_lines { Choice::Automatic } else { Choice::Off })
    }

    /// A file is about to be opened: what is known of it goes to the engine
    /// first, and looking begins.
    pub fn comb_before(&mut self, path: &Path, start: f64) {
        // (it may be another file under the same name by now)
        self.comb.sure.remove(path);
        self.comb.want(self.comb_wish(path, start).into_iter().collect());
        (self.comb.told, self.comb.moment, self.comb.size) = (None, None, (0, 0));
        self.comb_tell(path);
    }

    /// Then the files that may come next.
    pub fn comb_neighbours(&mut self) {
        let mut all: Vec<Wish> = self.current.clone().and_then(|p| self.comb_wish(&p, 0.0)).into_iter().collect();
        for w in self.likely_next() {
            all.extend(self.comb_wish(&w.path, 0.0).map(|w| (w.0, w.1, false)));
        }
        self.comb.want(all);
    }

    pub fn comb_tell(&mut self, path: &Path) {
        let plan = self.comb_plan(path);
        if self.comb.told.as_ref().is_some_and(|t| t.0 == path && t.1 == plan) {
            return;
        }
        // (an ordinary film: the engine need not hear of it)
        if plan.parts.iter().all(|x| x.1 == Comb::Whole) && !self.comb.ever.contains(path) {
            return;
        }
        self.comb.ever.insert(path.to_path_buf());
        trace(&format!("comb lines: {:?} for {}", plan.parts, path.file_name().unwrap_or_default().to_string_lossy()));
        // paused, the picture shown is drawn again, the same moment of it
        let shown = if self.engine.state().paused && self.current.as_deref() == Some(path) { self.shown_frame_time() } else { None };
        let before = self.engine.comb();
        self.engine.set_comb(path, plan.clone());
        if let Some(t) = self.thumbs.as_mut() {
            t.engine.set_comb(path, plan.clone());
            t.shown = None;
        }
        self.comb.told = Some((path.to_path_buf(), plan));
        if let Some(t) = shown.filter(|_| self.engine.comb() != before) {
            // the picture that is on at that moment: a field's own time lies
            // in the middle of a frame. And there and back again is the same
            // one, so the moment first paused at is kept.
            let t = self.comb.moment.filter(|m| (m.0 - t).abs() < 0.003).map_or(t, |m| m.1);
            let fps = self.engine.state().video.fps;
            let to = if fps > 0.0 { ((t * fps + 0.1).floor() / fps).max(0.0) } else { t };
            self.comb.moment = Some((to, t));
            self.note_seek(SeekPrecision::Exact);
            self.seek_to_frame(to);
        }
    }

    /// Every housekeeping tick, and when there is an answer.
    pub fn comb_tick(&mut self) {
        let new = self.comb.listen();
        // (by hand it also depends on what the player sees of the file)
        let v = &self.engine.state().video;
        let size = if self.engine.changing() { self.comb.size } else { (v.height, (v.fps / self.engine.comb().pictures()).round() as i64) };
        if (new || size != self.comb.size)
            && let Some(p) = self.current.clone()
        {
            self.comb.size = size;
            self.comb_tell(&p);
        }
    }

    /// The choice may have changed for the file on screen.
    pub fn comb_again(&mut self) {
        let Some(p) = self.current.clone() else { return };
        let at = self.engine.state().position;
        let mut all: Vec<Wish> = self.comb_wish(&p, at).into_iter().collect();
        all.extend(std::mem::take(&mut self.comb.wishes).into_iter().filter(|w| w.0 != p && self.comb_wish(&w.0, w.1).is_some()));
        self.comb.want(all);
        self.comb_tell(&p);
    }

    /// The viewer's choice for this file. It is remembered with the file.
    pub fn set_comb_choice(&mut self, ui: &PlayerWindow, choice: Choice, top_first: Option<bool>) {
        let Some(p) = self.current.clone().filter(|_| !self.audio_only()) else { return };
        let usual = if self.settings.comb_lines { Choice::Automatic } else { Choice::Off };
        self.store.update(&p.to_string_lossy(), |m| {
            m.comb = (choice != usual).then_some(choice);
            m.comb_top_first = top_first.filter(|_| matches!(choice, Choice::Television | Choice::Film));
        });
        self.comb_again();
        // ("Automatic: television, ..." is a line of its own; after the name
        // what it does stands in brackets, as in the menu)
        let words = match self.comb_words(true).split_once(": ") {
            Some((choice, does)) => format!("{choice} ({does})"),
            None => self.comb_words(true),
        };
        self.show_toast(ui, format!("Deinterlacing: {words}"));
    }

    /// The next choice (the key D).
    pub fn next_comb(&mut self, ui: &PlayerWindow) {
        let now = self.comb_choice();
        let i = Choice::ALL.iter().position(|c| *c == now).unwrap_or(0);
        let order = self.comb_order();
        self.set_comb_choice(ui, Choice::ALL[(i + 1) % Choice::ALL.len()], order);
    }

    /// What is done with it now, in words: "Automatic: television, 25 frames
    /// shown as 50 pictures".
    pub fn comb_words(&self, all: bool) -> String {
        let choice = self.comb_choice();
        let now = self.engine.comb();
        let shown = self.engine.state().video.fps;
        let rates = |k: &str| {
            if shown > 0.0 { format!("{k}, {:.0} frames shown as {:.0} pictures", shown / now.pictures(), shown) } else { k.to_string() }
        };
        let does = match now {
            Comb::Whole => match (choice, all) {
                (Choice::Automatic, true) => "nothing to do here".to_string(),
                _ => "left as it is".into(),
            },
            Comb::Television(_) => rates("television"),
            Comb::Film { beat: true, .. } => rates("film"),
            Comb::Film { .. } => "film, its fields put together again".into(),
        };
        match choice {
            Choice::Automatic => format!("Automatic: {does}"),
            Choice::Off => "Off".into(),
            _ => crate::app::sentence(&does),
        }
    }

    /// The information card's line: only where there is something to say.
    pub fn comb_line(&self) -> Option<String> {
        (self.engine.comb() != Comb::Whole || self.comb_choice() != Choice::Automatic).then(|| self.comb_words(false)).filter(|_| !self.audio_only())
    }
}

/// `--comb-lines FILE...`: what we find, for a look from outside.
pub fn say(files: &[String]) {
    for f in files {
        let t0 = Instant::now();
        let mut first = None;
        let mut looks = 0;
        let verbose = std::env::var_os("AH_TRACE").is_some();
        let found = look(Path::new(f), 0.0, &Arc::new(AtomicBool::new(false)), &mut None, usize::MAX, |now, map| {
            looks += 1;
            first.get_or_insert_with(|| (t0.elapsed(), now.parts.clone()));
            if verbose {
                println!("  {:.2} s, marked {:?}: {:?}", t0.elapsed().as_secs_f64(), map.marked(), map.spots().iter().map(|s| (s.from, s.to, s.kind)).collect::<Vec<_>>());
            }
        });
        let found = found.ok();
        let name = Path::new(f).file_name().unwrap_or_default().to_string_lossy().into_owned();
        match found {
            None => println!("{name}: not looked at (no film, over {TALLEST} lines, or it can't be read)"),
            Some(w) => {
                let kinds: Vec<String> = w.parts.iter().map(|(t, k)| format!("{t:.1} s {k:?}")).collect();
                println!(
                    "{name}: {} | {:.2} fps {} | {looks} looks in {:.2} s, the first after {:.2} s",
                    kinds.join(", "),
                    w.fps,
                    w.format,
                    t0.elapsed().as_secs_f64(),
                    first.map_or(0.0, |x| x.0.as_secs_f64())
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TV: Kind = Kind::Television(First::Bottom);
    const FILM: Kind = Kind::Film { first: First::Top, beat: true };

    fn found(parts: Vec<(f64, Kind)>) -> Found {
        Found { parts, marked_top: Some(true), fps: 30000.0 / 1001.0, format: "yuv420p".into() }
    }

    #[test]
    fn what_is_done_with_it() {
        let f = found(vec![(0.0, FILM), (8.0, TV)]);
        let parts = |c, o, f: Option<&Found>, fps, lines| plan(c, o, f, fps, lines).parts;
        assert_eq!(parts(Choice::Automatic, None, None, 25.0, 576), []);
        let auto = plan(Choice::Automatic, None, Some(&f), 0.0, 0);
        assert_eq!((auto.at(3.0), auto.at(9.0)), (FILM, TV));
        assert_eq!(parts(Choice::Off, None, Some(&f), 0.0, 0), []);
        // by hand: the order found, the viewer's before it, a guess without any
        assert_eq!(parts(Choice::Television, None, Some(&f), 0.0, 0), [(0.0, Comb::Television(First::Top))]);
        assert_eq!(parts(Choice::Television, Some(false), Some(&f), 0.0, 0), [(0.0, TV)]);
        assert_eq!(parts(Choice::Television, None, None, 29.97, 480), [(0.0, TV)]);
        assert_eq!(parts(Choice::Television, None, None, 25.0, 576), [(0.0, Comb::Television(First::Top))]);
        // 30 frames of a film hold 24 pictures, 25 hold 25
        assert_eq!(parts(Choice::Film, None, None, 29.97, 1080), [(0.0, FILM)]);
        assert_eq!(parts(Choice::Film, None, None, 25.0, 576), [(0.0, Comb::Film { first: First::Top, beat: false })]);
    }

    #[test]
    fn what_is_remembered_reads_back() {
        let f = found(vec![(0.0, FILM), (8.25, TV), (20.0, Kind::Whole), (30.0, Kind::Film { first: First::Bottom, beat: false })]);
        let text = serde_json::to_string(&f).unwrap();
        assert!(text.contains("television bottom"), "{text}");
        assert_eq!(serde_json::from_str::<Found>(&text).unwrap(), f);
    }
}
