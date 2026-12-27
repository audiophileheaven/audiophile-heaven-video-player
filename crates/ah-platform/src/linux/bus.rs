// SPDX-License-Identifier: MPL-2.0
//! The one place that connects to a D-Bus bus. In this crate's tests there is none but the one the test started: the
//! desktop of whoever runs them is never asked for anything.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use zbus::blocking::connection::Builder;
use zbus::blocking::fdo::DBusProxy;
use zbus::blocking::{Connection, MessageIterator};
use zbus::export::serde::Serialize;
use zbus::zvariant::{DynamicDeserialize, DynamicType, OwnedObjectPath, OwnedValue, Value};

use crate::{Error, Result, Watch};

pub const PORTAL: &str = "org.freedesktop.portal.Desktop";
pub const PORTAL_AT: &str = "/org/freedesktop/portal/desktop";
pub const REQUEST: &str = "org.freedesktop.portal.Request";

/// How long the desktop has for an answer it can give at once. A service may have to be started first.
pub const PATIENCE: Duration = Duration::from_secs(20);

/// A bus to connect to, settled on the thread that asks, for a thread that connects later.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Bus {
    #[cfg_attr(test, allow(dead_code))]
    Session,
    #[cfg_attr(test, allow(dead_code))]
    System,
    #[cfg(test)]
    At(String),
}

#[cfg(not(test))]
pub fn session() -> Bus {
    Bus::Session
}

#[cfg(not(test))]
pub fn system() -> Bus {
    Bus::System
}

impl Bus {
    /// Connect; `patience` for each call's answer, None to wait as long as it takes.
    pub fn connect(&self, patience: Option<Duration>) -> Result<Connection> {
        let b = self.builder()?;
        Ok(match patience {
            Some(p) => b.method_timeout(p),
            None => b,
        }
        .build()?)
    }

    pub fn builder(&self) -> Result<Builder<'static>> {
        Ok(match self {
            Bus::Session => Builder::session(),
            Bus::System => Builder::system(),
            #[cfg(test)]
            Bus::At(a) => Builder::address(a.as_str()),
        }?)
    }
}

impl From<zbus::Error> for Error {
    fn from(e: zbus::Error) -> Error {
        match e {
            // the service's own words, without the error's technical name before them
            zbus::Error::MethodError(name, words, _) => Error::Desktop(words.filter(|w| !w.is_empty()).unwrap_or_else(|| name.to_string())),
            // (no answer in time, say: its kind stays readable)
            zbus::Error::InputOutput(e) => Error::Io(std::io::Error::new(e.kind(), e.to_string())),
            e => Error::Desktop(e.to_string()),
        }
    }
}

impl From<zbus::zvariant::Error> for Error {
    fn from(e: zbus::zvariant::Error) -> Error {
        Error::Desktop(e.to_string())
    }
}

/// Call a method (its service, object and interface in `to`) and read its answer.
pub fn call<R>(c: &Connection, to: (&str, &str, &str), method: &str, with: &(impl Serialize + DynamicType)) -> Result<R>
where
    R: for<'d> DynamicDeserialize<'d>,
{
    let (name, at, interface) = to;
    Ok(c.call_method(Some(name), at, Some(interface), method, with)?.body().deserialize()?)
}

/// A property.
pub fn property(c: &Connection, to: (&str, &str, &str), name: &str) -> Result<OwnedValue> {
    call(c, (to.0, to.1, "org.freedesktop.DBus.Properties"), "Get", &(to.2, name))
}

/// The options of a portal call, with the token its answer comes back under.
pub fn options<'a>(token: &'a str, more: impl IntoIterator<Item = (&'static str, Value<'a>)>) -> HashMap<&'static str, Value<'a>> {
    std::iter::once(("handle_token", Value::from(token))).chain(more).collect()
}

/// A token no other call of this process has.
pub fn token() -> String {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    format!("ah{}_{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
}

/// Where the answer to a call with this token will come from: known before the call, so none is missed.
pub fn handle(c: &Connection, token: &str) -> Option<OwnedObjectPath> {
    let me = c.unique_name()?.trim_start_matches(':').replace('.', "_");
    OwnedObjectPath::try_from(format!("{PORTAL_AT}/request/{me}/{token}")).ok()
}

/// Every message that reaches this connection from now on, once the bus was asked for these signals.
pub fn signals(c: &Connection, rules: &[&str]) -> Result<MessageIterator> {
    let all = MessageIterator::from(c);
    let bus = DBusProxy::new(c)?;
    for r in rules {
        bus.add_match_rule(zbus::MatchRule::try_from(*r)?).map_err(zbus::Error::from)?;
    }
    Ok(all)
}

/// The signal's name, its object and its body, when the message is one of this interface.
pub fn signal<'m>(m: &'m zbus::Message, interface: &str) -> Option<(zbus::names::MemberName<'m>, String)> {
    let h = m.header();
    if m.message_type() != zbus::message::Type::Signal || h.interface().is_none_or(|i| i != interface) {
        return None;
    }
    Some((h.member()?.to_owned(), h.path()?.to_string()))
}

/// Run `work` with a connection of its own, on a thread of its own; its connection is closed when the result is dropped,
/// which ends the messages it reads.
pub fn on_a_thread(bus: Bus, name: &str, work: impl FnOnce(Result<Connection>) + Send + 'static) -> Result<Watch> {
    enum Is {
        Connecting,
        Open(Connection),
        Over,
    }
    let is = Arc::new(Mutex::new(Is::Connecting));
    let shared = is.clone();
    std::thread::Builder::new().name(name.into()).spawn(move || {
        let c = bus.connect(Some(PATIENCE));
        if let Ok(c) = &c {
            let mut is = shared.lock().unwrap_or_else(|e| e.into_inner());
            if matches!(*is, Is::Over) {
                return;
            }
            *is = Is::Open(c.clone());
        }
        work(c);
    })?;
    Ok(Watch::new(move || {
        let was = std::mem::replace(&mut *is.lock().unwrap_or_else(|e| e.into_inner()), Is::Over);
        if let Is::Open(c) = was {
            let _ = c.close();
        }
    }))
}

#[cfg(test)]
pub use for_tests::{session, session as system};

#[cfg(test)]
pub mod for_tests {
    use super::Bus;
    use std::cell::RefCell;

    thread_local! {
        static AT: RefCell<Option<String>> = const { RefCell::new(None) };
    }

    /// The bus this thread's calls go to from now on.
    pub fn set(address: Option<String>) {
        AT.with(|a| *a.borrow_mut() = address);
    }

    pub fn session() -> Bus {
        Bus::At(AT.with(|a| a.borrow().clone()).unwrap_or_else(|| "unix:path=/nonexistent/no-bus-in-tests".into()))
    }
}
