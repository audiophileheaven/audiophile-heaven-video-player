// SPDX-License-Identifier: MPL-2.0
//! Keep the computer from sleeping, or its screen from going dark, while something plays.
//!
//! ```no_run
//! use ah_platform::awake::{Keep, hold};
//!
//! // music plays: the screen may go dark, the computer may not sleep
//! let mut playing = hold(Keep::Computer, "An App", "Playing music")?;
//! // its picture fills the screen now:
//! playing.change(Keep::Screen, "Playing music");
//! // paused:
//! drop(playing);
//! # Ok::<(), ah_platform::Error>(())
//! ```
//!
//! An app whose wish changes by the second (play, pause, the next file) says it to a [`Keeper`], as often as it likes.
//!
//! Hold only while it is needed: a paused player that keeps a laptop awake empties its battery. The system lets go by
//! itself when the app ends, however it ends. An app that is stuck has not ended: [`hold_while`] is for that.

use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use crate::{Result, sys};

/// What to keep.
// (in this order: the second is more)
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Keep {
    /// The computer doesn't go to sleep by itself. The screen may still go dark and lock: for music.
    Computer,
    /// The screen doesn't go dark, dim or lock by itself, and so the computer doesn't sleep either: for a film, or a
    /// visualizer in full screen.
    Screen,
}

/// Where a [`Hold`] stands. Whatever is missing is asked for again: when a service that could give it comes, and after
/// 20 seconds, a minute, 5 minutes, then every 10.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum State {
    /// The desktop was asked and has not answered yet.
    Asking,
    /// Held, and by what ("the desktop portal").
    Held(&'static str),
    /// The computer stays awake, held by this, but no one took the screen: it may go dark.
    Part(&'static str),
    /// No one took it: the computer may sleep. Why, in the system's words.
    Refused(String),
    /// Let go of while the app is stuck ([`hold_while`]).
    Stuck,
    /// Nothing is asked for ([`Keeper`]).
    Nothing,
}

/// Something is kept until this is dropped.
#[must_use = "it is let go when this is dropped"]
pub struct Hold {
    what: Keep,
    reason: String,
    state: Arc<Shared>,
    tx: Sender<News>,
}

struct Shared {
    now: Mutex<Now>,
    news: Condvar,
}

struct Now {
    /// Which wish of the app `state` is about: an answer to an older one doesn't count.
    wish: u32,
    state: State,
    /// Let go of, and the desktop told so.
    over: bool,
}

impl Shared {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.now.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn set(&self, wish: u32, s: State) {
        let mut now = self.now();
        if now.wish == wish {
            now.state = s;
            self.news.notify_all();
        }
    }
}

/// What the thread that holds it hears.
pub(crate) enum News {
    /// The app wants this instead (nothing, only from a [`Keeper`]).
    Want(u32, Option<Keep>, String),
    /// From a [`Keeper`]: the same, but less only after a moment.
    Wish(Option<Keep>, String),
    /// From a [`Keeper`]: it stays as it is.
    Stay,
    LetGo,
    /// From the system's half, which alone knows what it means ([`Heard`]).
    Word(sys::awake::Word),
}

/// What a word from the system means for what is held.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) enum Heard {
    Nothing,
    /// Someone who could hold it has come: ask.
    Here,
    /// Someone it may rest on is gone: ask anew. What is held stands until then, for all one knows.
    Doubt,
    /// Who granted it is gone, and the hold with it: ask anew.
    Gone,
    /// It is worthless, and must be given back before anything is asked.
    Over,
    /// The yes was taken back: ask another way, now.
    Refused,
}

struct Alive {
    every: Duration,
    ask: Box<dyn Fn() -> bool + Send>,
}

/// Keep this awake for `app` (its name for the user) because of `reason` ("Playing music"): the desktop shows both to
/// someone who wonders why the computer stays on.
///
/// It returns at once and asks on a thread of its own, so it may be called from the window's thread at every play and
/// pause. An error means this system can't; whether the desktop agreed is in [`Hold::state`].
pub fn hold(what: Keep, app: &str, reason: &str) -> Result<Hold> {
    start(Some(what), app, reason, None)
}

/// As [`hold`], but only while the app is alive: `alive` is asked `every` so often, on the crate's thread. At a false it
/// is let go of, and held again at the next true. For an app whose window's thread says when to let go: stuck for good
/// (a dead network folder), it would never say it, and the screen would stay lit all night.
pub fn hold_while(what: Keep, app: &str, reason: &str, every: Duration, alive: impl Fn() -> bool + Send + 'static) -> Result<Hold> {
    start(Some(what), app, reason, Some(Alive { every, ask: Box::new(alive) }))
}

fn start(what: Option<Keep>, app: &str, reason: &str, alive: Option<Alive>) -> Result<Hold> {
    let ask = sys::awake::Ask::new(app)?;
    let state = if what.is_some() { State::Asking } else { State::Nothing };
    let state = Arc::new(Shared { now: Mutex::new(Now { wish: 0, state, over: false }), news: Condvar::new() });
    let (tx, rx) = channel();
    let k = Thread {
        ask,
        wish: 0,
        what,
        reason: reason.into(),
        look: alive.as_ref().map(|a| Instant::now() + a.every),
        alive,
        state: state.clone(),
        tx: tx.clone(),
        held: None,
        due: what.map(|_| Instant::now()),
        later: None,
        fresh: true,
        stuck: false,
        vain: Waits::new(&AGAIN),
        lost: Waits::new(&LOST),
        asked: Instant::now(),
        refused: false,
    };
    let end = AtEnd(state.clone());
    std::thread::Builder::new().name("ah-awake".into()).spawn(move || {
        let _end = end;
        k.keep(&rx);
    })?;
    Ok(Hold { what: what.unwrap_or(Keep::Computer), reason: reason.into(), state, tx })
}

/// One for the app's life, told what it needs as often as it likes, at every tick if need be. More is asked for at once,
/// less only when it was still less after a moment: a quick pause and play, or one file's end and the next one's
/// beginning, ask the desktop nothing.
///
/// ```no_run
/// use ah_platform::awake::{Keep, Keeper};
/// # let (window_lives, plays, full_screen) = (|| true, true, false);
///
/// let mut keeper = Keeper::new("An App", std::time::Duration::from_secs(20), window_lives)?;
/// // at every tick:
/// keeper.keep(plays.then_some((if full_screen { Keep::Screen } else { Keep::Computer }, "Playing music")));
/// # Ok::<(), ah_platform::Error>(())
/// ```
pub struct Keeper {
    hold: Hold,
    last: Last,
}

/// What a keeper was told last: the same again is not passed on.
#[derive(PartialEq)]
enum Last {
    Keep(Option<(Keep, String)>),
    Stay,
}

impl Keeper {
    /// For `app` (its name for the user). While it is stuck nothing is held: `alive` is asked `every` so often, as in
    /// [`hold_while`]. Nothing is asked of the desktop before the first wish.
    pub fn new(app: &str, every: Duration, alive: impl Fn() -> bool + Send + 'static) -> Result<Keeper> {
        let hold = start(None, app, "", Some(Alive { every, ask: Box::new(alive) }))?;
        Ok(Keeper { hold, last: Last::Keep(None) })
    }

    /// Keep this, for this reason; None: nothing.
    pub fn keep(&mut self, what: Option<(Keep, &str)>) {
        let same = match (&self.last, what) {
            (Last::Keep(None), None) => true,
            (Last::Keep(Some((k, r))), Some((keep, reason))) => *k == keep && r == reason,
            _ => false,
        };
        if !same {
            let what = what.map(|(k, r)| (k, r.to_string()));
            self.last = Last::Keep(what.clone());
            let (keep, reason) = what.map_or((None, String::new()), |(k, r)| (Some(k), r));
            let _ = self.hold.tx.send(News::Wish(keep, reason));
        }
    }

    /// What is needed is not known now (a file is opening): it stays as it is, also when less was wished a moment ago.
    pub fn stay(&mut self) {
        if self.last != Last::Stay {
            self.last = Last::Stay;
            let _ = self.hold.tx.send(News::Stay);
        }
    }

    /// Where it stands now.
    pub fn state(&self) -> State {
        self.hold.state()
    }

    /// As [`Hold::let_go`], for an app about to end.
    pub fn let_go(self, most: Duration) {
        self.hold.let_go(most);
    }
}

impl std::fmt::Debug for Keeper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Keeper({:?})", self.state())
    }
}

impl Hold {
    /// Where it stands now.
    pub fn state(&self) -> State {
        self.state.now().state.clone()
    }

    /// Wait for the desktop's answer, for at most this long, and say where it stands then.
    pub fn wait(&self, most: Duration) -> State {
        let now = self.state.now();
        self.state.news.wait_timeout_while(now, most, |n| n.state == State::Asking).unwrap_or_else(|e| e.into_inner()).0.state.clone()
    }

    /// From now on this instead (a song ends and a film starts). What was held is let go of once the new is there: never
    /// a moment without. It returns at once; the same as before changes nothing.
    pub fn change(&mut self, what: Keep, reason: &str) {
        if self.what == what && self.reason == reason {
            return;
        }
        (self.what, self.reason) = (what, reason.into());
        let mut now = self.state.now();
        now.wish += 1;
        now.state = State::Asking;
        let _ = self.tx.send(News::Want(now.wish, Some(what), reason.into()));
    }

    /// Let go, and wait until the desktop has heard so, for at most this long: for an app about to end.
    pub fn let_go(self, most: Duration) {
        let _ = self.tx.send(News::LetGo);
        let now = self.state.now();
        let _ = self.state.news.wait_timeout_while(now, most, |n| !n.over);
    }
}

impl Drop for Hold {
    fn drop(&mut self) {
        let _ = self.tx.send(News::LetGo);
    }
}

impl std::fmt::Debug for Hold {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Hold({:?}, {:?})", self.what, self.state())
    }
}

const fn seconds<const N: usize>(s: [u64; N]) -> [Duration; N] {
    let mut d = [Duration::ZERO; N];
    let mut i = 0;
    while i < N {
        // (a test does not wait for minutes)
        d[i] = if cfg!(test) { Duration::from_millis(s[i] * 100) } else { Duration::from_secs(s[i]) };
        i += 1;
    }
    d
}

/// Less than before is wished: it is let go of after this, if it still is.
const MOMENT: Duration = Duration::from_millis(if cfg!(test) { 200 } else { 800 });
/// Not held, or not all of it: asked again after these.
const AGAIN: [Duration; 4] = seconds([20, 60, 300, 600]);
/// Someone is gone: a moment for the next one to come up. Who ends each time they are asked is asked ever less often, not
/// all through a film.
const LOST: [Duration; 7] = seconds([1, 1, 1, 20, 60, 300, 600]);
/// Nothing went wrong for this long: the waits count from the start again.
const CALM: Duration = seconds([900])[0];
/// Gone this long after it was asked, it did not end of the question: that is no reason to ask it less often.
const STOOD: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 10_000 });
/// One program that ends takes several names off the bus at the same instant: that is one loss.
const ONCE: Duration = Duration::from_millis(if cfg!(test) { 30 } else { 300 });

/// Ever longer waits.
struct Waits {
    all: &'static [Duration],
    n: usize,
    last: Option<Instant>,
}

impl Waits {
    fn new(all: &'static [Duration]) -> Waits {
        Waits { all, n: 0, last: None }
    }

    /// It went wrong at this moment: how long to wait.
    fn next(&mut self, now: Instant) -> Duration {
        if self.last.is_some_and(|l| now.duration_since(l) > CALM) {
            self.n = 0;
        }
        (self.n, self.last) = (self.n + 1, Some(now));
        self.now()
    }

    /// As `next`, once for all that comes at the same instant, and from the start for one that `stood`.
    fn next_loss(&mut self, now: Instant, stood: bool) -> Duration {
        if self.last.is_some_and(|l| now.duration_since(l) < ONCE) {
            return self.now();
        }
        if stood {
            self.n = 0;
        }
        self.next(now)
    }

    /// How long one waits as it stands.
    fn now(&self) -> Duration {
        self.all[self.n.saturating_sub(1).min(self.all.len() - 1)]
    }
}

/// What the thread leaves behind, however it ends.
struct AtEnd(Arc<Shared>);

impl Drop for AtEnd {
    fn drop(&mut self) {
        let mut now = self.0.now();
        now.over = true;
        now.state = State::Refused("it was let go of".into());
        self.0.news.notify_all();
    }
}

struct Held {
    by: sys::awake::Taken,
    what: Keep,
    /// As far as one knows.
    stands: bool,
}

/// The thread that holds it.
struct Thread {
    ask: sys::awake::Ask,
    wish: u32,
    /// None: nothing is wished.
    what: Option<Keep>,
    reason: String,
    alive: Option<Alive>,
    /// When to ask `alive` next.
    look: Option<Instant>,
    state: Arc<Shared>,
    tx: Sender<News>,
    held: Option<Held>,
    /// When to ask (again).
    due: Option<Instant>,
    /// Less that is wished, and from when on.
    later: Option<(Instant, Option<Keep>, String)>,
    /// This wish was not asked for yet.
    fresh: bool,
    stuck: bool,
    /// Asked in vain, or not all of it granted.
    vain: Waits,
    lost: Waits,
    asked: Instant,
    /// The last yes was taken back.
    refused: bool,
}

impl Thread {
    /// Until it is let go of.
    fn keep(mut self, rx: &Receiver<News>) {
        loop {
            // all that has come first: of several wishes only the last is asked for, and none that was let go of
            loop {
                let on = match rx.try_recv() {
                    Ok(n) => self.hear(n),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => false,
                };
                if !on {
                    return;
                }
            }
            self.look();
            if let Some((_, what, reason)) = self.later.take_if(|l| l.0 <= Instant::now()) {
                self.wants(what, reason);
            }
            if self.due.is_some_and(|t| t <= Instant::now()) {
                self.ask();
                continue;
            }
            let news = match self.due.into_iter().chain(self.look).chain(self.later.as_ref().map(|l| l.0)).min() {
                Some(t) => rx.recv_timeout(t.saturating_duration_since(Instant::now())),
                None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            let on = match news {
                Ok(n) => self.hear(n),
                Err(RecvTimeoutError::Timeout) => true,
                Err(RecvTimeoutError::Disconnected) => false,
            };
            if !on {
                return;
            }
        }
    }

    /// False: let go.
    fn hear(&mut self, n: News) -> bool {
        let now = Instant::now();
        match n {
            News::LetGo => return false,
            News::Want(wish, what, reason) => {
                self.wish = wish;
                self.wants(what, reason);
            }
            News::Stay => self.later = None,
            News::Wish(what, reason) if what < self.what => self.later = Some((now + MOMENT, what, reason)),
            // (what is held, or being asked for, is wished again: nothing to do. Stuck, nothing is)
            News::Wish(what, reason) if what == self.what && reason == self.reason && !self.stuck => self.later = None,
            News::Wish(what, reason) => self.wants(what, reason),
            News::Word(w) => {
                let heard = self.ask.heard(w);
                let gone = || State::Refused("who held it has ended".into());
                let after = |wait| Some(now + wait);
                let stood = now.duration_since(self.asked) > STOOD;
                let due = match heard {
                    Heard::Nothing => return true,
                    Heard::Here => {
                        let t = now + self.lost.now();
                        Some(self.due.map_or(t, |d| d.min(t)))
                    }
                    Heard::Doubt => after(self.lost.next_loss(now, stood)),
                    Heard::Gone => {
                        self.falls(gone());
                        after(self.lost.next_loss(now, stood))
                    }
                    Heard::Over => {
                        self.lost.next_loss(now, stood);
                        self.falls(gone());
                        self.held = None;
                        // (asked when it is back; and if it never is, after a while all the same)
                        after(AGAIN[0])
                    }
                    Heard::Refused => {
                        self.falls(State::Asking);
                        self.refused = true;
                        after(Duration::ZERO)
                    }
                };
                if !self.stuck && !self.fresh {
                    self.due = due;
                }
            }
        }
        true
    }

    /// From now on this. (Whoever says so is not stuck.)
    fn wants(&mut self, what: Option<Keep>, reason: String) {
        (self.what, self.reason, self.later, self.stuck) = (what, reason, None, false);
        self.vain = Waits::new(&AGAIN);
        self.fresh = what.is_some();
        self.due = what.map(|_| Instant::now());
        if what.is_none() {
            self.held = None;
        }
        self.state.set(self.wish, if what.is_some() { State::Asking } else { State::Nothing });
    }

    /// What is held does not stand any more. (It is given back all the same, once something else is held.)
    fn falls(&mut self, s: State) {
        if let Some(h) = &mut self.held {
            h.stands = false;
        }
        if !self.stuck && !self.fresh && self.what.is_some() {
            self.state.set(self.wish, s);
        }
    }

    fn ask(&mut self) {
        (self.fresh, self.due) = (false, None);
        let Some(what) = self.what else { return };
        let new = self.ask.take(what, &self.reason, &self.tx);
        let now = Instant::now();
        let stood = now.duration_since(std::mem::replace(&mut self.asked, now)) > STOOD;
        self.due = match (new.as_ref().is_ok_and(|t| t.all), std::mem::take(&mut self.refused)) {
            (true, _) => None,
            // (no other way either: who said no may say yes in a moment, one that was just starting for instance)
            (false, true) => Some(now + self.lost.next_loss(now, stood)),
            (false, false) => Some(now + self.vain.next(now)),
        };
        // (it goes at the end of this, once the state is told)
        let _old = match new {
            // (the new one first, then the old one goes: never a moment without)
            Ok(by) => self.held.replace(Held { by, what, stands: true }),
            // what stands is better than nothing, but a film's hold does not go on after the film
            Err(e) => match self.held.take_if(|h| !h.stands || h.what == Keep::Screen && what == Keep::Computer) {
                None if self.held.is_some() => None,
                old => {
                    self.state.set(self.wish, State::Refused(e.to_string()));
                    old
                }
            },
        };
        if let Some(h) = &self.held {
            let all = h.by.lit && (h.what == Keep::Screen || what == Keep::Computer);
            self.state.set(self.wish, if all { State::Held(h.by.by) } else { State::Part(h.by.by) });
        }
    }

    /// Whether the app still lives, when it is time to ask.
    fn look(&mut self) {
        let Some(a) = &self.alive else { return };
        if self.look.is_some_and(|t| t > Instant::now()) {
            return;
        }
        self.look = Some(Instant::now() + a.every);
        match ((a.ask)(), self.stuck) {
            (false, false) => {
                (self.stuck, self.due, self.held) = (true, None, None);
                if self.what.is_some() {
                    self.state.set(self.wish, State::Stuck);
                }
            }
            (true, true) => (self.stuck, self.due) = (false, self.what.map(|_| Instant::now())),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ever_longer_waits() {
        let t = Instant::now();
        let mut w = Waits::new(&LOST);
        assert_eq!(w.now(), LOST[0]);
        // three names of one program that ended
        assert_eq!([t, t, t + ONCE / 2].map(|t| w.next_loss(t, true)), [LOST[0]; 3]);
        assert_eq!(w.n, 1);
        let mut at = t;
        let mut next = |w: &mut Waits, after: Duration| {
            at += after;
            w.next_loss(at, false)
        };
        for i in 1..9 {
            let (before, want) = (LOST[(i - 1).min(6)].max(ONCE), LOST[i.min(6)]);
            assert_eq!(next(&mut w, before), want, "{i}");
            assert_eq!(w.now(), want);
        }
        // (the longest wait is no calm)
        assert!(LOST[6] < CALM && AGAIN[3] < CALM);
        assert_eq!(next(&mut w, CALM + ONCE), LOST[0]);
        // one that had held for long
        w.n = 6;
        assert_eq!(w.next_loss(at + ONCE, true), LOST[0]);
    }

    #[test]
    fn an_answer_to_an_older_wish() {
        let (tx, _rx) = channel();
        let state = Arc::new(Shared { now: Mutex::new(Now { wish: 0, state: State::Held("a"), over: false }), news: Condvar::new() });
        let mut h = Hold { what: Keep::Computer, reason: "Music".into(), state: state.clone(), tx };
        h.change(Keep::Screen, "Film");
        state.set(0, State::Held("a"));
        assert_eq!(h.state(), State::Asking);
        state.set(1, State::Held("b"));
        assert_eq!(h.state(), State::Held("b"));
    }
}
