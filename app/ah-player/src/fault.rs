// SPDX-License-Identifier: GPL-3.0-or-later
//! When the player cannot start, or a fault of its own ends it: said in plain
//! words. Without this a double-click on Windows did nothing at all where the
//! graphics driver has no OpenGL (a new Windows, a virtual machine, remote
//! desktop). The details go into a file beside the saved places.

use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

/// The window has drawn: what fails from here on is not the start.
static UP: AtomicBool = AtomicBool::new(false);
/// A test runs the player: words on stderr, never a window.
static SCRIPTED: AtomicBool = AtomicBool::new(false);
/// One fault is one message: a second one on the way out (a destructor, a
/// call back into C) would hide the first.
static TOLD: AtomicBool = AtomicBool::new(false);
/// What the graphics driver said of itself, if it came that far.
static CARD: OnceLock<String> = OnceLock::new();

pub const FILE: &str = "last-fault.txt";

/// The oldest OpenGL the player draws with.
const LEAST: (u32, u32) = (3, 3);

/// "3.3.0 NVIDIA 390.157", "1.1.0", "OpenGL ES 3.2 Mesa" -> (3, 3), (1, 1), none (another language).
fn version(gl: &str) -> Option<(u32, u32)> {
    let mut n = gl.split([' ', '.']).map(|p| p.parse().ok());
    Some((n.next()??, n.next()??))
}

pub fn new_enough(gl: &str) -> bool {
    version(gl).is_some_and(|v| v >= LEAST)
}

pub fn card(gl: &str, renderer: &str) {
    let _ = CARD.set(format!("OpenGL {gl}, {renderer}"));
}

pub fn started() {
    UP.store(true, Ordering::Relaxed);
}

/// From here on a fault is told and kept.
pub fn watch(scripted: bool) {
    SCRIPTED.store(scripted, Ordering::Relaxed);
    let said = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |p| {
        said(p);
        let what = p.payload_as_str().unwrap_or("an unknown fault");
        let at = p.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
        let details = format!("{what}\nat {at}\n\n{}", std::backtrace::Backtrace::force_capture());
        // (a helper thread's fault ends that thread, not the player: kept,
        // not told)
        if std::thread::current().name() != Some("main") {
            if !TOLD.load(Ordering::Relaxed) {
                keep(&format!("in the thread {:?}: {details}", std::thread::current().name().unwrap_or("without a name")));
            }
            return;
        }
        if TOLD.swap(true, Ordering::Relaxed) {
            return;
        }
        if UP.load(Ordering::Relaxed) {
            let file = keep(&details);
            tell(&crashed(file.as_deref()), false);
        } else {
            no_start(&details);
        }
    }));
}

/// The window system ended the player's loop. `save` runs first when it was up
/// and playing: the display went away (the desktop crashed, the driver was
/// put in anew), and the place in the film stays.
pub fn loop_ended(details: &str, save: impl FnOnce()) -> ! {
    if !UP.load(Ordering::Relaxed) {
        no_start(details);
    }
    save();
    TOLD.store(true, Ordering::Relaxed);
    keep(details);
    tell(&format!("{} had to close: the screen or its graphics driver went away.", crate::brand::NAME_UI), false);
    crate::end(4)
}

/// It cannot start: says why and ends.
pub fn no_start(details: &str) -> ! {
    TOLD.store(true, Ordering::Relaxed);
    let file = keep(details);
    if about_graphics(details) {
        tell(&graphics(CARD.get().map(String::as_str), details), true);
    } else {
        tell(&not_started(details, file.as_deref()), true);
    }
    std::process::exit(3);
}

/// The window system and mpv have reasons of their own (no display, a missing
/// part): a graphics driver would not help there.
fn about_graphics(details: &str) -> bool {
    let first = details.lines().next().unwrap_or_default().to_lowercase();
    ["opengl", "femtovg", "glutin", "egl", "glx", "wgl"].iter().any(|w| first.contains(w))
}

fn not_started(details: &str, file: Option<&std::path::Path>) -> String {
    let where_ = file.map(|f| format!("\n\nMore about it is written down in\n{}", f.display())).unwrap_or_default();
    format!("{} can't start.\n\nThe reason: {}{where_}", crate::brand::NAME_UI, details.lines().next().unwrap_or("not known"))
}

fn graphics(card: Option<&str>, details: &str) -> String {
    let here = card.map_or_else(
        || format!("The system says: {}", details.lines().next().unwrap_or_default()),
        |c| format!("This computer offers: {c}"),
    );
    format!(
        "{} can't open its window: it needs a graphics driver with OpenGL {}.{} or newer.\n\n{here}\n\n\
         Installing the driver of your graphics card (NVIDIA, AMD or Intel) usually helps. A virtual machine or a remote desktop may have none.",
        crate::brand::NAME_UI,
        LEAST.0,
        LEAST.1
    )
}

fn crashed(file: Option<&std::path::Path>) -> String {
    let where_ = file.map(|f| format!("\n\nWhat happened is written down in\n{}", f.display())).unwrap_or_default();
    format!("{} had to close because of a fault of its own. We are sorry.{where_}", crate::brand::NAME_UI)
}

fn keep(details: &str) -> Option<PathBuf> {
    let dir = crate::settings::state_dir();
    std::fs::create_dir_all(&dir).ok()?;
    let file = dir.join(FILE);
    let card = CARD.get().map_or("not known", String::as_str);
    let text = format!("{} {} ({})\n{card}\n\n{details}\n", crate::brand::NAME_UI, env!("CARGO_PKG_VERSION"), std::env::consts::OS);
    std::fs::write(&file, text).ok()?;
    Some(file)
}

/// `wait`: nothing of the player is on screen yet. Otherwise the message comes
/// from a program of its own, and the player ends at once: no film playing on
/// behind the words, and no drawing from inside a fault.
fn tell(words: &str, wait: bool) {
    eprintln!("ah-player: {words}");
    if !SCRIPTED.load(Ordering::Relaxed) {
        show(words, wait);
    }
}

/// The uninstaller asks for this name: files
/// in use would stay behind.
#[cfg(windows)]
fn say_we_run() {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(rights: *const std::ffi::c_void, owned: i32, name: *const u16) -> *mut std::ffi::c_void;
    }
    let name: Vec<u16> = "AudiophileHeavenVideoPlayer".encode_utf16().chain([0]).collect();
    // (never closed: Windows does, at the end of the program)
    unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
}

/// The argument by which the player shows a message of the player that ended.
#[cfg(windows)]
const SAY: &str = "--say-fault";

/// First thing in `main`: is this start only there to show a message?
pub fn only_a_message() -> bool {
    #[cfg(windows)]
    {
        say_we_run();
        let mut a = std::env::args_os().skip(1);
        if a.next().is_some_and(|x| x == SAY) {
            message(&a.next().unwrap_or_default().to_string_lossy());
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn show(words: &str, wait: bool) {
    let another = || std::process::Command::new(std::env::current_exe()?).args([SAY, words]).spawn();
    if wait || another().is_err() {
        message(words);
    }
}

#[cfg(windows)]
fn message(words: &str) {
    #[link(name = "user32")]
    unsafe extern "system" {
        fn MessageBoxW(window: *mut std::ffi::c_void, text: *const u16, title: *const u16, kind: u32) -> i32;
    }
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (text, title) = (wide(words), wide(crate::brand::NAME_UI));
    // MB_ICONERROR | MB_SETFOREGROUND
    unsafe { MessageBoxW(std::ptr::null_mut(), text.as_ptr(), title.as_ptr(), 0x10 | 0x1_0000) };
}

/// Started from a menu nobody sees stderr: the desktop's own small dialog
/// program, if there is one.
#[cfg(not(windows))]
fn show(words: &str, wait: bool) {
    use std::io::IsTerminal;
    use std::process::{Command, Stdio};
    if std::io::stderr().is_terminal() {
        return;
    }
    for (program, args) in [("kdialog", vec!["--error", words]), ("zenity", vec!["--error", "--no-markup", "--text", words])] {
        let Ok(mut said) = Command::new(program).args(&args).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
            continue;
        };
        // (one that gives up at once has shown nothing: the next one)
        std::thread::sleep(std::time::Duration::from_millis(400));
        match said.try_wait() {
            Ok(Some(end)) if !end.success() => continue,
            _ if wait => drop(said.wait()),
            _ => {}
        }
        return;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_opengl_is_enough() {
        for (gl, ok) in [
            ("4.6.0 NVIDIA 620.85.02", true),
            ("3.3 (Core Profile) Mesa 26.1", true),
            ("3.3.0", true),
            ("3.2.0", false),
            ("2.1 Mesa 25", false),
            ("1.1.0", false),
            ("OpenGL ES 3.2 Mesa", false),
            ("", false),
        ] {
            assert_eq!(new_enough(gl), ok, "{gl}");
        }
    }

    #[test]
    fn only_graphics_faults_ask_for_a_driver() {
        for (first, driver) in [
            ("The FemtoVG renderer requires an OpenGL 2.0 driver", true),
            ("Cannot create OpenGL context: 1", true),
            ("the graphics driver's OpenGL is too old", true),
            ("Error initializing winit event loop: neither WAYLAND_DISPLAY nor WAYLAND_SOCKET nor DISPLAY is set.", false),
            ("mpv: could not be made", false),
        ] {
            assert_eq!(about_graphics(&format!("{first}\nat opengl.rs:1")), driver, "{first}");
        }
        assert!(not_started("no display\nat x", None).contains("The reason: no display"));
    }

    #[test]
    fn the_words_name_what_is_there_or_what_was_said() {
        let w = graphics(Some("OpenGL 1.1.0, GDI Generic"), "x");
        assert!(w.contains("OpenGL 3.3") && w.contains("GDI Generic"));
        assert!(graphics(None, "Cannot create OpenGL context: 1\nat a.rs").contains("The system says: Cannot create OpenGL context: 1\n"));
    }
}
