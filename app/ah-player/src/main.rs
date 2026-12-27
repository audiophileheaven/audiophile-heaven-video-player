// SPDX-License-Identifier: GPL-3.0-or-later
//! Audiophile Heaven Video Player, for the desktop.
//!
//! Slint draws the controls; our GL compositor draws the video and the
//! frosted glass underneath (compositor.rs); libmpv decodes and renders
//! behind the VideoEngine interface (crates/ah-video).
// serde_json's json! macro for the motion report has many fields
#![recursion_limit = "256"]
// (no console window beside the player on Windows)
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

/// As the usual one, but a terminal that has gone (`ah-player | head`) is no
/// reason to fall over: the usual one panics there.
macro_rules! eprintln {
    ($($words:tt)*) => {{
        use std::io::Write as _;
        let _ = writeln!(std::io::stderr(), $($words)*);
    }};
}

mod app;
mod brand;
mod chapters;
mod clarity;
mod comb;
mod compositor;
mod delay;
#[cfg(target_os = "linux")]
mod dnd;
mod durations;
mod fault;
mod find;
mod gpuload;
mod helpers;
mod hwdec;
mod inhibit;
mod keep;
mod labels;
mod input;
mod instance;
mod news;
mod part;
mod pictures;
mod news_view;
mod playlist;
mod portal;
mod receiver;
mod prefetch;
mod mpris;
mod raise;
mod screen_profile;
mod recent;
mod settings;
mod slowcard;
mod settings_ui;
mod sublang;
mod subs;
mod stall;
mod switchprobe;
mod testscript;
mod thumbs;
mod trace;
mod vis;
mod vis_ui;
mod wave;

use std::cell::RefCell;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ah_motion::omega;
use ah_video::mpv::BlendEngine;
use ah_video::{NativeDisplay, RenderTarget, VideoEngine};
use app::*;
use compositor::{Compositor, GlassRect};
use settings::{ClarityPreset, Settings, Store};
use slint::winit_030::{WinitWindowAccessor, winit};
use slint::{ComponentHandle, ModelRc};
use trace::trace;

slint::include_modules!();

pub const APP_ID: &str = brand::APP_ID;

fn parse_args() -> (Options, Option<PathBuf>, Option<PathBuf>) {
    let mut o = Options::default();
    let (mut input_log, mut frame_log) = (None, None);
    let state = settings::state_dir();
    // (a file's name need not be readable text)
    let mut it = std::env::args_os().skip(1);
    while let Some(raw) = it.next() {
        let Some(arg) = raw.to_str().map(str::to_string) else {
            o.files.push(raw.into());
            continue;
        };
        let mut it = it.by_ref().map(|a| a.to_string_lossy().into_owned());
        let mut val = || it.next().unwrap_or_else(|| panic!("{arg} needs a value"));
        match arg.as_str() {
            "--clarity" => {
                o.clarity = Some(match val().as_str() {
                    "off" | "none" => ClarityPreset::Off,
                    "live" | "live-action" | "artcnn" => ClarityPreset::LiveAction,
                    "classic" | "fsrcnnx" => ClarityPreset::LiveClassic,
                    _ => ClarityPreset::Natural,
                })
            }
            "--shot" => {
                let v = val();
                let (t, p) = v.split_once(':').expect("--shot seconds:path");
                o.shots.push((t.parse().expect("shot time"), p.into()));
            }
            "--quit-after" => o.quit_after = Some(val().parse().expect("seconds")),
            "--test-script" => o.test_script = Some(val().into()),
            "--metrics" => o.metrics = Some(val().into()),
            "--motion-log" => o.motion_log = Some(val().into()),
            "--trace-input" => input_log = Some(state.join("input-trace.log")),
            "--frame-log" => frame_log = Some(state.join("frames.csv")),
            "--script" | "--mark-script" => o.scripts.push(val().into()),
            "--show-controls" => o.show_controls = true,
            "--no-prefetch" => o.no_prefetch = true,
            "--bench-ui" => o.bench_ui = true,
            "--listen" => o.listen = true,
            "--mpv" => {
                let v = val();
                let (k, x) = v.split_once('=').expect("--mpv key=value");
                o.mpv.push((k.into(), x.into()));
            }
            "--comb-lines" => {
                comb::say(&it.collect::<Vec<_>>());
                std::process::exit(0);
            }
            "--version" => {
                println!("{} {}", brand::NAME_UI, env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            "--help" | "-h" => {
                println!(
                    "usage: ah-player [options] [files or folders]\n\
                     a folder plays as a playlist; a file plays with its folder as the playlist.\n\
                     options: --clarity off|natural|live|classic  --mpv key=value  --show-controls\n\
                     diagnostics: --trace-input (input log)  --frame-log (per-frame timings), both in\n\
                     \x20 ~/.local/state/audiophile-heaven-video-player/\n\
                     \x20 --comb-lines FILE... (are they interlaced, and how: says it and ends)\n\
                     test options: --shot SECONDS:PNG --quit-after S --test-script FILE --metrics JSON\n\
                     \x20 --listen (a scripted run takes later starts' files, as one window does)"
                );
                std::process::exit(0);
            }
            _ if arg.starts_with("--") => {
                eprintln!("ah-player: unknown option {arg} (see --help)");
                std::process::exit(2);
            }
            // "open with" passes file:// URIs or plain paths
            _ => o.files.push(portal::uri_to_path(&arg).unwrap_or_else(|| PathBuf::from(&arg))),
        }
    }
    o.files = o.files.into_iter().map(whole).collect();
    (o, input_log, frame_log)
}

/// A file named from the folder the player was started in, or by way of "..",
/// as mpv will name it: what mpv tells of a file is known by its path (its
/// title and cover for the desktop's media display).
fn whole(p: PathBuf) -> PathBuf {
    let up = p.components().any(|c| c == std::path::Component::ParentDir);
    if !p.exists() || (p.is_absolute() && !up) {
        return p;
    }
    if up { std::fs::canonicalize(&p) } else { std::path::absolute(&p) }.unwrap_or(p)
}

/// The bundled fonts (packaged under share/, in the repo under ui/fonts).
fn fonts_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("AH_FONT_DIR").map(PathBuf::from) {
        return Some(d);
    }
    // (a build in its own tree uses the tree's, whatever is installed)
    let exe = std::env::current_exe().ok()?;
    let tree = exe.ancestors().skip(1).map(|d| d.join("app/ah-player/ui/fonts"));
    let installed = ah_platform::dirs::installed(brand::SLUG).into_iter().map(|d| d.join("fonts"));
    tree.chain(installed).find(|d| d.join("Manrope-wght.ttf").exists())
}

fn engine_options(s: &Settings) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = vec![
        ("hwdec".into(), hwdec::mpv_value(&s.hwdec, false)),
        ("sub-auto".into(), if s.auto_load_subs { "fuzzy" } else { "no" }.into()),
        // subtitles next to the video and in the usual subfolders
        ("sub-file-paths".into(), "subs:Subs:subtitles:Subtitles:sub:Sub".into()),
        // the house style for plain-text subtitles (srt, vtt); ass keeps its own
        ("sub-font".into(), "Manrope".into()),
        ("sub-bold".into(), "yes".into()),
        ("sub-font-size".into(), "44".into()),
        ("sub-color".into(), "#F2F3F5".into()),
        ("sub-margin-y".into(), "38".into()),
        ("sub-scale".into(), format!("{:.3}", s.sub_scale)),
    ];
    // the look picked in the Subtitles panel (subs.rs)
    v.extend(subs::style_options(&s.sub_style).into_iter().map(|(k, x)| (k.to_string(), x.to_string())));
    v.extend::<Vec<(String, String)>>(vec![
        ("panscan".into(), if s.fill_window { "1.0" } else { "0.0" }.into()),
        ("volume-max".into(), format!("{}", s.volume_cap())),
        ("screenshot-format".into(), s.screenshot_format.clone()),
        ("screenshot-template".into(), s.screenshot_template.clone()),
        ("osd-level".into(), "0".into()),
        // natural = EWA Lanczos sharp (+ deband, set per preset by clarity.rs)
        ("scale".into(), "ewa_lanczossharp".into()),
    ]);
    // our fonts for libass (Manrope for plain-text subtitles)
    if let Some(d) = fonts_dir() {
        v.push(("sub-fonts-dir".into(), d.to_string_lossy().into()));
    }
    // the audio path itself (precision chain or bit-perfect) is set once
    // the app exists: App::set_audio_path_from_settings
    v.push(("volume".into(), "100".into()));
    // (float output comes from the precision chain's last filter; mpv's
    // audio-format option is never set, since it cannot be cleared again)
    if s.bit_perfect {
        v.push(("audio-exclusive".into(), "yes".into()));
    }
    if !s.audio_lang.trim().is_empty() {
        v.push(("alang".into(), s.audio_lang.trim().into()));
    }
    v
}

fn native_display(ui: &PlayerWindow) -> NativeDisplay {
    use winit::raw_window_handle::{HasDisplayHandle, RawDisplayHandle};
    ui.window()
        .with_winit_window(|w| match w.display_handle().map(|h| h.as_raw()) {
            Ok(RawDisplayHandle::Wayland(h)) => NativeDisplay::Wayland(h.display.as_ptr()),
            Ok(RawDisplayHandle::Xlib(h)) => {
                h.display.map(|d| NativeDisplay::X11(d.as_ptr())).unwrap_or(NativeDisplay::None)
            }
            _ => NativeDisplay::None,
        })
        .unwrap_or(NativeDisplay::None)
}

/// Rc is not Send; these values are only ever used on the UI thread
/// (portal.rs posts its callbacks through slint::invoke_from_event_loop).
struct SendCell<T>(T);
unsafe impl<T> Send for SendCell<T> {}
unsafe impl<T> Sync for SendCell<T> {}

pub fn run_action(app: &Rc<RefCell<App>>, ui: &PlayerWindow, act: Action) {
    match act {
        Action::None => {}
        Action::OpenDialog => {
            let start = app.borrow().current.as_ref().and_then(|p| p.parent().map(Path::to_path_buf));
            let weak = ui.as_weak();
            let app2 = SendCell(app.clone());
            trace("open dialog");
            portal::open_dialog(start, move |paths| {
                let app2 = app2;
                if let Some(ui) = weak.upgrade() {
                    app2.0.borrow_mut().open_paths(&ui, paths);
                }
            });
        }
        Action::Paste => {
            let paths = portal::paste_paths();
            let mut a = app.borrow_mut();
            if paths.is_empty() {
                a.show_toast(ui, "nothing to open on the clipboard".into());
            } else {
                a.open_paths(ui, paths);
            }
        }
        Action::Settings => settings_ui::open_settings(app, ui),
        Action::Quit => {
            let _ = slint::quit_event_loop();
        }
        Action::AddSubtitle => {
            let start = app.borrow().current.as_ref().and_then(|p| p.parent().map(Path::to_path_buf));
            let weak = ui.as_weak();
            let app2 = SendCell(app.clone());
            portal::open_subtitle_dialog(start, move |paths| {
                let app2 = app2;
                let Some(ui) = weak.upgrade() else { return };
                let mut a = app2.0.borrow_mut();
                for p in paths {
                    a.add_subtitle(&ui, &p);
                }
            });
        }
    }
}

fn write_png(path: &Path, w: u32, h: u32, rgba: &[u8]) {
    let Ok(file) = std::fs::File::create(path) else { return };
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    if let Ok(mut wr) = enc.write_header() {
        let _ = wr.write_image_data(rgba);
    }
}

/// Subtitles in the house font, Japanese in a Japanese font (libass could not
/// pick a weight in the variable Manrope and fell back to the system's Noto
/// Sans; Japanese came from a Chinese font, WenQuanYi). A static Manrope Bold
/// beside the variable one; and for glyphs Manrope has not, fontconfig's next
/// choices after it: Noto Sans CJK JP, then Noto Sans. Everything else in the
/// system's own configuration is kept.
#[cfg(target_os = "linux")]
fn subtitle_fonts() {
    let dir = settings::cache_dir().join("fontconfig");
    let file = dir.join("fonts.conf");
    // the configuration fontconfig would read: FONTCONFIG_FILE, else
    // fonts.conf in FONTCONFIG_PATH's first folder, else the system's (a
    // player started by this one inherits our file: never include itself)
    let base = std::env::var_os("FONTCONFIG_FILE")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("FONTCONFIG_PATH").and_then(|p| std::env::split_paths(&p).next()).map(|d| d.join("fonts.conf")))
        .filter(|b| *b != file)
        .unwrap_or_else(|| PathBuf::from("/etc/fonts/fonts.conf"));
    // (a path XML cannot carry as it is: the system's own setup only)
    let Some(base) = base.to_str().map(|b| b.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")) else { return };
    let text = format!(
        "<?xml version=\"1.0\"?>\n<!DOCTYPE fontconfig SYSTEM \"urn:fontconfig:fonts.dtd\">\n<fontconfig>\n  \
         <include ignore_missing=\"yes\">{}</include>\n  <match target=\"pattern\">\n    \
         <test name=\"family\"><string>Manrope</string></test>\n    \
         <edit name=\"family\" mode=\"append\" binding=\"strong\"><string>Noto Sans CJK JP</string><string>Noto Sans</string></edit>\n  \
         </match>\n</fontconfig>\n",
        base
    );
    // written once (and again only when it changes), whole: a running player
    // may read it at any time
    let same = std::fs::read_to_string(&file).is_ok_and(|t| t == text);
    let ready = same || (std::fs::create_dir_all(&dir).is_ok() && ah_platform::files::replace(&file, text.as_bytes()).is_ok());
    if ready {
        // (ours alone: a browser started by a link gets what was set before)
        ah_platform::process::for_other_programs("FONTCONFIG_FILE", std::env::var_os("FONTCONFIG_FILE").filter(|f| *f != *file));
        // (before any thread: fontconfig is first read by libass, later)
        unsafe { std::env::set_var("FONTCONFIG_FILE", &file) };
    }
}

fn main() {
    if fault::only_a_message() {
        return;
    }
    let (opts, input_log, frame_log) = parse_args();
    #[cfg(target_os = "linux")]
    subtitle_fonts();
    trace::init(input_log, frame_log);
    settings::migrate_dirs();
    let settings = Settings::load();
    let store = Store::load();
    // one window: hand the files to the running player and leave (never in
    // scripted tests, which run their own player)
    let scripted = opts.test_script.is_some() || opts.quit_after.is_some() || opts.bench_ui;
    fault::watch(scripted);
    // a scripted test never opens a browser (it would open on the desktop
    // around the headless session): links go to the trace instead
    news::set_dry_run(scripted);
    portal::set_scripted(scripted);
    let one_window = settings.single_instance && (opts.test_script.is_none() || opts.listen);
    let place = match one_window.then(|| instance::start(&opts.files, !scripted && !opts.files.is_empty())) {
        Some(instance::Start::HandedOver) => return,
        Some(instance::Start::Go(place)) => place,
        None => None,
    };

    // Desktop OpenGL 4.3+ (compute shaders for ArtCNN); the app id
    // ties the window to the .desktop file (icon and name in KDE).
    let backend = slint::BackendSelector::new().backend_name("winit".into()).renderer_name("femtovg".into()).require_opengl_with_version(4, 6);
    #[cfg(target_os = "linux")]
    let backend = {
        backend.with_winit_window_attributes_hook(|attrs| {
            use winit::platform::wayland::WindowAttributesExtWayland;
            use winit::platform::x11::WindowAttributesExtX11;
            let attrs = WindowAttributesExtWayland::with_name(attrs, APP_ID, brand::SLUG);
            WindowAttributesExtX11::with_name(attrs, APP_ID, brand::SLUG)
        })
    };
    if let Err(e) = backend.select() {
        fault::no_start(&e.to_string());
    }

    // logging out, or told to end: as closing the window does
    let _ = ah_platform::session::on_end(|| {
        let _ = slint::invoke_from_event_loop(|| {
            let _ = slint::quit_event_loop();
        });
    });

    let mut eopts = engine_options(&settings);
    eopts.extend(opts.mpv.iter().cloned());
    let refs: Vec<(&str, &str)> = eopts.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut engine = BlendEngine::new(&refs).expect("mpv");
    engine.set_shader_cache(settings::cache_dir().join("shaders"));
    if switchprobe::verbose() {
        engine.set_log_level("v");
    }

    let ui = PlayerWindow::new().expect("ui");
    ui.global::<Tok>().set_app_name(brand::NAME_UI.into());
    ui.set_engine_name(brand::ENGINE_NAME.into());
    if settings.remember_size {
        ui.window().set_size(slint::LogicalSize::new(settings.width.max(480.0), settings.height.max(300.0)));
        // ignored on Wayland, where the compositor places windows
        if let Some((x, y)) = settings.position_x11 {
            ui.window().set_position(slint::PhysicalPosition::new(x, y));
        }
    }
    ui.set_on_top(settings.always_on_top);
    ui.set_volume_locked(settings.bit_perfect);
    ui.set_list_pictures(settings.list_pictures);
    let times = settings.motion_times();
    ui.global::<Tok>().set_hover_in((times.light * 1000.0) as i64);
    ui.global::<Tok>().set_hover_out((times.back * 1000.0) as i64);
    let app = Rc::new(RefCell::new(App::new(engine, settings, store, opts)));
    {
        let mut a = app.borrow_mut();
        ui.set_buttons(ModelRc::from(a.buttons.clone()));
        a.recent_at_start(&ui);
        // the start card is laid out before its first frame
        a.news_init(&ui);
        a.set_audio_path_from_settings(&ui);
        let secs = a.settings.blend_change;
        a.engine.set_blend(secs);
        ui.set_clarity_items(ModelRc::new(slint::VecModel::from(
            ClarityPreset::ALL
                .iter()
                .map(|p| ClarityItem { name: clarity::name(*p).into(), hint: clarity::hint(*p).into(), algo: clarity::algo(*p).into() })
                .collect::<Vec<_>>(),
        )));
    }

    // ---- engine wakeups (main video and thumbnails) -> UI thread ----
    let pending = Arc::new(AtomicBool::new(false));
    let wake: ah_video::Wakeup = {
        let weak = ui.as_weak();
        let p2 = pending.clone();
        Arc::new(move || {
            if !p2.swap(true, Ordering::AcqRel) {
                let p3 = p2.clone();
                let _ = weak.upgrade_in_event_loop(move |ui| {
                    p3.store(false, Ordering::Release);
                    ui.invoke_engine_wake();
                });
            }
        })
    };
    app.borrow_mut().engine.set_wakeup(wake.clone());
    app.borrow_mut().comb.set_wakeup(wake.clone());
    {
        let app2 = app.clone();
        let weak = ui.as_weak();
        ui.on_engine_wake(move || {
            let Some(ui) = weak.upgrade() else { return };
            app2.borrow_mut().comb_tick();
            app2.borrow_mut().handle_events(&ui);
            ui.window().request_redraw();
        });
    }

    input::wire_ui(&app, &ui);
    input::wire_winit(&app, &ui);
    wire_rendering(&app, &ui, wake.clone());

    // ---- closing the player window ends the player ---- Slint's default
    // hides a closed window and ends the event loop only when no window is
    // left: with Settings open, closing the player hid it (on Wayland:
    // destroyed it and freed mpv's render context) while mpv played on and the
    // process lived. Closing it is quitting, whichever window has the focus:
    // the event loop ends and leave() runs (position saved, the motion
    // engine's teardown left to the exit, _exit), which takes the Settings
    // window with it.
    ui.window().on_close_requested(|| {
        trace("player window: close requested, quitting");
        let _ = slint::quit_event_loop();
        slint::CloseRequestResponse::KeepWindowShown
    });

    // ---- one window: later starts send their files here ----
    if one_window {
        let weak = SendCell(ui.as_weak());
        let app2 = SendCell(app.clone());
        let open = std::sync::Arc::new(SendCell(move |h: ah_platform::instance::Handover| {
            let Some(ui) = weak.0.upgrade() else { return };
            trace::trace(&format!(
                "instance: {} file(s) from another start{}{}",
                h.files.len(),
                h.activation.token.as_ref().map(|t| format!(", activation token ({} chars)", t.len())).unwrap_or_default(),
                h.activation.startup_id.as_ref().map(|t| format!(", startup id {t}")).unwrap_or_default(),
            ));
            let mut a = app2.0.borrow_mut();
            a.open_paths(&ui, h.files);
            // to the front with the launcher's permission (raise.rs)
            if a.settings.raise_on_open {
                raise::bring_to_front(&mut a, &ui, &h.activation);
            } else {
                trace("instance: bring to the front is off");
            }
        }));
        instance::listen(place, move |h| (open.0)(h));
    }

    // ---- follow the system light/dark setting ----
    {
        let weak = SendCell(ui.as_weak());
        let app2 = SendCell(app.clone());
        let apply = Arc::new(SendCell(move |dark: Option<bool>| {
            // runs on the UI thread (portal.rs posts it through the event loop)
            if let Some(ui) = weak.0.upgrade() {
                let mut a = app2.0.borrow_mut();
                a.system_dark = dark;
                a.apply_theme();
                ui.window().request_redraw();
            }
        }));
        portal::watch_color_scheme(move |d| (apply.0)(d));
    }

    // ---- MPRIS: Plasma's media controls, the media keys, KDE Connect ----
    app.borrow_mut().mpris = mpris::Mpris::start();
    // the desktop's default output, known before the first file (delay.rs)
    app.borrow_mut().ask_default_output();

    // ---- housekeeping: zones, clicks, toasts, thumbnails, drops, saves, tests ----
    let house = slint::Timer::default();
    let script = app.borrow().opts.test_script.clone().map(|p| testscript::load(&p)).unwrap_or_default();
    let script = Rc::new(RefCell::new(script));
    {
        let app = app.clone();
        let weak = ui.as_weak();
        let mut last_text = Instant::now();
        house.start(slint::TimerMode::Repeated, Duration::from_millis(10), move || {
            let Some(ui) = weak.upgrade() else { return };
            stall::step(stall::Step::Housekeeping);
            let mut actions: Vec<Action> = Vec::new();
            housekeeping(&mut app.borrow_mut(), &ui, &mut last_text, &mut actions);
            actions.extend(testscript::due(&mut script.borrow_mut(), &app, &ui));
            for act in actions {
                run_action(&app, &ui, act);
            }
            stall::step(stall::Step::Slint);
        });
    }

    {
        let app = app.clone();
        i_slint_renderer_femtovg::full::set_make_room(move |step| make_room(&app, step));
    }
    if let Err(e) = ui.show() {
        fault::no_start(&e.to_string());
    }
    // a stuck window says where (stall.rs)
    stall::start();
    app.borrow_mut().t_loop = Instant::now();
    // (the window is made in there: no usable OpenGL ends it here, and so does
    // a display that goes away while a film plays)
    if let Err(e) = slint::run_event_loop() {
        fault::loop_ended(&e.to_string(), || leave(&app, &ui));
    }
    leave(&app, &ui);
    end(0);
}

fn housekeeping(a: &mut App, ui: &PlayerWindow, last_text: &mut Instant, actions: &mut Vec<Action>) {
    a.pump_prefetch();
    if a.titled_at.is_none() {
        a.titled_at = app::title_bar(ui.window(), true).then(Instant::now);
    } else if a.titled_at.is_some_and(|t| t.elapsed() > Duration::from_secs(1)) {
        a.titled_at = Some(Instant::now());
        app::title_bar_again(ui.window(), true);
        if let Some(w) = a.settings_win.as_ref() {
            app::title_bar_again(w.window(), a.is_dark());
        }
    }
    // (a hidden window draws nothing: the change happens here then)
    a.engine.set_others_draw(a.settings_win.as_ref().is_some_and(|w| w.window().is_visible()));
    if a.engine.step() {
        a.handle_events(ui);
    }
    if a.engine.letting_go() {
        ui.window().request_redraw();
    }
    a.blend_at_the_end(ui);
    lost_frame(a, ui);
    // the news thread's answers, its daily check, the announcement card
    a.news_pump(ui);
    if let Some(t) = a.pending_toast.take() {
        a.show_toast(ui, t);
    }
    let idle = a.settings.idle_seconds;
    // every overlay's reason from the pointer's real position, each tick
    a.hover_tick(ui);
    let over = a.over_controls();
    // the bar, the title, the card and the ghost playlist, each on its own
    // clock;
    // pinned controls never hide
    a.zones(ui, false);
    // the cursor leaves when the pointer rests
    if a.settings.hide_cursor
        && !a.cursor_hidden
        && !over
        && a.current.is_some()
        && a.last_move.elapsed().as_secs_f32() > idle
    {
        a.cursor_hidden = true;
    }
    if a.toast.target() > 0.5 && Instant::now() > a.toast_until {
        a.toast.fall_to(0.0, FALL_S);
    }
    // a single click on the video pauses once no second click came
    a.click_pause_due();
    // mouse back / forward buttons
    for forward in std::mem::take(&mut a.pending_nav) {
        a.next(ui, forward);
    }
    // the desktop's media controls and media keys (MPRIS)
    a.mpris_tick(ui);
    // which recent files are still there: the disk has answered
    a.recent_tick(ui);
    // a clip or a series of screenshots is done (keep.rs)
    a.keep_tick(ui);
    a.find_tick(ui);
    // the languages the user reads (sublang.rs)
    a.sub_language_tick();
    // a song's seek line (wave.rs)
    a.wave_tick(ui);
    a.receiver_tick(ui);
    a.fit_the_screen(ui);
    // the subtitles' place: in a film's black bar, above the control bar
    a.subs_place(ui);
    // the output the sound goes to: its own delay (delay.rs)
    a.delay_tick();
    a.comb_tick();
    // the screen and the computer awake while it plays (inhibit.rs)
    a.inhibit_tick();
    // thumbnails after the delay, only while hovering the seek bar, never
    // under a menu or a panel (open or fading); a hover that met one waits
    // for a fresh hover, so nothing pops up under a closing menu
    if !a.seek_hovered {
        a.thumb_blocked = false;
    } else if a.thumb_covered() && !a.thumb_blocked {
        a.thumb_blocked = true;
        trace("seek thumbnail held: a menu or a panel is open");
    }
    let delay = a.settings.thumb_delay_ms as u128;
    let show_thumb = a.settings.thumbs && a.seek_hovered && !a.thumb_blocked && a.seek_hover_since.elapsed().as_millis() >= delay;
    if show_thumb {
        let t = a.seek_pos.target() as f64 * a.engine.state().duration;
        if let Some(th) = a.thumbs.as_mut() {
            th.want(t);
        }
        if a.thumb_show.target() < 1.0 && a.thumbs.as_ref().map(|t| t.shown.is_some()).unwrap_or(false) {
            a.thumb_show.spring_to(1.0, omega::HOVER);
        }
    } else if a.thumb_show.target() > 0.5 {
        a.thumb_show.fall_to(0.0, 0.18);
    }
    if !a.occluded && (a.animating() || (a.seek_hovered && a.settings.thumbs)) {
        ui.window().request_redraw();
    }
    // a paused resize's still: a paused picture asks for no refresh, so the
    // seek once the size settled, the refresh that draws the landed still and
    // the wait's end each ask for one, and so does a frame step that waited
    // for an arrow's seek to land (it stood there until the mouse moved)
    // (only while the ring draws: nothing else would ever answer them)
    let settled = a.live_still_at.is_some_and(|t| t.elapsed() >= STILL_SETTLE) || a.step_when_settled != 0;
    if a.live_on
        && (a.live_still_due || (settled && !a.landing_unsettled()) || a.live_still_wait.is_some_and(|t| t.elapsed() > STILL_WAIT_MAX))
    {
        ui.window().request_redraw();
    }
    // a playing video with no frame for 2 s: say so, and ask winit itself
    // for a redraw (stall.rs)
    let drawing = a.current.is_some()
        && !a.occluded
        && a.first_frame.is_some()
        && !a.engine.state().paused
        && a.engine.state().video.width > 0;
    let settings_open = a.settings_win.as_ref().is_some_and(|w| w.window().is_visible());
    if stall::player_frames(&mut a.stall_check, drawing, a.last_frame_end, settings_open) {
        ui.window().with_winit_window(|w| w.request_redraw());
    }
    a.pump_drag();
    if a.drag_release_at.is_some_and(|t| t.elapsed() > Duration::from_millis(80)) {
        a.end_drag("the button came up where the bar did not see it");
    }
    // the activation global's registry (raise.rs)
    #[cfg(target_os = "linux")]
    if let Some(r) = a.raise_wl.as_mut() {
        r.poll();
    }
    // drops: X11 (winit) and Wayland (our data device)
    #[cfg(target_os = "linux")]
    if let Some(d) = a.drops.as_mut() {
        let paths = d.poll();
        if !paths.is_empty() {
            a.pending_drops.extend(paths);
            a.last_drop = Instant::now() - Duration::from_millis(100);
        }
    }
    if !a.pending_drops.is_empty() && a.last_drop.elapsed().as_millis() > 60 {
        let drops = std::mem::take(&mut a.pending_drops);
        // subtitle files dropped onto a playing video are added to it
        let (subs, rest): (Vec<PathBuf>, Vec<PathBuf>) = drops.into_iter().partition(|p| playlist::is_subtitle(p));
        if a.current.is_some() {
            for p in &subs {
                a.add_subtitle(ui, p);
            }
        }
        if !rest.is_empty() {
            a.open_paths(ui, rest);
        }
    }
    if last_text.elapsed() > Duration::from_millis(500) {
        *last_text = Instant::now();
        a.refresh_text(ui);
        a.screen_profile_tick(ui);
        trace::flush();
    } else if a.screen_profile.unasked() {
        // (at the start: the answer is there before the first picture)
        a.screen_profile_tick(ui);
    }
    if a.last_pos_save.elapsed() > Duration::from_secs(5) {
        a.last_pos_save = Instant::now();
        a.save_position();
    }
    if a.last_store.elapsed() > Duration::from_secs(15) {
        a.last_store = Instant::now();
        a.store.save_if_dirty();
        a.comb.save();
    }
    if let (Some(q), Some(t0)) = (a.opts.quit_after, a.first_frame) {
        if t0.elapsed().as_secs_f64() >= q {
            actions.push(Action::Quit);
        }
    }
}

/// Why the motion engine is off then (until there is room again).
const NO_ROOM: &str = "the video memory is full";

/// The screen's buffers do not fit into the video memory: let go of ours,
/// the most dispensable first (the GL context is current). False: there is
/// no more to let go of, the frame is lost, and the next ones try again.
fn make_room(app: &Rc<RefCell<App>>, step: u32) -> bool {
    let Ok(mut a) = app.try_borrow_mut() else { return false };
    let a = &mut *a;
    if a.short_at.is_none() {
        a.shortages += 1;
    }
    a.short_at = Some(Instant::now());
    if !stall::player_presents() {
        // Settings' frame, with Settings' GL context: ours is let go of at
        // the player's next frame
        trace("the video memory is full: Settings' frame is lost");
        a.room_wanted = true;
        return false;
    }
    let_go(a, step)
}

fn let_go(a: &mut App, step: u32) -> bool {
    trace(&format!("the video memory is full: making room ({step})"));
    match step {
        0 => {
            a.engine.drop_second();
            a.engine.set_room(false);
            if let Some(mut t) = a.thumbs.take() {
                t.detach();
            }
            // the visualizer: its targets go (made again at the next
            // picture), and no multisampling until there is room again
            if let (Some(v), Some(c)) = (a.vis.as_mut(), a.comp.as_ref()) {
                unsafe { v.let_go(&c.gl) };
            }
            true
        }
        1 => {
            // the motion engine's ring: the plain path from here on
            if let (Some(l), Some(c)) = (a.live.take(), a.comp.as_ref()) {
                unsafe { l.destroy(&c.gl) };
                a.live_error = NO_ROOM.into();
                a.apply_smooth_motion();
            }
            true
        }
        _ => {
            // (a window growing to full screen may lose a frame or two
            // before what was let go of is free)
            a.short_lost += 1;
            if a.short_lost >= 5 && !std::mem::replace(&mut a.no_room_told, true) {
                let _ = a.engine.expert_option("hwdec", "no");
                a.pending_toast = Some("the video memory is full · decoding on the processor".into());
            }
            false
        }
    }
}

/// A frame was lost (no room): winit waits for the compositor's answer to
/// it, which only a commit brings; then the window draws again.
fn lost_frame(a: &mut App, ui: &PlayerWindow) {
    let lost = i_slint_renderer_femtovg::full::frames_lost();
    // (tried again ten times a second, not as fast as it can fail)
    if lost == a.frames_lost || a.frame_lost_at.is_some_and(|t| t.elapsed() < Duration::from_millis(100)) {
        return;
    }
    if a.frames_lost == 0 {
        eprintln!("ah-player: the video memory is full, a frame is lost");
    }
    a.frames_lost = lost;
    a.frame_lost_at = Some(Instant::now());
    draw_again(a, ui.window());
    if let Some(w) = a.settings_win.as_ref().filter(|w| w.window().is_visible()).map(|w| w.as_weak()).and_then(|w| w.upgrade()) {
        draw_again(a, w.window());
    }
}

#[cfg_attr(not(target_os = "linux"), allow(unused_variables))]
fn draw_again(a: &mut App, window: &slint::Window) {
    #[cfg(target_os = "linux")]
    {
        use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
        let surface = window.with_winit_window(|w| match w.window_handle().ok().map(|h| h.as_raw()) {
            Some(RawWindowHandle::Wayland(h)) => h.surface.as_ptr(),
            _ => std::ptr::null_mut(),
        });
        if let (Some(wl), Some(s)) = (a.raise_wl.as_mut(), surface) {
            let _ = wl.commit(s);
        }
    }
    window.request_redraw();
}

/// Once a second: is there room in the video memory for a second video? And
/// after a shortage, what was let go of comes back once there has been room
/// and no lost frame for a while (longer each time, so it never flaps).
fn look_for_room(a: &mut App) {
    // (None: the graphics driver does not say)
    let free = a.comp.as_ref().and_then(|c| unsafe { c.free_vram_mb() });
    let room = free.is_none_or(|f| f >= BLEND_ROOM_MB);
    let Some(t) = a.short_at else {
        a.engine.set_room(room);
        return;
    };
    let calm = Duration::from_secs(30 << a.shortages.clamp(1, 6).saturating_sub(1));
    if !room || t.elapsed() < calm {
        return;
    }
    trace("the video memory has room again");
    a.short_at = None;
    a.short_lost = 0;
    a.engine.set_room(true);
    if let Some(v) = a.vis.as_mut() {
        v.room_again();
    }
    if a.live_error == NO_ROOM {
        a.live_error.clear();
    }
    if std::mem::take(&mut a.no_room_told) {
        let _ = a.engine.expert_option("hwdec", &hwdec::mpv_value(&a.settings.hwdec, a.deblock_on));
    }
}

fn wire_rendering(app: &Rc<RefCell<App>>, ui: &PlayerWindow, thumb_wake: ah_video::Wakeup) {
    let app = app.clone();
    let weak = ui.as_weak();
    ui.window()
        .set_rendering_notifier(move |state, api| {
            let Some(ui) = weak.upgrade() else { return };
            match state {
                slint::RenderingState::RenderingSetup => {
                    let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api else {
                        panic!("needs the OpenGL renderer")
                    };
                    let display = native_display(&ui);
                    let mut a = app.borrow_mut();
                    a.display_kind = match display {
                        NativeDisplay::Wayland(_) => "wayland",
                        NativeDisplay::X11(_) => "x11",
                        _ => "",
                    };
                    trace::trace(&format!(
                        "display {} · {}×{} px · scale {:.2}",
                        a.display_kind,
                        ui.window().size().width,
                        ui.window().size().height,
                        ui.window().scale_factor()
                    ));
                    trace(&format!("display {display:?}"));
                    let comp = unsafe { Compositor::new(get_proc_address) };
                    a.refresh_display_hz(&ui);
                    a.apply_smooth_motion();
                    eprintln!("ah-player: gl {} · {}", comp.gl_version, comp.gl_renderer);
                    // (told on the command line: as told)
                    let told = a.opts.mpv.iter().any(|(k, _)| k == "hwdec" || k == "gpu-hwdec-interop");
                    if !told && hwdec::cuda_alone(&comp.gl_vendor) && a.engine.only_interop("cuda") {
                        hwdec::leave_vaapi_out();
                        let by = hwdec::mpv_value(&a.settings.hwdec, a.deblock_on);
                        let _ = a.engine.expert_option("hwdec", &by);
                        trace("NVIDIA's driver: decoding by NVDEC alone, VA-API is not loaded");
                    }
                    a.engine.attach_gl(get_proc_address, display).expect("mpv render context");
                    #[cfg(target_os = "linux")]
                    if let NativeDisplay::Wayland(d) = display {
                        if a.drops.is_none() {
                            a.drops = dnd::WaylandDrops::new(d);
                        }
                        if a.raise_wl.is_none() {
                            a.raise_wl = raise::WaylandActivation::new(d);
                        }
                    }
                    for s in a.opts.scripts.clone() {
                        if let Err(e) = a.engine.load_script(&s) {
                            eprintln!("ah-player: script {}: {e}", s.display());
                        }
                    }
                    // the blend's second player decodes with this
                    a.engine.set_interop(if comp.gl_vendor.contains("NVIDIA") { "cuda" } else { "vaapi" });
                    a.comp = Some(comp);
                    fault::started();
                    let files = std::mem::take(&mut a.opts.files);
                    if !files.is_empty() {
                        a.open_paths(&ui, files);
                    }
                }
                slint::RenderingState::BeforeRendering => {
                    let slint::GraphicsAPI::NativeOpenGL { get_proc_address } = api else { return };
                    before_rendering(&mut app.borrow_mut(), &ui, get_proc_address, &thumb_wake);
                }
                slint::RenderingState::AfterRendering => after_rendering(&mut app.borrow_mut(), &ui),
                slint::RenderingState::RenderingTeardown => {
                    let mut a = app.borrow_mut();
                    a.engine.detach_gl();
                    if let Some(t) = a.thumbs.as_mut() {
                        t.detach();
                    }
                    if let (Some(l), Some(c)) = (a.live.take(), a.comp.as_ref()) {
                        unsafe { l.destroy(&c.gl) };
                    }
                    // (the visualizer's GL objects go with the context)
                    if let (Some(v), Some(c)) = (a.vis.take(), a.comp.as_ref()) {
                        unsafe { v.free(&c.gl) };
                    }
                    if let Some(mut c) = a.comp.take() {
                        unsafe { c.destroy() };
                    }
                }
                _ => {}
            }
        })
        .expect("rendering notifier");
}

fn ms(since: Instant) -> f64 {
    since.elapsed().as_secs_f64() * 1000.0
}

/// The Vision Engine's least ring: the lookahead (0.125 s) plus mpv's
/// early hand-over, the frame on screen and a drawing held on anime.
const LIVE_RING: usize = 14;

/// Video memory left free when the ring grows (mpv, the desktop).
const VRAM_SPARE_MB: u64 = 256;

/// Video memory free before a second video opens beside the first (blend).
const BLEND_ROOM_MB: u64 = 1800;

/// A paused resize's exact still is asked for once the size has been
/// steady this long.
const STILL_SETTLE: Duration = Duration::from_millis(250);
/// Its seek's landing is waited for at most this long.
const STILL_WAIT_MAX: Duration = Duration::from_millis(1500);

/// The visualizer's picture, where the file has none (no video, no cover).
/// True when it is drawn this refresh (mpv's own, empty, picture is not).
unsafe fn vis_refresh(a: &mut App, ui: &PlayerWindow, w: i32, h: i32, fbo: u32, fresh: bool, saved: &compositor::Saved) -> bool {
    a.vis_moving = false;
    let shown = a.vis_shown();
    if shown != a.vis_was_shown {
        a.vis_was_shown = shown;
        trace(&format!("visualizer {} ({:?})", if shown { "shows" } else { "goes" }, a.file_picture()));
        // the picture before fades out over the next on the look's spring
        // (cover and visualizer, one file and the next): nothing pops
        // (the next picture is drawn this same refresh: the old one starts
        // to go at once, from rest)
        let cover = a.file_picture() == vis_ui::FilePicture::Cover;
        if let Some(c) = a.comp.as_mut().filter(|_| !fresh)
            && unsafe { c.snapshot_video() }
        {
            unsafe {
                if shown && cover {
                    // (the cover kept for its return)
                    c.keep_video();
                } else if !shown && cover {
                    c.put_kept();
                }
                c.restore(saved);
            }
            a.fade.snap(1.0);
            a.fade.spring_to(0.0, 16.0);
            if shown {
                // (the visualizer under it at full, not rising from black)
                a.vis_full = true;
            }
        }
        if !shown {
            // the file's own picture drawn again now (a still cover has no
            // new frame to give): mpv's redraw, our ring's output anew
            a.plain_due_us = Some(0);
            a.vis_gone = true;
        }
    }
    if !shown {
        if let (Some(v), Some(c)) = (a.vis.as_mut(), a.comp.as_ref()) {
            unsafe { v.rest(&c.gl) };
        }
        return false;
    }
    let Some(file) = a.current.clone() else { return false };
    let st = a.engine.state();
    let (paused, speed) = (st.paused || st.ended, st.speed);
    let (title, position, duration) = (st.title.clone(), st.position, st.duration);
    // each sound with its own player's file, stream and place (asked of
    // mpv without waiting: in a change, the player on screen is still the
    // song before's until the new one is heard)
    let t_read = Instant::now();
    let heard = a.engine.heard_sounds();
    let read_ms = t_read.elapsed().as_secs_f64() * 1000.0;
    // the song shown: what is heard (a playlist file's entry, say: mpv's own
    // path), held through a moment mpv gives no answer (never the file on
    // screen with its stream unknown: that would read the song again)
    let source = a.vis_hold.song_now(&file, heard.first().map(|h| (h.path.clone(), h.stream)));
    // files on this computer only (a stream would be fetched a second time),
    // and only those FFmpeg reads as mpv does (not a CUE sheet)
    let readable = |p: &Path, s: vis::AudioStream| vis::feed::local(p) && s != vis::AudioStream::Unreadable;
    if let Some((p, s)) = source.as_ref().filter(|(p, s)| !readable(p, *s)) {
        a.vis_stream_note(ui, p, *s == vis::AudioStream::Unreadable && vis::feed::local(p));
    }
    let sounds: Vec<vis::Sound> = heard
        .into_iter()
        .filter(|h| readable(&h.path, h.stream))
        .map(|h| vis::Sound { path: h.path, stream: h.stream, pts: h.pts, gain: h.gain as f32 })
        .collect();
    let song = match source {
        Some((path, stream)) => vis::SongInfo { path, stream: Some(stream), title, position, duration },
        None => vis::SongInfo { path: file, stream: None, title, position, duration },
    };
    let input = vis::Input { sounds, read_ms, paused, speed, dpr: ui.window().scale_factor(), song };
    unsafe {
        let Some(comp) = a.comp.as_mut() else { return false };
        comp.reset_to_defaults();
        if a.vis.is_none() {
            match vis::Vis::new(&comp.gl, a.vis_active, a.vis_values.clone()) {
                Ok(v) => a.vis = Some(v),
                Err(e) => {
                    trace(&format!("visualizer: {e}"));
                    comp.restore(saved);
                    a.vis_failed = true;
                    return false;
                }
            }
        }
        if std::mem::take(&mut a.vis_full)
            && let Some(v) = a.vis.as_mut()
        {
            v.at_full();
        }
        // a cover under the visualizer: its frame taken from mpv (it waits
        // for each to be drawn) and drawn over at once
        if a.engine.frame_ready() {
            let _ = a.engine.render(RenderTarget::OpenGl { fbo, width: w, height: h, flip_y: true, internal_format: 0 });
            comp.keep_video();
            comp.reset_to_defaults();
            a.vis_dirty = true;
        }
        let dirty = std::mem::take(&mut a.vis_dirty);
        let v = a.vis.as_mut().unwrap();
        if !v.settled || !paused || fresh || dirty {
            let comp = a.comp.as_mut().unwrap();
            comp.video_timing_begin();
            let r = v.draw(&comp.gl, fbo, w, h, &input);
            let (broken, active, settled) = (v.take_broken(), v.active, v.settled);
            comp.video_timing_end();
            comp.video_changed();
            a.vis_moving = !settled;
            if let Err(e) = r {
                trace(&format!("visualizer: {e}"));
                // its targets did not fit: room is made as for mpv's own
                // (the visualizer tries again after a while, not each picture)
                if e == vis::gl::NO_ROOM {
                    vis_no_room(a);
                }
            }
            for i in broken {
                // (shown as Bars from now on; the saved choice stays)
                a.vis_active = active;
                a.show_toast(ui, format!("{} cannot run on this graphics card: Soundstage Bars shows in its place", vis::params::KINDS[i].title));
            }
        }
        a.comp.as_ref().unwrap().restore(saved);
        // mpv's own (empty) picture is not drawn
        a.plain_due_us = None;
    }
    true
}

/// The visualizer's targets did not fit into the video memory: the first
/// step of making room, as when mpv's do not (a shortage counted once).
fn vis_no_room(a: &mut App) {
    if a.short_at.is_none() {
        a.shortages += 1;
    }
    a.short_at = Some(Instant::now());
    let_go(a, 0);
}

/// The driver compiles the Vision Engine's programs from here on, if it is
/// off: the film and its first seconds come first.
const WARM_AFTER: Duration = Duration::from_secs(2);

/// Where mpv puts the picture: its display aspect with rotation, how far it
/// fills the window, its zoom.
fn picture_place(engine: &BlendEngine, own: Option<f64>, rotation: i32, fill: bool, zoom: f64) -> Option<(f32, f32, f32)> {
    let v = &engine.state().video;
    let mut aspect = own.unwrap_or(if v.aspect > 0.0 { v.aspect } else { v.width as f64 / v.height.max(1) as f64 });
    if (v.rotate as i32 + rotation).rem_euclid(180) == 90 {
        aspect = 1.0 / aspect.max(1e-6);
    }
    (aspect.is_finite() && aspect > 0.0).then_some((aspect as f32, if fill { 1.0 } else { 0.0 }, 2f32.powf(zoom as f32)))
}

/// Our motion engine's half of a refresh: a new mpv frame goes into the
/// engine's ring with its time, and the engine draws this refresh's picture
/// into the video target. None when the engine is not in use this refresh (not
/// chosen, could not start, a size still moving): the plain path runs.
/// Some((an mpv frame was rendered, its ms)).
unsafe fn live_refresh(a: &mut App, w: i32, h: i32, saved: &compositor::Saved, fresh: bool) -> Option<(bool, f64)> {
    use ah_interp::live::Live;
    unsafe {
        // values first (the engine's state is borrowed from mpv)
        let (paused, has_video, fps, speed, drops) = {
            let st = a.engine.state();
            (st.paused, st.video.width > 0, st.video.fps, st.speed, st.drops)
        };
        // a song's cover: one picture for the whole song, mpv sends no
        // later frame; its redraw at a new size is the picture (F on a song,
        // or any resize, left the cover black for good)
        let cover = a.file_picture() == vis_ui::FilePicture::Cover;
        // every video runs through our ring, in every motion mode (the
        // sound's lookahead never changes); only an engine that cannot
        // start, or a source above 150 fps, leaves the plain path
        if !a.live_error.is_empty() || fps > 150.0 {
            return None;
        }
        // the Vision Engine's frames did not fit: tried again at another
        // size or source rate (or when it is switched on again)
        if let Some((_, sz, f0)) = a.live_no_room {
            if sz != (w, h) || f0 != fps.round() as u32 {
                a.live_no_room = None;
            }
        }
        let mut ls = a.live_settings();
        // the Vision Engine's programs, beside the film: at once when it is
        // on, else a moment after the first picture, so that switching it
        // on later finds them ready. Until they are there its fallback runs.
        let wanted = ls.mode == 2;
        let settled = a.first_frame.is_some_and(|t| t.elapsed() > WARM_AFTER);
        if let (Some(l), Some(comp)) = (a.live.as_mut(), a.comp.as_ref())
            && !l.has_programs()
            && !l.cannot()
            && (wanted || settled)
        {
            let t0 = Instant::now();
            let r = l.warm(&comp.gl, wanted);
            a.engine_parts = (a.engine_parts.0 + 1, a.engine_parts.1.max(ms(t0)));
            match r {
                Ok(true) => {
                    let (n, worst) = std::mem::take(&mut a.engine_parts);
                    trace(&format!("motion engine: its programs are there ({n} parts, the longest {worst:.1} ms)"));
                }
                Ok(false) if wanted => ls.mode = if a.settings.smooth_motion || a.settings.interp { 1 } else { 0 },
                Ok(false) => {}
                Err(e) => {
                    // (the picture that works stays; the engine's fallback too)
                    trace(&format!("the Vision Engine can't run on this driver: {e}"));
                    l.give_up_engine(&comp.gl);
                    if wanted {
                        a.pending_toast = Some(format!("{} off · this graphics driver can't run it", brand::ENGINE_SHORT));
                    }
                    ls = a.live_settings();
                }
            }
        }
        // the ring by mode: Off and Smooth motion hold the lookahead's frames
        // plus mpv's early hand-over; the Vision Engine more (a drawing held
        // for several frames on anime stays as the pair's start, the next
        // pairs are prepared ahead)
        let la = app::lookahead();
        let f = fps.max(24.0);
        let ring_plain = (((la + 0.045) * f).ceil() as usize + 3).max(6);
        let ring_engine = (((la + 0.07) * f).ceil() as usize + 4).max(LIVE_RING);
        let ring = if ls.mode == 2 { ring_engine } else { ring_plain };
        let now = a.engine.clock_us() as f64 / 1e6;
        let hz = if a.display_hz > 1.0 { a.display_hz } else { 60.0 };
        let period = 1.0 / hz;
        // the size settled, still paused: mpv to the frame shown (the frames
        // before the seek lands are mpv's old one; the stand-in stays)
        if !paused {
            a.live_still_at = None;
        } else if a.live_still_at.is_some_and(|t| t.elapsed() >= STILL_SETTLE) && !a.landing_unsettled() {
            a.live_still_at = None;
            // (a song's cover is one picture: its label is the song's start,
            // and a seek there would restart the song)
            if !a.live_synced && cover {
                // a cover's redraw at the new size is the picture itself
                a.live_synced = true;
                a.live_still_due = true;
            } else if !a.live_synced {
                if let Some((p, err)) = a.still_time() {
                    trace(&format!("motion still: the size settled, mpv to the frame shown {p:.4} (labels off by {:.1} ms)", err * 1000.0));
                    a.seek_to_frame(p);
                    a.live_still_seek = true;
                    a.live_still_wait = Some(Instant::now());
                }
            }
        }
        let comp = a.comp.as_mut()?;
        match a.live.as_ref().map(|l| l.size()) {
            None => {
                if !a.live_error.is_empty() || !has_video {
                    return None;
                }
                comp.reset_to_defaults();
                let gl = glow::HasContext::version(&comp.gl);
                let r = if (gl.major, gl.minor) >= (4, 5) { Live::new(&comp.gl, w, h, ring, ls.mode == 2) } else { Err(slowcard::TOO_OLD.into()) };
                comp.restore(saved);
                match r {
                    Ok(mut l) => {
                        if wanted && !l.has_programs() {
                            // (the driver has to compile them first)
                            ls.mode = if a.settings.smooth_motion || a.settings.interp { 1 } else { 0 };
                        }
                        l.configure(ls);
                        // the engine's own work may use half a refresh
                        l.budget_ms = (period * 1000.0 * 0.5).max(1.5);
                        trace(&format!(
                            "motion engine ready {w}×{h}, ring {ring} ({:.0} MB a slot), {}",
                            l.slot_bytes() as f64 / 1048576.0,
                            if l.engine_ready() { format!("flow buffers {:.0} MB", l.e.flow_bytes() as f64 / 1048576.0) } else { "the frames only".into() }
                        ));
                        a.live = Some(l);
                        // (no live_flush_at: a new ring holds nothing of
                        // another file, and this file's restart may be past)
                        a.live_flush = Some(true);
                    }
                    Err(e) => {
                        trace(&format!("motion engine could not start: {e}"));
                        a.live_error = e;
                        // the plain path holds each frame by the same
                        // lookahead: the sound never moves
                        return None;
                    }
                }
            }
            Some(sz) if sz != (w, h) => {
                // a new size at once: the frames held are scaled into it, so
                // a fullscreen toggle keeps the motion and the sync (the
                // pairs are made again at the new size)
                //
                // Paused (a resize while paused must not end in black or move
                // the picture by a few pixels): the frames are kept whatever
                // the shape, as a stand-in, and the still is drawn again
                // exactly at the new size. mpv's own frame is a lookahead
                // ahead of the picture, so once the size has settled it is put
                // on the frame shown; once there, its redraw at any size is
                // the still. The stand-in stays through that seek and any
                // number of resizes until the still lands. Before, a new shape
                // dropped the frames and mpv's redraw was refused while paused
                // (black for good), and a shape within 1 % kept the old frame
                // stretched (its letterbox off by a few pixels until the next
                // frame).
                let still = paused && a.live.as_ref().is_some_and(|l| l.has_frames());
                // (a cover's picture is kept the same way until mpv's redraw
                // at the new size lands, with no seek: the song plays on)
                let keep = still || (cover && a.live.as_ref().is_some_and(|l| l.has_frames()));
                // where mpv puts the picture (display aspect with rotation,
                // panscan, zoom): the frames kept are carried there, never
                // stretched. From observed values only: a blocking read here
                // stalls the window while mpv is busy (a seek in flight)
                let place = picture_place(&a.engine, a.aspect, a.rotation, a.settings.fill_window, a.zoom);
                comp.reset_to_defaults();
                let r = a.live.as_mut().map(|l| l.resize_keep(&comp.gl, w, h, keep, place)).unwrap_or(Ok(()));
                comp.restore(saved);
                a.live_resize = None;
                trace(&format!(
                    "motion engine resize {}x{} -> {w}x{h}{}",
                    sz.0,
                    sz.1,
                    if !still {
                        ""
                    } else if a.live_still_wait.is_some() {
                        ", paused: the still is on its way"
                    } else if a.live_synced {
                        ", paused: mpv's redraw is the still"
                    } else {
                        ", paused: the still once the size settles"
                    }
                ));
                // one seek once the size has settled (a drag, two toggles
                // in a row), and a Space just after a resize plays at once
                if still && !a.live_synced {
                    a.live_still_at = Some(Instant::now());
                }
                if let Err(e) = r {
                    trace(&format!("motion engine resize failed: {e}"));
                    a.live_error = e;
                    if let Some(l) = a.live.take() {
                        comp.reset_to_defaults();
                        l.destroy(&comp.gl);
                        comp.restore(saved);
                    }
                    return None;
                }
            }
            _ => {}
        }
        let live = a.live.as_mut()?;
        let engine_buffers = ls.mode == 2 && !live.has_buffers();
        if live.ring() < ring || engine_buffers {
            // more slots (the Vision Engine switched on, a faster source),
            // the frames held kept, and the engine's own buffers: only when
            // they fit in the free video memory, with room left for mpv
            // and the desktop. If not, the engine stays off and its
            // fallback runs; it never stalls.
            let bytes = ring.saturating_sub(live.ring()) as u64 * live.slot_bytes() + if engine_buffers { live.flow_bytes() } else { 0 };
            let need = bytes.div_ceil(1 << 20);
            let free = comp.free_vram_mb();
            let short = free.map(|f| (need + VRAM_SPARE_MB).saturating_sub(f)).filter(|x| *x > 0);
            let r = match short {
                Some(mb) => Err(format!("{mb} MB short ({free:?} MB free)")),
                None => {
                    comp.reset_to_defaults();
                    let t0 = Instant::now();
                    let mut r = live.set_ring(&comp.gl, ring);
                    if r.is_ok() && engine_buffers {
                        r = live.prepare_engine(&comp.gl);
                    }
                    comp.restore(saved);
                    trace(&format!("motion ring {ring}{} in {:.2} ms", if engine_buffers { " + engine buffers" } else { "" }, ms(t0)));
                    r
                }
            };
            match r {
                Ok(()) => trace(&format!("motion ring {ring} for {fps:.2} fps (+{need} MB, {free:?} MB were free)")),
                Err(e) => {
                    trace(&format!("motion ring of {ring} did not fit: {e}"));
                    if ls.mode == 2 {
                        a.live_no_room = Some((short.unwrap_or(need), (w, h), fps.round() as u32));
                        a.pending_toast = Some(format!(
                            "{} off · it needs {} MB more video memory",
                            brand::ENGINE_SHORT,
                            short.unwrap_or(need)
                        ));
                        // its fallback, at once (the same as live_settings now)
                        ls.mode = if a.settings.smooth_motion || a.settings.interp { 1 } else { 0 };
                        comp.reset_to_defaults();
                        live.release_engine(&comp.gl);
                        if live.want_ring() > ring_plain {
                            let _ = live.set_ring(&comp.gl, ring_plain);
                        }
                        comp.restore(saved);
                    }
                }
            }
        } else if live.want_ring() != ring {
            // fewer slots: the last ones are freed as they empty
            comp.reset_to_defaults();
            let _ = live.set_ring(&comp.gl, ring);
            comp.restore(saved);
        }
        // Off and Smooth motion: the engine's own buffers go (they come back
        // when it is switched on; its measured costs stay)
        if ls.mode != 2 && live.has_buffers() {
            comp.reset_to_defaults();
            live.release_engine(&comp.gl);
            comp.restore(saved);
            trace("motion engine buffers released");
        }
        // just switched on: each of its steps runs once first, a few at every
        // refresh (all at once stopped the window for 15 to 100 ms), and its
        // fallback draws meanwhile
        if ls.mode == 2 && !live.engine_ready() {
            let t0 = Instant::now();
            comp.reset_to_defaults();
            let ready = live.try_out(&comp.gl);
            comp.restore(saved);
            a.engine_parts = (a.engine_parts.0 + 1, a.engine_parts.1.max(ms(t0)));
            if ready {
                let (n, worst) = std::mem::take(&mut a.engine_parts);
                trace(&format!("motion engine: every step has run once ({n} parts, the longest {worst:.1} ms)"));
            } else {
                ls.mode = if a.settings.smooth_motion || a.settings.interp { 1 } else { 0 };
            }
        }
        if fresh {
            live.invalidate_output();
        }
        live.configure(ls);
        if let Some(new_file) = a.live_flush.take() {
            live.reset(&comp.gl, now, new_file);
            a.live_drops_seen = drops;
            a.live_late_seen = live.stats.late;
        }
        // mpv's next frame, asked first: at a resume its first frame can come
        // before the pause property's change is read. A timed new frame
        // while paused, with nothing asked and the pause older than 250 ms,
        // is that resume: play from it (it keeps its time and its media
        // time; dropped, every later frame's label slipped by one)
        // a still asked for at a resize: nothing from mpv until its seek
        // has landed (what it would draw before is its old frame); mpv's
        // update flag is left unread meanwhile (reading it clears it), and
        // the landing draws once in any case
        if a.live_still_wait.is_some_and(|t| t.elapsed() > STILL_WAIT_MAX) {
            a.live_still_wait = None;
            a.live_still_due = true;
        }
        // The plain path may have taken mpv's frame a refresh ago (the
        // picture's size not known yet) and held it for its time: from here
        // on it is ours to draw. A playing video's next frame follows in a
        // moment; a song's cover is one frame for the whole song (and a file
        // opened paused shows one): it stayed black until something moved
        // (on a busy machine). Whatever lost it: with nothing of the picture
        // here to show, mpv draws it again
        let held = a.plain_due_us.take().is_some();
        // (its own picture: a restart since the ring was last emptied; before
        // it mpv still has the last file's, or the frame before a seek)
        let own = |t: Instant| a.live_flush_at.is_none_or(|f| t >= f) && t.elapsed() > Duration::from_millis(50);
        let bare = !live.has_frames() && a.restart_at.is_some_and(own);
        if (cover && (held || bare)) || (paused && bare) {
            trace(&format!("the picture asked of mpv again ({})", if held { "its frame was taken before the ring" } else { "none in the ring" }));
            if paused {
                a.live_synced = true;
            }
            a.live_still_due = true;
        }
        let waiting = a.live_still_wait.is_some();
        let ready = !waiting && (a.engine.frame_ready() | std::mem::take(&mut a.live_still_due));
        let timing = (ready || (fresh && !waiting)).then(|| a.engine.next_frame_timing());
        if paused
            && !(a.live_synced || a.live_seek_since_pause)
            && timing.is_some_and(|t| t.target_us > 0 && !t.redraw)
            && a.live_pause_began.is_some_and(|t| t.elapsed() >= Duration::from_millis(250))
        {
            a.live_resume_early = Some(Instant::now());
        }
        if a.live_resume_early.is_some_and(|t| !paused || t.elapsed() > Duration::from_millis(500)) {
            a.live_resume_early = None;
        }
        let paused = paused && a.live_resume_early.is_none();
        live.set_paused(paused, now);
        // the sound waits the lookahead in media time (mpv's audio-delay),
        // so each picture is held by lookahead / speed of real time; a new
        // speed re-times the ring (at 1.5x the picture was 42 ms late, at 0.5x
        // 125 ms early)
        let hold = a.live_lookahead / speed.max(0.01);
        if (speed - a.live_speed).abs() > 1e-6 {
            if a.live_speed > 0.0 {
                live.retime(a.live_speed / speed.max(0.01));
                a.labels.new_clock();
            }
            a.live_speed = speed;
        }
        // a resume: target-time differences no longer map to media time, so
        // the next frame's media time comes from mpv alone (a frame on its
        // way when the pause came has its time from before it)
        if paused != a.live_pause_began.is_some() {
            if !paused {
                a.labels.new_clock();
            }
            a.live_pause_began = if paused { Some(Instant::now()) } else { None };
        }
        if !paused {
            a.live_synced = false;
            a.live_seek_since_pause = false;
            a.live_sent = None;
            a.live_unseen = false;
        }
        // the media time of each frame mpv queued, in the order they come
        a.labels.told(a.engine.take_frame_times());
        if fps > 0.0 {
            live.set_frame_duration(1.0 / (fps * speed.max(0.01)));
        }
        if drops > a.live_drops_seen {
            live.note_dropped((drops - a.live_drops_seen) as u64, now);
        }
        // a late refresh: one look at the graphics card's load, so a step
        // back can say whether another job holds the card
        if live.stats.late > a.live_late_seen {
            a.live_late_seen = live.stats.late;
            if let Some(g) = a.gpu_load.as_ref() {
                g.want_once();
            }
        }
        a.live_drops_seen = drops;
        // while paused, the frames we asked for (our resync seek, a step, a
        // seek) are the picture; only a frame arriving just after the pause
        // began was already on its way. Any other frame mpv offers while
        // paused (its redraw at a new size, a look) is not drawn at all: it
        // would take a ring slot, and with the ring full the oldest frame
        // went, the one shown (the paused frame changed)
        let asked = a.live_synced || a.live_seek_since_pause;
        let in_flight = paused && !asked && a.live_pause_began.is_some_and(|t| t.elapsed() < Duration::from_millis(250));
        let take = |t: &ah_video::FrameTiming| !paused || asked || (in_flight && t.target_us > 0 && !t.redraw);
        // (asked without one there it looks the same: only when mpv said so)
        if ready && timing.is_some_and(|t| !take(&t) && !t.redraw) && !std::mem::replace(&mut a.live_unseen, true) {
            trace(&format!("motion: paused, and mpv at {:.4} on a frame it had let go", a.engine.state().position));
        }
        let timing = timing.filter(take);
        // a new frame from mpv: into a ring slot, in 10-bit, with its time
        let mut mpv_ms = 0.0;
        if let Some(timing) = timing {
            comp.reset_to_defaults();
            let slot = live.alloc_slot(&comp.gl, now);
            let fbo = live.slot_fbo(slot).0.get();
            let t = Instant::now();
            comp.video_timing_begin();
            let r = a.engine.render(RenderTarget::OpenGl { fbo, width: w, height: h, flip_y: true, internal_format: glow::RGB10_A2 });
            comp.video_timing_end();
            mpv_ms = ms(t);
            if r.is_ok() {
                // its media time (a redraw has none new)
                let pts = if timing.redraw {
                    None
                } else {
                    let raw = timing.target_us as f64 / 1e6;
                    let frame = 1.0 / if fps > 0.0 { fps } else { 24.0 };
                    let timed = timing.target_us > 0 && (!paused || in_flight);
                    let p = a.labels.next(timed.then_some(raw), frame, speed);
                    if trace::enabled() {
                        trace(&format!("motion frame pts {:?} raw {:.4} paused {paused} queue {:?}", p, raw, a.labels.waiting().take(4).collect::<Vec<_>>()));
                    }
                    p
                };
                if in_flight && timing.target_us > 0 && !timing.redraw {
                    // a frame that was already on its way when the pause
                    // came: it keeps its time (the ring stays as it was)
                    let raw = timing.target_us as f64 / 1e6 + hold;
                    live.push_frame(&comp.gl, slot, Some(raw), pts, now);
                } else if paused {
                    // a still: only when mpv's frame is the one to show (after
                    // our resync seek, a step or a seek). mpv's own redraw at
                    // the pause is its frame a lookahead ahead: the picture
                    // stays on the frame it settled on
                    if asked {
                        // after our own step its label is the frame asked
                        // for (mpv reports its seek target on some files);
                        // queued times up to it belong to it
                        let p = a.live_step_label.take().or(pts).or(Some(a.engine.state().position));
                        if let Some(p) = p {
                            a.labels.passed(p, 1.0 / if fps > 0.0 { fps } else { 24.0 });
                        }
                        trace(&format!("motion still {p:?} at {w}x{h}"));
                        live.push_frame(&comp.gl, slot, None, p, now);
                    }
                } else if timing.target_us > 0 && !timing.redraw {
                    let raw = timing.target_us as f64 / 1e6 + hold;
                    if trace::frames_enabled() {
                        trace(&format!("motion frame lead {:.1} ms", (timing.target_us as f64 / 1e6 - now) * 1000.0));
                    }
                    live.push_frame(&comp.gl, slot, Some(raw), pts, now);
                } else if cover {
                    // a song's cover: no next frame will carry the redraw
                    // (at a new size, a new look), so it is the picture
                    trace(&format!("motion still: the cover at {w}x{h}"));
                    live.push_frame(&comp.gl, slot, None, pts, now);
                }
                // a redraw while playing (a new look): the next frames carry it
            }
            comp.restore(saved);
        }
        // this refresh's picture
        let (t_out, missed) = a.live_clock.tick(now, period);
        comp.reset_to_defaults();
        if let Some(tex) = comp.video_tex() {
            if live.render(&comp.gl, now, t_out, period, missed, !paused && has_video, tex) {
                comp.video_changed();
            }
        }
        comp.restore(saved);
        Some((ready, mpv_ms))
    }
}

fn before_rendering(
    a: &mut App,
    ui: &PlayerWindow,
    get_proc_address: &dyn Fn(&std::ffi::CStr) -> *const std::ffi::c_void,
    thumb_wake: &ah_video::Wakeup,
) {
    let t_start = Instant::now();
    if std::mem::take(&mut a.room_wanted) {
        let_go(a, 0);
        let_go(a, 1);
    }
    if a.engine.pump_gl(get_proc_address) {
        a.handle_events(ui);
    }
    // room for a second video? (a look at the graphics card every second)
    if a.blend_room_at.is_none_or(|t| t.elapsed() >= Duration::from_secs(1)) {
        a.blend_room_at = Some(t_start);
        look_for_room(a);
        // (a Wayland desktop says which screen it is a moment after the
        // start, and nothing at all when the window goes to another)
        a.refresh_display_hz(ui);
        a.slow_card_tick();
    }
    stall::step(stall::Step::PlayerDraw);
    // during a file change, read mpv's events right before rendering so the
    // probe sees "file loaded" before the frame it gates
    // with our ring path (every video) a seek must flush before the next
    // frame arrives: mpv's events are read right before rendering
    if a.switch.is_some() || a.live.is_some() {
        a.handle_events(ui);
    }
    a.tick(ui);
    let size = ui.window().size();
    let (w, h) = (size.width as i32, size.height as i32);
    let scale = ui.window().scale_factor();
    // thumbnails: the second mpv is created on first use (memory stays lean)
    if a.settings.thumbs && a.seek_hovered && a.current.is_some() && a.thumbs.is_none() {
        let t0 = Instant::now();
        if let Some(mut t) = thumbs::Thumbnailer::new(&a.settings.thumb_scaler, a.settings.thumb_exact, thumb_wake.clone())
        {
            t.engine.set_shader_cache(settings::cache_dir().join("shaders"));
            t.ensure_gl(get_proc_address);
            if let Some(p) = a.current.clone() {
                t.engine.set_comb(&p, a.comb_plan(&p));
                t.open(&p);
            }
            trace(&format!("the preview's player is there after {:.0} ms", t0.elapsed().as_secs_f64() * 1000.0));
            a.thumbs = Some(t);
            a.apply_clarity();
        }
    }
    let vw = a.engine.state().video.width.max(1) as f32;
    let vh = a.engine.state().video.height.max(1) as f32;
    let tw_l = a.settings.thumb_width as f32;
    let th_l = (tw_l * vh / vw).round().clamp(60.0, 600.0);
    ui.set_thumb_w(tw_l);
    ui.set_thumb_h(th_l);
    // the preview's texture in device pixels; it is drawn 1:1 on whole pixels
    // (at 125 % a 320 px preview is 400 device pixels, never resampled again)
    let (tw, th) = ((tw_l * scale).round() as i32, (th_l * scale).round() as i32);
    a.f_video_frame = false;
    let mut mpv_ms = 0.0;
    let mut thumb_ms = 0.0;
    let compose_ms;
    let Some(comp) = a.comp.as_mut() else { return };
    unsafe {
        let saved = comp.save();
        let (fbo, fresh) = comp.video_target(w, h);
        if std::mem::take(&mut a.pending_snapshot) && comp.snapshot_video() {
            a.fade.snap(1.0);
            a.fade_armed = true;
        }
        // our motion engine when chosen; otherwise mpv draws straight into the
        // video target as before
        let vis = vis_refresh(a, ui, w, h, fbo, fresh, &saved);
        // a song's cover has round corners
        // (while the next file is on its way the old picture is still there)
        a.cover_shown = match a.file_picture() {
            vis_ui::FilePicture::Unknown => a.cover_shown,
            p => p == vis_ui::FilePicture::Cover,
        };
        let cover = (!vis && a.cover_shown)
            .then(|| picture_place(&a.engine, a.aspect, a.rotation, a.settings.fill_window, a.zoom))
            .flatten()
            .map(|(aspect, fill, zoom)| {
                let (x, y, pw, ph) = ah_interp::video_rect(w as f32, h as f32, aspect, fill, zoom);
                (x.round(), y.round(), pw.round(), ph.round(), 16.0 * ui.get_d() * ui.window().scale_factor())
            });
        let gone = std::mem::take(&mut a.vis_gone);
        let live = if vis { None } else { live_refresh(a, w, h, &saved, fresh || gone) };
        let comp = a.comp.as_mut().unwrap();
        a.live_on = live.is_some();
        let (new_frame, drawn) = match live {
            Some((rendered, mpv)) => {
                mpv_ms = mpv;
                (rendered, rendered)
            }
            None if vis => (false, false),
            None => {
                // mpv hands each frame about one frame before its time
                // (render API without blocking: 38.6 ms early at 24p,
                // measured), so a frame rendered on arrival showed a frame
                // ahead of its sound. Hold it until one refresh before its
                // time. Frames without a time (Smooth motion's display-
                // synced timing, redraws, paused) go at once.
                let mut new_frame = false;
                if a.engine.frame_ready() {
                    let t = a.engine.next_frame_timing();
                    // held by the same lookahead as the ring (the sound
                    // waits it in every case: above 150 fps, after an
                    // engine error), in real time at this speed
                    let hold_us = (a.live_lookahead / a.engine.state().speed.max(0.01) * 1e6) as i64;
                    a.plain_due_us = Some(if t.redraw || a.engine.state().paused { 0 } else { t.target_us + hold_us });
                    a.plain_redraw = t.redraw;
                }
                let hz = if a.display_hz > 1.0 { a.display_hz } else { 60.0 };
                if let Some(due) = a.plain_due_us {
                    let now_us = a.engine.clock_us();
                    if due <= 0 || now_us + (1e6 / hz) as i64 >= due {
                        if trace::frames_enabled() {
                            trace(&format!(
                                "plain frame rendered {:.1} ms before its time{}",
                                if due > 0 { (due - now_us) as f64 / 1000.0 } else { 0.0 },
                                if due > 0 { "" } else { " (untimed)" }
                            ));
                        }
                        a.plain_due_us = None;
                        new_frame = true;
                    }
                }
                let mut ok = false;
                if new_frame || fresh {
                    let t = Instant::now();
                    comp.reset_to_defaults();
                    comp.video_timing_begin();
                    let r = a.engine.render(RenderTarget::OpenGl { fbo, width: w, height: h, flip_y: true, internal_format: 0 });
                    comp.video_timing_end();
                    mpv_ms = ms(t);
                    ok = r.is_ok();
                    if ok {
                        comp.video_changed();
                    }
                    comp.restore(&saved);
                }
                (new_frame, ok)
            }
        };
        // an arrow seek being timed: the first new picture (not a redraw of
        // the old one) drawn after the key; mpv's playback restart for
        // comparison. (mpv's position shows the target at once, so it can't
        // tell.)
        if let Some(p) = a.seek_probe {
            let pos = a.engine.state().position;
            let ms_now = p.t0.elapsed().as_secs_f64() * 1000.0;
            // our ring (every video): the frame it shows carries its media
            // time; the plain path: the first frame that is not a redraw
            let shown = if a.live_on { a.live.as_ref().and_then(|l| l.shown_pts()) } else { None };
            // (right after the key the ring's labels can still be the old
            // ones: only frames after mpv's restart count)
            let moved = p.restart_ms.is_some() && match shown {
                Some(s) => (s - p.from).abs() > (p.step.abs() * 0.5).min(0.5),
                // (in the ring only the first frame after a seek has no time)
                None => a.live_on || (drawn && new_frame && !a.plain_redraw),
            };
            if moved {
                let r = p.restart_ms.map(|r| format!("{r:.0} ms")).unwrap_or_else(|| "not yet".into());
                trace(&format!(
                    "arrow seek {:+} s: picture after {ms_now:.0} ms, mpv restart {r} ({:.2} -> mpv {pos:.2}, hwdec {})",
                    p.step,
                    p.from,
                    a.engine.state().video.hwdec
                ));
                a.seek_probe = None;
            } else if ms_now > 5000.0 {
                trace(&format!("arrow seek {:+} s: no new picture in 5 s ({:.2} -> {pos:.2})", p.step, p.from));
                a.seek_probe = None;
            }
        }
        if drawn {
            if new_frame {
                a.video_wait = None;
                // the new look has drawn: let the old one fade out
                if std::mem::take(&mut a.fade_armed) {
                    a.fade.spring_to(0.0, 16.0);
                }
            }
            a.video_frames += 1;
            a.f_video_frame = true;
            if a.first_frame.is_none() && a.engine.state().video.width > 0 {
                a.first_frame = Some(Instant::now());
            }
            if let Some(p) = a.switch.as_mut() {
                if p.rendered_at.is_none() {
                    if p.loaded && new_frame {
                        p.first_render_ms = mpv_ms;
                        p.mark("first frame rendered");
                        p.rendered_at = Some(Instant::now());
                    }
                } else {
                    p.max_render_ms = p.max_render_ms.max(mpv_ms);
                }
            }
        }
        // a file whose picture never came (no video track, a failed
        // decoder): black, never the previous file's last frame
        if a.video_wait.is_some_and(|t| t.elapsed().as_millis() > 1500) && a.engine.state().video.width == 0 {
            a.video_wait = None;
            // (a cover that never came: the song has no picture)
            a.cover_missing = true;
            // (the visualizer's picture, drawn this refresh, stays)
            if !vis {
                comp.clear_video();
            }
        }
        comp.fade_alpha = a.fade.value.clamp(0.0, 1.0);
        // screenshot with clarity: the video FBO as drawn, saved off-thread
        if let Some(path) = a.pending_video_shot.take() {
            if let Some((w, h, px)) = comp.read_video() {
                a.write_queue.push(std::thread::spawn(move || write_png(&path, w as u32, h as u32, &px)));
            }
        }
        if let Some(t) = a.thumbs.as_mut() {
            let (tfbo, tfresh) = comp.thumb_target(tw, th);
            if t.engine.frame_ready() || tfresh {
                let tt = Instant::now();
                comp.reset_to_defaults();
                let _ = t.engine.render(RenderTarget::OpenGl { fbo: tfbo, width: tw, height: th, flip_y: true, internal_format: 0 });
                comp.restore(&saved);
                thumb_ms = ms(tt);
                trace(&format!("seek picture drawn at {:.0},{:.0} {tw}x{th}", ui.get_thumb_x() * scale, ui.get_thumb_y() * scale));
            }
        }
        let tc = Instant::now();
        let r = ui.get_radius() * scale;
        let rect = |x: f32, y: f32, w: f32, h: f32, o: f32| GlassRect {
            x: x * scale,
            y: y * scale,
            w: w * scale,
            h: h * scale,
            radius: r,
            opacity: o.clamp(0.0, 1.0),
        };
        let has = a.current.is_some();
        // the cards and the bar fade behind a menu that has no room between them
        let behind = ui.get_behind_menu();
        let bar_behind = ui.get_bar_behind_menu();
        let card = if has { a.reveal_card.value * behind * ui.get_card_stays() } else { 0.0 };
        let title = if has { a.reveal_title.value.max(a.title_flash.value) * behind } else { 0.0 };
        let bottom = if has { a.reveal_bottom.value * bar_behind } else { 0.0 };
        let on = |m: f32| if has { m } else { 0.0 };
        let panels = [
            rect(ui.get_title_x(), ui.get_title_y(), ui.get_title_w(), ui.get_title_h(), title),
            rect(ui.get_rs_x(), ui.get_rs_y(), ui.get_rs_w(), ui.get_rs_h(), if has { a.resume_show.value * a.reveal_title.value.max(a.title_flash.value).max(a.resume_show.value) * behind } else { 0.0 }),
            rect(ui.get_chip_x(), ui.get_chip_y(), ui.get_chip_w(), ui.get_chip_h(), card),
            rect(ui.get_bar_x(), ui.get_bar_y(), ui.get_bar_w(), ui.get_bar_h(), bottom),
            rect(ui.get_toast_x(), ui.get_toast_y(), ui.get_toast_w(), ui.get_toast_h(), a.toast.value),
            // (the visualizer's panel glides between its pages' sizes: its glass with it)
            if ui.get_vis_mode() {
                rect(ui.get_vp_x(), ui.get_vp_y(), ui.get_vp_w(), ui.get_vp_h(), on(a.clarity_panel.value))
            } else {
                rect(ui.get_cp_x(), ui.get_cp_y(), ui.get_cp_w(), ui.get_cp_h(), on(a.clarity_panel.value))
            },
            rect(ui.get_ap_x(), ui.get_ap_y(), ui.get_ap_w(), ui.get_ap_h(), on(a.audio_panel.value)),
            rect(ui.get_pl_x(), ui.get_pl_y(), ui.get_pl_w(), ui.get_pl_h(), on(a.playlist_panel.value)),
            rect(ui.get_start_x(), ui.get_start_y(), ui.get_start_w(), ui.get_start_h(), if has { 0.0 } else { a.start_show.value }),
            rect(ui.get_tip_x(), ui.get_tip_y(), ui.get_tip_w(), ui.get_tip_h(), if ui.get_tip_index() >= 0 { ui.get_tip() } else { 0.0 }),
            rect(ui.get_menu_x(), ui.get_menu_y(), ui.get_menu_w(), ui.get_menu_h(), a.menu.value),
            rect(ui.get_sub_x(), ui.get_sub_y(), ui.get_sub_w(), ui.get_sub_h(), a.menu.value * a.submenu.value),
        ];
        let thumb_ok = a.thumbs.as_ref().map(|t| t.shown.is_some()).unwrap_or(false);
        let thumb = thumb_ok.then(|| {
            let mut g = rect(ui.get_thumb_x(), ui.get_thumb_y(), ui.get_thumb_w(), ui.get_thumb_h(), a.thumb_show.value * bottom);
            g.radius = 8.0 * scale;
            // whole device pixels, the texture's own size: each texel lands on
            // one pixel (a fractional place or size blends neighbours again)
            g.x = g.x.round();
            g.y = g.y.round();
            g.w = tw as f32;
            g.h = th as f32;
            g
        });
        // the player's glass is dark in every theme: rgba(20,22,26,.86) over
        // the blurred video, a 7 % highlight along the top edge, a 40 % shadow
        let tint = [20.0 / 255.0, 22.0 / 255.0, 26.0 / 255.0, 0.86];
        let line = [1.0, 1.0, 1.0, 0.07];
        comp.shadow = 0.40;
        comp.compose(&saved, &panels, tint, line, scale.max(1.0), thumb, cover);
        comp.restore(&saved);
        compose_ms = ms(tc);
        comp.ui_timing_begin();
    }
    a.f_mpv_ms = mpv_ms;
    a.f_thumb_ms = thumb_ms;
    a.f_compose_ms = compose_ms;
    a.f_before_ms = ms(t_start);
    a.f_before_end = Some(Instant::now());
}

/// `AH_MOTION_REPORT=file`: one JSON line a second with the motion
/// engine's numbers (read by tests).
fn motion_report(a: &mut App) {
    use std::sync::OnceLock;
    static PATH: OnceLock<Option<PathBuf>> = OnceLock::new();
    let Some(path) = PATH.get_or_init(|| std::env::var_os("AH_MOTION_REPORT").map(PathBuf::from)) else { return };
    if a.motion_report_at.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
        return;
    }
    a.motion_report_at = Some(Instant::now());
    let st = a.engine.state();
    let (s, on) = match a.live.as_ref() {
        Some(l) => (l.stats.clone(), a.live_on),
        None => (Default::default(), false),
    };
    let s: ah_interp::live::LiveStats = s;
    let pair_ms = a.live.as_ref().map(|l| l.pair_ms()).unwrap_or(0.0);
    let line = serde_json::json!({
        "t": a.t_loop.elapsed().as_secs_f64(),
        "file": st.path,
        "pos": st.position,
        "playing": !st.paused && st.video.width > 0,
        "engine_on": on,
        "error": a.live_error,
        "src_fps_file": st.video.fps,
        "hz": a.display_hz,
        "w": a.live.as_ref().map(|l| l.size().0).unwrap_or(0),
        "h": a.live.as_ref().map(|l| l.size().1).unwrap_or(0),
        "level": s.level,
        "reason": s.reason,
        "out_fps": s.out_fps,
        "expected_fps": s.expected_fps,
        "src_fps": s.src_fps,
        "share_made": s.share_made,
        "share_held": s.share_held,
        "share_smooth": s.share_smooth,
        "gpu_ms": s.gpu_ms,
        "gpu_ms_p95": s.gpu_ms_p95,
        "gpu_ms_max": s.gpu_ms_max,
        "gpu_ms_worst": s.gpu_ms_worst,
        "pair_ms": pair_ms,
        "made": s.made,
        "held": s.held,
        "smooth": s.smooth,
        "outputs": s.outputs,
        "late": s.late,
        "late_ours": s.late_ours,
        "recoveries": s.recoveries,
        "dropped": s.dropped,
        "flow_late": s.flow_late,
        "fallbacks": s.fallbacks,
        "cuts": s.cuts,
        "repeats": s.repeats,
        "place_worst_ms": s.place_worst_ms,
        "avsync_ms": st.avsync * 1000.0,
        "mpv_drops": st.drops,
        "lookahead_ms": a.live_lookahead * 1000.0,
        "muted": st.muted,
        "audio_out": st.audio.output,
        "audio_out_rate": st.audio.out_rate,
        "audio_codec": st.audio.codec,
        "gpu_util": a.gpu_load.as_ref().and_then(|g| g.get()).map(|l| l.util),
        "gpu_others_util": a.gpu_load.as_ref().and_then(|g| g.get()).and_then(|l| l.others_util),
        "gpu_own_util": a.gpu_load.as_ref().and_then(|g| g.get()).and_then(|l| l.own_util),
        "gpu_busy": a.gpu_load.as_ref().and_then(|g| g.get()).map(|l| l.busy()),
        "gpu_unseen_mb": a.gpu_load.as_ref().and_then(|g| g.get()).map(|l| l.unseen_mb),
        "gpu_others": a.gpu_load.as_ref().and_then(|g| g.get()).map(|l| l.others.iter().map(|(n, m)| format!("{n} {m} %")).collect::<Vec<_>>()),
        "ring": s.ring_len,
        "newest_ms": s.newest_ms,
        "oldest_ms": s.oldest_ms,
        "pending_stats": s.pending_stats,
        "shift_s": s.shift_s,
        "live_paused": s.paused,
        "t_s": s.t_s,
        "replans": s.replans,
        "rushed": s.rushed,
        "slice_p95": s.slice_p95,
        "slice_max": s.slice_max,
        "ui_frames": a.ui_frames,
        "video_frames": a.video_frames,
        "drawn": s.drawn,
        "ring_slots": a.live.as_ref().map(|l| l.ring()).unwrap_or(0),
        "no_room_mb": a.live_no_room.map(|x| x.0),
        "occluded": a.occluded,
        "now_s": a.engine.clock_us() as f64 / 1e6,
        "speed": st.speed,
        // what is on screen against what is heard (media seconds): the
        // picture's frame time less mpv's audio position (audio-delay
        // applied); about 0 at every speed
        "shown_pts": a.live.as_ref().and_then(|l| l.shown_pts()),
        "audio_pts": a.engine.get_f64("audio-pts"),
        "pic_minus_sound_ms": a.live.as_ref().and_then(|l| l.shown_pts()).zip(a.engine.get_f64("audio-pts")).map(|(p, s)| (p - s) * 1000.0),
    });
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "{line}");
    }
}

fn after_rendering(a: &mut App, ui: &PlayerWindow) {
    let size = ui.window().size();
    if let Some(comp) = a.comp.as_mut() {
        unsafe { comp.ui_timing_end() };
    }
    // mpv's contract: one swap report per rendered frame (UI-only frames
    // during animations are not video swaps)
    if a.f_video_frame {
        a.engine.report_swap();
    }
    a.ui_frames += 1;
    if a.warm_frames > 0 && a.first_frame.is_some() {
        a.warm_frames -= 1;
    }
    let now = Instant::now();
    let interval = a.last_frame_end.map(|l| (now - l).as_secs_f64() * 1000.0).unwrap_or(0.0);
    if a.first_frame.is_some_and(|t| t.elapsed().as_secs_f64() > 1.0) && a.last_frame_end.is_some() {
        a.intervals_ms.push(interval);
    }
    a.last_frame_end = Some(now);
    // file-change probe: first swap of the new file, then 1.5 s of watching
    let mut finished = false;
    if let Some(p) = a.switch.as_mut() {
        if p.rendered_at.is_some() {
            if p.at("on screen").is_none() {
                p.mark("on screen");
            } else {
                p.max_interval_ms = p.max_interval_ms.max(interval);
            }
            finished = p.finished();
        } else if p.ms() > 30_000.0 {
            finished = true;
        }
    }
    if finished {
        if let Some(p) = a.switch.take() {
            let drops = a.engine.state().drops as f64;
            let line = p.line(drops);
            trace::trace(&line);
            if switchprobe::verbose() {
                eprintln!("{line}");
            }
            a.switch_log.push(p.summary(drops));
        }
    }
    if trace::frames_enabled() {
        let slint_ms = a.f_before_end.map(ms).unwrap_or(0.0);
        let (gv, gg, gu) = a.comp.as_ref().map(|c| (c.video_timer_ms, c.glass_timer_ms, c.ui_timer_ms)).unwrap_or_default();
        trace::frame_row(&format!(
            "{:.2},{interval:.2},{:.3},{:.3},{:.3},{:.3},{slint_ms:.3},{},{:.4},{:.4},{gv:.3},{gg:.3},{gu:.3},{},{},{},{}",
            a.t_loop.elapsed().as_secs_f64() * 1000.0,
            a.f_before_ms,
            a.f_mpv_ms,
            a.f_thumb_ms,
            a.f_compose_ms,
            a.f_video_frame as u8,
            a.reveal_bottom.value,
            a.reveal_title.value.max(a.reveal_card.value),
            a.engine.state().drops as u64,
            size.width,
            size.height,
            ui.window().scale_factor()
        ));
    }
    // screenshots (tests)
    let since = a.first_frame.map(|t| t.elapsed().as_secs_f64());
    let mut shots: Vec<PathBuf> = Vec::new();
    if let Some(t) = since {
        for i in 0..a.opts.shots.len() {
            if !a.shots_done[i] && t >= a.opts.shots[i].0 {
                a.shots_done[i] = true;
                shots.push(a.opts.shots[i].1.clone());
            }
        }
    }
    shots.extend(testscript::take_due_shots());
    for path in shots {
        if let Some(comp) = a.comp.as_ref() {
            let (w, h) = (size.width as i32, size.height as i32);
            let px = unsafe { comp.read_frame(w, h) };
            a.write_queue.push(std::thread::spawn(move || write_png(&path, w as u32, h as u32, &px)));
        }
    }
    if let Some(comp) = a.comp.as_ref()
        && testscript::record(size.width as i32, size.height as i32, |part| unsafe { comp.read_part(size.height as i32, part) })
    {
        ui.window().request_redraw();
    }
    motion_report(a);
    // what follows our part is Slint presenting the frame (stall.rs)
    stall::step(stall::Step::PlayerPresent);
    // a covered or minimised window asks for nothing (X11 says so; on
    // Wayland the compositor stops the frame callbacks, which holds the
    // redraws by itself): the first refresh after it is shown again is
    // asked at once (input.rs)
    if a.occluded {
        return;
    }
    // a frame waiting for its time needs the refreshes until then
    if a.plain_due_us.is_some() {
        ui.window().request_redraw();
    }
    // every refresh while the video plays or the picture still moves (the
    // pause's settle, the guard's crossfade); a paused, settled picture
    // asks for nothing (no GPU use for a still)
    let live_moving = a.live_on
        && (a.live.as_ref().is_some_and(|l| l.animating()) || (!a.engine.state().paused && a.engine.state().video.width > 0));
    if a.opts.bench_ui || a.animating() || live_moving || a.vis_moving {
        ui.window().request_redraw();
    }
}

fn leave(app: &Rc<RefCell<App>>, ui: &PlayerWindow) {
    let mut a = app.borrow_mut();
    a.inhibit.end();
    if let Some(s) = a.saving.take() {
        s.end();
    }
    a.save_position();
    a.durations.save();
    if a.settings.remember_size && !ui.window().is_fullscreen() && a.mini_from.is_none() {
        let s = ui.window().size().to_logical(ui.window().scale_factor());
        a.settings.width = s.width;
        a.settings.height = s.height;
        if matches!(native_display(ui), NativeDisplay::X11(_)) {
            let p = ui.window().position();
            a.settings.position_x11 = Some((p.x, p.y));
        }
    }
    if !a.settings.bit_perfect {
        a.settings.volume = a.volume.target() as f64;
    }
    if a.opts.test_script.is_none() && a.opts.quit_after.is_none() {
        a.settings.save();
    }
    a.store.save_if_dirty();
    a.comb.end();
    trace::flush();
    for h in a.write_queue.drain(..) {
        let _ = h.join();
    }
    if let Some(path) = a.opts.metrics.clone() {
        let st = a.engine.state().clone();
        let mut v = a.intervals_ms.clone();
        v.sort_by(|x, y| x.partial_cmp(y).unwrap());
        let pct = |p: f64| if v.is_empty() { 0.0 } else { v[((v.len() - 1) as f64 * p).round() as usize] };
        let m = serde_json::json!({
            "first_frame_ms_since_main": a.first_frame.map(|t| (t - a.t_main).as_secs_f64() * 1000.0),
            "video_frames_rendered": a.video_frames,
            "ui_frames": a.ui_frames,
            "ui_p50_ms": pct(0.5), "ui_p99_ms": pct(0.99), "ui_max_ms": v.last().copied(),
            "gpu_timers": a.comp.as_ref().map(|c| c.timer_summaries(30)),
            "hwdec": st.video.hwdec, "position": st.position, "volume": st.volume, "speed": st.speed,
            "paused": st.paused, "muted": st.muted, "fullscreen": ui.window().is_fullscreen(),
            "clarity": a.clarity.label(), "strength": a.strength,
            "file": a.current.as_ref().map(|p| p.to_string_lossy().to_string()),
            "playlist_index": a.playlist.index, "playlist_len": a.playlist.items.len(),
            "playlist_order": a.playlist.order.label(),
            "audio_format": st.audio.format, "audio_out_format": st.audio.out_format, "ao": st.audio.output,
            "frame_drop_count": a.engine.state().drops,
            "hwdec_note": a.hwdec_note,
            "thumbnailer": a.thumbs.is_some(),
            "settings_window_visible": a.settings_win.as_ref().map(|w| w.window().is_visible()),
            "show_remaining": a.settings.show_remaining,
            "bit_perfect": a.settings.bit_perfect,
            "aspect": a.aspect, "zoom": a.zoom, "rotation": a.rotation,
            "switches": a.switch_log,
        });
        if let Ok(mut f) = std::fs::File::create(&path) {
            let _ = writeln!(f, "{}", serde_json::to_string_pretty(&m).unwrap_or_default());
        }
    }
}

/// The end of the program, once everything of ours is written (`leave`).
fn end(code: i32) -> ! {
    // mpv's render context must be freed with the GL context current; the
    // window teardown does that when it runs. Exit without waiting on it.
    // Not std::process::exit: that runs the libraries' exit handlers while
    // mpv's decoder threads still run, and one of them logging into
    // libmpv's torn-down log callback crashed the player at every quit
    // (exit status 139, traced with gdb). Everything of ours is written and
    // flushed above, so end the process at once.
    let _ = std::io::stdout().flush();
    let _ = std::io::stderr().flush();
    #[cfg(target_os = "linux")]
    unsafe {
        libc::_exit(code)
    };
    #[cfg(not(target_os = "linux"))]
    std::process::exit(code);
}

#[cfg(test)]
mod paths {
    use super::whole;
    use std::path::{Path, PathBuf};

    #[test]
    fn a_file_is_named_as_mpv_names_it() {
        let here = std::env::current_dir().unwrap();
        assert_eq!(whole("src/main.rs".into()), here.join("src/main.rs"));
        assert_eq!(whole("src/../src/main.rs".into()), std::fs::canonicalize("src/main.rs").unwrap());
        // whole already, a stream, a file that is not there: as told
        let main = here.join("src/main.rs");
        assert_eq!(whole(main.clone()), main);
        for p in ["https://example.org/a/../b.mkv", "not here.mkv"] {
            assert_eq!(whole(PathBuf::from(p)), Path::new(p));
        }
    }
}
