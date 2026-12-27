// SPDX-License-Identifier: MPL-2.0
//! The desktop portal's Inhibit; where there is none, or it refuses, the older services every desktop had before it:
//! org.freedesktop.ScreenSaver for the screen, org.freedesktop.PowerManagement for sleep.
//!
//! Each time it is asked, a connection of its own: when the app ends, the bus closes it and the desktop lets go. What
//! goes wrong in real life:
//!
//! - A service answers after no one waits for its answer any more. What it grants then is given back at once: no one
//!   knows its number, and the screen would stay lit for good. Leaving the bus instead does not help with a service that
//!   looks who asked only as it grants (KDE's do). It is waited for longer the next time.
//! - A service ends in the middle of a film, or hands its name to another: that one holds nothing, and is asked.
//! - KDE's power management ends. Whoever asked it in turn (the portal, the screen saver) says nothing of it and believes
//!   it still holds. Its successor counts from 1 again, and lets go by number whoever asks: a hold of the time before,
//!   given back late, would take the new one with it. So it is given back at once, while no one has that name, and asked
//!   for again when the name is back. The portal says yes without it too: a hold from such a time is asked for again.
//! - The portal ends, perhaps between asking its half and answering here. KDE's half goes on holding what it was asked
//!   for: that is given back to the half itself.
//!
//! Not seen from here:
//! - a user who denied it in the portal's permissions (it grants, says nothing, and holds nothing);
//! - another program that lets go of a number it had before KDE's power management ended, when that is our number now;
//! - KDE's half of the portal ending in the very moment its own question reaches the power management (4 of 5,000 random
//!   runs that end things on purpose while they are asked): that holds it for no one, and no one has the number.

use std::sync::mpsc::{SendError, Sender, sync_channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use zbus::Message;
use zbus::blocking::Connection;
use zbus::export::serde::Serialize;
use zbus::zvariant::{DynamicType, OwnedObjectPath};

use super::bus::{self, Bus};
use crate::awake::{Heard, Keep, News};
use crate::{Error, Result};

/// A service, its object and its interface.
type To = (&'static str, &'static str, &'static str);
const THROUGH: To = (bus::PORTAL, bus::PORTAL_AT, "org.freedesktop.portal.Inhibit");
const SCREEN: To = ("org.freedesktop.ScreenSaver", "/org/freedesktop/ScreenSaver", "org.freedesktop.ScreenSaver");
const SLEEP: To = ("org.freedesktop.PowerManagement", "/org/freedesktop/PowerManagement/Inhibit", "org.freedesktop.PowerManagement.Inhibit");
/// Whom the portal asks in turn: every desktop's half of it. All names that begin so.
const HALF: &str = "org.freedesktop.impl.portal.desktop";
/// Whom KDE's services ask in turn. All names that begin so.
const KDE: &str = "org.kde.Solid.PowerManagement";

/// The portal's flags.
const SUSPEND: u32 = 4;
const IDLE: u32 = 8;

/// An answer that takes longer is not waited for: the next service is asked meanwhile. Twice as long after each that came
/// too late, up to the second.
const ANSWER: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
const LONGEST: Duration = Duration::from_secs(if cfg!(test) { 4 } else { 60 });

/// What the bus says of what was asked. The number: at which time of asking.
pub enum Word {
    /// The portal said yes to the call and then no to this request.
    No(u32, String),
    /// One of the services has come (true) or gone.
    Service(u32, String, bool),
    /// The bus itself is gone.
    Bus(u32),
    /// Someone answered too late: free to be asked again.
    Late,
}

/// Who holds it.
enum By {
    NoOne,
    /// With the request's path.
    Portal(String),
    /// These.
    Older(Vec<&'static str>),
}

pub struct Ask {
    bus: Bus,
    app: String,
    /// The number of this time of asking.
    n: u32,
    by: By,
    /// Everything asked for is held.
    all: bool,
    /// The portal took its yes back: the older services are asked, the next time.
    not_the_portal: bool,
    /// How long an answer is waited for.
    patience: Duration,
    /// The connection of the last time of asking: it listens on when nothing is held, or someone who comes would not be
    /// heard of.
    ear: Option<Arc<Line>>,
}

impl Ask {
    pub fn new(app: &str) -> Result<Ask> {
        Ok(Ask { bus: bus::session(), app: app.into(), n: 0, by: By::NoOne, all: false, not_the_portal: false, patience: ANSWER, ear: None })
    }

    pub fn heard(&mut self, w: Word) -> Heard {
        let h = match w {
            // (the connection that listens now was there before anything was asked: what an older one says is known)
            Word::No(n, _) | Word::Service(n, ..) | Word::Bus(n) if n != self.n => Heard::Nothing,
            Word::No(_, at) => match &self.by {
                By::Portal(mine) if *mine == at => {
                    self.not_the_portal = true;
                    Heard::Refused
                }
                _ => Heard::Nothing,
            },
            Word::Bus(_) => Heard::Gone,
            Word::Late => {
                self.patience = (self.patience * 2).min(LONGEST);
                if self.all { Heard::Nothing } else { Heard::Here }
            }
            // (it was away when this was asked, or has been since)
            Word::Service(_, name, true) if begins(&name, KDE) => Heard::Here,
            Word::Service(_, _, true) => return if self.all { Heard::Nothing } else { Heard::Here },
            Word::Service(_, name, false) if begins(&name, KDE) => Heard::Over,
            Word::Service(_, name, false) => match &self.by {
                By::Portal(_) if name == bus::PORTAL => Heard::Gone,
                By::Portal(_) if begins(&name, HALF) => Heard::Doubt,
                By::Older(who) if who.contains(&name.as_str()) => Heard::Gone,
                // (one of those that did not grant it: perhaps it ended of the question)
                _ if !self.all => Heard::Doubt,
                _ => Heard::Nothing,
            },
        };
        if !matches!(h, Heard::Nothing) {
            self.all = false;
        }
        h
    }

    pub fn take(&mut self, what: Keep, reason: &str, news: &Sender<News>) -> Result<Taken> {
        (self.n, self.all, self.by) = (self.n + 1, false, By::NoOne);
        let portal = !std::mem::take(&mut self.not_the_portal);
        // (no limit of time on the connection: it would throw a late answer away, and what that grants)
        let line = Arc::new(Line { bus: self.bus.clone(), c: self.bus.connect(None)? });
        listen(&line.c, self.n, news.clone())?;
        self.ear = Some(line.clone());
        let mut held = Taken { by: "the desktop portal", lit: true, all: true, grants: Vec::new(), line };
        let no = match portal {
            true => match self.through_the_portal(&held.line, what, reason, news) {
                Ok(g) => {
                    if let Is::Request(at) = &g.is {
                        self.by = By::Portal(at.to_string());
                    }
                    held.grants.push(g);
                    self.all = true;
                    return Ok(held);
                }
                Err(e) => e.to_string(),
            },
            false => "the desktop portal refused".into(),
        };
        let mut older = |to: To| match ask(&held.line, to, (self.app.clone(), reason.to_string()), None, self.patience, news) {
            Ok(g) => {
                held.grants.push(g);
                Ok(())
            }
            Err(e) => Err(Error::Desktop(format!("{no}; {e}"))),
        };
        match what {
            Keep::Computer => {
                older(SLEEP)?;
                held.by = "the desktop's power management";
            }
            // (a desktop whose screen stays on mostly stays awake; where sleep can be asked about too, it is)
            Keep::Screen => match (older(SCREEN), older(SLEEP)) {
                (Ok(()), sleep) => (held.by, held.all) = ("the desktop's screen saver", sleep.is_ok()),
                (Err(_), Ok(())) => (held.by, held.lit, held.all) = ("the desktop's power management", false, false),
                (Err(e), Err(_)) => return Err(e),
            },
        }
        self.by = By::Older(held.grants.iter().map(|g| g.to.0).collect());
        self.all = held.all;
        Ok(held)
    }

    fn through_the_portal(&self, line: &Arc<Line>, what: Keep, reason: &str, news: &Sender<News>) -> Result<Grant> {
        let flags = match what {
            Keep::Computer => SUSPEND,
            Keep::Screen => IDLE | SUSPEND,
        };
        // (the portal knows the app itself; the reason is all it is told)
        let token = bus::token();
        let at = bus::handle(&line.c, &token).map(|h| h.to_string());
        let options = [("handle_token", token.into()), ("reason", reason.to_string().into())];
        let options: std::collections::HashMap<&str, zbus::zvariant::Value<'static>> = options.into_iter().collect();
        ask(line, THROUGH, ("", flags, options), at, self.patience, news)
    }
}

/// A connection, closed when no one needs it any more: also not for an answer that is still owed.
struct Line {
    bus: Bus,
    c: Connection,
}

impl Drop for Line {
    fn drop(&mut self) {
        let _ = self.c.clone().close();
    }
}

/// What is held, and by what. Given back when it is dropped.
pub struct Taken {
    pub by: &'static str,
    /// Of the screen: all that was asked for.
    pub lit: bool,
    pub all: bool,
    grants: Vec<Grant>,
    line: Arc<Line>,
}

impl Drop for Taken {
    /// Let go in so many words: what holds it until the connection is gone could be shown a moment longer.
    fn drop(&mut self) {
        if self.grants.is_empty() {
            return;
        }
        let (tx, rx) = sync_channel(1);
        let (grants, line) = (std::mem::take(&mut self.grants), self.line.clone());
        let thread = std::thread::Builder::new().name("ah-awake-free".into()).spawn(move || {
            grants.iter().for_each(|g| g.give_back(&line.c));
            let _ = tx.send(());
        });
        if thread.is_ok() {
            let _ = rx.recv_timeout(ANSWER);
        }
    }
}

/// Something granted, and by whom.
struct Grant {
    to: To,
    /// The connection that granted it: under the service's name there could be its successor by now, which may have given
    /// the same number to someone else.
    by: Option<String>,
    is: Is,
}

enum Is {
    Request(OwnedObjectPath),
    Cookie(u32),
}

impl Grant {
    fn read(to: To, m: &Message) -> Result<Grant> {
        let is = match to.0 {
            bus::PORTAL => Is::Request(m.body().deserialize()?),
            _ => Is::Cookie(m.body().deserialize()?),
        };
        Ok(Grant { to, by: m.header().sender().map(|s| s.to_string()), is })
    }

    fn give_back(&self, c: &Connection) {
        let to = self.by.as_deref().unwrap_or(self.to.0);
        match &self.is {
            Is::Cookie(n) => {
                let _ = bus::call::<()>(c, (to, self.to.1, self.to.2), "UnInhibit", n);
            }
            Is::Request(at) => {
                let done = bus::call::<()>(c, (to, at.as_str(), bus::REQUEST), "Close", &());
                // the portal has ended, and its halves know this request by the same path
                if done.is_err() && !bus::call::<bool>(c, BUS, "NameHasOwner", &to).unwrap_or(false) {
                    close_on_the_halves(c, at.as_str());
                }
            }
        }
    }
}

const BUS: To = ("org.freedesktop.DBus", "/org/freedesktop/DBus", "org.freedesktop.DBus");

/// Give a request back to whom the portal asked in turn, when the portal can't any more. False: none of them has it, yet.
fn close_on_the_halves(c: &Connection, at: &str) -> bool {
    let names: Vec<String> = bus::call(c, BUS, "ListNames", &()).unwrap_or_default();
    let halves: Vec<&String> = names.iter().filter(|n| begins(n, HALF)).collect();
    halves.is_empty() || halves.iter().any(|h| bus::call::<()>(c, (h, at, "org.freedesktop.impl.portal.Request"), "Close", &()).is_ok())
}

/// A half that was still at it is told again after these.
const LATER: [Duration; 4] = [Duration::ZERO, Duration::from_millis(100), Duration::from_millis(500), Duration::from_secs(3)];

/// This name, or one below it.
fn begins(name: &str, with: &str) -> bool {
    name.strip_prefix(with).is_some_and(|r| r.is_empty() || r.starts_with('.'))
}

/// A service that was asked and has not answered yet.
struct Owing {
    who: (Bus, &'static str),
    /// No one waits for it any more: it is not asked a second time meanwhile.
    given_up: bool,
    /// Holds that were turned away since: told when it is free.
    others: Vec<Sender<News>>,
}

static OWING: Mutex<Vec<Owing>> = Mutex::new(Vec::new());
static PAID: Condvar = Condvar::new();

fn owing() -> MutexGuard<'static, Vec<Owing>> {
    OWING.lock().unwrap_or_else(|e| e.into_inner())
}

/// It has answered: those that were turned away meanwhile.
fn paid(who: &(Bus, &'static str)) -> Vec<Sender<News>> {
    let mut o = owing();
    let x = o.iter().position(|x| x.who == *who).map(|i| o.swap_remove(i));
    PAID.notify_all();
    x.map(|x| x.others).unwrap_or_default()
}

/// Ask a service to hold it, on a thread of its own. `at`: where the portal's request will be.
fn ask(line: &Arc<Line>, to: To, with: impl Serialize + DynamicType + Send + 'static, at: Option<String>, patience: Duration, news: &Sender<News>) -> Result<Grant> {
    let who = (line.bus.clone(), to.0);
    let late = || Error::Desktop(format!("no answer from {}", to.0));
    let end = Instant::now() + patience;
    {
        let mut o = owing();
        while let Some(x) = o.iter_mut().find(|x| x.who == who) {
            // (another hold asks it at this moment: after that one)
            let left = end.saturating_duration_since(Instant::now());
            if x.given_up || left.is_zero() {
                x.others.push(news.clone());
                return Err(late());
            }
            o = PAID.wait_timeout(o, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        o.push(Owing { who: who.clone(), given_up: false, others: Vec::new() });
    }
    // (no room in it: an answer is either taken here or stays with the thread)
    let (tx, rx) = sync_channel::<Result<Grant>>(0);
    let (l, w, news) = (line.clone(), who.clone(), news.clone());
    let thread = std::thread::Builder::new().name("ah-awake-ask".into()).spawn(move || {
        let r = l.c.call_method(Some(to.0), to.1, Some(to.2), "Inhibit", &with).map_err(Error::from).and_then(|m| Grant::read(to, &m));
        // (it may have ended between asking its half and answering here: that half holds it, or is about to)
        let half_asked = at.filter(|_| r.is_err());
        if let Err(SendError(r)) = tx.send(r) {
            if let Ok(g) = r {
                g.give_back(&l.c);
            }
            for n in paid(&w).into_iter().chain([news]) {
                let _ = n.send(News::Word(Word::Late));
            }
        }
        for wait in half_asked.iter().flat_map(|_| LATER) {
            std::thread::sleep(wait);
            if close_on_the_halves(&l.c, half_asked.as_deref().unwrap_or_default()) {
                break;
            }
        }
    });
    if let Err(e) = thread {
        paid(&who);
        return Err(e.into());
    }
    match rx.recv_timeout(patience) {
        Ok(r) => {
            paid(&who);
            r
        }
        Err(_) => {
            // (said before `rx` goes, which is when the thread knows)
            owing().iter_mut().filter(|x| x.who == who).for_each(|x| x.given_up = true);
            PAID.notify_all();
            Err(late())
        }
    }
}

/// Hear when one of the services goes or comes, or the portal takes back its yes. It ends with the connection.
fn listen(c: &Connection, n: u32, tx: Sender<News>) -> Result<()> {
    let change = "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged'";
    let mut rules: Vec<String> = WATCHED.iter().map(|s| format!("{change},arg0='{s}'")).collect();
    rules.extend([HALF, KDE].iter().map(|s| format!("{change},arg0namespace='{s}'")));
    rules.push("type='signal',interface='org.freedesktop.portal.Request',member='Response'".into());
    let all = bus::signals(c, &rules.iter().map(String::as_str).collect::<Vec<_>>())?;
    std::thread::Builder::new().name("ah-awake-news".into()).spawn(move || {
        let say = |w| tx.send(News::Word(w)).is_ok();
        for m in all.map_while(|m| m.ok()) {
            let on = if let Some((_, at)) = bus::signal(&m, bus::REQUEST) {
                let code = m.body().deserialize::<(u32, std::collections::HashMap<String, zbus::zvariant::OwnedValue>)>().map_or(0, |r| r.0);
                // (0: granted)
                code == 0 || say(Word::No(n, at))
            } else if bus::signal(&m, "org.freedesktop.DBus").is_some_and(|(s, _)| s == "NameOwnerChanged") {
                match m.body().deserialize::<(&str, &str, &str)>() {
                    Ok((name, old, new)) if WATCHED.contains(&name) || begins(name, HALF) || begins(name, KDE) => {
                        // (both: handed over, which is one gone and one come)
                        (old.is_empty() || say(Word::Service(n, name.into(), false))) && (new.is_empty() || say(Word::Service(n, name.into(), true)))
                    }
                    _ => true,
                }
            } else {
                true
            };
            if !on {
                return;
            }
        }
        say(Word::Bus(n));
    })?;
    Ok(())
}

const WATCHED: [&str; 3] = [THROUGH.0, SCREEN.0, SLEEP.0];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::awake::{Hold, Keeper, State, hold, hold_while};
    use crate::testing::Bus as Private;
    use std::collections::HashMap;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{Receiver, channel};
    use zbus::zvariant::OwnedValue;

    /// What the fakes were told, in order.
    type Log = Sender<String>;

    /// How often a fake does something, counted down.
    type Times = Arc<Mutex<u32>>;

    fn once_more(t: &Times) -> bool {
        let mut t = t.lock().unwrap();
        let yes = *t > 0;
        *t = t.saturating_sub(1);
        yes
    }

    struct Portal {
        log: Log,
        /// It answers the request with this a moment after the call.
        later: Option<u32>,
        /// So often it takes longer than anyone waits.
        slow: Times,
    }

    struct Request(Log, String);

    #[zbus::interface(name = "org.freedesktop.portal.Request")]
    impl Request {
        fn close(&self) {
            self.0.send(format!("close {}", self.1)).unwrap();
        }
    }

    #[zbus::interface(name = "org.freedesktop.portal.Inhibit")]
    impl Portal {
        async fn inhibit(
            &self,
            #[zbus(connection)] c: &zbus::Connection,
            #[zbus(object_server)] server: &zbus::ObjectServer,
            #[zbus(header)] h: zbus::message::Header<'_>,
            _window: &str,
            flags: u32,
            o: HashMap<String, OwnedValue>,
        ) -> OwnedObjectPath {
            let s = |k: &str| String::try_from(o[k].try_clone().unwrap()).unwrap();
            if once_more(&self.slow) {
                std::thread::sleep(ANSWER * 3 / 2);
            }
            let me = h.sender().unwrap().trim_start_matches(':').replace('.', "_");
            let at: OwnedObjectPath = format!("/org/freedesktop/portal/desktop/request/{me}/{}", s("handle_token")).try_into().unwrap();
            server.at(&at, Request(self.log.clone(), flags.to_string())).await.unwrap();
            self.log.send(format!("portal {flags} {}", s("reason"))).unwrap();
            if let Some(code) = self.later {
                let none: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
                c.emit_signal(h.sender().cloned(), &at, "org.freedesktop.portal.Request", "Response", &(code, none)).await.unwrap();
            }
            at
        }
    }

    /// The screen's older service, or the one for sleep: `kind`, and the number it gives.
    struct Older {
        log: Log,
        kind: &'static str,
        number: u32,
        slow: Times,
        /// So often it says no.
        no: Times,
    }

    impl Older {
        fn ask(&self, app: &str, reason: &str) -> zbus::fdo::Result<u32> {
            if once_more(&self.no) {
                self.log.send(format!("{} no", self.kind)).unwrap();
                return Err(zbus::fdo::Error::Failed("not now".into()));
            }
            if once_more(&self.slow) {
                std::thread::sleep(ANSWER * 3 / 2);
            }
            self.log.send(format!("{} {app}: {reason}", self.kind)).unwrap();
            Ok(self.number)
        }

        fn free(&self, cookie: u32) {
            self.log.send(format!("{} free {cookie}", self.kind)).unwrap();
        }
    }

    struct Saver(Older);

    #[zbus::interface(name = "org.freedesktop.ScreenSaver")]
    impl Saver {
        fn inhibit(&self, app: &str, reason: &str) -> zbus::fdo::Result<u32> {
            self.0.ask(app, reason)
        }

        #[zbus(name = "UnInhibit")]
        fn uninhibit(&self, cookie: u32) {
            self.0.free(cookie);
        }
    }

    struct Power(Older);

    #[zbus::interface(name = "org.freedesktop.PowerManagement.Inhibit")]
    impl Power {
        fn inhibit(&self, app: &str, reason: &str) -> zbus::fdo::Result<u32> {
            self.0.ask(app, reason)
        }

        #[zbus(name = "UnInhibit")]
        fn uninhibit(&self, cookie: u32) {
            self.0.free(cookie);
        }
    }

    fn times(n: u32) -> Times {
        Arc::new(Mutex::new(n))
    }

    fn slow_portal(bus: &Private, log: &Log, later: Option<u32>, slow: u32) -> Connection {
        let s = bus.service(&[]);
        s.object_server().at(bus::PORTAL_AT, Portal { log: log.clone(), later, slow: times(slow) }).unwrap();
        s.request_name(bus::PORTAL).unwrap();
        s
    }

    fn portal(bus: &Private, log: &Log, later: Option<u32>) -> Connection {
        slow_portal(bus, log, later, 0)
    }

    fn screen(bus: &Private, log: &Log, slow: u32, no: u32) -> Connection {
        let s = bus.service(&[]);
        s.object_server().at(SCREEN.1, Saver(Older { log: log.clone(), kind: "screen", number: 7, slow: times(slow), no: times(no) })).unwrap();
        s.request_name(SCREEN.0).unwrap();
        s
    }

    fn power(bus: &Private, log: &Log) -> Connection {
        let s = bus.service(&[]);
        s.object_server().at(SLEEP.1, Power(Older { log: log.clone(), kind: "sleep", number: 9, slow: times(0), no: times(0) })).unwrap();
        s.request_name(SLEEP.0).unwrap();
        s
    }

    fn services(bus: &Private, log: &Log) -> (Connection, Connection) {
        (screen(bus, log, 0, 0), power(bus, log))
    }

    const LONG: Duration = Duration::from_secs(10);
    const PORTAL: State = State::Held("the desktop portal");
    const SAVER: State = State::Held("the desktop's screen saver");
    const POWER: State = State::Held("the desktop's power management");

    fn next(rx: &Receiver<String>) -> String {
        rx.recv_timeout(LONG).expect("nothing more was asked")
    }

    /// Nothing more is asked or given back, for a good while.
    fn quiet(rx: &Receiver<String>) {
        assert_eq!(rx.recv_timeout(Duration::from_millis(400)).ok(), None);
    }

    fn until(h: &Hold, s: State) {
        let end = Instant::now() + LONG;
        while h.state() != s {
            assert!(Instant::now() < end, "still {:?}, not {s:?}", h.state());
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn through_the_portal_each_on_its_own() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = (portal(&bus, &tx, Some(0)), services(&bus, &tx));
        let sleep = hold(Keep::Computer, "App", "Playing music").unwrap();
        assert_eq!(sleep.wait(LONG), PORTAL);
        assert_eq!(next(&rx), "portal 4 Playing music");
        let screen = hold(Keep::Screen, "App", "Playing a film").unwrap();
        assert_eq!(next(&rx), "portal 12 Playing a film");
        assert_eq!(screen.wait(LONG), PORTAL);
        drop(sleep);
        assert_eq!(next(&rx), "close 4");
        assert_eq!(screen.state(), PORTAL);
        drop(screen);
        assert_eq!(next(&rx), "close 12");
        // dropped before the answer: still let go, or not asked for at all
        for _ in 0..20 {
            drop(hold(Keep::Computer, "App", "x").unwrap());
        }
        std::thread::sleep(Duration::from_millis(300));
        let all: Vec<String> = rx.try_iter().collect();
        assert_eq!(all.iter().filter(|l| *l == "portal 4 x").count(), all.iter().filter(|l| *l == "close 4").count(), "{all:?}");
        quiet(&rx);
    }

    #[test]
    fn without_a_portal_the_older_services() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = services(&bus, &tx);
        let sleep = hold(Keep::Computer, "App", "Playing music").unwrap();
        assert_eq!(sleep.wait(LONG), POWER);
        assert_eq!(next(&rx), "sleep App: Playing music");
        drop(sleep);
        assert_eq!(next(&rx), "sleep free 9");
        let screen = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(screen.wait(LONG), SAVER);
        assert_eq!((next(&rx), next(&rx)), ("screen App: Film".into(), "sleep App: Film".into()));
        // (and the app hears that the desktop was told)
        screen.let_go(LONG);
        assert_eq!((rx.try_recv().unwrap(), rx.try_recv().unwrap()), ("screen free 7".into(), "sleep free 9".into()));
    }

    #[test]
    fn a_portal_that_takes_its_yes_back() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = (portal(&bus, &tx, Some(2)), services(&bus, &tx));
        let h = hold(Keep::Computer, "App", "Music").unwrap();
        until(&h, POWER);
        assert_eq!((next(&rx), next(&rx)), ("portal 4 Music".into(), "sleep App: Music".into()));
        // (what it took back is closed all the same)
        assert_eq!(next(&rx), "close 4");
        quiet(&rx);
        assert_eq!(h.state(), POWER);
    }

    #[test]
    fn a_portal_that_ends_is_asked_again() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let first = portal(&bus, &tx, None);
        let h = hold(Keep::Computer, "App", "Music").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        next(&rx);
        first.close().unwrap();
        let end = Instant::now() + LONG;
        while h.state() == PORTAL {
            assert!(Instant::now() < end);
            std::thread::yield_now();
        }
        let _second = portal(&bus, &tx, None);
        assert_eq!(next(&rx), "portal 4 Music");
        until(&h, PORTAL);
        drop(h);
        assert_eq!(next(&rx), "close 4");
        quiet(&rx);
    }

    /// The new one gives the same number to someone: what the old one granted is none of its business.
    #[test]
    fn a_service_that_ends_and_its_successor() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let (first, _power) = services(&bus, &tx);
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(h.wait(LONG), SAVER);
        assert_eq!((next(&rx), next(&rx)), ("screen App: Film".into(), "sleep App: Film".into()));
        first.close().unwrap();
        let _second = screen(&bus, &tx, 0, 0);
        // the new first, then the old: of sleep never a moment without; and the screen's new service hears of no "free"
        assert_eq!((next(&rx), next(&rx), next(&rx)), ("screen App: Film".into(), "sleep App: Film".into(), "sleep free 9".into()));
        until(&h, SAVER);
        quiet(&rx);
    }

    /// What Plasma has: the portal, KDE's half of it, and its power management. As the real ones: the power management
    /// counts from 1 in every process and lets go by number, whoever asks; the half says yes also without it, asks it by
    /// name, and holds on when the portal has ended.
    struct Plasma {
        bus: Private,
        portal: Connection,
        half: Connection,
        power: Connection,
        held: Arc<Mutex<HashMap<u32, u32>>>,
    }

    const POLICY: To = ("org.kde.Solid.PowerManagement.PolicyAgent", "/org/kde/Solid/PowerManagement/PolicyAgent", "org.kde.Solid.PowerManagement.PolicyAgent");
    const KDES: To = ("org.freedesktop.impl.portal.desktop.kde", bus::PORTAL_AT, "org.freedesktop.impl.portal.Inhibit");
    const IMPL_REQUEST: &str = "org.freedesktop.impl.portal.Request";

    struct Policy {
        held: Arc<Mutex<HashMap<u32, u32>>>,
        last: u32,
    }

    #[zbus::interface(name = "org.kde.Solid.PowerManagement.PolicyAgent")]
    impl Policy {
        fn add_inhibition(&mut self, what: u32) -> u32 {
            self.last += 1;
            self.held.lock().unwrap().insert(self.last, what);
            self.last
        }

        fn release_inhibition(&self, number: u32) {
            self.held.lock().unwrap().remove(&number);
        }
    }

    /// It takes this long.
    struct Half(Duration);

    #[zbus::interface(name = "org.freedesktop.impl.portal.Inhibit")]
    impl Half {
        async fn inhibit(&self, #[zbus(connection)] c: &zbus::Connection, #[zbus(object_server)] server: &zbus::ObjectServer, at: OwnedObjectPath, flags: u32) {
            let number = match c.call_method(Some(POLICY.0), POLICY.1, Some(POLICY.2), "AddInhibition", &flags).await {
                Ok(m) => m.body().deserialize().unwrap(),
                Err(_) => 0,
            };
            if self.0.is_zero() {
                server.at(&at, HalfRequest(number)).await.unwrap();
            } else {
                // (it hears others meanwhile)
                let (c, wait) = (c.clone(), self.0);
                std::thread::spawn(move || {
                    std::thread::sleep(wait);
                    zbus::block_on(c.object_server().at(&at, HalfRequest(number))).unwrap();
                });
            }
        }
    }

    struct HalfRequest(u32);

    #[zbus::interface(name = "org.freedesktop.impl.portal.Request")]
    impl HalfRequest {
        async fn close(&self, #[zbus(connection)] c: &zbus::Connection, #[zbus(object_server)] server: &zbus::ObjectServer, #[zbus(header)] h: zbus::message::Header<'_>) {
            let _ = c.call_method(Some(POLICY.0), POLICY.1, Some(POLICY.2), "ReleaseInhibition", &self.0).await;
            let at = h.path().unwrap().to_owned();
            server.remove::<HalfRequest, _>(at).await.unwrap();
        }
    }

    /// The portal; with this, so often it ends before it answers, once its half has (or, true, while that is still at it).
    struct Front(Times, bool);

    #[zbus::interface(name = "org.freedesktop.portal.Inhibit")]
    impl Front {
        async fn inhibit(
            &self,
            #[zbus(connection)] c: &zbus::Connection,
            #[zbus(object_server)] server: &zbus::ObjectServer,
            #[zbus(header)] h: zbus::message::Header<'_>,
            _window: &str,
            flags: u32,
            o: HashMap<String, OwnedValue>,
        ) -> OwnedObjectPath {
            let me = h.sender().unwrap().trim_start_matches(':').replace('.', "_");
            let token = String::try_from(o["handle_token"].try_clone().unwrap()).unwrap();
            let at: OwnedObjectPath = format!("/org/freedesktop/portal/desktop/request/{me}/{token}").try_into().unwrap();
            let ends = once_more(&self.0);
            let mut code = 0u32;
            if ends && self.1 {
                let m = Message::method_call(KDES.1, "Inhibit").unwrap().destination(KDES.0).unwrap().interface(KDES.2).unwrap();
                c.send(&m.with_flags(zbus::message::Flags::NoReplyExpected).unwrap().build(&(&at, flags)).unwrap()).await.unwrap();
            } else if c.call_method(Some(KDES.0), KDES.1, Some(KDES.2), "Inhibit", &(&at, flags)).await.is_err() {
                code = 2;
            }
            if ends {
                let c = c.clone();
                std::thread::spawn(move || zbus::block_on(c.close()).unwrap());
                std::future::pending::<()>().await;
            }
            server.at(&at, FrontRequest).await.unwrap();
            let none: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
            c.emit_signal(h.sender().cloned(), &at, bus::REQUEST, "Response", &(code, none)).await.unwrap();
            at
        }
    }

    struct FrontRequest;

    #[zbus::interface(name = "org.freedesktop.portal.Request")]
    impl FrontRequest {
        async fn close(&self, #[zbus(connection)] c: &zbus::Connection, #[zbus(object_server)] server: &zbus::ObjectServer, #[zbus(header)] h: zbus::message::Header<'_>) {
            let at = h.path().unwrap().to_owned();
            let _ = c.call_method(Some(KDES.0), &at, Some(IMPL_REQUEST), "Close", &()).await;
            server.remove::<FrontRequest, _>(at).await.unwrap();
        }
    }

    impl Plasma {
        fn new(power: bool) -> Plasma {
            let bus = Private::new();
            let held = Arc::default();
            let p = if power { Plasma::power(&bus, &held) } else { bus.service(&[]) };
            Plasma { portal: Plasma::portal(&bus), half: Plasma::half(&bus), power: p, held, bus }
        }

        fn power(bus: &Private, held: &Arc<Mutex<HashMap<u32, u32>>>) -> Connection {
            held.lock().unwrap().clear();
            let s = bus.service(&[]);
            s.object_server().at(POLICY.1, Policy { held: held.clone(), last: 0 }).unwrap();
            [SLEEP.0, KDE, POLICY.0].iter().for_each(|n| s.request_name(*n).unwrap());
            s
        }

        fn half(bus: &Private) -> Connection {
            let s = bus.service(&[]);
            s.object_server().at(KDES.1, Half(Duration::ZERO)).unwrap();
            s.request_name(KDES.0).unwrap();
            s
        }

        fn portal(bus: &Private) -> Connection {
            let s = bus.service(&[]);
            s.object_server().at(bus::PORTAL_AT, Front(times(0), false)).unwrap();
            s.request_name(bus::PORTAL).unwrap();
            s
        }

        fn power_ends(&self) {
            self.power.clone().close().unwrap();
        }

        fn power_comes(&mut self) {
            self.power = Plasma::power(&self.bus, &self.held);
        }

        /// The power management holds this and nothing else, soon, and goes on doing so.
        fn holds(&self, what: &[u32]) {
            let now = || self.held.lock().unwrap().values().copied().collect::<Vec<_>>();
            let t = Instant::now();
            while now() != what {
                assert!(t.elapsed() < Duration::from_millis(1500), "it holds {:?}, not {what:?}", now());
                std::thread::sleep(Duration::from_millis(2));
            }
            // (longer than anything asked anew would take)
            std::thread::sleep(Duration::from_millis(350));
            assert_eq!(now(), what, "and then");
        }
    }

    #[test]
    fn plasmas_power_management_ends() {
        let mut p = Plasma::new(true);
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        p.holds(&[12]);
        // back before anything is asked: the old hold and the new one have the same number. Several times in one film
        for _ in 0..3 {
            p.power_ends();
            p.power_comes();
            p.holds(&[12]);
            assert_eq!(h.state(), PORTAL);
        }
        // away for a while
        p.power_ends();
        until(&h, State::Refused("who held it has ended".into()));
        std::thread::sleep(Duration::from_millis(300));
        p.power_comes();
        p.holds(&[12]);
        assert_eq!(h.state(), PORTAL);
        h.let_go(LONG);
        p.holds(&[]);
    }

    /// Right after login, say: the portal says yes, and nothing is held.
    #[test]
    fn plasmas_power_management_comes_later() {
        let mut p = Plasma::new(false);
        let h = hold(Keep::Computer, "App", "Music").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        std::thread::sleep(Duration::from_millis(200));
        p.power_comes();
        p.holds(&[4]);
        drop(h);
        p.holds(&[]);
    }

    /// Its half goes on holding for the portal that has ended.
    #[test]
    fn plasmas_portal_ends() {
        let mut p = Plasma::new(true);
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        p.portal.clone().close().unwrap();
        p.portal = Plasma::portal(&p.bus);
        std::thread::sleep(Duration::from_millis(200));
        p.holds(&[12]);
        until(&h, PORTAL);
        drop(h);
        p.holds(&[]);
    }

    /// It asked its half, which holds, and ended before it could say so.
    #[test]
    fn plasmas_portal_ends_before_it_answers() {
        portal_ends_before_it_answers(false);
    }

    /// The same, and its half is still at it.
    #[test]
    fn plasmas_portal_ends_while_its_half_is_asked() {
        portal_ends_before_it_answers(true);
    }

    fn portal_ends_before_it_answers(early: bool) {
        let mut p = Plasma::new(true);
        if early {
            p.half.object_server().remove::<Half, _>(KDES.1).unwrap();
            p.half.object_server().at(KDES.1, Half(Duration::from_millis(60))).unwrap();
        }
        p.portal.object_server().remove::<Front, _>(bus::PORTAL_AT).unwrap();
        p.portal.object_server().at(bus::PORTAL_AT, Front(times(1), early)).unwrap();
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert!(matches!(h.wait(LONG), State::Refused(_)));
        p.holds(&[]);
        p.portal = Plasma::portal(&p.bus);
        p.holds(&[12]);
        until(&h, PORTAL);
        h.let_go(LONG);
        p.holds(&[]);
    }

    /// An update: everything at once, the power management last.
    #[test]
    fn all_of_plasma_starts_anew() {
        let mut p = Plasma::new(true);
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        p.portal.clone().close().unwrap();
        p.half.clone().close().unwrap();
        p.power_ends();
        (p.half, p.portal) = (Plasma::half(&p.bus), Plasma::portal(&p.bus));
        std::thread::sleep(Duration::from_millis(300));
        p.power_comes();
        p.holds(&[12]);
        assert_eq!(h.state(), PORTAL);
        drop(h);
        p.holds(&[]);
    }

    /// The portal goes on and believes that it holds: its half is gone.
    #[test]
    fn a_half_of_the_portal_ends() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = portal(&bus, &tx, Some(0));
        // (one like it by name only)
        let (first, other) = (bus.service(&[KDES.0]), bus.service(&["org.freedesktop.impl.portal.desktopOfAnother", "org.kde.Else"]));
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        assert_eq!(next(&rx), "portal 12 Film");
        other.close().unwrap();
        quiet(&rx);
        first.close().unwrap();
        assert_eq!((next(&rx), next(&rx)), ("portal 12 Film".into(), "close 12".into()));
        // (that it is back is no news: the portal started it for this)
        let _second = bus.service(&[KDES.0]);
        quiet(&rx);
        assert_eq!(h.state(), PORTAL);
        drop(h);
        assert_eq!(next(&rx), "close 12");
    }

    /// `--replace`: there is never a moment without the name.
    #[test]
    fn a_name_that_is_handed_over() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let first = bus.service(&[]);
        first.object_server().at(bus::PORTAL_AT, Portal { log: tx.clone(), later: None, slow: times(0) }).unwrap();
        first.request_name_with_flags(bus::PORTAL, zbus::fdo::RequestNameFlags::AllowReplacement.into()).unwrap();
        let h = hold(Keep::Computer, "App", "Music").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        assert_eq!(next(&rx), "portal 4 Music");
        let second = bus.service(&[]);
        second.object_server().at(bus::PORTAL_AT, Portal { log: tx.clone(), later: None, slow: times(0) }).unwrap();
        second.request_name_with_flags(bus::PORTAL, zbus::fdo::RequestNameFlags::ReplaceExisting.into()).unwrap();
        assert_eq!(next(&rx), "portal 4 Music");
        until(&h, PORTAL);
    }

    /// Yes to the call, no to the request, and later it would say yes.
    #[test]
    fn one_no_is_not_for_good() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let first = portal(&bus, &tx, Some(2));
        let h = hold(Keep::Computer, "App", "Music").unwrap();
        // (no older service here)
        assert_eq!((next(&rx), next(&rx)), ("portal 4 Music".into(), "close 4".into()));
        let end = Instant::now() + LONG;
        while !matches!(h.state(), State::Refused(_)) {
            assert!(Instant::now() < end, "{:?}", h.state());
        }
        // (one that was just starting: soon, not after the long wait)
        let t = Instant::now();
        first.object_server().remove::<Portal, _>(bus::PORTAL_AT).unwrap();
        first.object_server().at(bus::PORTAL_AT, Portal { log: tx.clone(), later: Some(0), slow: times(0) }).unwrap();
        until(&h, PORTAL);
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    }

    #[test]
    fn a_strangers_no() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = portal(&bus, &tx, Some(0));
        let h = hold(Keep::Computer, "App", "Music").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        assert_eq!(next(&rx), "portal 4 Music");
        let none: HashMap<&str, zbus::zvariant::Value> = HashMap::new();
        bus.service(&[]).emit_signal(None::<&str>, "/org/freedesktop/portal/desktop/request/1_1/x", bus::REQUEST, "Response", &(1u32, none)).unwrap();
        quiet(&rx);
        assert_eq!(h.state(), PORTAL);
    }

    /// Asked by two at the same moment: the second waits its turn.
    #[test]
    fn two_at_once() {
        struct Slow(Log);
        #[zbus::interface(name = "org.freedesktop.portal.Inhibit")]
        impl Slow {
            fn inhibit(&self, _window: &str, flags: u32, _o: HashMap<String, OwnedValue>) -> OwnedObjectPath {
                std::thread::sleep(Duration::from_millis(60));
                self.0.send(format!("portal {flags}")).unwrap();
                "/x".try_into().unwrap()
            }
        }
        let bus = Private::new();
        let (tx, rx) = channel();
        let s = bus.service(&[bus::PORTAL]);
        s.object_server().at(bus::PORTAL_AT, Slow(tx)).unwrap();
        let t = Instant::now();
        let both = [hold(Keep::Computer, "App", "Music").unwrap(), hold(Keep::Screen, "App", "Lights").unwrap()];
        assert!(both.iter().all(|h| h.wait(LONG) == PORTAL), "{both:?}");
        assert!(t.elapsed() < ANSWER, "{:?}", t.elapsed());
        assert_eq!(rx.try_iter().count(), 2);
    }

    /// One that is asked in vain leaves what is held as it is.
    #[test]
    fn what_stands_is_better_than_nothing() {
        let bus = Private::new();
        let (tx, rx) = channel();
        // (each says no to the film once)
        let saver = screen(&bus, &tx, 0, 1);
        let no = times(0);
        let s = bus.service(&[]);
        s.object_server().at(SLEEP.1, Power(Older { log: tx.clone(), kind: "sleep", number: 9, slow: times(0), no: no.clone() })).unwrap();
        s.request_name(SLEEP.0).unwrap();
        let mut h = hold(Keep::Computer, "App", "Music").unwrap();
        assert_eq!(h.wait(LONG), POWER);
        assert_eq!(next(&rx), "sleep App: Music");
        *no.lock().unwrap() = 1;
        h.change(Keep::Screen, "Film");
        assert_eq!(h.wait(LONG), State::Part("the desktop's power management"));
        assert_eq!((next(&rx), next(&rx)), ("screen no".into(), "sleep no".into()));
        quiet(&rx);
        until(&h, SAVER);
        assert_eq!((next(&rx), next(&rx), next(&rx)), ("screen App: Film".into(), "sleep App: Film".into(), "sleep free 9".into()));
        // the other way round the screen is let go of: a film's hold does not go on after the film
        saver.release_name(SCREEN.0).unwrap();
        *no.lock().unwrap() = 1;
        h.change(Keep::Computer, "Music");
        assert!(matches!(h.wait(LONG), State::Refused(_)));
        until(&h, POWER);
    }

    #[test]
    fn a_portal_that_is_always_slow() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = slow_portal(&bus, &tx, None, 100);
        let h = hold(Keep::Computer, "App", "Music").unwrap();
        // the first answer comes too late, the second is waited for longer
        until(&h, PORTAL);
        assert_eq!((next(&rx), next(&rx), next(&rx)), ("portal 4 Music".into(), "close 4".into(), "portal 4 Music".into()));
        quiet(&rx);
    }

    /// It ends each time it is asked, before it has answered.
    #[test]
    fn a_portal_that_dies_of_the_question() {
        struct Dies(Log, Sender<()>);
        #[zbus::interface(name = "org.freedesktop.portal.Inhibit")]
        impl Dies {
            async fn inhibit(&self, _window: &str, _flags: u32, _o: HashMap<String, OwnedValue>) -> OwnedObjectPath {
                self.0.send("asked".into()).unwrap();
                self.1.send(()).unwrap();
                std::future::pending().await
            }
        }
        let bus = Private::new();
        let (tx, rx) = channel();
        let (die, dies) = channel();
        let start = || {
            let s = bus.service(&[]);
            s.object_server().at(bus::PORTAL_AT, Dies(tx.clone(), die.clone())).unwrap();
            s.request_name(bus::PORTAL).unwrap();
            s
        };
        let mut s = start();
        let _h = hold(Keep::Computer, "App", "Music").unwrap();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(4500) {
            if dies.recv_timeout(Duration::from_millis(50)).is_ok() {
                s.close().unwrap();
                s = start();
            }
        }
        // (after 1, 1, 1, 20 and 60 seconds: a tenth of that here)
        let n = rx.try_iter().count();
        assert!((4..=6).contains(&n), "{n} times");
    }

    /// The same, while another service holds a part of it.
    #[test]
    fn a_service_that_dies_of_the_question_beside_another() {
        struct Dies(Log, Sender<()>);
        #[zbus::interface(name = "org.freedesktop.ScreenSaver")]
        impl Dies {
            async fn inhibit(&self, _app: &str, _reason: &str) -> u32 {
                self.0.send("asked".into()).unwrap();
                self.1.send(()).unwrap();
                std::future::pending().await
            }
        }
        let bus = Private::new();
        let ((tx, rx), (die, dies), (other, _others)) = (channel(), channel(), channel());
        let _power = power(&bus, &other);
        let start = || {
            let s = bus.service(&[]);
            s.object_server().at(SCREEN.1, Dies(tx.clone(), die.clone())).unwrap();
            s.request_name(SCREEN.0).unwrap();
            s
        };
        let mut s = start();
        let _h = hold(Keep::Screen, "App", "Film").unwrap();
        let t = Instant::now();
        while t.elapsed() < Duration::from_millis(4500) {
            if dies.recv_timeout(Duration::from_millis(50)).is_ok() {
                s.close().unwrap();
                s = start();
            }
        }
        let n = rx.try_iter().count();
        assert!((4..=6).contains(&n), "{n} times");
    }

    /// Play, pause, play, while the first answer is long in coming.
    #[test]
    fn turned_away_and_told_when_it_is_free() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = slow_portal(&bus, &tx, None, 1);
        let first = hold(Keep::Computer, "App", "One").unwrap();
        assert!(matches!(first.wait(LONG), State::Refused(_)));
        drop(first);
        let second = hold(Keep::Computer, "App", "Two").unwrap();
        assert!(matches!(second.wait(LONG), State::Refused(_)));
        assert_eq!((next(&rx), next(&rx)), ("portal 4 One".into(), "close 4".into()));
        let t = Instant::now();
        until(&second, PORTAL);
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    }

    #[test]
    fn many_changes_at_once_and_nothing_left_behind() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = portal(&bus, &tx, Some(0));
        let ear = bus.service(&[]);
        let on_it = || bus::call::<Vec<String>>(&ear, BUS, "ListNames", &()).unwrap().len();
        let before = on_it();
        let mut h = hold(Keep::Computer, "App", "Music").unwrap();
        for i in 0..20 {
            h.change(if i % 2 == 0 { Keep::Screen } else { Keep::Computer }, "x");
        }
        until(&h, PORTAL);
        std::thread::sleep(Duration::from_millis(300));
        let asked = rx.try_iter().filter(|l| l.starts_with("portal")).count();
        assert!(asked <= 6, "asked {asked} times");
        assert_eq!(on_it(), before + 1, "one connection holds");
        h.let_go(LONG);
        let end = Instant::now() + LONG;
        while on_it() != before {
            assert!(Instant::now() < end, "a connection is left");
        }
    }

    #[test]
    fn a_portal_that_ends_whenever_it_is_asked() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let mut s = portal(&bus, &tx, None);
        let _h = hold(Keep::Computer, "App", "Music").unwrap();
        for _ in 0..4 {
            assert_eq!(next(&rx), "portal 4 Music");
            s.close().unwrap();
            s = portal(&bus, &tx, None);
        }
        // (from now on ever less often: next in two seconds, 20 outside of tests)
        assert_eq!(rx.recv_timeout(Duration::from_secs(1)).ok(), None);
        assert_eq!(next(&rx), "portal 4 Music");
    }

    #[test]
    fn a_portal_that_grants_too_late() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = (slow_portal(&bus, &tx, Some(0), 1), services(&bus, &tx));
        let mut h = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(h.wait(LONG), SAVER);
        assert_eq!((next(&rx), next(&rx)), ("screen App: Film".into(), "sleep App: Film".into()));
        // its grant comes, and goes at once; what holds meanwhile stays
        assert_eq!((next(&rx), next(&rx)), ("portal 12 Film".into(), "close 12".into()));
        quiet(&rx);
        assert_eq!(h.state(), SAVER);
        // the next time it is quick
        h.change(Keep::Computer, "Music");
        assert_eq!((next(&rx), next(&rx), next(&rx)), ("portal 4 Music".into(), "screen free 7".into(), "sleep free 9".into()));
        until(&h, PORTAL);
    }

    #[test]
    fn a_grant_that_comes_after_the_app_let_go() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = slow_portal(&bus, &tx, None, 1);
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        // no one else is there: refused, for now
        assert!(matches!(h.wait(LONG), State::Refused(_)));
        h.let_go(LONG);
        assert_eq!((next(&rx), next(&rx)), ("portal 12 Film".into(), "close 12".into()));
        quiet(&rx);
    }

    #[test]
    fn a_screen_service_that_grants_too_late() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = (screen(&bus, &tx, 1, 0), power(&bus, &tx));
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(h.wait(LONG), State::Part("the desktop's power management"));
        assert_eq!(next(&rx), "sleep App: Film");
        assert_eq!((next(&rx), next(&rx)), ("screen App: Film".into(), "screen free 7".into()));
        // and asked again at once, now that it can answer, not at the next retry
        let t = Instant::now();
        assert_eq!((next(&rx), next(&rx), next(&rx)), ("screen App: Film".into(), "sleep App: Film".into(), "sleep free 9".into()));
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
        until(&h, SAVER);
        quiet(&rx);
    }

    /// One that never answers is waited for once, not at every play.
    #[test]
    fn a_portal_that_hangs() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = (slow_portal(&bus, &tx, None, 1), services(&bus, &tx));
        let first = hold(Keep::Computer, "App", "One").unwrap();
        assert_eq!(first.wait(LONG), POWER);
        let t = Instant::now();
        let second = hold(Keep::Computer, "App", "Two").unwrap();
        assert_eq!(second.wait(LONG), POWER);
        assert!(t.elapsed() < ANSWER / 2, "{:?}", t.elapsed());
        assert_eq!((next(&rx), next(&rx)), ("sleep App: One".into(), "sleep App: Two".into()));
    }

    #[test]
    fn no_one_to_ask_and_then_someone_comes() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert!(matches!(h.wait(LONG), State::Refused(_)));
        // (and that stands: our own connection closing after it is no news)
        let end = Instant::now() + Duration::from_millis(300);
        while Instant::now() < end {
            assert!(matches!(h.state(), State::Refused(_)), "{:?}", h.state());
            std::thread::sleep(Duration::from_millis(1));
        }
        // the screen's service first: held, and sleep asked for as well when it comes; at once, not at the next retry
        let t = Instant::now();
        let _screen = screen(&bus, &tx, 0, 0);
        until(&h, SAVER);
        assert!(t.elapsed() < Duration::from_millis(1200), "{:?}", t.elapsed());
        assert_eq!(next(&rx), "screen App: Film");
        let _power = power(&bus, &tx);
        assert_eq!((next(&rx), next(&rx), next(&rx)), ("screen App: Film".into(), "sleep App: Film".into(), "screen free 7".into()));
        assert!(t.elapsed() < Duration::from_millis(1700), "{:?}", t.elapsed());
        quiet(&rx);
        assert_eq!(h.state(), SAVER);
    }

    #[test]
    fn a_service_that_says_no_is_asked_again() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = (screen(&bus, &tx, 0, 1), power(&bus, &tx));
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(h.wait(LONG), State::Part("the desktop's power management"));
        assert_eq!((next(&rx), next(&rx)), ("screen no".into(), "sleep App: Film".into()));
        quiet(&rx);
        until(&h, SAVER);
    }

    #[test]
    fn no_bus() {
        let bus = Private::new();
        let (tx, _rx) = channel();
        let s = portal(&bus, &tx, None);
        let h = hold(Keep::Screen, "App", "Film").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        // it ends in the middle
        drop((s, bus));
        let end = Instant::now() + LONG;
        while !matches!(h.state(), State::Refused(_)) {
            assert!(Instant::now() < end, "{:?}", h.state());
            std::thread::sleep(Duration::from_millis(5));
        }
        // none from the start
        assert!(matches!(hold(Keep::Computer, "App", "x").unwrap().wait(LONG), State::Refused(_)));
    }

    #[test]
    fn a_film_after_a_song() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = portal(&bus, &tx, Some(0));
        let mut h = hold(Keep::Computer, "App", "Music").unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        h.change(Keep::Computer, "Music");
        h.change(Keep::Screen, "Film");
        // (the change is known at once: an answer to the song's is none to this)
        assert_eq!(h.state(), State::Asking);
        assert_eq!(h.wait(LONG), PORTAL);
        assert_eq!((next(&rx), next(&rx), next(&rx)), ("portal 4 Music".into(), "portal 12 Film".into(), "close 4".into()));
        quiet(&rx);
    }

    fn keeper(alive: impl Fn() -> bool + Send + 'static) -> Keeper {
        Keeper::new("App", Duration::from_millis(50), alive).unwrap()
    }

    fn keeps(k: &Keeper, s: State) {
        let end = Instant::now() + LONG;
        while k.state() != s {
            assert!(Instant::now() < end, "still {:?}, not {s:?}", k.state());
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    const MUSIC: Option<(Keep, &str)> = Some((Keep::Computer, "Music"));
    const LIGHTS: Option<(Keep, &str)> = Some((Keep::Screen, "Music"));

    #[test]
    fn a_quick_pause_asks_nothing() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = portal(&bus, &tx, Some(0));
        let mut k = keeper(|| true);
        k.keep(None);
        quiet(&rx);
        assert_eq!(k.state(), State::Nothing);
        for _ in 0..100 {
            k.keep(MUSIC);
        }
        keeps(&k, PORTAL);
        assert_eq!(next(&rx), "portal 4 Music");
        // paused and on again, ten times over a second: longer in all than a moment
        for _ in 0..10 {
            k.keep(None);
            std::thread::sleep(Duration::from_millis(50));
            k.keep(MUSIC);
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(rx.try_iter().count(), 0);
        assert_eq!(k.state(), PORTAL);
        // paused for good: let go after a moment, by itself
        let t = Instant::now();
        k.keep(None);
        assert_eq!(next(&rx), "close 4");
        assert!(t.elapsed() > Duration::from_millis(150), "{:?}", t.elapsed());
        keeps(&k, State::Nothing);
        quiet(&rx);
        // and on again: at once
        k.keep(MUSIC);
        assert_eq!(next(&rx), "portal 4 Music");
        k.let_go(LONG);
        assert_eq!(next(&rx), "close 4");
    }

    #[test]
    fn more_at_once_and_less_after_a_moment() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = portal(&bus, &tx, Some(0));
        let mut k = keeper(|| true);
        k.keep(MUSIC);
        keeps(&k, PORTAL);
        assert_eq!(next(&rx), "portal 4 Music");
        // the picture fills the screen: at once, and never a moment without
        let t = Instant::now();
        k.keep(LIGHTS);
        assert_eq!((next(&rx), next(&rx)), ("portal 12 Music".into(), "close 4".into()));
        assert!(t.elapsed() < Duration::from_millis(150), "{:?}", t.elapsed());
        // and back, for less than a moment
        k.keep(MUSIC);
        std::thread::sleep(Duration::from_millis(50));
        k.keep(LIGHTS);
        quiet(&rx);
        // for good
        let t = Instant::now();
        k.keep(MUSIC);
        assert_eq!((next(&rx), next(&rx)), ("portal 4 Music".into(), "close 12".into()));
        assert!(t.elapsed() > Duration::from_millis(150), "{:?}", t.elapsed());
        quiet(&rx);
    }

    /// One file has ended, the next one's tracks are not known yet, for longer than a moment.
    #[test]
    fn a_file_that_opens_slowly() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = portal(&bus, &tx, Some(0));
        let mut k = keeper(|| true);
        k.keep(LIGHTS);
        assert_eq!(next(&rx), "portal 12 Music");
        k.keep(None);
        std::thread::sleep(Duration::from_millis(50));
        for _ in 0..40 {
            k.stay();
            std::thread::sleep(Duration::from_millis(10));
        }
        k.keep(LIGHTS);
        quiet(&rx);
        // a song instead
        k.stay();
        k.keep(MUSIC);
        assert_eq!((next(&rx), next(&rx)), ("portal 4 Music".into(), "close 12".into()));
    }

    #[test]
    fn a_keeper_of_a_stuck_app() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = portal(&bus, &tx, Some(0));
        let well = Arc::new(AtomicBool::new(false));
        let w = well.clone();
        let mut k = keeper(move || w.load(Ordering::Relaxed));
        // (nothing is wished: nothing to say of it, nor to ask when it is well again, nor when a service comes or goes)
        std::thread::sleep(Duration::from_millis(150));
        assert_eq!(k.state(), State::Nothing);
        well.store(true, Ordering::Relaxed);
        bus.service(&["org.kde.Solid.PowerManagement"]).close().unwrap();
        quiet(&rx);
        k.keep(MUSIC);
        keeps(&k, PORTAL);
        assert_eq!(next(&rx), "portal 4 Music");
        well.store(false, Ordering::Relaxed);
        keeps(&k, State::Stuck);
        assert_eq!(next(&rx), "close 4");
        well.store(true, Ordering::Relaxed);
        keeps(&k, PORTAL);
        assert_eq!(next(&rx), "portal 4 Music");
        // paused: what ends on the bus is no reason to ask
        k.keep(None);
        assert_eq!(next(&rx), "close 4");
        keeps(&k, State::Nothing);
        bus.service(&[KDES.0]).close().unwrap();
        quiet(&rx);
        assert_eq!(k.state(), State::Nothing);
    }

    #[test]
    fn an_app_that_is_stuck() {
        let bus = Private::new();
        let (tx, rx) = channel();
        let _s = portal(&bus, &tx, Some(0));
        let well = Arc::new(AtomicBool::new(true));
        let w = well.clone();
        let mut h = hold_while(Keep::Screen, "App", "Film", Duration::from_millis(50), move || w.load(Ordering::Relaxed)).unwrap();
        assert_eq!(h.wait(LONG), PORTAL);
        assert_eq!(next(&rx), "portal 12 Film");
        quiet(&rx);
        well.store(false, Ordering::Relaxed);
        until(&h, State::Stuck);
        assert_eq!(next(&rx), "close 12");
        // (whatever happens on the bus meanwhile)
        bus.service(&["org.kde.Solid.PowerManagement"]).close().unwrap();
        quiet(&rx);
        well.store(true, Ordering::Relaxed);
        until(&h, PORTAL);
        assert_eq!(next(&rx), "portal 12 Film");
        // it says something: it is well at that moment, whatever `alive` says of it
        well.store(false, Ordering::Relaxed);
        until(&h, State::Stuck);
        assert_eq!(next(&rx), "close 12");
        h.change(Keep::Computer, "Music");
        assert_eq!((next(&rx), next(&rx)), ("portal 4 Music".into(), "close 4".into()));
        until(&h, State::Stuck);
    }
}
