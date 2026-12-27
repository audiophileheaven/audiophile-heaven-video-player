// SPDX-License-Identifier: MPL-2.0
//! The desktop portal's chooser (KDE's or GNOME's own, also from inside a Flatpak), or kdialog, or zenity.
//!
//! The next way is tried only when one could not ask at all. A cancel is an answer (a cancelled kdialog once opened a
//! second chooser).

use std::collections::HashMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::{bus, program};
use crate::choose::{Dialog, Picked, What};
use crate::{Error, Result};

pub fn ask(d: &Dialog, what: &What) -> Result<Picked> {
    type Way = fn(&Dialog, &What) -> Option<Result<Picked>>;
    let ways: [Way; 3] = if d.tools_first { [kdialog, zenity, portal] } else { [portal, kdialog, zenity] };
    ways.iter().find_map(|w| w(d, what)).unwrap_or_else(|| Err(Error::Desktop("no file chooser here (no desktop portal, kdialog or zenity)".into())))
}

/// None: it could not ask. An error: it broke while the user was choosing.
fn portal(d: &Dialog, what: &What) -> Option<Result<Picked>> {
    // (the limit is for the call's own answer; the user has all the time there is)
    let c = bus::session().connect(Some(patience())).ok()?;
    let token = bus::token();
    let mut more: Vec<(&'static str, Value)> = vec![("modal", true.into())];
    if let Some(b) = &d.button {
        more.push(("accept_label", b.as_str().into()));
    }
    if let Some(p) = d.start.as_ref().filter(|p| p.is_dir()) {
        // a path as bytes, closed by a NUL
        let mut b = p.as_os_str().as_bytes().to_vec();
        b.push(0);
        more.push(("current_folder", b.into()));
    }
    if !d.filters.is_empty() && *what != What::Folder {
        // (0: a pattern; 1: a media type)
        let of = |kind: u32, v: &[String]| v.iter().map(|p| (kind, p.clone())).collect::<Vec<_>>();
        let filters: Vec<(String, Vec<(u32, String)>)> = d.filters.iter().map(|f| (f.name.clone(), [of(0, &f.patterns), of(1, &f.types)].concat())).collect();
        more.push(("filters", filters.into()));
    }
    let method = match what {
        What::Save(name) => {
            more.push(("current_name", name.as_str().into()));
            "SaveFile"
        }
        What::Folder => {
            more.push(("directory", true.into()));
            "OpenFile"
        }
        What::Files => {
            more.push(("multiple", true.into()));
            "OpenFile"
        }
        What::File => "OpenFile",
    };
    let rules = [
        "type='signal',interface='org.freedesktop.portal.Request',member='Response'",
        "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.portal.Desktop'",
    ];
    let news = bus::signals(&c, &rules).ok()?;
    let expected = bus::handle(&c, &token);
    let to = (bus::PORTAL, bus::PORTAL_AT, "org.freedesktop.portal.FileChooser");
    let handle: OwnedObjectPath = match bus::call(&c, to, method, &("", d.title.as_str(), bus::options(&token, more))) {
        Ok(h) => h,
        // it may still open its chooser: a second one beside it would be worse than none
        Err(e @ Error::Io(_)) => return Some(Err(e)),
        Err(_) => return None,
    };
    for m in news.flatten() {
        if let Some((_, at)) = bus::signal(&m, bus::REQUEST)
            && (at == handle.as_str() || expected.as_ref().is_some_and(|e| at == e.as_str()))
        {
            return Some(answer(&m));
        }
        // the portal ended with the chooser open: no answer will come, and the app must not wait for it for good
        if bus::signal(&m, "org.freedesktop.DBus").is_some() && m.body().deserialize::<(&str, &str, &str)>().is_ok_and(|(n, _, new)| n == bus::PORTAL && new.is_empty()) {
            return Some(Err(Error::Desktop("the desktop's chooser ended without an answer".into())));
        }
    }
    Some(Err(Error::Desktop("the connection to the desktop was lost".into())))
}

fn patience() -> std::time::Duration {
    if cfg!(test) { std::time::Duration::from_secs(1) } else { bus::PATIENCE }
}

fn answer(m: &zbus::Message) -> Result<Picked> {
    let body = m.body();
    let (code, mut results): (u32, HashMap<String, OwnedValue>) = body.deserialize()?;
    // (1: cancelled; 2: ended some other way, which is no choice either)
    if code != 0 {
        return Ok(Picked::Cancelled);
    }
    let uris: Vec<String> = results.remove("uris").map(TryInto::try_into).transpose()?.unwrap_or_default();
    let paths: Vec<PathBuf> = uris.iter().filter_map(|u| crate::urls::from_url(u)).collect();
    if paths.is_empty() && !uris.is_empty() {
        return Err(Error::Desktop(format!("not a file on this computer: {}", uris[0])));
    }
    Ok(Picked::Paths(paths))
}

fn kdialog(d: &Dialog, what: &What) -> Option<Result<Picked>> {
    let mut c = program::named("kdialog");
    c.arg("--title").arg(&d.title);
    let (question, name) = match what {
        What::Folder => ("--getexistingdirectory", ""),
        What::File => ("--getopenfilename", ""),
        What::Files => {
            c.args(["--multiple", "--separate-output"]);
            ("--getopenfilename", "")
        }
        What::Save(n) => ("--getsavefilename", n.as_str()),
    };
    let start = start(d);
    c.arg(question).arg(if name.is_empty() { start } else { start.join(name) });
    if *what != What::Folder && !d.filters.is_empty() {
        c.arg(d.filters.iter().map(|f| format!("{} ({})", f.name, f.patterns.join(" "))).collect::<Vec<_>>().join(";;"));
    }
    run(c)
}

fn zenity(d: &Dialog, what: &What) -> Option<Result<Picked>> {
    let mut c = program::named("zenity");
    c.arg("--file-selection").arg(format!("--title={}", d.title));
    let mut at = OsString::from("--filename=");
    at.push(start(d));
    at.push("/");
    match what {
        What::Folder => {
            c.arg("--directory");
        }
        What::File => {}
        What::Files => {
            c.args(["--multiple", "--separator=\n"]);
        }
        What::Save(n) => {
            c.args(["--save", "--confirm-overwrite"]);
            at.push(n);
        }
    }
    c.arg(at);
    if *what != What::Folder {
        c.args(d.filters.iter().map(|f| format!("--file-filter={} | {}", f.name, f.patterns.join(" "))));
    }
    run(c)
}

fn start(d: &Dialog) -> PathBuf {
    d.start.clone().filter(|p| p.is_dir()).or_else(super::dirs::home).unwrap_or_else(|| "/".into())
}

/// None when it isn't installed.
fn run(mut c: std::process::Command) -> Option<Result<Picked>> {
    match c.stdout(Stdio::piped()).output() {
        Ok(o) if o.status.success() => Some(Ok(Picked::Paths(lines(o.stdout)))),
        Ok(_) => Some(Ok(Picked::Cancelled)),
        Err(e) if matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::PermissionDenied) => None,
        Err(e) => Some(Err(e.into())),
    }
}

/// A path a line, each as its bytes are: a name may end in a space, and need not be text.
fn lines(out: Vec<u8>) -> Vec<PathBuf> {
    out.split(|&b| b == b'\n').filter(|l| Path::new(OsStr::from_bytes(l)).is_absolute()).map(|l| OsString::from_vec(l.to_vec()).into()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Bus, Folder, Programs};
    use std::sync::Mutex;
    use std::sync::mpsc::{Sender, channel};
    use std::time::Duration;

    #[derive(Clone)]
    enum Then {
        Answer(u32, Vec<String>),
        /// Opens and never answers.
        Silence,
        /// Hangs before it opens anything.
        Hang,
    }

    struct Portal {
        asked: Sender<String>,
        then: Mutex<Then>,
    }

    type Options = HashMap<String, OwnedValue>;

    impl Portal {
        async fn asked(&self, c: &zbus::Connection, h: zbus::message::Header<'_>, what: &str, title: &str, o: Options) -> OwnedObjectPath {
            let s = |k: &str| o.get(k).and_then(|v| String::try_from(v.try_clone().unwrap()).ok()).unwrap_or_default();
            let mut keys: Vec<_> = o.keys().map(String::as_str).filter(|k| *k != "handle_token").collect();
            keys.sort();
            let folder = o.get("current_folder").map(|v| String::from_utf8(Vec::<u8>::try_from(v.try_clone().unwrap()).unwrap()).unwrap()).unwrap_or_default();
            let filters = o.get("filters").map(|v| Vec::<(String, Vec<(u32, String)>)>::try_from(v.try_clone().unwrap()).unwrap()).unwrap_or_default();
            self.asked.send(format!("{what} {title:?} {keys:?} {folder:?} {:?} {filters:?}", s("current_name"))).unwrap();
            let me = h.sender().unwrap().trim_start_matches(':').replace('.', "_");
            let at: OwnedObjectPath = format!("/org/freedesktop/portal/desktop/request/{me}/{}", s("handle_token")).try_into().unwrap();
            let then = self.then.lock().unwrap().clone();
            if matches!(then, Then::Hang) {
                std::future::pending::<()>().await;
            }
            if let Then::Answer(code, uris) = then {
                let r: HashMap<&str, Value> = HashMap::from([("uris", Value::from(uris))]);
                // (before the call's own answer, as a fast portal may)
                c.emit_signal(h.sender().cloned(), &at, "org.freedesktop.portal.Request", "Response", &(code, r)).await.unwrap();
            }
            at
        }
    }

    #[zbus::interface(name = "org.freedesktop.portal.FileChooser")]
    impl Portal {
        async fn open_file(&self, #[zbus(connection)] c: &zbus::Connection, #[zbus(header)] h: zbus::message::Header<'_>, _parent: &str, title: &str, options: Options) -> OwnedObjectPath {
            self.asked(c, h, "open", title, options).await
        }

        async fn save_file(&self, #[zbus(connection)] c: &zbus::Connection, #[zbus(header)] h: zbus::message::Header<'_>, _parent: &str, title: &str, options: Options) -> OwnedObjectPath {
            self.asked(c, h, "save", title, options).await
        }
    }

    /// One chooser is open at a time in the whole process: these tests take turns.
    fn turn() -> std::sync::MutexGuard<'static, ()> {
        static T: Mutex<()> = Mutex::new(());
        T.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn paths(p: &[&str]) -> Picked {
        Picked::Paths(p.iter().map(PathBuf::from).collect())
    }

    #[test]
    fn through_the_portal() {
        let _t = turn();
        let (bus, p, d) = (Bus::new(), Programs::new(), Folder::new());
        p.add("kdialog", "echo /never");
        let (tx, rx) = channel();
        let s = bus.service(&["org.freedesktop.portal.Desktop"]);
        s.object_server().at(bus::PORTAL_AT, Portal { asked: tx, then: Mutex::new(Then::Answer(0, vec!["file:///m/a%20b.flac".into(), "file:///m/%E9%9F%B3.flac".into()])) }).unwrap();
        let portal = s.object_server().interface::<_, Portal>(bus::PORTAL_AT).unwrap();
        let then = |t| *portal.get().then.lock().unwrap() = t;
        let ask = || Dialog::new("Add").start(d.path()).filter("Music", &["*.flac", "*.mp3"]).button("Add");
        assert_eq!(ask().files().unwrap(), paths(&["/m/a b.flac", "/m/音.flac"]));
        let at = format!("{}\\0", d.path().display());
        assert_eq!(rx.recv().unwrap(), format!("open \"Add\" [\"accept_label\", \"current_folder\", \"filters\", \"modal\", \"multiple\"] \"{at}\" \"\" [(\"Music\", [(0, \"*.flac\"), (0, \"*.mp3\")])]"));
        // a folder: no filters; a start that isn't there is left out
        then(Then::Answer(0, vec!["file:///m".into()]));
        assert_eq!(Dialog::new("F").start(Path::new("/none")).filter("x", &["*"]).folder().unwrap().one(), Some("/m".into()));
        assert_eq!(rx.recv().unwrap(), "open \"F\" [\"directory\", \"modal\"] \"\" \"\" []");
        assert_eq!(Dialog::new("S").save("x.csv").unwrap(), paths(&["/m"]));
        assert_eq!(rx.recv().unwrap(), "save \"S\" [\"current_name\", \"modal\"] \"\" \"x.csv\" []");
        // by type as well as by name
        Dialog::new("V").types(&["none"]).filter("Films", &["*.mkv"]).types(&["video/*", "audio/*"]).filter("All", &["*"]).file().unwrap();
        assert!(rx.recv().unwrap().ends_with("[(\"Films\", [(0, \"*.mkv\"), (1, \"video/*\"), (1, \"audio/*\")]), (\"All\", [(0, \"*\")])]"));
        // a cancel is an answer: nothing else is opened
        for code in [1, 2] {
            then(Then::Answer(code, vec![]));
            assert_eq!(ask().file().unwrap(), Picked::Cancelled);
        }
        then(Then::Answer(0, vec!["mtp://phone/x".into()]));
        assert!(ask().file().is_err());
        assert_eq!(p.log(), "");
        // a portal that hangs: said, and no second chooser beside the one it may still open
        then(Then::Hang);
        assert!(matches!(ask().file(), Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut));
        assert_eq!(p.log(), "");
        // the portal ends with the chooser open: an error, not a wait for good
        then(Then::Silence);
        while rx.try_recv().is_ok() {}
        std::thread::scope(|t| {
            let s = &s;
            t.spawn(move || {
                rx.recv_timeout(Duration::from_secs(5)).unwrap();
                s.release_name("org.freedesktop.portal.Desktop").unwrap();
            });
            assert!(ask().file().unwrap_err().to_string().contains("ended"));
        });
    }

    #[test]
    fn without_a_portal_the_tools() {
        let _t = turn();
        let (_bus, p, d) = (Bus::new(), Programs::new(), Folder::new());
        let at = d.path().display();
        assert!(Dialog::new("x").file().is_err(), "nothing at all");
        p.add("zenity", "printf '/m/a\\n/m/b\\n'");
        let ask = || Dialog::new("Add").start(d.path()).filter("Music", &["*.flac", "*.mp3"]).filter("All", &["*"]);
        assert_eq!(ask().files().unwrap(), paths(&["/m/a", "/m/b"]));
        ask().folder().unwrap();
        ask().save("n.csv").unwrap();
        assert_eq!(
            p.log(),
            format!(
                "zenity|--file-selection|--title=Add|--multiple|--separator=\n|--filename={at}/|--file-filter=Music | *.flac *.mp3|--file-filter=All | *\nzenity|--file-selection|--title=Add|--directory|--filename={at}/\nzenity|--file-selection|--title=Add|--save|--confirm-overwrite|--filename={at}/n.csv|--file-filter=Music | *.flac *.mp3|--file-filter=All | *\n"
            )
        );
        // kdialog before zenity; a name with a space at its end stays whole
        p.add("kdialog", "printf '/m/a \\n'");
        let before = p.log().len();
        assert_eq!(ask().file().unwrap(), paths(&["/m/a "]));
        ask().files().unwrap();
        ask().folder().unwrap();
        ask().save("n.csv").unwrap();
        let f = "Music (*.flac *.mp3);;All (*)";
        assert_eq!(
            &p.log()[before..],
            format!(
                "kdialog|--title|Add|--getopenfilename|{at}|{f}\nkdialog|--title|Add|--multiple|--separate-output|--getopenfilename|{at}|{f}\nkdialog|--title|Add|--getexistingdirectory|{at}\nkdialog|--title|Add|--getsavefilename|{at}/n.csv|{f}\n"
            )
        );
        // cancelled: no second chooser
        p.add("kdialog", "exit 1");
        let before = p.log().lines().count();
        assert_eq!(ask().folder().unwrap(), Picked::Cancelled);
        assert_eq!(p.log().lines().count(), before + 1);
    }

    #[test]
    fn the_tools_first_when_asked() {
        let _t = turn();
        let (bus, p) = (Bus::new(), Programs::new());
        let (tx, rx) = channel();
        let s = bus.service(&["org.freedesktop.portal.Desktop"]);
        s.object_server().at(bus::PORTAL_AT, Portal { asked: tx, then: Mutex::new(Then::Answer(0, vec!["file:///portal".into()])) }).unwrap();
        assert_eq!(Dialog::new("x").tools_first().file().unwrap(), paths(&["/portal"]), "none installed");
        p.add("kdialog", "echo /tool");
        assert_eq!(Dialog::new("x").tools_first().file().unwrap(), paths(&["/tool"]));
        assert_eq!(rx.try_iter().count(), 1);
    }

    #[test]
    fn one_at_a_time() {
        let _t = turn();
        let (_bus, p) = (Bus::new(), Programs::new());
        p.add("kdialog", "sleep 0.5; echo /m");
        let folder = crate::sys::program::for_tests::folder();
        std::thread::scope(|t| {
            let first = t.spawn(move || {
                crate::sys::program::for_tests::set(Some(folder));
                Dialog::new("x").file().unwrap()
            });
            while p.log().is_empty() {
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(Dialog::new("x").file().unwrap(), Picked::Busy);
            assert_eq!(first.join().unwrap(), paths(&["/m"]));
        });
        assert_eq!(Dialog::new("x").file().unwrap(), paths(&["/m"]), "free again");
    }
}
