// SPDX-License-Identifier: MPL-2.0
use std::path::Path;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::Duration;

use super::{bus, program};
use crate::{Error, Result};

pub fn link(url: &str) -> Result<()> {
    // xdg-open first; the portal where there is none, or it knows no browser
    xdg_open(url.as_ref()).or_else(|why| {
        let c = bus::session().connect(Some(bus::PATIENCE)).map_err(|_| why)?;
        let token = bus::token();
        let to = (bus::PORTAL, bus::PORTAL_AT, "org.freedesktop.portal.OpenURI");
        bus::call::<zbus::zvariant::OwnedObjectPath>(&c, to, "OpenURI", &("", url, bus::options(&token, []))).map(|_| ())
    })
}

/// Some desktops' xdg-open stays until the browser it started is closed: after ten seconds it has worked.
fn xdg_open(what: &std::ffi::OsStr) -> Result<()> {
    let mut child = program::named("xdg-open").arg(what).spawn()?;
    let (tx, rx) = channel();
    // (waited for on a thread, so no finished program is left behind)
    std::thread::Builder::new().name("ah-open".into()).spawn(move || {
        let _ = tx.send(child.wait());
    })?;
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(s)) if s.success() => Ok(()),
        Ok(Ok(s)) => Err(Error::Desktop(format!("xdg-open could not open it ({s})"))),
        Ok(Err(e)) => Err(e.into()),
        Err(RecvTimeoutError::Timeout) => Ok(()),
        Err(RecvTimeoutError::Disconnected) => Err(Error::Desktop("xdg-open was lost".into())),
    }
}

pub fn reveal(path: &Path, folder: bool) -> Result<()> {
    let method = if folder { "ShowFolders" } else { "ShowItems" };
    let to = ("org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1");
    let shown = bus::session().connect(Some(bus::PATIENCE)).and_then(|c| bus::call::<()>(&c, to, method, &(vec![crate::urls::to_url(path)], "")));
    shown.or_else(|_| {
        // no file manager that can select: the folder
        let dir = if folder { path } else { path.parent().unwrap_or(path) };
        xdg_open(dir.as_os_str())
    })
}

#[cfg(test)]
mod tests {
    use crate::open::{link, reveal};
    use crate::testing::{Bus, Folder, Programs};
    use std::sync::mpsc::{Sender, channel};

    struct Portal(Sender<String>);

    #[zbus::interface(name = "org.freedesktop.portal.OpenURI")]
    impl Portal {
        #[zbus(name = "OpenURI")]
        fn open_uri(&self, parent: &str, uri: &str, options: std::collections::HashMap<String, zbus::zvariant::OwnedValue>) -> zbus::zvariant::OwnedObjectPath {
            self.0.send(format!("{parent}{uri} {}", options.contains_key("handle_token"))).unwrap();
            "/org/freedesktop/portal/desktop/request/x".try_into().unwrap()
        }
    }

    struct Files(Sender<String>);

    #[zbus::interface(name = "org.freedesktop.FileManager1")]
    impl Files {
        fn show_items(&self, uris: Vec<String>, _startup: &str) {
            self.0.send(format!("items {}", uris.join(" "))).unwrap();
        }

        fn show_folders(&self, uris: Vec<String>, _startup: &str) {
            self.0.send(format!("folders {}", uris.join(" "))).unwrap();
        }
    }

    const U: &str = "https://www.audiophile-heaven.com/?q=a%20b&c";

    #[test]
    fn a_link_goes_to_xdg_open() {
        let p = Programs::new();
        p.add("xdg-open", "exit 0");
        link(U).unwrap();
        assert_eq!(p.log(), format!("xdg-open|{U}\n"));
        // one no browser takes, and no portal either
        p.add("xdg-open", "exit 3");
        assert!(link(U).unwrap_err().to_string().contains("xdg-open"));
    }

    #[test]
    fn without_xdg_open_the_portal_opens_it() {
        let _none = Programs::new();
        let bus = Bus::new();
        let (tx, rx) = channel();
        let s = bus.service(&["org.freedesktop.portal.Desktop"]);
        s.object_server().at("/org/freedesktop/portal/desktop", Portal(tx)).unwrap();
        link(U).unwrap();
        assert_eq!(rx.try_recv().unwrap(), format!("{U} true"));
    }

    #[test]
    fn a_file_is_shown_selected_and_a_folder_opened() {
        let p = Programs::new();
        let bus = Bus::new();
        let d = Folder::new();
        let f = d.file("Café #1.flac", "");
        // no file manager on the bus: the folder through xdg-open
        p.add("xdg-open", "");
        reveal(&f).unwrap();
        reveal(d.path()).unwrap();
        assert_eq!(p.log(), format!("xdg-open|{0}\nxdg-open|{0}\n", d.path().display()));
        let (tx, rx) = channel();
        let s = bus.service(&["org.freedesktop.FileManager1"]);
        s.object_server().at("/org/freedesktop/FileManager1", Files(tx)).unwrap();
        reveal(&f).unwrap();
        reveal(d.path()).unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [format!("items file://{}/Caf%C3%A9%20%231.flac", d.path().display()), format!("folders file://{}", d.path().display())]);
        assert_eq!(p.log().lines().count(), 2, "no second window");
        // renamed meanwhile: its folder; that gone too: said
        reveal(&d.path().join("none")).unwrap();
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [format!("folders file://{}", d.path().display())]);
        assert!(reveal(&d.path().join("none/at/all")).is_err());
    }
}
