// SPDX-License-Identifier: MPL-2.0
//! Through UDisks2, which every desktop's own "Safely remove" goes through.

use std::collections::HashMap;
use std::path::Path;

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value};

use super::bus;
use crate::drives::Drive;
use crate::{Error, Result};

const UDISKS: &str = "org.freedesktop.UDisks2";
const FILE_SYSTEM: &str = "org.freedesktop.UDisks2.Filesystem";
const BLOCK: &str = "org.freedesktop.UDisks2.Block";
const DRIVE: &str = "org.freedesktop.UDisks2.Drive";

pub fn eject(d: &Drive) -> Result<()> {
    let Some(device) = &d.device else { return Err(Error::NotHere("ejecting a phone or a network place")) };
    // (what is still to be written can take minutes: no limit of time)
    let c = bus::system().connect(None)?;
    let none: HashMap<&str, Value> = HashMap::new();
    let block = block(&c, device)?;
    // (read before: an unmounted card can take its objects with it)
    let drive: Option<OwnedObjectPath> = bus::property(&c, (UDISKS, &block, BLOCK), "Drive").ok().and_then(|v| v.try_into().ok()).filter(|p: &OwnedObjectPath| p.as_str() != "/");
    bus::call::<()>(&c, (UDISKS, &block, FILE_SYSTEM), "Unmount", &(&none,))?;
    let Some(drive) = drive else { return Ok(()) };
    // another part of the same drive is still in use: this one is safe, and the drive stays connected
    if mounted_parts(&c, &drive)? > 0 {
        return Ok(());
    }
    let can = |p| bus::property(&c, (UDISKS, &drive, DRIVE), p).ok().and_then(|v| bool::try_from(v).ok()).unwrap_or(false);
    // eject first: a player hears that it is free and shows its own screen again, and goes on charging
    let ways = [("Ejectable", "Eject"), ("CanPowerOff", "PowerOff")];
    match ways.iter().find(|w| can(w.0)) {
        // (unmounted, it is safe to pull either way: a drive that takes neither well is no failure)
        Some((_, how)) => bus::call::<()>(&c, (UDISKS, &drive, DRIVE), how, &(&none,)).or(Ok(())),
        None => Ok(()),
    }
}

/// UDisks2's object for a device: asked for by its path, which can be a link.
fn block(c: &Connection, device: &str) -> Result<String> {
    let real = std::fs::canonicalize(device).unwrap_or_else(|_| device.into());
    let spec: HashMap<&str, Value> = HashMap::from([("path", Value::from(real.to_string_lossy().into_owned()))]);
    let none: HashMap<&str, Value> = HashMap::new();
    let to = (UDISKS, "/org/freedesktop/UDisks2/Manager", "org.freedesktop.UDisks2.Manager");
    let found: Vec<OwnedObjectPath> = bus::call(c, to, "ResolveDevice", &(spec, none))?;
    let name = Path::new(device);
    found.first().map(|p| p.to_string()).ok_or_else(|| Error::Desktop(format!("the system knows no drive {}", name.display())))
}

/// How many file systems of this drive are mounted.
fn mounted_parts(c: &Connection, drive: &OwnedObjectPath) -> Result<usize> {
    type Objects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;
    let all: Objects = bus::call(c, (UDISKS, "/org/freedesktop/UDisks2", "org.freedesktop.DBus.ObjectManager"), "GetManagedObjects", &())?;
    Ok(all
        .values()
        .filter(|o| o.get(BLOCK).and_then(|b| b.get("Drive")).is_some_and(|d| **d == Value::from(drive.as_ref())))
        .filter(|o| o.get(FILE_SYSTEM).and_then(|f| f.get("MountPoints")).is_some_and(|m| matches!(&**m, Value::Array(a) if !a.is_empty())))
        .count())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::drives::{Kind, eject};
    use crate::testing::Bus;
    use std::sync::mpsc::{Sender, channel};

    type Options = HashMap<String, OwnedValue>;

    struct Manager;

    #[zbus::interface(name = "org.freedesktop.UDisks2.Manager")]
    impl Manager {
        fn resolve_device(&self, spec: Options, _options: Options) -> Vec<OwnedObjectPath> {
            let p = String::try_from(spec["path"].try_clone().unwrap()).unwrap();
            let known = ["/dev/ah-fake1", "/dev/ah-fake2"].contains(&p.as_str());
            known.then(|| format!("/org/freedesktop/UDisks2/block_devices/{}", p[5..].replace('-', "_")).try_into().unwrap()).into_iter().collect()
        }
    }

    struct Block;

    #[zbus::interface(name = "org.freedesktop.UDisks2.Block")]
    impl Block {
        #[zbus(property)]
        fn drive(&self) -> OwnedObjectPath {
            "/org/freedesktop/UDisks2/drives/Stick".try_into().unwrap()
        }
    }

    struct Fs {
        log: Sender<String>,
        busy: bool,
        mounted: bool,
    }

    #[zbus::interface(name = "org.freedesktop.UDisks2.Filesystem")]
    impl Fs {
        fn unmount(&mut self, _options: Options) -> zbus::fdo::Result<()> {
            if self.busy {
                return Err(zbus::fdo::Error::Failed("target is busy".into()));
            }
            self.mounted = false;
            self.log.send("unmount".into()).unwrap();
            Ok(())
        }

        #[zbus(property)]
        fn mount_points(&self) -> Vec<Vec<u8>> {
            if self.mounted { vec![b"/run/media/u/STICK\0".to_vec()] } else { vec![] }
        }
    }

    struct Stick {
        log: Sender<String>,
        ejectable: bool,
    }

    #[zbus::interface(name = "org.freedesktop.UDisks2.Drive")]
    impl Stick {
        fn eject(&self, _options: Options) {
            self.log.send("eject".into()).unwrap();
        }

        fn power_off(&self, _options: Options) {
            self.log.send("power off".into()).unwrap();
        }

        #[zbus(property)]
        fn ejectable(&self) -> bool {
            self.ejectable
        }

        #[zbus(property)]
        fn can_power_off(&self) -> bool {
            true
        }
    }

    fn drive(device: Option<&str>) -> Drive {
        Drive {
            id: "uuid:x".into(),
            name: "STICK".into(),
            label: None,
            path: "/run/media/u/STICK".into(),
            kind: Kind::Removable,
            fs: crate::filesystem::FileSystem::named("vfat", crate::filesystem::System::Linux),
            space: Default::default(),
            read_only: false,
            device: device.map(Into::into),
        }
    }

    /// A stick with two parts, the second mounted or not.
    fn stick(bus: &Bus, ejectable: bool, busy: bool, second: bool) -> (Connection, std::sync::mpsc::Receiver<String>) {
        let (log, rx) = channel();
        let s = bus.service(&[]);
        let o = s.object_server();
        o.at("/org/freedesktop/UDisks2", zbus::fdo::ObjectManager).unwrap();
        o.at("/org/freedesktop/UDisks2/Manager", Manager).unwrap();
        for (n, mounted) in [(1, true), (2, second)] {
            let at = format!("/org/freedesktop/UDisks2/block_devices/ah_fake{n}");
            o.at(at.as_str(), Block).unwrap();
            o.at(at.as_str(), Fs { log: log.clone(), busy, mounted }).unwrap();
        }
        o.at("/org/freedesktop/UDisks2/drives/Stick", Stick { log, ejectable }).unwrap();
        s.request_name(UDISKS).unwrap();
        drop(o);
        (s, rx)
    }

    #[test]
    fn unmounted_then_let_go() {
        for (ejectable, second, want) in [(true, false, vec!["unmount", "eject"]), (false, false, vec!["unmount", "power off"]), (true, true, vec!["unmount"])] {
            let bus = Bus::new();
            let (_s, rx) = stick(&bus, ejectable, false, second);
            eject(&drive(Some("/dev/ah-fake1"))).unwrap();
            assert_eq!(rx.try_iter().collect::<Vec<_>>(), want);
        }
    }

    #[test]
    fn one_in_use_stays() {
        let bus = Bus::new();
        let (_s, rx) = stick(&bus, true, true, false);
        assert_eq!(eject(&drive(Some("/dev/ah-fake1"))).unwrap_err().to_string(), "target is busy");
        assert!(rx.try_recv().is_err());
        assert!(eject(&drive(Some("/dev/ah-other"))).unwrap_err().to_string().contains("/dev/ah-other"));
        assert!(eject(&drive(None)).unwrap_err().is_not_here());
    }
}
