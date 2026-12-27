// SPDX-License-Identifier: MPL-2.0
//! The desktop portal's `color-scheme`: 1 dark, 2 light, 0 no preference.

use zbus::blocking::Connection;
use zbus::zvariant::{OwnedValue, Value};

use super::bus;
use crate::prefs::Theme;
use crate::{Result, Watch};

const SETTINGS: &str = "org.freedesktop.portal.Settings";
const GROUP: &str = "org.freedesktop.appearance";
const KEY: &str = "color-scheme";

pub fn theme() -> Result<Theme> {
    now(&bus::session().connect(Some(bus::PATIENCE))?)
}

fn now(c: &Connection) -> Result<Theme> {
    let to = (bus::PORTAL, bus::PORTAL_AT, SETTINGS);
    // (ReadOne came with the interface's second version; Read wraps its answer once more)
    let v: OwnedValue = bus::call(c, to, "ReadOne", &(GROUP, KEY)).or_else(|_| bus::call(c, to, "Read", &(GROUP, KEY)))?;
    Ok(read(&v))
}

fn read(v: &Value) -> Theme {
    match v {
        Value::Value(inner) => read(inner),
        Value::U32(1) => Theme::Dark,
        Value::U32(2) => Theme::Light,
        _ => Theme::Unset,
    }
}

pub fn watch(news: Box<dyn Fn(Theme) + Send>) -> Result<Watch> {
    bus::on_a_thread(bus::session(), "ah-theme", move |c| {
        let rule = "type='signal',interface='org.freedesktop.portal.Settings',member='SettingChanged',arg0='org.freedesktop.appearance'";
        // the changes are listened for before the first look, so none falls between
        let Ok((c, changes)) = c.and_then(|c| bus::signals(&c, &[rule]).map(|s| (c, s))) else { return news(Theme::Unset) };
        news(now(&c).unwrap_or(Theme::Unset));
        for m in changes.map_while(|m| m.ok()) {
            if bus::signal(&m, SETTINGS).is_some()
                && let Ok((GROUP, KEY, v)) = m.body().deserialize::<(&str, &str, Value)>()
            {
                news(read(&v));
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::prefs::{theme, watch_theme};
    use crate::testing::Bus;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    struct Settings {
        now: u32,
        old: bool,
    }

    #[zbus::interface(name = "org.freedesktop.portal.Settings")]
    impl Settings {
        fn read_one(&self, group: &str, key: &str) -> zbus::fdo::Result<Value<'static>> {
            if self.old {
                return Err(zbus::fdo::Error::UnknownMethod("ReadOne".into()));
            }
            assert_eq!((group, key), (GROUP, KEY));
            Ok(self.now.into())
        }

        fn read(&self, _group: &str, _key: &str) -> Value<'static> {
            Value::Value(Box::new(self.now.into()))
        }
    }

    #[test]
    fn dark_light_and_neither() {
        let bus = Bus::new();
        let s = bus.service(&[bus::PORTAL]);
        for (now, old, want) in [(1, false, Theme::Dark), (2, false, Theme::Light), (0, false, Theme::Unset), (9, false, Theme::Unset), (1, true, Theme::Dark)] {
            s.object_server().at(bus::PORTAL_AT, Settings { now, old }).unwrap();
            assert_eq!(theme().unwrap(), want);
            s.object_server().remove::<Settings, _>(bus::PORTAL_AT).unwrap();
        }
        assert!(theme().is_err(), "no such interface");
    }

    #[test]
    fn a_change_is_heard_until_it_is_dropped() {
        let bus = Bus::new();
        let s = bus.service(&[bus::PORTAL]);
        s.object_server().at(bus::PORTAL_AT, Settings { now: 1, old: false }).unwrap();
        let (tx, rx) = channel();
        let w = watch_theme(move |t| tx.send(t).unwrap()).unwrap();
        let next = || rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(next(), Theme::Dark);
        let say = |group: &str, key: &str, v: Value| s.emit_signal(None::<&str>, bus::PORTAL_AT, SETTINGS, "SettingChanged", &(group, key, v)).unwrap();
        say(GROUP, "accent-color", 5u32.into());
        say("org.kde.kdeglobals", KEY, 1u32.into());
        say(GROUP, KEY, 2u32.into());
        assert_eq!(next(), Theme::Light);
        drop(w);
        // (its thread, and with it the channel's other end, is gone)
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
    }

    #[test]
    fn no_one_to_ask() {
        let (tx, rx) = channel();
        let _w = watch_theme(move |t| tx.send(t).unwrap()).unwrap();
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), Theme::Unset);
    }
}
