// SPDX-License-Identifier: GPL-3.0-or-later
//! "Use the screen's colour profile" (off by default): the video's colours
//! corrected for the screen the window is on, by the profile (ICC) the system
//! keeps for it.
//!
//! Never twice, and not left out where nobody else does it (each read in the
//! desktop's own source, 23 Dec 2026):
//! - KDE's Wayland desktop since Plasma 6.0 takes a window that says nothing
//!   for sRGB and converts it with the screen's profile, in HDR too (KWin
//!   6.8.4: surface_p.h, drm_output.cpp). The switch is grey and says so.
//! - GNOME's offers colour management, but up to 50 no window is converted by
//!   the screen's profile: a screen is plain sRGB to it, or HDR, or its "native"
//!   colours, which it does convert to (Mutter, meta-color-device.c). So here
//!   the player corrects, unless the screen is in one of those two modes.
//! - Others with colour management (Sway, Hyprland) use the profile named in
//!   their own settings: left to them.
//! - Windows converts by itself with HDR or automatic colour management on.
//!
//! Otherwise the profile comes from: Windows (GetICMProfile for the monitor);
//! colord, by the output's name; X's `_ICC_PROFILE` property. Asked on a thread
//! of its own, again when the window goes to another screen, and every half
//! minute (another profile chosen).

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, TryRecvError, channel};
use std::time::{Duration, Instant};

use ah_video::VideoEngine;

use crate::PlayerWindow;
use crate::app::App;
use crate::trace::trace;

#[derive(Clone, Debug, PartialEq)]
pub enum Found {
    /// The profile's file, its name for people, and a sum over what is in it
    /// (measured again, it often keeps its name).
    Profile(PathBuf, String, u64),
    /// Somebody else corrects every window: who.
    Corrected(String),
    /// The screen has none.
    Nothing,
    /// There is one, but it is no use: why.
    Unusable(String),
}

/// Which screen, and how to ask for its profile.
#[derive(Clone, Debug, PartialEq)]
struct Screen {
    name: Option<String>,
    /// Its place among the screens (X11's `_ICC_PROFILE_1` is the second's).
    index: usize,
    wayland: bool,
}

#[derive(Default)]
pub struct ScreenProfile {
    found: Option<Found>,
    asked: Option<(Screen, Instant)>,
    answer: Option<Receiver<Option<Found>>>,
    in_use: Option<(PathBuf, u64)>,
}

const AGAIN: Duration = Duration::from_secs(30);
/// A Wayland window is on no screen before its first picture: so long nobody
/// is asked.
const NO_SCREEN_YET: Duration = Duration::from_secs(4);
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const KDE_CORRECTS: &str = "KDE already corrects every window for this screen's profile";

impl ScreenProfile {
    /// Nothing heard yet.
    pub fn unasked(&self) -> bool {
        self.found.is_none()
    }

    /// The line under the switch, and whether the switch can do anything here.
    pub fn hint(&self, on: bool) -> (String, bool) {
        match (&self.found, on) {
            (Some(Found::Corrected(who)), _) => (format!("Not needed here: {who}"), false),
            (Some(Found::Profile(_, name, _)), true) => (format!("In use: {name}"), true),
            (Some(Found::Profile(_, name, _)), false) => (format!("Off: the colours go out as they are in the file. This screen has {name}"), true),
            (Some(Found::Nothing), _) => ("This screen has no colour profile, so there is nothing to correct".into(), true),
            (Some(Found::Unusable(why)), _) => (format!("This screen's profile can't be used: {why}"), true),
            (None, _) => ("The video's colours corrected for this screen".into(), true),
        }
    }
}

impl App {
    /// Every half second: another screen, another answer, another choice.
    pub fn screen_profile_tick(&mut self, ui: &PlayerWindow) {
        // (told on the command line: as told)
        if self.opts.mpv.iter().any(|(k, _)| k == "icc-profile") {
            return;
        }
        let on = self.settings.screen_profile;
        let watched = self.settings_win.as_ref().is_some_and(|w| slint::ComponentHandle::window(w).is_visible());
        if (on || watched) && self.screen_profile.answer.is_none() {
            let here = screen_of(ui);
            if here.name.is_none() && self.t_loop.elapsed() < NO_SCREEN_YET {
                return;
            }
            let due = self.screen_profile.asked.as_ref().is_none_or(|(s, t)| *s != here || t.elapsed() > AGAIN);
            if due {
                let (tx, rx) = channel();
                self.screen_profile.asked = Some((here.clone(), Instant::now()));
                self.screen_profile.answer = Some(rx);
                let _ = std::thread::Builder::new().name("ah-profile".into()).spawn(move || {
                    let _ = tx.send(ask(&here));
                });
            }
        }
        let heard = match self.screen_profile.answer.as_ref().map(|a| a.try_recv()) {
            None | Some(Err(TryRecvError::Empty)) => None,
            Some(r) => {
                self.screen_profile.answer = None;
                // (no word, or the thread is gone: what was known stays)
                r.ok().flatten().or_else(|| self.screen_profile.found.is_none().then_some(Found::Nothing))
            }
        };
        if let Some(f) = heard {
            if self.screen_profile.found.as_ref() != Some(&f) {
                trace(&format!("the screen's colour profile: {f:?}"));
                self.screen_profile.found = Some(f);
                crate::settings_ui::refresh_open(self);
            }
        }
        let want = match &self.screen_profile.found {
            Some(Found::Profile(p, _, sum)) if on => Some((p.clone(), *sum)),
            _ => None,
        };
        if want != self.screen_profile.in_use {
            trace(&format!("the video is corrected by {want:?}"));
            let keep = crate::settings::cache_dir().join("profiles");
            // (the same file with something else in it: let go first, or it
            // is not read again)
            if let (Some((a, _)), Some((b, _))) = (&want, &self.screen_profile.in_use)
                && a == b
            {
                self.engine.set_screen_profile(None, &keep);
            }
            self.engine.set_screen_profile(want.as_ref().map(|w| w.0.as_path()), &keep);
            self.screen_profile.in_use = want;
        }
    }
}

fn screen_of(ui: &PlayerWindow) -> Screen {
    use slint::ComponentHandle;
    use slint::winit_030::WinitWindowAccessor;
    use slint::winit_030::winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    ui.window()
        .with_winit_window(|w| {
            // (before its first picture a Wayland window is on none: the only
            // one, if there is only one)
            let here = w.current_monitor().or_else(|| {
                let mut all = w.available_monitors();
                all.next().filter(|_| all.next().is_none())
            });
            let index = here.as_ref().and_then(|h| w.available_monitors().position(|m| m == *h)).unwrap_or(0);
            let wayland = matches!(w.display_handle().map(|h| h.as_raw()), Ok(RawDisplayHandle::Wayland(_)));
            Screen { name: here.and_then(|m| m.name()), index, wayland }
        })
        .unwrap_or(Screen { name: None, index: 0, wayland: false })
}

/// A profile that describes a screen, and nothing else (a printer's, a
/// camera's, half a file).
fn for_a_screen(data: &[u8]) -> Result<(), String> {
    let at = |a: usize| data.get(a..a + 4);
    if data.len() < 132 || at(36) != Some(b"acsp") {
        return Err("it is not a colour profile".into());
    }
    let told = u32::from_be_bytes([data[0], data[1], data[2], data[3]]) as usize;
    if told > data.len() {
        return Err("its file is cut short".into());
    }
    if at(12) != Some(b"mntr") || at(16) != Some(b"RGB ") {
        return Err("it is not one for a screen".into());
    }
    Ok(())
}

fn sum(data: &[u8]) -> u64 {
    data.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ *b as u64).wrapping_mul(0x100_0000_01b3))
}

fn from_file(path: &Path, name: Option<String>) -> Found {
    let name = name.filter(|n| !n.trim().is_empty()).or_else(|| path.file_stem().map(|s| s.to_string_lossy().into_owned())).unwrap_or_default();
    match std::fs::read(path) {
        Ok(d) => match for_a_screen(&d) {
            Ok(()) => Found::Profile(path.to_path_buf(), name, sum(&d)),
            Err(why) => Found::Unusable(format!("{why} ({name})")),
        },
        Err(e) => Found::Unusable(format!("{e} ({name})")),
    }
}

/// None: nobody could say this time (what was known stays).
#[cfg(target_os = "linux")]
fn ask(s: &Screen) -> Option<Found> {
    let corrected = |by: &str| Some(Found::Corrected(by.into()));
    match desk() {
        Desk::Kde => return corrected(KDE_CORRECTS),
        Desk::Other => return corrected("the desktop looks after every window's colours itself"),
        Desk::Gnome if s.name.as_deref().is_some_and(gnome_converts) => return corrected("GNOME already converts every window's colours for this screen"),
        Desk::Gnome | Desk::Plain => {}
    }
    let colord = match s.name.as_deref().map(colord) {
        Some(Ok(Some(f))) => return Some(f),
        Some(Err(e)) => {
            trace(&format!("the screen's colour profile: colord gave no answer: {e}"));
            None
        }
        _ => Some(()),
    };
    if !s.wayland && let Some(d) = x11_property(s.index) {
        return Some(match for_a_screen(&d) {
            Err(why) => Found::Unusable(why),
            Ok(()) => keep(&d),
        });
    }
    colord.map(|()| Found::Nothing)
}

/// Who looks after the colours of a window that says nothing about them.
#[cfg(target_os = "linux")]
#[derive(Clone, Copy, Debug, PartialEq)]
enum Desk {
    /// X11, or a Wayland desktop without colour management.
    Plain,
    Kde,
    Gnome,
    Other,
}

/// By what the Wayland desktop offers, asked over a connection of our own (an
/// X11 window inside a Wayland desktop is corrected like any other).
#[cfg(target_os = "linux")]
fn desk() -> Desk {
    use wayland_client::globals::{GlobalListContents, registry_queue_init};
    use wayland_client::protocol::wl_registry::{self, WlRegistry};
    struct Nobody;
    impl wayland_client::Dispatch<WlRegistry, GlobalListContents> for Nobody {
        fn event(_: &mut Self, _: &WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &wayland_client::Connection, _: &wayland_client::QueueHandle<Self>) {}
    }
    // (a test plays another desktop)
    match std::env::var("AH_TEST_DESK").as_deref() {
        Ok("plain") => return Desk::Plain,
        Ok("gnome") => return Desk::Gnome,
        _ => {}
    }
    let Ok(conn) = wayland_client::Connection::connect_to_env() else {
        // (somebody hid the Wayland desktop from us: its name is all there is)
        let is = |k: &str, v: &str| std::env::var(k).is_ok_and(|x| x.to_ascii_uppercase().contains(v));
        return match is("XDG_SESSION_TYPE", "WAYLAND") {
            true if is("XDG_CURRENT_DESKTOP", "KDE") => Desk::Kde,
            true if is("XDG_CURRENT_DESKTOP", "GNOME") => Desk::Gnome,
            _ => Desk::Plain,
        };
    };
    let Ok((offers, _queue)) = registry_queue_init::<Nobody>(&conn) else { return Desk::Plain };
    offers.contents().with_list(|all| which(all.iter().map(|g| (g.interface.as_str(), g.version))))
}

#[cfg(target_os = "linux")]
fn which<'a>(offers: impl Iterator<Item = (&'a str, u32)>) -> Desk {
    let mut found = Desk::Plain;
    for (name, version) in offers {
        match name {
            // KDE's own list of screens, from the version that knows of
            // profiles on: Plasma 6.0 and 6.1 corrected already, before there
            // was a protocol to say so. 5.27 (version 2) did not. Newer ones
            // hand the list out through a registry.
            "kde_output_device_v2" if version >= 5 => return Desk::Kde,
            "kde_output_device_registry_v2" => return Desk::Kde,
            "gtk_shell1" => return Desk::Gnome,
            "wp_color_manager_v1" | "xx_color_manager_v4" => found = Desk::Other,
            _ => {}
        }
    }
    found
}

/// GNOME converts to that screen: it is in HDR, or in its own colours
/// ("color-mode" 1 and 2; 0, or not named, is plain sRGB).
#[cfg(target_os = "linux")]
fn gnome_converts(output: &str) -> bool {
    use std::collections::HashMap;
    use zbus::zvariant::OwnedValue;
    type Props = HashMap<String, OwnedValue>;
    type Id = (String, String, String, String);
    type Mode = (String, i32, i32, f64, f64, Vec<f64>, Props);
    type Placed = (i32, i32, f64, u32, bool, Vec<Id>, Props);
    const AT: &str = "org.gnome.Mutter.DisplayConfig";
    let state = || -> zbus::Result<(u32, Vec<(Id, Vec<Mode>, Props)>, Vec<Placed>, Props)> {
        let bus = zbus::blocking::connection::Builder::session()?.method_timeout(Duration::from_secs(4)).build()?;
        zbus::blocking::Proxy::new(&bus, AT, "/org/gnome/Mutter/DisplayConfig", AT)?.call("GetCurrentState", &())
    };
    match state() {
        Ok((_, screens, _, _)) => screens
            .iter()
            .find(|(id, _, _)| id.0 == output)
            .and_then(|(_, _, p)| p.get("color-mode"))
            .and_then(|m| u32::try_from(m).ok())
            .is_some_and(|m| m != 0),
        Err(e) => {
            trace(&format!("the screen's colour profile: GNOME gave no answer: {e}"));
            false
        }
    }
}

/// X11 hands over the profile itself; mpv wants a file.
#[cfg(target_os = "linux")]
fn keep(data: &[u8]) -> Found {
    let sum = sum(data);
    let dir = crate::settings::cache_dir().join("profiles");
    let file = dir.join(format!("screen-{sum:016x}.icc"));
    if !file.exists() {
        let half = file.with_extension("part");
        if let Err(e) = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&half, data)).and_then(|()| std::fs::rename(&half, &file)) {
            return Found::Unusable(e.to_string());
        }
    }
    Found::Profile(file, "a profile set for it".into(), sum)
}

/// colord's profile for the output of that name ("DP-1"). Nothing: no colord,
/// or it does not know the screen, or has nothing for it. An error: it did not
/// answer.
#[cfg(target_os = "linux")]
fn colord(output: &str) -> zbus::Result<Option<Found>> {
    use zbus::blocking::{Proxy, connection::Builder};
    use zbus::zvariant::OwnedObjectPath;
    const AT: &str = "org.freedesktop.ColorManager";
    let Ok(bus) = Builder::system().and_then(|b| b.method_timeout(Duration::from_secs(4)).build()) else { return Ok(None) };
    let manager = Proxy::new(&bus, AT, "/org/freedesktop/ColorManager", AT)?;
    let device: OwnedObjectPath = match manager.call("FindDeviceByProperty", &("XRANDR_name", output)) {
        Ok(d) => d,
        // (an answer: no colord here, or no such screen; but one that did not
        // come in time is none)
        Err(zbus::Error::MethodError(name, ..)) if !name.as_str().contains("NoReply") && !name.as_str().contains("Timeout") => return Ok(None),
        Err(e) => return Err(e),
    };
    let device = Proxy::new(&bus, AT, device, "org.freedesktop.ColorManager.Device")?;
    if device.get_property::<bool>("Enabled").is_ok_and(|on| !on) {
        return Ok(None);
    }
    // (the first is the one in use)
    let Some(first) = device.get_property::<Vec<OwnedObjectPath>>("Profiles")?.into_iter().next() else { return Ok(None) };
    let profile = Proxy::new(&bus, AT, first, "org.freedesktop.ColorManager.Profile")?;
    let file: String = profile.get_property("Filename")?;
    Ok((!file.is_empty()).then(|| from_file(Path::new(&file), profile.get_property("Title").ok())))
}

/// The profile somebody loaded for the X screen (`_ICC_PROFILE`, the second
/// monitor's in `_ICC_PROFILE_1`), over a connection of our own.
#[cfg(target_os = "linux")]
fn x11_property(index: usize) -> Option<Vec<u8>> {
    use x11_dl::xlib;
    let name = std::ffi::CString::new(if index == 0 { "_ICC_PROFILE".into() } else { format!("_ICC_PROFILE_{index}") }).ok()?;
    let x = xlib::Xlib::open().ok()?;
    unsafe {
        let dpy = (x.XOpenDisplay)(std::ptr::null());
        if dpy.is_null() {
            return None;
        }
        let mut out = None;
        // (only if anybody ever named it: asking must not make the name)
        let atom = (x.XInternAtom)(dpy, name.as_ptr(), xlib::True);
        if atom != 0 {
            let (mut kind, mut format, mut n, mut more, mut data) = (0, 0, 0, 0, std::ptr::null_mut());
            let got = (x.XGetWindowProperty)(dpy, (x.XDefaultRootWindow)(dpy), atom, 0, 16 << 20, xlib::False, xlib::AnyPropertyType as u64, &mut kind, &mut format, &mut n, &mut more, &mut data);
            if got == 0 && !data.is_null() {
                if format == 8 && n > 0 && more == 0 {
                    out = Some(std::slice::from_raw_parts(data, n as usize).to_vec());
                }
                (x.XFree)(data as *mut _);
            }
        }
        (x.XCloseDisplay)(dpy);
        out
    }
}

#[cfg(windows)]
fn ask(s: &Screen) -> Option<Found> {
    let wide = |t: &str| t.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let name = s.name.clone().unwrap_or_default();
    if windows::system_corrects(&name) {
        return Some(Found::Corrected("Windows corrects every window itself while HDR or its own colour management is on".into()));
    }
    let screen = (!name.is_empty()).then(|| wide(&name));
    let mut path = vec![0u16; 1024];
    let mut n = path.len() as u32;
    // Safety: a device context of our own for that monitor, let go at once.
    let got = unsafe {
        let dc = windows::CreateDCW(wide("DISPLAY").as_ptr(), screen.as_ref().map_or(std::ptr::null(), |v| v.as_ptr()), std::ptr::null(), std::ptr::null());
        if dc.is_null() {
            return Some(Found::Nothing);
        }
        let r = windows::GetICMProfileW(dc, &mut n, path.as_mut_ptr());
        windows::DeleteDC(dc);
        r
    };
    if got == 0 {
        return Some(Found::Nothing);
    }
    let end = path.iter().position(|c| *c == 0).unwrap_or(0);
    let file = PathBuf::from(String::from_utf16_lossy(&path[..end]));
    // (what Windows names when nobody chose any)
    if end == 0 || file.file_name().is_some_and(|f| f.eq_ignore_ascii_case("sRGB Color Space Profile.icm")) {
        return Some(Found::Nothing);
    }
    Some(from_file(&file, None))
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;

    #[link(name = "gdi32")]
    unsafe extern "system" {
        pub fn CreateDCW(driver: *const u16, device: *const u16, port: *const u16, mode: *const c_void) -> *mut c_void;
        pub fn DeleteDC(dc: *mut c_void) -> i32;
        pub fn GetICMProfileW(dc: *mut c_void, size: *mut u32, name: *mut u16) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn GetDisplayConfigBufferSizes(flags: u32, paths: *mut u32, modes: *mut u32) -> i32;
        fn QueryDisplayConfig(flags: u32, n: *mut u32, paths: *mut Path, m: *mut u32, modes: *mut [u64; 8], topology: *mut c_void) -> i32;
        fn DisplayConfigGetDeviceInfo(packet: *mut c_void) -> i32;
    }

    /// DISPLAYCONFIG_PATH_INFO (72 bytes): adapter and number of the source
    /// (the desktop's side) and of the target (the monitor's).
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct Path {
        source: [u32; 5],
        target: [u32; 12],
        flags: u32,
    }

    /// DISPLAYCONFIG_DEVICE_INFO_HEADER
    #[repr(C)]
    struct Header {
        kind: u32,
        size: u32,
        adapter: [u32; 2],
        id: u32,
    }

    #[repr(C)]
    struct SourceName {
        head: Header,
        name: [u16; 32],
    }

    #[repr(C)]
    struct AdvancedColour {
        head: Header,
        flags: u32,
        encoding: u32,
        bits: u32,
    }

    /// "Advanced colour" is on for that monitor: HDR, or automatic colour
    /// management. Windows then takes every ordinary window for sRGB and
    /// converts it.
    pub fn system_corrects(monitor: &str) -> bool {
        const ACTIVE: u32 = 2;
        const NAME: u32 = 1;
        const ADVANCED: u32 = 9;
        const ENABLED: u32 = 2;
        const ENFORCED: u32 = 4;
        let (mut n, mut m) = (0u32, 0u32);
        // Safety: sizes asked for first, then buffers of those sizes.
        unsafe {
            if GetDisplayConfigBufferSizes(ACTIVE, &mut n, &mut m) != 0 {
                return false;
            }
            let (mut paths, mut modes) = (vec![Path::default(); n as usize], vec![[0u64; 8]; m as usize]);
            if QueryDisplayConfig(ACTIVE, &mut n, paths.as_mut_ptr(), &mut m, modes.as_mut_ptr(), std::ptr::null_mut()) != 0 {
                return false;
            }
            paths.iter().take(n as usize).any(|p| {
                let mut s = SourceName {
                    head: Header { kind: NAME, size: size_of::<SourceName>() as u32, adapter: [p.source[0], p.source[1]], id: p.source[2] },
                    name: [0; 32],
                };
                if DisplayConfigGetDeviceInfo(&mut s as *mut _ as *mut c_void) != 0 {
                    return false;
                }
                let end = s.name.iter().position(|c| *c == 0).unwrap_or(32);
                if !monitor.is_empty() && String::from_utf16_lossy(&s.name[..end]) != monitor {
                    return false;
                }
                let mut c = AdvancedColour {
                    head: Header { kind: ADVANCED, size: size_of::<AdvancedColour>() as u32, adapter: [p.target[0], p.target[1]], id: p.target[2] },
                    flags: 0,
                    encoding: 0,
                    bits: 0,
                };
                DisplayConfigGetDeviceInfo(&mut c as *mut _ as *mut c_void) == 0 && c.flags & (ENABLED | ENFORCED) != 0
            })
        }
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn as_large_as_windows_wants_them() {
            assert_eq!((size_of::<super::Path>(), size_of::<super::SourceName>(), size_of::<super::AdvancedColour>()), (72, 84, 32));
        }
    }
}

#[cfg(not(any(target_os = "linux", windows)))]
fn ask(_: &Screen) -> Option<Found> {
    Some(Found::Corrected("the system corrects every window".into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile(class: &[u8; 4], space: &[u8; 4]) -> Vec<u8> {
        let mut d = vec![0u8; 200];
        d[0..4].copy_from_slice(&200u32.to_be_bytes());
        d[12..16].copy_from_slice(class);
        d[16..20].copy_from_slice(space);
        d[36..40].copy_from_slice(b"acsp");
        d
    }

    #[test]
    fn only_a_screens_profile_is_used() {
        assert!(for_a_screen(&profile(b"mntr", b"RGB ")).is_ok());
        assert!(for_a_screen(&profile(b"prtr", b"CMYK")).is_err());
        assert!(for_a_screen(&profile(b"mntr", b"GRAY")).is_err());
        assert!(for_a_screen(&profile(b"mntr", b"RGB ")[..150]).unwrap_err().contains("cut short"));
        assert!(for_a_screen(b"").is_err());
    }

    #[test]
    fn the_switch_says_what_it_does_here() {
        let mut p = ScreenProfile::default();
        p.found = Some(Found::Corrected(KDE_CORRECTS.into()));
        assert_eq!(p.hint(true), ("Not needed here: KDE already corrects every window for this screen's profile".into(), false));
        p.found = Some(Found::Nothing);
        assert!(p.hint(true).0.contains("no colour profile"));
        p.found = Some(Found::Profile("/x/DELL.icc".into(), "DELL".into(), 1));
        assert_eq!(p.hint(true).0, "In use: DELL");
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn which_desktop_corrects() {
        let w = |l: &[(&str, u32)]| which(l.iter().copied());
        assert_eq!(w(&[("wl_seat", 9)]), Desk::Plain);
        assert_eq!(w(&[("wp_color_manager_v1", 1), ("kde_output_device_v2", 20)]), Desk::Kde);
        assert_eq!(w(&[("kde_output_device_v2", 2)]), Desk::Plain);
        assert_eq!(w(&[("kde_output_device_registry_v2", 26), ("wp_color_manager_v1", 3)]), Desk::Kde);
        assert_eq!(w(&[("wp_color_manager_v1", 1), ("gtk_shell1", 6)]), Desk::Gnome);
        assert_eq!(w(&[("wp_color_manager_v1", 1)]), Desk::Other);
    }
}
