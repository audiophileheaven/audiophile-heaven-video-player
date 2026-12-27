// SPDX-License-Identifier: MPL-2.0
//! MPRIS (org.mpris.MediaPlayer2): Plasma's media player widget and lock screen, the media keys, GNOME's and other
//! desktops' players, KDE Connect's remote.

use std::collections::HashMap;
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use zbus::blocking::Connection;
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::zvariant::{ObjectPath, OwnedValue, Value};

use super::bus::{self, Bus};
use crate::Result;
use crate::media::{About, Calls, Change, Command, Kept, Msg, Repeat, State, Status, year};

const PATH: &str = "/org/mpris/MediaPlayer2";
const ROOT: &str = "org.mpris.MediaPlayer2";
const PLAYER: &str = "org.mpris.MediaPlayer2.Player";
const TRACK: &str = "/com/audiophile_heaven/track/";
const NO_TRACK: ObjectPath<'static> = ObjectPath::from_static_str_unchecked("/org/mpris/MediaPlayer2/TrackList/NoTrack");

struct App {
    about: About,
    calls: Calls,
    kept: Mutex<Kept>,
}

impl App {
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn ask(&self, c: Command) {
        (self.calls.command)(c);
    }
}

pub fn start(about: About, calls: Calls, rx: Receiver<Msg>) -> Result<JoinHandle<()>> {
    let bus = bus::session();
    let run = move || {
        let app = Arc::new(App { about, calls, kept: Mutex::new(Kept::new()) });
        match connect(&bus, &app) {
            Ok((c, name)) => {
                rx.iter().for_each(|m| tell(&c, &app, m));
                // given back in so many words: a closed connection's name can stay on the bus a moment longer, and the
                // app started again would find it taken
                let _ = c.release_name(name.as_str());
                let _ = c.close();
            }
            // (the thread ends: `Controls::is_here`)
            Err(e) => eprintln!("media controls: none here ({e})"),
        }
    };
    Ok(std::thread::Builder::new().name("mpris".into()).spawn(run)?)
}

/// The connection, and the name it has there.
fn connect(bus: &Bus, app: &Arc<App>) -> Result<(Connection, String)> {
    let c = bus.builder()?.serve_at(PATH, Root(app.clone()))?.serve_at(PATH, Player(app.clone()))?.build()?;
    let name = format!("{ROOT}.{}", app.about.id);
    // a second window of the app takes a name of its own, as MPRIS says, and never the first one's (zbus answers a
    // taken name with an error, not with the reply)
    match c.request_name_with_flags(name.as_str(), RequestNameFlags::DoNotQueue.into()) {
        Ok(RequestNameReply::PrimaryOwner | RequestNameReply::AlreadyOwner) => Ok((c, name)),
        Ok(_) | Err(zbus::Error::NameTaken) => {
            let name = format!("{name}.instance{}", std::process::id());
            c.request_name(name.as_str())?;
            Ok((c, name))
        }
        Err(e) => Err(e.into()),
    }
}

fn tell(c: &Connection, app: &App, m: Msg) {
    match Kept::take(&app.kept, &app.calls, m) {
        Change::Nothing => {}
        Change::Jumped(ms) => {
            let _ = c.emit_signal(None::<&str>, PATH, PLAYER, "Seeked", &((ms * 1000) as i64,));
        }
        Change::State { old, new_track } => {
            let (player, root) = {
                let k = app.kept();
                let (was, is) = (old.fullscreen, k.state.fullscreen);
                let mut root: HashMap<&str, Value> = HashMap::new();
                if was != is {
                    root.insert("Fullscreen", is.unwrap_or(false).into());
                }
                if was.is_some() != is.is_some() {
                    root.insert("CanSetFullscreen", is.is_some().into());
                }
                (changes(&old, &k, new_track), root)
            };
            let changed = |interface: &str, what: HashMap<&str, Value>| {
                if !what.is_empty() {
                    let gone: [&str; 0] = [];
                    let _ = c.emit_signal(None::<&str>, PATH, "org.freedesktop.DBus.Properties", "PropertiesChanged", &(interface, what, &gone[..]));
                }
            };
            changed(PLAYER, player);
            changed(ROOT, root);
        }
    }
}

/// The properties that changed, with their new values.
fn changes(old: &State, k: &Kept, new_track: bool) -> HashMap<&'static str, Value<'static>> {
    let new = &k.state;
    let mut c: HashMap<&str, Value> = HashMap::new();
    let mut put = |changed: bool, name, v: Value<'static>| {
        if changed {
            c.insert(name, v);
        }
    };
    put(old.status != new.status, "PlaybackStatus", status(new.status).into());
    put(old.shuffle != new.shuffle, "Shuffle", new.shuffle.into());
    put(old.repeat != new.repeat, "LoopStatus", repeat(new.repeat).into());
    put(old.volume != new.volume, "Volume", new.volume.unwrap_or(1.0).into());
    put(old.rate != new.rate, "Rate", new.rate.into());
    put(old.can.play != new.can.play, "CanPlay", new.can.play.into());
    put(old.can.pause != new.can.pause, "CanPause", new.can.pause.into());
    put(old.can.next != new.can.next, "CanGoNext", new.can.next.into());
    put(old.can.previous != new.can.previous, "CanGoPrevious", new.can.previous.into());
    put(old.can.seek != new.can.seek, "CanSeek", new.can.seek.into());
    if new_track {
        put(true, "Metadata", metadata(k).into());
    }
    c
}

fn status(s: Status) -> &'static str {
    match s {
        Status::Playing => "Playing",
        Status::Paused => "Paused",
        Status::Stopped => "Stopped",
    }
}

fn repeat(r: Repeat) -> &'static str {
    match r {
        Repeat::Off => "None",
        Repeat::List => "Playlist",
        Repeat::One => "Track",
    }
}

fn metadata(k: &Kept) -> HashMap<String, OwnedValue> {
    let mut m = HashMap::new();
    let mut put = |key: &str, v: Value| {
        if let Ok(v) = OwnedValue::try_from(v) {
            m.insert(key.to_string(), v);
        }
    };
    let Some(t) = &k.state.track else {
        put("mpris:trackid", NO_TRACK.into());
        return m;
    };
    put("mpris:trackid", ObjectPath::try_from(format!("{TRACK}{}", t.id)).unwrap_or(NO_TRACK).into());
    put("xesam:title", t.title.as_str().into());
    put("xesam:url", crate::urls::to_url(&t.path).into());
    if t.length_ms > 0 {
        put("mpris:length", ((t.length_ms * 1000) as i64).into());
    }
    if !t.artists.is_empty() {
        put("xesam:artist", t.artists.clone().into());
    }
    if !t.album.is_empty() {
        put("xesam:album", t.album.as_str().into());
    }
    if !t.album_artists.is_empty() {
        put("xesam:albumArtist", t.album_artists.clone().into());
    }
    if let Some(n) = t.number {
        put("xesam:trackNumber", (n as i32).into());
    }
    if let Some(n) = t.disc {
        put("xesam:discNumber", (n as i32).into());
    }
    if let Some(g) = &t.genre {
        put("xesam:genre", vec![g.clone()].into());
    }
    if let Some(y) = year(t) {
        put("xesam:contentCreated", format!("{y}-01-01T00:00:00").into());
    }
    if let Some(a) = &k.art {
        put("mpris:artUrl", crate::urls::to_url(a).into());
    }
    m
}

struct Root(Arc<App>);

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    fn raise(&self) {
        self.0.ask(Command::Raise);
    }

    fn quit(&self) {
        self.0.ask(Command::Quit);
    }

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn fullscreen(&self) -> bool {
        self.0.kept().state.fullscreen.unwrap_or(false)
    }

    #[zbus(property)]
    fn set_fullscreen(&mut self, on: bool) {
        let mut k = self.0.kept();
        if k.state.fullscreen.is_some() {
            k.state.fullscreen = Some(on);
            drop(k);
            self.0.ask(Command::Fullscreen(on));
        }
    }

    #[zbus(property)]
    fn can_set_fullscreen(&self) -> bool {
        self.0.kept().state.fullscreen.is_some()
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        true
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> &str {
        self.0.about.name
    }

    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        self.0.about.desktop_entry
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> &[&str] {
        &["file"]
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> &[&str] {
        self.0.about.media_types
    }
}

struct Player(Arc<App>);

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        self.0.ask(Command::Next);
    }

    fn previous(&self) {
        self.0.ask(Command::Previous);
    }

    fn pause(&self) {
        self.0.ask(Command::Pause);
    }

    fn play_pause(&self) {
        self.0.ask(Command::PlayPause);
    }

    fn stop(&self) {
        self.0.ask(Command::Stop);
    }

    fn play(&self) {
        self.0.ask(Command::Play);
    }

    fn seek(&self, offset: i64) {
        self.0.ask(Command::SeekBy(offset));
    }

    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        // only in the song playing, and only inside it (as MPRIS says: a late request is for another one)
        let asked = track_id.as_str().strip_prefix(TRACK).and_then(|n| n.parse::<u64>().ok());
        let inside = {
            let k = self.0.kept();
            k.state.track.as_ref().filter(|t| Some(t.id) == asked).is_some_and(|t| t.length_ms == 0 || position <= (t.length_ms * 1000) as i64)
        };
        if let (Some(id), true, Ok(us)) = (asked, inside, u64::try_from(position)) {
            self.0.ask(Command::SeekTo(id, us));
        }
    }

    fn open_uri(&self, uri: &str) -> zbus::fdo::Result<()> {
        match crate::urls::from_url(uri) {
            Some(p) if (self.0.calls.can_open)(&p) => {
                self.0.ask(Command::Open(p));
                Ok(())
            }
            Some(p) => Err(zbus::fdo::Error::FileNotFound(format!("no such file: {}", p.display()))),
            None => Err(zbus::fdo::Error::NotSupported(format!("only files on this computer: {uri}"))),
        }
    }

    #[zbus(property)]
    fn playback_status(&self) -> &str {
        status(self.0.kept().state.status)
    }

    #[zbus(property)]
    fn loop_status(&self) -> &str {
        repeat(self.0.kept().state.repeat)
    }

    #[zbus(property)]
    fn set_loop_status(&mut self, v: String) {
        let r = match v.as_str() {
            "Playlist" => Repeat::List,
            "Track" => Repeat::One,
            _ => Repeat::Off,
        };
        self.0.kept().state.repeat = r;
        self.0.ask(Command::Repeat(r));
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        self.0.kept().state.rate
    }

    #[zbus(property)]
    fn set_rate(&mut self, v: f64) {
        let (least, most) = self.0.about.rates;
        if v == 0.0 {
            // (as MPRIS says: a speed of nothing is a pause)
            self.0.ask(Command::Pause);
        } else if v.is_finite() && most > least {
            let v = v.clamp(least, most);
            self.0.kept().state.rate = v;
            self.0.ask(Command::Rate(v));
        }
    }

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        self.0.about.rates.0
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        self.0.about.rates.1
    }

    #[zbus(property)]
    fn shuffle(&self) -> bool {
        self.0.kept().state.shuffle
    }

    #[zbus(property)]
    fn set_shuffle(&mut self, on: bool) {
        self.0.kept().state.shuffle = on;
        self.0.ask(Command::Shuffle(on));
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<String, OwnedValue> {
        metadata(&self.0.kept())
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        self.0.kept().state.volume.unwrap_or(1.0)
    }

    #[zbus(property)]
    fn set_volume(&mut self, v: f64) {
        let mut k = self.0.kept();
        let v = if v.is_nan() { return } else { v.clamp(0.0, k.state.loudest.max(0.0)) };
        if k.state.volume.is_some() {
            k.state.volume = Some(v);
            drop(k);
            self.0.ask(Command::Volume(v));
        }
    }

    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        self.0.kept().now().as_micros() as i64
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.0.kept().state.can.next
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.0.kept().state.can.previous
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.0.kept().state.can.play
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.0.kept().state.can.pause
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.0.kept().state.can.seek
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::{Can, Controls, Track};
    use crate::testing::{Bus as Private, Folder};
    use std::sync::mpsc::channel;
    use std::time::{Duration, Instant};
    use zbus::blocking::MessageIterator;

    const NAME: &str = "org.mpris.MediaPlayer2.ah_test";
    const ABOUT: About = About { name: "AH Test", id: "ah_test", desktop_entry: "com.audiophile_heaven.Test", media_types: &["audio/flac"], rates: (1.0, 1.0) };

    /// The desktop: it asks, and one that listens hears the signals. (Only one that reads them: a connection whose
    /// messages no one takes stops after 64.)
    struct Desktop(Connection, Option<MessageIterator>);

    impl Desktop {
        fn new(bus: &Private) -> Desktop {
            Desktop(bus.service(&[]), None)
        }

        fn listening(bus: &Private) -> Desktop {
            let c = bus.service(&[]);
            let news = bus::signals(&c, &["type='signal',path='/org/mpris/MediaPlayer2'"]).unwrap();
            Desktop(c, Some(news))
        }

        fn wait_for(&self, name: &str) {
            let end = Instant::now() + Duration::from_secs(5);
            let bus = zbus::blocking::fdo::DBusProxy::new(&self.0).unwrap();
            while !bus.name_has_owner(name.try_into().unwrap()).unwrap() {
                assert!(Instant::now() < end, "{name} never came");
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn get(&self, interface: &str, p: &str) -> OwnedValue {
            bus::property(&self.0, (NAME, PATH, interface), p).unwrap()
        }

        fn set(&self, interface: &str, p: &str, v: Value) {
            bus::call::<()>(&self.0, (NAME, PATH, "org.freedesktop.DBus.Properties"), "Set", &(interface, p, v)).unwrap();
        }

        fn call(&self, method: &str, with: &(impl zbus::export::serde::Serialize + zbus::zvariant::DynamicType)) -> Result<()> {
            bus::call(&self.0, (NAME, PATH, PLAYER), method, with)
        }

        /// The next signal's name, and what changed (its properties, sorted).
        fn news(&mut self) -> (String, Vec<String>) {
            loop {
                let m = self.1.as_mut().unwrap().next().unwrap().unwrap();
                if let Some((n, _)) = bus::signal(&m, PLAYER) {
                    return (n.to_string(), vec![m.body().deserialize::<i64>().unwrap().to_string()]);
                }
                if bus::signal(&m, "org.freedesktop.DBus.Properties").is_some() {
                    let b = m.body();
                    let (_, what, _): (&str, HashMap<String, Value>, Vec<&str>) = b.deserialize().unwrap();
                    let mut v: Vec<String> = what.into_keys().collect();
                    v.sort();
                    return ("PropertiesChanged".into(), v);
                }
            }
        }
    }

    fn song(d: &Folder) -> State {
        let track = Track {
            id: 41,
            title: "Time".into(),
            artists: vec!["Pink Floyd".into()],
            album: "The Dark Side of the Moon".into(),
            album_artists: vec!["Pink Floyd".into()],
            number: Some(4),
            disc: Some(1),
            genre: Some("Rock".into()),
            year: Some("1973-03-01".into()),
            length_ms: 413_000,
            path: "/m/Café/04 - Time.flac".into(),
            art: vec!["/none/big.jpg".into(), d.file("cover é.jpg", "")],
            art_version: 0,
        };
        let can = Can { play: true, pause: true, next: true, previous: true, seek: true };
        State { status: Status::Playing, track: Some(track), volume: Some(0.5), can, ..Default::default() }
    }

    fn text(v: &Value) -> String {
        match v {
            Value::Value(v) => text(v),
            Value::Array(a) => a.iter().map(text).collect::<Vec<_>>().join(", "),
            Value::Str(s) => s.to_string(),
            Value::ObjectPath(p) => p.to_string(),
            Value::I64(n) => n.to_string(),
            Value::I32(n) => n.to_string(),
            v => format!("{v:?}"),
        }
    }

    #[test]
    fn the_desktop_sees_what_plays() {
        let (bus, d) = (Private::new(), Folder::new());
        let mut desk = Desktop::listening(&bus);
        let mut c = Controls::start(ABOUT, Calls::new(|_| {})).unwrap();
        desk.wait_for(NAME);
        assert_eq!(text(&desk.get(PLAYER, "PlaybackStatus")), "Stopped");
        let none = HashMap::<String, OwnedValue>::try_from(desk.get(PLAYER, "Metadata")).unwrap();
        assert_eq!((none.len(), text(&none["mpris:trackid"])), (1, NO_TRACK.to_string()));
        assert_eq!((text(&desk.get(ROOT, "Identity")), text(&desk.get(ROOT, "DesktopEntry"))), ("AH Test".into(), "com.audiophile_heaven.Test".into()));
        assert_eq!(text(&desk.get(ROOT, "SupportedMimeTypes")), "audio/flac");

        c.update(&song(&d));
        assert_eq!(desk.news(), ("PropertiesChanged".into(), ["CanGoNext", "CanGoPrevious", "CanPause", "CanPlay", "CanSeek", "Metadata", "PlaybackStatus", "Volume"].map(String::from).to_vec()));
        let m = HashMap::<String, OwnedValue>::try_from(desk.get(PLAYER, "Metadata")).unwrap();
        let mut got: Vec<String> = m.iter().map(|(k, v)| format!("{k}={}", text(v))).collect();
        got.sort();
        assert_eq!(
            got,
            [
                format!("mpris:artUrl=file://{}/cover%20%C3%A9.jpg", d.path().display()),
                "mpris:length=413000000".into(),
                "mpris:trackid=/com/audiophile_heaven/track/41".into(),
                "xesam:album=The Dark Side of the Moon".into(),
                "xesam:albumArtist=Pink Floyd".into(),
                "xesam:artist=Pink Floyd".into(),
                "xesam:contentCreated=1973-01-01T00:00:00".into(),
                "xesam:discNumber=1".into(),
                "xesam:genre=Rock".into(),
                "xesam:title=Time".into(),
                "xesam:trackNumber=4".into(),
                "xesam:url=file:///m/Caf%C3%A9/04%20-%20Time.flac".into(),
            ]
        );
        // the clock runs on by itself; a jump is told
        // (it starts in its middle)
        c.clock(10_000, true);
        assert_eq!(desk.news(), ("Seeked".into(), vec!["10000000".into()]));
        std::thread::sleep(Duration::from_millis(60));
        let at = |desk: &Desktop| i64::try_from(desk.get(PLAYER, "Position")).unwrap();
        assert!((10_030_000..11_000_000).contains(&at(&desk)), "{}", at(&desk));
        c.clock(200_000, true);
        assert_eq!(desk.news(), ("Seeked".into(), vec!["200000000".into()]));
        // only what changed
        c.update(&State { status: Status::Paused, shuffle: true, repeat: Repeat::One, ..song(&d) });
        assert_eq!(desk.news().1, ["LoopStatus", "PlaybackStatus", "Shuffle"]);
        assert_eq!(text(&desk.get(PLAYER, "LoopStatus")), "Track");
        // (what caches the properties hears that there is a full screen now)
        c.update(&State { status: Status::Paused, shuffle: true, repeat: Repeat::One, fullscreen: Some(true), ..song(&d) });
        assert_eq!(desk.news().1, ["CanSetFullscreen", "Fullscreen"]);
        c.close();
        let left = zbus::blocking::fdo::DBusProxy::new(&desk.0).unwrap().name_has_owner(NAME.try_into().unwrap()).unwrap();
        assert!(!left, "gone from the bus when close returns");
    }

    #[test]
    fn the_desktop_asks() {
        let (bus, d) = (Private::new(), Folder::new());
        let desk = Desktop::new(&bus);
        let (tx, rx) = channel();
        let calls = Calls::new(move |c| tx.send(c).unwrap()).can_open(|p| p.ends_with("yes.flac"));
        let mut c = Controls::start(About { rates: (0.25, 4.0), ..ABOUT }, calls).unwrap();
        desk.wait_for(NAME);
        c.update(&State { fullscreen: Some(false), ..song(&d) });
        let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        for (m, want) in [("Play", Command::Play), ("Pause", Command::Pause), ("PlayPause", Command::PlayPause), ("Stop", Command::Stop), ("Next", Command::Next), ("Previous", Command::Previous)] {
            desk.call(m, &()).unwrap();
            assert_eq!(next(), want);
        }
        desk.call("Seek", &(-5_000_000i64)).unwrap();
        assert_eq!(next(), Command::SeekBy(-5_000_000));
        let track = |n: u64| ObjectPath::try_from(format!("{TRACK}{n}")).unwrap();
        desk.call("SetPosition", &(track(41), 7_000_000i64)).unwrap();
        assert_eq!(next(), Command::SeekTo(41, 7_000_000));
        // another song's, before the start, past the end: none is passed on
        for (id, us) in [(40, 1), (41, -1), (41, 413_000_001i64)] {
            desk.call("SetPosition", &(track(id), us)).unwrap();
        }
        desk.set(PLAYER, "Volume", 3.0.into());
        assert_eq!(next(), Command::Volume(1.0));
        c.update(&State { fullscreen: Some(false), volume: Some(1.2), loudest: 1.3, ..song(&d) });
        while text(&desk.get(PLAYER, "Volume")) != "F64(1.2)" {}
        desk.set(PLAYER, "Volume", 3.0.into());
        assert_eq!(next(), Command::Volume(1.3));
        desk.set(PLAYER, "Shuffle", true.into());
        assert_eq!(next(), Command::Shuffle(true));
        desk.set(PLAYER, "LoopStatus", "Playlist".into());
        assert_eq!(next(), Command::Repeat(Repeat::List));
        desk.set(PLAYER, "Rate", 9.0.into());
        assert_eq!(next(), Command::Rate(4.0));
        assert_eq!(text(&desk.get(PLAYER, "Rate")), "F64(4.0)");
        desk.set(PLAYER, "Rate", 0.0.into());
        assert_eq!(next(), Command::Pause);
        desk.set(ROOT, "Fullscreen", true.into());
        assert_eq!(next(), Command::Fullscreen(true));
        desk.call("OpenUri", &"file:///m/a%20b/yes.flac").unwrap();
        assert_eq!(next(), Command::Open("/m/a b/yes.flac".into()));
        assert!(desk.call("OpenUri", &"file:///m/no.flac").unwrap_err().to_string().contains("/m/no.flac"));
        assert!(desk.call("OpenUri", &"https://x/yes.flac").is_err());
        bus::call::<()>(&desk.0, (NAME, PATH, ROOT), "Raise", &()).unwrap();
        bus::call::<()>(&desk.0, (NAME, PATH, ROOT), "Quit", &()).unwrap();
        assert_eq!((next(), next()), (Command::Raise, Command::Quit));
        // no volume to set here, one speed, no full screen: nothing asked of the app
        c.update(&State { volume: None, ..song(&d) });
        while bool::try_from(desk.get(ROOT, "CanSetFullscreen")).unwrap() {}
        desk.set(PLAYER, "Volume", 0.1.into());
        assert!(bus::call::<()>(&desk.0, (NAME, PATH, "org.freedesktop.DBus.Properties"), "Set", &(ROOT, "Fullscreen", Value::from(true))).is_ok());
        assert!(rx.recv_timeout(Duration::from_millis(50)).is_err());
    }

    #[test]
    fn a_second_window_has_its_own_name() {
        let bus = Private::new();
        let desk = Desktop::new(&bus);
        let _a = Controls::start(ABOUT, Calls::new(|_| {})).unwrap();
        desk.wait_for(NAME);
        let b = Controls::start(ABOUT, Calls::new(|_| {})).unwrap();
        desk.wait_for(&format!("{NAME}.instance{}", std::process::id()));
        assert!(b.is_here());
    }

    #[test]
    fn no_bus_is_no_trouble() {
        let mut c = Controls::start(ABOUT, Calls::new(|_| {})).unwrap();
        c.update(&State { status: Status::Playing, ..Default::default() });
        c.clock(1, true);
        let end = Instant::now() + Duration::from_secs(5);
        while c.is_here() {
            assert!(Instant::now() < end);
            std::thread::sleep(Duration::from_millis(5));
        }
        c.update(&State::default());
        c.close();
    }
}
