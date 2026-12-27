// SPDX-License-Identifier: GPL-3.0-or-later
//! Bring the player to the front when a later start hands it files
//! (the setting "Bring the player to the front when a file is opened", on by
//! default).
//!
//! A desktop only lets a window take the focus with the launcher's
//! permission (KWin's focus-stealing prevention). The file manager starts
//! the second copy with that permission in its environment, and instance.rs
//! hands it over with the files:
//! - Wayland: `XDG_ACTIVATION_TOKEN`, given to `xdg_activation_v1.activate`
//!   with the window's `wl_surface`. winit 0.30 has no call for this on a
//!   window that already exists (its `focus_window` does nothing on
//!   Wayland), so we bind the global ourselves on winit's own connection,
//!   on a separate event queue, as dnd.rs does.
//! - X11: `DESKTOP_STARTUP_ID`; its `_TIME<n>` is the click's timestamp,
//!   sent with `_NET_ACTIVE_WINDOW` (winit's `focus_window` sends the
//!   current time, which focus-stealing prevention may refuse).
//!
//! Without a token there is no permission to ask with: winit's
//! `focus_window` (X11) and, on Wayland, `request_user_attention`, which
//! KWin shows as a highlighted task bar entry rather than a raised window.

use crate::trace::trace;

/// The launcher's permission to take the focus, from the second start.
pub use ah_platform::instance::Activation;

/// The click's X server time in a startup id ("…_TIME12345678").
pub fn startup_time(id: &str) -> Option<u64> {
    let i = id.rfind("_TIME")?;
    let digits: String = id[i + 5..].chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse().ok()
}

/// What the player did, for the trace and the tests.
#[derive(Debug, PartialEq)]
pub enum Raised {
    /// Wayland: xdg_activation_v1.activate sent with the launcher's token.
    WaylandToken,
    /// X11: _NET_ACTIVE_WINDOW sent with the startup id's time.
    X11StartupId(u64),
    /// No usable token: focus_window, and on Wayland a request for attention.
    Fallback(&'static str),
}

/// Bring `ui`'s window to the front with the launcher's permission, if any.
pub fn bring_to_front(a: &mut crate::app::App, ui: &crate::PlayerWindow, act: &Activation) -> Raised {
    use slint::ComponentHandle;
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawWindowHandle};

    // the native handles, read now (the window may have been made again)
    let handles = ui.window().with_winit_window(|w| {
        let win = w.window_handle().ok().map(|h| h.as_raw());
        let dpy = w.display_handle().ok().map(|h| h.as_raw());
        (win, dpy)
    });
    let (win, dpy) = handles.unwrap_or((None, None));
    #[cfg(not(target_os = "linux"))]
    let _ = (&dpy, &a);
    // (reassigned only where the Linux paths can fail)
    #[allow(unused_mut)]
    let mut why = if *act == Activation::default() { "no token from the launcher" } else { "the token does not fit this display" };

    #[cfg(target_os = "linux")]
    {
        // Wayland: the launcher's token on our surface
        if let (Some(RawWindowHandle::Wayland(h)), Some(token)) = (win, act.token.as_deref()) {
            match a.raise_wl.as_mut() {
                Some(wl) => match wl.activate(token, h.surface.as_ptr()) {
                    Ok(()) => {
                        trace(&format!("raise: xdg_activation_v1.activate sent with the launcher's token ({} chars)", token.len()));
                        return Raised::WaylandToken;
                    }
                    Err(e) => {
                        trace(&format!("raise: xdg activation failed: {e}"));
                        why = "the compositor did not take the token";
                    }
                },
                None => {
                    trace("raise: no xdg activation on this connection");
                    why = "the compositor did not take the token";
                }
            }
        }
        // X11: the click's time from the startup id
        use slint::winit_030::winit::raw_window_handle::RawDisplayHandle;
        if let (Some(RawWindowHandle::Xlib(h)), Some(RawDisplayHandle::Xlib(d)), Some(id)) = (win, dpy, act.startup_id.as_deref()) {
            if let (Some(display), Some(time)) = (d.display, startup_time(id)) {
                match x11_activate(display.as_ptr(), h.window as u64, id, time) {
                    Ok(()) => {
                        trace(&format!("raise: _NET_ACTIVE_WINDOW sent with the startup id's time {time}"));
                        return Raised::X11StartupId(time);
                    }
                    Err(e) => {
                        trace(&format!("raise: _NET_ACTIVE_WINDOW failed: {e}"));
                        why = "the window manager did not take the startup id";
                    }
                }
            }
        }
    }

    // no permission to ask with: what the platform allows without one
    let wayland = matches!(win, Some(RawWindowHandle::Wayland(_)));
    let _ = ui.window().with_winit_window(|w| {
        w.focus_window();
        if wayland {
            w.request_user_attention(Some(slint::winit_030::winit::window::UserAttentionType::Informational));
        }
    });
    trace(&format!(
        "raise: {why}; {}",
        if wayland {
            "asked for attention (KWin raises the window only when the player already has the focus, otherwise it highlights its task bar entry)"
        } else {
            "focus_window (_NET_ACTIVE_WINDOW, current time)"
        }
    ));
    Raised::Fallback(why)
}

/// Make `child` (the Settings window) a child of the player window: the
/// compositor keeps it above the player, a click on the video never hides
/// it, and the task bar shows one entry (KDE leaves out windows that have a
/// parent). Wayland: xdg_toplevel.set_parent; X11: WM_TRANSIENT_FOR.
/// False when a window is not made yet (the caller tries again).
pub fn set_parent(a: &mut crate::app::App, player: &slint::Window, child: &slint::Window) -> bool {
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasDisplayHandle, HasWindowHandle, RawDisplayHandle, RawWindowHandle};
    #[cfg(target_os = "linux")]
    use slint::winit_030::winit::platform::wayland::WindowExtWayland;
    type Native = (Option<RawWindowHandle>, Option<RawDisplayHandle>, Option<*mut std::ffi::c_void>);
    let read = |w: &slint::Window| -> Option<Native> {
        w.with_winit_window(|w| {
            let win = w.window_handle().ok().map(|h| h.as_raw());
            let dpy = w.display_handle().ok().map(|h| h.as_raw());
            #[cfg(target_os = "linux")]
            let top = w.xdg_toplevel().map(|p| p.as_ptr());
            #[cfg(not(target_os = "linux"))]
            let top = None;
            (win, dpy, top)
        })
    };
    let (Some(p), Some(c)) = (read(player), read(child)) else {
        trace("settings: parent not set yet (a window is not made)");
        return false;
    };
    #[cfg(target_os = "linux")]
    {
        if let (Some(pt), Some(ct)) = (p.2, c.2) {
            let r = match a.raise_wl.as_mut() {
                Some(wl) => wl.set_parent(ct, pt),
                None => Err("no Wayland helper".into()),
            };
            match r {
                Ok(()) => trace("settings: parent set (xdg_toplevel.set_parent)"),
                Err(e) => trace(&format!("settings: set_parent failed: {e}")),
            }
            return true;
        }
        if let (Some(RawWindowHandle::Xlib(pw)), Some(RawWindowHandle::Xlib(cw)), Some(RawDisplayHandle::Xlib(d))) = (p.0, c.0, c.1) {
            if let Some(display) = d.display {
                match x11_transient(display.as_ptr(), cw.window as u64, pw.window as u64) {
                    Ok(()) => trace("settings: parent set (WM_TRANSIENT_FOR)"),
                    Err(e) => trace(&format!("settings: WM_TRANSIENT_FOR failed: {e}")),
                }
            }
            return true;
        }
    }
    let _ = (a, p, c);
    trace("settings: no parent on this platform");
    true
}

/// WM_TRANSIENT_FOR on X11: the window manager keeps `child` above
/// `parent` and leaves it out of the task bar.
#[cfg(target_os = "linux")]
fn x11_transient(display: *mut std::ffi::c_void, child: u64, parent: u64) -> Result<(), String> {
    use x11_dl::xlib;
    let x = xlib::Xlib::open().map_err(|e| e.to_string())?;
    let dpy = display as *mut xlib::Display;
    // Safety: plain Xlib calls on winit's display and windows, on its thread
    unsafe {
        (x.XSetTransientForHint)(dpy, child as xlib::Window, parent as xlib::Window);
        (x.XFlush)(dpy);
    }
    Ok(())
}

// ------------------------------------------------------------ Wayland

#[cfg(target_os = "linux")]
pub use wl::WaylandActivation;

#[cfg(target_os = "linux")]
mod wl {
    use std::ffi::c_void;

    use wayland_client::backend::{Backend, ObjectId};
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    use wayland_client::protocol::wl_surface::WlSurface;
    use wayland_client::{Connection, Dispatch, EventQueue, Proxy, QueueHandle};
    use wayland_protocols::xdg::activation::v1::client::xdg_activation_v1::{self, XdgActivationV1};

    use crate::trace::trace;

    #[derive(Default)]
    struct State {
        activation: Option<XdgActivationV1>,
    }

    /// xdg_activation_v1 on winit's connection, on our own event queue.
    pub struct WaylandActivation {
        conn: Connection,
        queue: EventQueue<State>,
        state: State,
    }

    impl WaylandActivation {
        /// `display` is winit's `struct wl_display *` (from the window handle).
        pub fn new(display: *mut c_void) -> Option<Self> {
            if display.is_null() {
                return None;
            }
            // Safety: the display belongs to winit's event loop, which lives
            // for the whole program (we exit the process right after it ends).
            let backend = unsafe { Backend::from_foreign_display(display as *mut _) };
            let conn = Connection::from_backend(backend);
            let queue: EventQueue<State> = conn.new_event_queue();
            let qh = queue.handle();
            let _registry = conn.display().get_registry(&qh, ());
            let _ = conn.flush();
            Some(Self { conn, queue, state: State::default() })
        }

        /// Dispatch what arrived (the registry's globals); from the 10 ms
        /// housekeeping timer. winit reads the socket.
        pub fn poll(&mut self) {
            if let Err(e) = self.queue.dispatch_pending(&mut self.state) {
                trace(&format!("raise: dispatch error {e}"));
            }
        }

        /// `xdg_activation_v1.activate(token, surface)`; `surface` is the
        /// window's `struct wl_surface *`.
        pub fn activate(&mut self, token: &str, surface: *mut c_void) -> Result<(), String> {
            self.poll();
            if self.state.activation.is_none() {
                // normally bound long before; once, wait for the globals
                self.queue.roundtrip(&mut self.state).map_err(|e| e.to_string())?;
            }
            let act = self.state.activation.as_ref().ok_or("the compositor offers no xdg_activation_v1")?;
            if surface.is_null() {
                return Err("no surface".into());
            }
            // Safety: winit's live wl_surface for this window (read from its
            // handle just now, on the UI thread that owns it)
            let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface as *mut _) }.map_err(|_| "not a wl_surface")?;
            let surface = WlSurface::from_id(&self.conn, id).map_err(|_| "unknown surface")?;
            act.activate(token.to_string(), &surface);
            self.conn.flush().map_err(|e| e.to_string())
        }

        /// Commit the window's surface as it is: the compositor answers the
        /// frame callback of a frame that never came (main.rs, `lost_frame`).
        pub fn commit(&mut self, surface: *mut c_void) -> Result<(), String> {
            if surface.is_null() {
                return Err("no surface".into());
            }
            // Safety: as in `activate`
            let id = unsafe { ObjectId::from_ptr(WlSurface::interface(), surface as *mut _) }.map_err(|_| "not a wl_surface")?;
            WlSurface::from_id(&self.conn, id).map_err(|_| "unknown surface")?.commit();
            self.conn.flush().map_err(|e| e.to_string())
        }

        /// `xdg_toplevel.set_parent(parent)` on winit's two toplevels (the
        /// raw `struct xdg_toplevel *` from winit's WindowExtWayland).
        pub fn set_parent(&mut self, child: *mut c_void, parent: *mut c_void) -> Result<(), String> {
            use wayland_protocols::xdg::shell::client::xdg_toplevel::XdgToplevel;
            if child.is_null() || parent.is_null() {
                return Err("no toplevel".into());
            }
            // Safety: winit's live toplevels, read just now on the UI thread
            let c = unsafe { ObjectId::from_ptr(XdgToplevel::interface(), child as *mut _) }.map_err(|_| "not an xdg_toplevel")?;
            let p = unsafe { ObjectId::from_ptr(XdgToplevel::interface(), parent as *mut _) }.map_err(|_| "not an xdg_toplevel")?;
            let c = XdgToplevel::from_id(&self.conn, c).map_err(|_| "unknown toplevel")?;
            let p = XdgToplevel::from_id(&self.conn, p).map_err(|_| "unknown toplevel")?;
            c.set_parent(Some(&p));
            self.conn.flush().map_err(|e| e.to_string())
        }
    }

    impl Dispatch<WlRegistry, ()> for State {
        fn event(state: &mut Self, reg: &WlRegistry, ev: wl_registry::Event, _: &(), _: &Connection, qh: &QueueHandle<Self>) {
            if let wl_registry::Event::Global { name, interface, .. } = ev {
                if interface == "xdg_activation_v1" && state.activation.is_none() {
                    state.activation = Some(reg.bind::<XdgActivationV1, _, _>(name, 1, qh, ()));
                    trace("raise: xdg_activation_v1 bound");
                }
            }
        }
    }

    impl Dispatch<XdgActivationV1, ()> for State {
        fn event(_: &mut Self, _: &XdgActivationV1, _: xdg_activation_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }
}

// ------------------------------------------------------------ X11

/// `_NET_STARTUP_ID` on the window, then `_NET_ACTIVE_WINDOW` from an
/// application (source 1) with the click's time, as the startup
/// notification and EWMH specifications describe.
#[cfg(target_os = "linux")]
fn x11_activate(display: *mut std::ffi::c_void, window: u64, startup_id: &str, time: u64) -> Result<(), String> {
    use std::ffi::CString;
    use x11_dl::xlib;
    let x = xlib::Xlib::open().map_err(|e| e.to_string())?;
    let dpy = display as *mut xlib::Display;
    let atom = |name: &str| {
        let c = CString::new(name).unwrap_or_default();
        // Safety: a live Display from winit, on its thread
        unsafe { (x.XInternAtom)(dpy, c.as_ptr(), xlib::False) }
    };
    let (active, sid, utf8) = (atom("_NET_ACTIVE_WINDOW"), atom("_NET_STARTUP_ID"), atom("UTF8_STRING"));
    // Safety: plain Xlib calls on winit's display and window
    unsafe {
        (x.XChangeProperty)(
            dpy,
            window as xlib::Window,
            sid,
            utf8,
            8,
            xlib::PropModeReplace,
            startup_id.as_ptr(),
            startup_id.len() as i32,
        );
        let root = (x.XDefaultRootWindow)(dpy);
        let mut ev: xlib::XEvent = std::mem::zeroed();
        ev.client_message.type_ = xlib::ClientMessage;
        ev.client_message.send_event = xlib::True;
        ev.client_message.display = dpy;
        ev.client_message.window = window as xlib::Window;
        ev.client_message.message_type = active;
        ev.client_message.format = 32;
        let l = ev.client_message.data.as_longs_mut();
        l[0] = 1; // from an application
        l[1] = time as std::ffi::c_long;
        l[2] = 0;
        let ok = (x.XSendEvent)(dpy, root, xlib::False, xlib::SubstructureRedirectMask | xlib::SubstructureNotifyMask, &mut ev);
        (x.XFlush)(dpy);
        if ok == 0 {
            return Err("XSendEvent refused".into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn startup_ids() {
        assert_eq!(startup_time("kde-dolphin-4242-host-1_TIME12345678"), Some(12345678));
        assert_eq!(startup_time("plain"), None);
        assert_eq!(startup_time("x_TIME"), None);
    }
}
