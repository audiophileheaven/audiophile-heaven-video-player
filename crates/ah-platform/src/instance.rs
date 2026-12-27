// SPDX-License-Identifier: MPL-2.0
//! One running copy of the app: a later start hands its files to it and ends.
//!
//! ```no_run
//! use ah_platform::instance::{self, Claim};
//!
//! let files: Vec<std::path::PathBuf> = std::env::args_os().skip(1).map(Into::into).collect();
//! // first thing in main, before any window
//! let place = match instance::claim("an-app") {
//!     Ok(Claim::First(place)) => Some(place),
//!     Ok(Claim::Running(other)) => match other.open(&files) {
//!         Ok(()) => return,
//!         Err(_) => None, // it does not answer: start as if it were not there
//!     },
//!     Err(_) => None, // no such thing here: every start is its own
//! };
//! // ... the window is made; what came meanwhile has waited
//! let _listening = place.map(|p| p.listen(|h| println!("open {:?}", h.files)));
//! ```

use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;

use crate::{Error, Result, Watch};

/// What a later start was given.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Handover {
    /// Its files, as absolute paths; empty when the app was simply started again. They may not exist.
    pub files: Vec<PathBuf>,
    /// Its permission to come to the front.
    pub activation: Activation,
}

/// The launcher's permission to take the focus, which the later start had and the running copy needs. Without it a
/// desktop shows a highlighted entry in its task bar rather than the window. (Windows: the later start passes its own
/// right on itself, nothing to do here.)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Activation {
    /// Wayland's `XDG_ACTIVATION_TOKEN`.
    pub token: Option<String>,
    /// X11's `DESKTOP_STARTUP_ID`.
    pub startup_id: Option<String>,
}

impl Activation {
    /// What this process was started with.
    pub fn of_this_start() -> Activation {
        let get = |k| std::env::var(k).ok().map(|v| v.trim().to_string()).filter(|v| !v.is_empty());
        Activation { token: get("XDG_ACTIVATION_TOKEN"), startup_id: get("DESKTOP_STARTUP_ID") }
    }
}

/// Who is first.
#[derive(Debug)]
pub enum Claim {
    /// This process is the one running copy now.
    First(Place),
    /// Another one is.
    Running(Other),
}

/// Take the place of the one running copy, or find who has it. `app` names the app in a file's name
/// ("an-app"); one place for each user. Of several started at the same instant exactly one is first. A
/// copy that crashed holds nothing.
pub fn claim(app: &str) -> Result<Claim> {
    crate::sys::instance::claim(app)
}

/// The one running copy's place. Given up when dropped (also before the app starts itself again).
#[derive(Debug)]
pub struct Place {
    news: Receiver<Handover>,
    held: Watch,
}

impl Place {
    pub(crate) fn new(news: Receiver<Handover>, held: Watch) -> Place {
        Place { news, held }
    }

    /// Hear of later starts, those since [`claim`] included: `open` runs on a thread of the crate's own. The place is
    /// kept until the result is dropped.
    pub fn listen(self, open: impl Fn(Handover) + Send + 'static) -> Listening {
        let news = self.news;
        let _ = std::thread::Builder::new().name("ah-open".into()).spawn(move || news.iter().for_each(open));
        Listening { _held: self.held }
    }
}

/// The place, with later starts being heard.
#[derive(Debug)]
#[must_use = "the place is given up when this is dropped"]
pub struct Listening {
    _held: Watch,
}

type Sender = dyn FnOnce(&[u8]) -> Result<()> + Send;

/// The running copy, seen from a later start.
pub struct Other(Box<Sender>);

impl Other {
    pub(crate) fn new(send: impl FnOnce(&[u8]) -> Result<()> + Send + 'static) -> Other {
        Other(Box::new(send))
    }

    /// Hand it these files (made absolute here) and this start's permission to come to the front. Ok when it has them:
    /// end now. Waits up to about five seconds for a copy that is starting or busy; an error means it did not take them.
    pub fn open(self, files: &[PathBuf]) -> Result<()> {
        let files = files.iter().map(|f| std::path::absolute(f).unwrap_or_else(|_| f.clone())).collect();
        (self.0)(&write(&Handover { files, activation: Activation::of_this_start() }))
    }
}

impl std::fmt::Debug for Other {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Other")
    }
}

/// The message: parts that each end with a NUL, which no path has. The first names the message, the last closes it: a
/// message cut short is none.
const HEAD: &[u8] = b"ah-open 1";
const END: &[u8] = b"end";

fn write(h: &Handover) -> Vec<u8> {
    let mut m = Vec::new();
    let mut part = |kind: &[u8], bytes: &[u8]| {
        m.extend(kind);
        m.extend(bytes.iter().filter(|&&b| b != 0));
        m.push(0);
    };
    part(HEAD, b"");
    if let Some(t) = &h.activation.token {
        part(b"t", t.as_bytes());
    }
    if let Some(s) = &h.activation.startup_id {
        part(b"s", s.as_bytes());
    }
    for f in &h.files {
        part(b"f", path_bytes(f));
    }
    part(END, b"");
    m
}

pub(crate) fn read(message: &[u8]) -> Result<Handover> {
    let not = || Error::Desktop("not a message of another start".into());
    let mut parts = message.strip_suffix(b"\0").ok_or_else(not)?.split(|&b| b == 0);
    if parts.next() != Some(HEAD) || parts.next_back() != Some(END) {
        return Err(not());
    }
    let mut h = Handover::default();
    let text = |b: &[u8]| Some(String::from_utf8_lossy(b).into_owned()).filter(|t| !t.is_empty());
    for p in parts {
        match p.split_first() {
            Some((b't', t)) => h.activation.token = text(t),
            Some((b's', s)) => h.activation.startup_id = text(s),
            Some((b'f', f)) => h.files.extend(bytes_path(f)),
            // a part a later version added
            _ => {}
        }
    }
    Ok(h)
}

fn path_bytes(p: &Path) -> &[u8] {
    p.as_os_str().as_encoded_bytes()
}

fn bytes_path(b: &[u8]) -> Option<PathBuf> {
    #[cfg(unix)]
    let p = {
        use std::os::unix::ffi::OsStrExt;
        PathBuf::from(std::ffi::OsStr::from_bytes(b))
    };
    #[cfg(not(unix))]
    let p = PathBuf::from(std::str::from_utf8(b).ok()?);
    p.has_root().then_some(p)
}

#[cfg(all(test, any(target_os = "linux", windows)))]
mod tests {
    use super::*;
    use crate::sys::instance::claim_in;
    use crate::testing::Folder;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    const LONG: Duration = Duration::from_secs(8);

    fn first(d: &Folder) -> Place {
        match claim_in(d.path(), "app").unwrap() {
            Claim::First(p) => p,
            Claim::Running(_) => panic!("someone is there"),
        }
    }

    fn other(d: &Folder) -> Other {
        match claim_in(d.path(), "app").unwrap() {
            Claim::Running(o) => o,
            Claim::First(_) => panic!("no one is there"),
        }
    }

    /// An absolute path as this system writes one.
    fn at(name: &str) -> PathBuf {
        if cfg!(windows) { format!("C:\\m\\{name}").into() } else { format!("/m/{name}").into() }
    }

    #[test]
    fn later_starts_hand_their_files_over() {
        let d = Folder::new();
        let p = first(&d);
        // before the window is there: kept
        other(&d).open(&[at("a b.flac"), at("音.flac"), "rel.flac".into()]).unwrap();
        let (tx, rx) = channel();
        let l = p.listen(move |h| tx.send(h).unwrap());
        other(&d).open(&[]).unwrap();
        assert_eq!(rx.recv_timeout(LONG).unwrap().files, [at("a b.flac"), at("音.flac"), std::path::absolute("rel.flac").unwrap()]);
        assert!(rx.recv_timeout(LONG).unwrap().files.is_empty());
        // it ends: the next one is first at once
        drop(l);
        drop(first(&d));
        let _p = first(&d);
        // another app has its own place
        assert!(matches!(claim_in(d.path(), "app2").unwrap(), Claim::First(_)));
    }

    #[test]
    fn a_long_list_of_files() {
        let d = Folder::new();
        let p = first(&d);
        let (tx, rx) = channel();
        let _l = p.listen(move |h| tx.send(h).unwrap());
        let many: Vec<PathBuf> = (0..20_000).map(|i| at(&format!("{i} {}", "x".repeat(80)))).collect();
        other(&d).open(&many).unwrap();
        assert!(rx.recv_timeout(LONG).unwrap().files == many);
    }

    #[test]
    fn of_many_at_once_one_is_first() {
        let d = Folder::new();
        let claims: Vec<Claim> = std::thread::scope(|s| {
            let t: Vec<_> = (0..16).map(|_| s.spawn(|| claim_in(d.path(), "app").unwrap())).collect();
            t.into_iter().map(|t| t.join().unwrap()).collect()
        });
        let (mut first, mut others) = (Vec::new(), Vec::new());
        for c in claims {
            match c {
                Claim::First(p) => first.push(p),
                Claim::Running(o) => others.push(o),
            }
        }
        assert_eq!((first.len(), others.len()), (1, 15));
        let (tx, rx) = channel();
        let _l = first.pop().unwrap().listen(move |h| tx.send(h).unwrap());
        std::thread::scope(|s| {
            for (i, o) in others.into_iter().enumerate() {
                s.spawn(move || o.open(&[at(&i.to_string())]).unwrap());
            }
        });
        let got: std::collections::HashSet<_> = (0..15).map(|_| rx.recv_timeout(LONG).unwrap().files).collect();
        assert_eq!(got.len(), 15);
    }

    /// One that says nonsense, one that says nothing and stays: the next is heard all the same.
    #[test]
    fn noise_at_the_door_holds_no_one_up() {
        use std::io::Write;
        let d = Folder::new();
        let p = first(&d);
        let (tx, rx) = channel();
        let _l = p.listen(move |h| tx.send(h).unwrap());
        #[cfg(target_os = "linux")]
        let connect = || std::os::unix::net::UnixStream::connect(d.path().join("app-open.sock")).unwrap();
        #[cfg(windows)]
        let connect = || {
            let end = std::time::Instant::now() + LONG;
            loop {
                match std::fs::OpenOptions::new().read(true).write(true).open(crate::sys::instance::door(&format!("app-{}", d.path().file_name().unwrap().to_string_lossy())).unwrap()) {
                    Ok(s) => break s,
                    Err(e) => assert!(std::time::Instant::now() < end, "{e}"),
                }
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let mut s = connect();
        s.write_all(b"\x05\0\0\0open\n/etc/passwd\n").unwrap();
        drop(s);
        let _quiet = connect();
        other(&d).open(&[at("x")]).unwrap();
        assert_eq!(rx.recv_timeout(LONG).unwrap().files, [at("x")]);
    }

    #[test]
    fn a_message_comes_back_as_it_was() {
        let h = Handover {
            files: ["a b.flac", "new\nline.flac", "初音ミク.flac"].map(at).to_vec(),
            activation: Activation { token: Some("kwin-42_abc".into()), startup_id: Some("dolphin-1_TIME99".into()) },
        };
        assert_eq!(read(&write(&h)).unwrap(), h);
        assert_eq!(read(&write(&Handover::default())).unwrap(), Handover::default());
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_no_text_keeps_its_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let h = Handover { files: vec![PathBuf::from(std::ffi::OsStr::from_bytes(b"/m/caf\xe9.flac"))], ..Default::default() };
        assert_eq!(read(&write(&h)).unwrap(), h);
    }

    #[test]
    fn a_damaged_message_is_none() {
        let whole = write(&Handover { files: vec![at("a"), at("legend")], ..Default::default() });
        for cut in 0..whole.len() {
            assert!(read(&whole[..cut]).is_err(), "{cut}");
        }
        assert!(read(b"open\n/x\n").is_err());
        // a token can't smuggle a file in; a path that is not absolute is left out
        let sly = Handover { files: vec!["rel".into()], activation: Activation { token: Some("t\0f/etc/passwd".into()), startup_id: None } };
        assert!(read(&write(&sly)).unwrap().files.is_empty());
        // a part of a later version is passed over
        assert_eq!(read(b"ah-open 1\0f/a\0zsomething\0end\0").unwrap().files, vec![PathBuf::from("/a")]);
    }
}
