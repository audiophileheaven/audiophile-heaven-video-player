// SPDX-License-Identifier: MPL-2.0
//! The desktop's media controls: the media keys, the panel's player, the lock screen, a headset's buttons, a phone's
//! remote.
//!
//! The app says what plays with [`Controls::update`] and where in it with [`Controls::clock`], as often as it likes: only
//! what changed is passed on. The desktop's requests come back as [`Command`]s. Neither side ever waits for the other.
//!
//! | | Linux | Windows | macOS (planned) |
//! |---|---|---|---|
//! | through | MPRIS on the session bus | the system media transport controls | Now Playing and remote commands |
//!
//! [`State::rate`] and [`State::fullscreen`] are there for video.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::time::{Duration, Instant};

use crate::Result;

/// What the desktop asks for. Times are microseconds.
#[derive(Clone, Debug, PartialEq)]
pub enum Command {
    /// Play (go on, or start).
    Play,
    /// Pause.
    Pause,
    /// Whichever of the two it isn't.
    PlayPause,
    /// Stop.
    Stop,
    /// The next one.
    Next,
    /// The one before, or this one again from its start: the app's own habit.
    Previous,
    /// Forward by this much, or back when negative.
    SeekBy(i64),
    /// To this place in this song ([`Track::id`]): ignore it when another one plays by now.
    SeekTo(u64, u64),
    /// The volume's place, 0 to [`State::loudest`]. Only when [`State::volume`] says one can be set.
    Volume(f64),
    /// Shuffle on or off.
    Shuffle(bool),
    /// What repeats.
    Repeat(Repeat),
    /// This speed (1 is the film's own), within [`About::rates`].
    Rate(f64),
    /// Full screen on or off. Only when [`State::fullscreen`] says there is one.
    Fullscreen(bool),
    /// Bring the window to the front.
    Raise,
    /// End the app.
    Quit,
    /// Open this file and play it.
    Open(PathBuf),
}

/// What repeats.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Repeat {
    /// Nothing.
    #[default]
    Off,
    /// The whole list.
    List,
    /// This one.
    One,
}

/// Playing or not.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Status {
    /// It plays, or will as soon as it is open.
    Playing,
    /// It stands where it is.
    Paused,
    /// Nothing is on.
    #[default]
    Stopped,
}

/// What plays, as the desktop shows it. What isn't known stays empty and isn't shown.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Track {
    /// The app's number for it: another number is another song, whose clock starts anew.
    pub id: u64,
    /// The title.
    pub title: String,
    /// Its artists.
    pub artists: Vec<String>,
    /// The album.
    pub album: String,
    /// The album's artists.
    pub album_artists: Vec<String>,
    /// Its number on the disc.
    pub number: Option<u32>,
    /// The disc's number.
    pub disc: Option<u32>,
    /// The genre.
    pub genre: Option<String>,
    /// The year ("1973", or a date that begins with it).
    pub year: Option<String>,
    /// How long it is; 0 when not known (it can't be sought in then).
    pub length_ms: u64,
    /// Its file.
    pub path: PathBuf,
    /// Files that may hold its picture, best first: the first that exists is shown.
    pub art: Vec<PathBuf>,
    /// Another number has the picture's file looked for again (the app has made one meanwhile).
    pub art_version: u32,
}

/// What the desktop's buttons may do now.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Can {
    /// Play.
    pub play: bool,
    /// Pause.
    pub pause: bool,
    /// Next.
    pub next: bool,
    /// Previous.
    pub previous: bool,
    /// Seek.
    pub seek: bool,
}

/// Everything the desktop shows but the place in the song.
#[derive(Clone, Debug, PartialEq)]
pub struct State {
    /// Playing or not.
    pub status: Status,
    /// What is on.
    pub track: Option<Track>,
    /// Shuffle.
    pub shuffle: bool,
    /// What repeats.
    pub repeat: Repeat,
    /// The volume's place, 0 to 1 (or to `loudest`); None when it can't be set here.
    pub volume: Option<f64>,
    /// How far up it can be set: 1, or more in an app that may go above the file's own level.
    pub loudest: f64,
    /// The speed (1 is the song's own).
    pub rate: f64,
    /// Whether the window fills the screen; None for an app without a full screen.
    pub fullscreen: Option<bool>,
    /// What the buttons may do.
    pub can: Can,
}

impl Default for State {
    fn default() -> State {
        State { status: Status::Stopped, track: None, shuffle: false, repeat: Repeat::Off, volume: None, loudest: 1.0, rate: 1.0, fullscreen: None, can: Can::default() }
    }
}

/// The app, as the desktop knows it.
#[derive(Clone, Copy, Debug)]
pub struct About {
    /// Its name for the user ("An App").
    pub name: &'static str,
    /// Its name on the bus, letters, digits and `_` ("audiophile_heaven_music"): what desktops and scripts know it by.
    pub id: &'static str,
    /// Its entry in the menu, without `.desktop` ("com.audiophile_heaven.Music"): its icon.
    pub desktop_entry: &'static str,
    /// The media types [`Command::Open`] takes ("audio/flac").
    pub media_types: &'static [&'static str],
    /// The slowest and the fastest speed it plays at; `(1.0, 1.0)` for one speed.
    pub rates: (f64, f64),
}

type OnCommand = Box<dyn Fn(Command) + Send + Sync>;
type FindArt = Box<dyn Fn(&Track) -> Option<PathBuf> + Send + Sync>;
type CanOpen = Box<dyn Fn(&Path) -> bool + Send + Sync>;

/// What the desktop's side calls in the app, on threads of the crate's own: hand the work to the window's loop.
pub struct Calls {
    pub(crate) command: OnCommand,
    pub(crate) find_art: FindArt,
    pub(crate) can_open: CanOpen,
}

impl Calls {
    /// `command` gets the desktop's requests.
    pub fn new(command: impl Fn(Command) + Send + Sync + 'static) -> Calls {
        Calls { command: Box::new(command), find_art: Box::new(|_| None), can_open: Box::new(|p| p.is_file()) }
    }

    /// Asked for a song's picture when none of [`Track::art`] exists (the folder's own cover file). It may look at the
    /// disk.
    pub fn find_art(mut self, find: impl Fn(&Track) -> Option<PathBuf> + Send + Sync + 'static) -> Calls {
        self.find_art = Box::new(find);
        self
    }

    /// Whether [`Command::Open`] may be sent for this path; whoever asked hears that there is no such file otherwise.
    /// Without this, any file that exists.
    pub fn can_open(mut self, can: impl Fn(&Path) -> bool + Send + Sync + 'static) -> Calls {
        self.can_open = Box::new(can);
        self
    }
}

/// What the desktop's side is told.
pub(crate) enum Msg {
    State(Box<State>),
    /// The place in the song. `seeked`: it jumped, so the desktop is told.
    Clock { ms: u64, running: bool, seeked: bool },
}

/// So far from where it should be, in milliseconds, a place is a jump.
const OFF: f64 = 250.0;

/// A place in a song, and when it was there: it runs on by itself while the song plays.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Place {
    pub ms: u64,
    pub at: Instant,
    pub running: bool,
    pub rate: f64,
}

impl Place {
    pub fn now_ms(&self) -> f64 {
        self.ms as f64 + if self.running { self.at.elapsed().as_secs_f64() * 1000.0 * self.rate } else { 0.0 }
    }

    /// The song is more than a quarter of a second from where this says: of the listener's time, as a player at three
    /// times the speed tells its place in steps three times as long.
    fn is_off(&self, ms: u64) -> bool {
        (ms as f64 - self.now_ms()).abs() > OFF * self.rate.max(1.0)
    }
}

/// The app's end of the media controls. They go when it is dropped.
pub struct Controls {
    tx: Option<Sender<Msg>>,
    thread: Option<std::thread::JoinHandle<()>>,
    last: Option<State>,
    /// What is said next goes out even when it is the same.
    again: bool,
    /// The place the desktop's side was last told.
    told: Option<Place>,
    /// The place the desktop believes: it runs a song on by itself from a new song, a new status or a jump. When the real
    /// place drifts from it (a seek, a song that opened late from a sleeping disk, a stall), it is told of a jump.
    believed: Option<Place>,
    /// This song's place was not said yet: the desktop takes it to be at its beginning.
    new_song: bool,
}

impl Controls {
    /// Show the app in the desktop's media controls. Returns at once. On a desktop without them, or a test run without a
    /// session, everything here does nothing.
    pub fn start(about: About, calls: Calls) -> Result<Controls> {
        let (tx, rx) = channel();
        let thread = crate::sys::media::start(about, calls, rx)?;
        Ok(Controls { thread: Some(thread), ..Controls::to(tx) })
    }

    fn to(tx: Sender<Msg>) -> Controls {
        Controls { tx: Some(tx), thread: None, last: None, again: false, told: None, believed: None, new_song: false }
    }

    /// Whether the desktop can see the app. False once it is known that there are no media controls here: no need to look
    /// for pictures then, or to say anything more.
    pub fn is_here(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }

    /// A request was carried out, or refused: what [`Controls::update`] is told next goes out even when it is what was
    /// said last. The desktop shows a new volume or full screen before the app has agreed; this puts a refused one right.
    pub fn say_again(&mut self) {
        self.again = true;
    }

    /// Leave the media controls and wait until the app is gone from them: before it starts itself again.
    pub fn close(mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }

    fn send(&self, m: Msg) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(m);
        }
    }

    /// What plays now; nothing is sent when it is what was said last.
    pub fn update(&mut self, state: &State) {
        if self.last.as_ref() == Some(state) && !std::mem::take(&mut self.again) {
            return;
        }
        self.again = false;
        let old = self.last.as_ref();
        let id = |s: &State| s.track.as_ref().map(|t| t.id);
        let new_song = old.map(id) != Some(id(state));
        // (another speed: the desktop's own clock runs differently from here)
        let new_pace = old.map(|o| (o.status, o.rate)) != Some((state.status, state.rate));
        self.last = Some(state.clone());
        self.send(Msg::State(Box::new(state.clone())));
        if new_song {
            // a new song starts its own clock (no jump: its name says it)
            self.told = None;
            self.new_song = true;
        }
        if new_song || new_pace {
            // the desktop takes the place again with the new song or status
            self.believed = None;
        }
    }

    /// The place in the song now, and whether it moves. For every picture or every tenth of a second: the desktop is told
    /// only when it starts, stops, or is more than 250 ms from where the desktop believes it is. While the status says
    /// Playing and the place stands (a song opening late), nothing is compared: when it moves, one jump sets it right.
    pub fn clock(&mut self, ms: u64, running: bool) {
        let (playing, rate) = self.last.as_ref().map_or((false, 1.0), |s| (s.status == Status::Playing, s.rate));
        let here = Place { ms, at: Instant::now(), running, rate };
        // (one that starts in its middle, where it was left: told, as MPRIS wants
        // it)
        let mut seeked = std::mem::take(&mut self.new_song) && ms as f64 > OFF * rate.max(1.0);
        match &self.believed {
            None => self.believed = Some(Place { running: playing, ..here }),
            Some(b) if running == playing && b.is_off(ms) => {
                seeked = true;
                self.believed = Some(Place { running: playing, ..here });
            }
            Some(_) => {}
        }
        if seeked || self.told.as_ref().is_none_or(|t| t.running != running || t.rate != rate || t.is_off(ms)) {
            self.told = Some(here);
            self.send(Msg::Clock { ms, running, seeked });
        }
    }
}

/// A year from a tag that begins with one.
pub(crate) fn year(t: &Track) -> Option<&str> {
    t.year.as_deref()?.get(..4).filter(|y| y.bytes().all(|b| b.is_ascii_digit()))
}

/// What the desktop's side keeps: the state, the place, the picture found for the song.
pub(crate) struct Kept {
    pub state: State,
    pub place: Place,
    pub art: Option<PathBuf>,
}

/// What a message changed.
pub(crate) enum Change {
    /// Another state: the one before, and whether the song or its picture is another one.
    State { old: Box<State>, new_track: bool },
    /// The song jumped to here.
    Jumped(u64),
    /// The place was set right; no one needs to hear.
    Nothing,
}

impl Kept {
    pub fn new() -> Kept {
        Kept { state: State::default(), place: Place { ms: 0, at: Instant::now(), running: false, rate: 1.0 }, art: None }
    }

    /// Take a message in. The picture's file is looked for before the lock: a slow disk never holds a request up.
    pub fn take(kept: &std::sync::Mutex<Kept>, calls: &Calls, m: Msg) -> Change {
        let lock = || kept.lock().unwrap_or_else(|e| e.into_inner());
        match m {
            Msg::Clock { ms, running, seeked } => {
                let mut k = lock();
                k.place = Place { ms, at: Instant::now(), running, rate: k.state.rate };
                if seeked { Change::Jumped(ms) } else { Change::Nothing }
            }
            Msg::State(new) => {
                let picture = |s: &State| s.track.as_ref().map(|t| (t.id, t.art_version, t.path.clone()));
                let new_picture = picture(&lock().state) != picture(&new);
                let found = new_picture.then(|| new.track.as_ref().and_then(|t| t.art.iter().find(|p| p.is_file()).cloned().or_else(|| (calls.find_art)(t))));
                let mut k = lock();
                let old = std::mem::replace(&mut k.state, *new);
                if let Some(a) = found {
                    k.art = a;
                }
                let rate = k.state.rate;
                if k.state.track.as_ref().map(|t| t.id) != old.track.as_ref().map(|t| t.id) {
                    // a new song (or none) is at its beginning until the app says otherwise
                    k.place = Place { ms: 0, at: Instant::now(), running: false, rate };
                } else if rate != k.place.rate {
                    k.place = Place { ms: k.place.now_ms() as u64, at: Instant::now(), rate, ..k.place };
                }
                Change::State { new_track: new_picture || old.track != k.state.track, old: Box::new(old) }
            }
        }
    }

    /// The place now, never before the start nor past the end.
    pub fn now(&self) -> Duration {
        let Some(t) = &self.state.track else { return Duration::ZERO };
        let ms = self.place.now_ms().max(0.0);
        Duration::from_secs_f64(if t.length_ms > 0 { ms.min(t.length_ms as f64) } else { ms } / 1000.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;
    use std::thread::sleep;

    fn controls() -> (Controls, Receiver<Msg>) {
        let (tx, rx) = channel();
        (Controls::to(tx), rx)
    }

    fn clocks(rx: &Receiver<Msg>) -> Vec<(u64, bool, bool)> {
        rx.try_iter()
            .filter_map(|m| match m {
                Msg::Clock { ms, running, seeked } => Some((ms, running, seeked)),
                Msg::State(_) => None,
            })
            .collect()
    }

    fn playing(id: u64) -> State {
        State { status: Status::Playing, track: Some(Track { id, title: "x".into(), length_ms: 100_000, ..Default::default() }), ..Default::default() }
    }

    #[test]
    fn a_jump_is_a_seek_and_a_new_song_is_not() {
        let (mut c, rx) = controls();
        c.update(&playing(1));
        c.clock(0, true);
        c.clock(30, true); // moving on as expected: nothing sent
        c.clock(60_000, true); // a seek
        c.update(&playing(3));
        c.clock(0, true); // the new song's first place: sent, not a seek
        assert_eq!(clocks(&rx), [(0, true, false), (60_000, true, true), (0, true, false)]);
    }

    #[test]
    fn a_song_that_opens_late_is_set_right_once() {
        let (mut c, rx) = controls();
        c.update(&playing(1));
        c.clock(0, false); // "Playing", the place still standing (the disk wakes)
        c.clock(0, false);
        sleep(Duration::from_millis(320));
        c.clock(0, true); // it moves: the desktop ran on 320 ms in its head
        c.clock(2, true);
        let got = clocks(&rx);
        assert_eq!(got.iter().filter(|c| c.2).count(), 1, "{got:?}");
        assert_eq!(got.last().map(|c| (c.0, c.1)), Some((0, true)));
    }

    #[test]
    fn a_film_that_goes_on_where_it_was_left() {
        let (mut c, rx) = controls();
        c.update(&playing(1));
        c.clock(600_000, true);
        c.clock(600_020, true);
        assert_eq!(clocks(&rx), [(600_000, true, true)]);
        // (paused and on again: no jump)
        c.update(&State { status: Status::Paused, ..playing(1) });
        c.clock(600_040, false);
        assert!(clocks(&rx).iter().all(|c| !c.2));
    }

    #[test]
    fn a_pause_then_play_is_no_seek() {
        let (mut c, rx) = controls();
        c.update(&playing(1));
        c.clock(100, true);
        c.update(&State { status: Status::Paused, ..playing(1) });
        c.clock(110, false);
        sleep(Duration::from_millis(300));
        c.clock(110, false);
        c.update(&playing(1));
        c.clock(110, true);
        assert!(clocks(&rx).iter().all(|c| !c.2));
    }

    #[test]
    fn at_double_speed_the_clock_runs_twice_as_fast() {
        let (mut c, rx) = controls();
        c.update(&State { rate: 2.0, ..playing(1) });
        c.clock(1_000, true);
        sleep(Duration::from_millis(400));
        c.clock(1_800, true); // as expected
        assert_eq!(clocks(&rx).len(), 1);
        // what a film at its own speed would show, a little later: a jump back
        c.clock(1_200, true);
        assert_eq!(clocks(&rx), [(1_200, true, true)]);
        // its place comes in steps of a tenth of a second, at four times the speed 400 ms: no jumps
        c.update(&State { rate: 4.0, ..playing(1) });
        c.clock(10_000, true);
        clocks(&rx);
        let t = Instant::now();
        for _ in 0..30 {
            sleep(Duration::from_millis(10));
            let steps = (t.elapsed().as_millis() / 100) as u64;
            c.clock(10_000 + steps * 400, true);
        }
        assert!(clocks(&rx).iter().all(|c| !c.2));
    }

    #[test]
    fn the_same_state_is_said_once() {
        let (mut c, rx) = controls();
        for _ in 0..3 {
            c.update(&playing(1));
        }
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn a_request_refused_is_put_right() {
        let (mut c, rx) = controls();
        let kept = std::sync::Mutex::new(Kept::new());
        let calls = Calls::new(|_| {});
        c.update(&playing(1));
        c.clock(5_000, true);
        rx.try_iter().for_each(|m| drop(Kept::take(&kept, &calls, m)));
        // the desktop's side has it already, the app says no
        kept.lock().unwrap().state.shuffle = true;
        c.say_again();
        c.update(&playing(1));
        c.update(&playing(1));
        let m: Vec<Msg> = rx.try_iter().collect();
        assert_eq!(m.len(), 1);
        assert!(matches!(Kept::take(&kept, &calls, m.into_iter().next().unwrap()), Change::State { old, new_track: false } if old.shuffle));
        assert!(!kept.lock().unwrap().state.shuffle);
        // (and the place goes on as it was)
        c.clock(5_000, true);
        assert_eq!(rx.try_iter().count(), 0);
    }

    #[test]
    fn what_is_kept() {
        let calls = Calls::new(|_| {}).find_art(|t| Some(t.path.with_file_name("cover.jpg")));
        let kept = std::sync::Mutex::new(Kept::new());
        let mut s = playing(1);
        s.track.as_mut().unwrap().path = "/m/a.flac".into();
        assert!(matches!(Kept::take(&kept, &calls, Msg::State(Box::new(s.clone()))), Change::State { new_track: true, .. }));
        assert_eq!(kept.lock().unwrap().art.as_deref(), Some(Path::new("/m/cover.jpg")));
        assert!(matches!(Kept::take(&kept, &calls, Msg::Clock { ms: 99_990, running: true, seeked: false }), Change::Nothing));
        sleep(Duration::from_millis(30));
        assert_eq!(kept.lock().unwrap().now(), Duration::from_secs(100), "never past the end");
        s.shuffle = true;
        assert!(matches!(Kept::take(&kept, &calls, Msg::State(Box::new(s))), Change::State { new_track: false, .. }));
        assert!(kept.lock().unwrap().now() > Duration::from_secs(99), "the place stays");
        Kept::take(&kept, &calls, Msg::State(Box::default()));
        assert_eq!(kept.lock().unwrap().now(), Duration::ZERO);
    }

    #[test]
    fn a_year_from_a_tag() {
        let y = |s: &str| year(&Track { year: Some(s.into()), ..Default::default() }).map(str::to_string);
        assert_eq!(y("1973-03-01").as_deref(), Some("1973"));
        assert_eq!((y("73"), y("ca. 1973"), y("日本語")), (None, None, None));
    }
}
