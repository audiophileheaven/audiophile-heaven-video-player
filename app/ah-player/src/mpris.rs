// SPDX-License-Identifier: GPL-3.0-or-later
//! The desktop's media controls (Linux: MPRIS): Plasma's media controls, the
//! keyboard's media keys (Plasma sends them to the playing player), KDE
//! Connect's remote on the phone, any desktop's "now playing".
//!
//! The desktop's side is `ah_platform::media`'s, on a thread of its own. Here:
//! what plays, told on every housekeeping tick (10 ms; the crate passes on
//! what changed), its cover, and what the desktop asks for, carried out on
//! the UI thread like the matching key or button. No session bus: nothing
//! is told, and nothing else changes.

use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use ah_platform::files;
use ah_platform::media::{About, Calls, Can, Command, Controls, Repeat, State, Status, Track};
use ah_video::{Seek, VideoEngine};
use slint::ComponentHandle;

use crate::PlayerWindow;
use crate::app::App;
use crate::settings::PlayOrder;
use crate::trace::trace;

const RATE_MIN: f64 = 0.25;
const RATE_MAX: f64 = 4.0;

const ABOUT: About = About {
    name: crate::brand::NAME,
    id: "audiophile_heaven_video_player",
    desktop_entry: crate::brand::APP_ID,
    media_types: &[
        "video/mp4", "video/x-matroska", "video/webm", "video/quicktime", "video/x-msvideo", "audio/flac", "audio/mpeg", "audio/ogg",
        "audio/x-wav", "audio/mp4",
    ],
    rates: (RATE_MIN, RATE_MAX),
};

/// An embedded cover on its way to the cache (mpris_art).
struct Saving {
    song: PathBuf,
    part: PathBuf,
    done: PathBuf,
    since: Instant,
    size: u64,
    retried: bool,
}

/// The UI thread's end.
pub struct Mpris {
    controls: Controls,
    asked: mpsc::Receiver<Command>,
    last: Option<State>,
    /// the file the track number belongs to, and the number
    file: Option<PathBuf>,
    track: u64,
    /// the playing song's cover, looked for once: (song, cover)
    art: Option<(PathBuf, Option<PathBuf>)>,
    /// an embedded cover being saved: for which song, where, asked when,
    /// the size seen last tick, and whether it was asked again
    art_saving: Option<Saving>,
    /// the cover beside the playing song, looked for once: (song, cover)
    sidecar: Option<(PathBuf, Option<PathBuf>)>,
    /// the playing file has drawn its first picture (a cover is saved only
    /// then: before, mpv has none to give)
    pub drawn: bool,
    /// since when the engine shows the playing file (a blend's new song can
    /// restart on the second player before the change: then this says it
    /// has its picture)
    shown_since: Option<Instant>,
    /// Stop: "Stopped" until it plays again
    stopped: bool,
    /// the picture's place when it last moved, and when that was: a slide
    /// stands for a minute while it plays, and that is no jump back
    place: f64,
    moved: Instant,
    /// when the playing file changed: its state is held until mpv has it
    /// open (else the new track went out with the old song's title)
    file_since: Instant,
}

impl Mpris {
    /// In the desktop's media controls; None on a system without them.
    pub fn start() -> Option<Mpris> {
        let (tx, asked) = mpsc::channel();
        // (a folder can be opened too)
        let calls = Calls::new(move |c| drop(tx.send(c))).can_open(|p| p.exists());
        Some(Mpris {
            controls: Controls::start(ABOUT, calls).ok()?,
            asked,
            last: None,
            file: None,
            track: 0,
            art: None,
            art_saving: None,
            sidecar: None,
            drawn: false,
            shown_since: None,
            stopped: false,
            place: 0.0,
            moved: Instant::now(),
            file_since: Instant::now(),
        })
    }
}

/// A cover beside the song (cover.jpg, folder.png, ...), as most music
/// folders have.
fn sidecar_cover(song: &Path) -> Option<PathBuf> {
    let dir = song.parent()?;
    let names = ["cover", "folder", "front", "album", "albumart"];
    let exts = ["jpg", "jpeg", "png", "webp"];
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| {
            let stem = p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
            let ext = p.extension().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
            names.contains(&stem.as_str()) && exts.contains(&ext.as_str())
        })
        .collect();
    // (the first name in the list wins: cover before folder before front)
    found.sort_by_key(|p| {
        let stem = p.file_stem().and_then(|s| s.to_str()).map(|s| s.to_ascii_lowercase()).unwrap_or_default();
        names.iter().position(|n| *n == stem).unwrap_or(99)
    });
    found.into_iter().next()
}

/// The saved covers stay few: past 300, the oldest go until 200 are left
/// (one per song with an embedded cover and none beside it, ~150 kB each).
fn prune(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut v: Vec<(std::time::SystemTime, PathBuf)> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.path().extension().is_some_and(|x| x == "jpg"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if v.len() <= 300 {
        return;
    }
    v.sort();
    let n = v.len() - 200;
    for (_, p) in v.into_iter().take(n) {
        let _ = std::fs::remove_file(p);
    }
    trace(&format!("mpris: {n} old saved covers removed"));
}

fn cache_name(p: &Path) -> String {
    // FNV-1a of the path: one cover file per song, made again only if gone
    let mut h: u64 = 0xcbf29ce484222325;
    for b in p.as_os_str().as_encoded_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}.jpg")
}

impl App {
    /// Every housekeeping tick: carry out what the desktop asked, and tell
    /// it what plays now.
    pub fn mpris_tick(&mut self, ui: &PlayerWindow) {
        let Some(m) = self.mpris.as_mut() else { return };
        if !m.controls.is_here() {
            // (no session bus: nothing to tell, no covers to save)
            self.mpris = None;
            return;
        }
        let asked: Vec<Command> = m.asked.try_iter().collect();
        if !asked.is_empty() {
            // (a refused one leaves its property wrong until it is told again)
            m.controls.say_again();
        }
        for c in asked {
            self.mpris_do(ui, c);
        }
        self.mpris_art();
        let mut s = self.mpris_state(ui);
        let st = self.engine.state();
        let place = st.position.max(0.0);
        // the engine shows the playing file (a blend's new file plays on its
        // second player until the swap, and its tags come after)
        let ready = self.current.is_none()
            || (!self.engine.changing()
                && self.engine.tracks_known()
                && self.current.as_ref().is_some_and(|c| Path::new(&st.path) == c.as_path()));
        let Some(m) = self.mpris.as_mut() else { return };
        // a file still opening: its tags, length and place are the last
        // file's until mpv has it, held (up to 1.5 s); the play state goes at
        // once
        let opening = !ready && m.file_since.elapsed() < Duration::from_millis(1500);
        if opening && let Some(l) = m.last.as_ref() {
            s.track = l.track.clone();
            s.can.seek = l.can.seek;
        }
        if crate::trace::enabled() {
            let id = |s: &State| s.track.as_ref().map_or(0, |t| t.id);
            let name = |s: &State| s.track.as_ref().map_or(String::new(), |t| t.title.clone());
            if m.last.as_ref().is_none_or(|l| l.status != s.status || id(l) != id(&s) || name(l) != name(&s)) {
                trace(&format!("mpris: {:?} · track {} \"{}\"", s.status, id(&s), s.track.as_ref().map_or("", |t| &t.title)));
            }
        }
        m.controls.update(&s);
        if place != m.place {
            (m.place, m.moved) = (place, Instant::now());
        }
        if !opening {
            let runs = s.status == Status::Playing && m.moved.elapsed() < Duration::from_millis(250);
            m.controls.clock((place * 1000.0) as u64, runs);
        }
        m.last = Some(s);
    }

    fn mpris_state(&mut self, ui: &PlayerWindow) -> State {
        let loaded = self.current.clone();
        let st = self.engine.state().clone();
        let repeat = self.settings.repeat_playlist;
        let paused = self.paused_now() || st.ended;
        // (bit-perfect: the level is the DAC's; asked for all the same, the
        // user is told so)
        let (volume, loudest) =
            if self.level_elsewhere() { (1.0, 1.0) } else { (self.settings.volume / 100.0, self.settings.volume_cap() / 100.0) };
        let nothing = State { volume: Some(volume), loudest, fullscreen: Some(ui.window().is_fullscreen()), ..State::default() };
        let Some(m) = self.mpris.as_mut() else { return nothing };
        if m.file != loaded {
            m.file = loaded.clone();
            m.file_since = Instant::now();
            m.drawn = false;
            m.shown_since = None;
            m.stopped = false;
            if loaded.is_some() {
                m.track += 1;
            }
        }
        if !paused {
            m.stopped = false;
        }
        let Some(path) = loaded else { return nothing };
        let art = m.art.as_ref().filter(|(f, _)| *f == path).and_then(|(_, c)| c.clone());
        // (a file slow to open: the engine still tells the last one's tags)
        let own = Path::new(&st.path) == path.as_path();
        let known = |s: &str| Some(s.to_string()).filter(|s| own && !s.is_empty());
        let track = Track {
            id: m.track,
            // (mpv's title of a file without one is its whole name)
            title: known(&st.title).filter(|t| path.file_name().is_none_or(|n| n != t.as_str())).or_else(|| path.file_stem().map(|s| s.to_string_lossy().to_string())).unwrap_or_default(),
            artists: known(&st.artist).into_iter().collect(),
            album: if own { st.album.clone() } else { Default::default() },
            length_ms: if own { (st.duration.max(0.0) * 1000.0) as u64 } else { 0 },
            art_version: art.is_some() as u32,
            art: art.into_iter().collect(),
            path,
            ..Track::default()
        };
        let n = self.playlist.items.len();
        State {
            status: if m.stopped {
                Status::Stopped
            } else if paused {
                Status::Paused
            } else {
                Status::Playing
            },
            repeat: if repeat { Repeat::List } else { Repeat::Off },
            shuffle: self.playlist.order == PlayOrder::Shuffle,
            rate: if st.speed > 0.0 { st.speed } else { 1.0 },
            can: Can {
                play: true,
                pause: true,
                next: self.playlist.has_next() || (repeat && n > 1),
                previous: self.playlist.has_prev() || (repeat && n > 1),
                seek: st.duration > 0.0,
            },
            track: Some(track),
            ..nothing
        }
    }

    /// The song's cover for the desktop: the one beside it, else its own
    /// (embedded) saved once into the cache. Videos send none.
    ///
    /// Only for the file the engine shows (in a blend the engine still answers
    /// for the song before until the swap, so its picture was saved as the new
    /// song's cover), and only once it has drawn its first picture (before,
    /// mpv has none to give). The JPEG is written beside its name and renamed
    /// when whole, so the desktop never reads half a file.
    fn mpris_art(&mut self) {
        let Some(path) = self.current.clone() else { return };
        let shows_it = !self.engine.changing()
            && self.engine.tracks_known()
            && Path::new(&self.engine.state().path) == path.as_path();
        let cover = shows_it && self.file_picture() == crate::vis_ui::FilePicture::Cover;
        let song = crate::playlist::kind_of(&path) == Some(crate::playlist::Kind::Song);
        let Some(m) = self.mpris.as_mut() else { return };
        // a save for a song no longer playing goes (its file is not used)
        if m.art_saving.as_ref().is_some_and(|w| w.song != path) {
            if let Some(w) = m.art_saving.take() {
                let _ = std::fs::remove_file(&w.part);
            }
        }
        if m.art.as_ref().is_some_and(|(f, _)| *f == path) {
            return;
        }
        if let Some(w) = m.art_saving.as_mut() {
            let size = std::fs::metadata(&w.part).map(|x| x.len()).unwrap_or(0);
            // whole: the same size two ticks running, and the JPEG's end mark
            let whole = size > 0 && size == w.size && jpeg_complete(&w.part);
            w.size = size;
            if whole && files::rename_replacing(&w.part, &w.done).is_ok() {
                trace(&format!("mpris: cover saved {}", w.done.display()));
                m.art = Some((path, Some(w.done.clone())));
                m.art_saving = None;
                return;
            }
            if w.since.elapsed() < Duration::from_secs(3) {
                return;
            }
            if !w.retried {
                // (asked too early, or mpv was busy: once more)
                w.retried = true;
                w.since = Instant::now();
                w.size = 0;
                let part = w.part.clone();
                let _ = self.engine.save_picture(&part);
                return;
            }
            // (it never came: no cover for this song)
            let _ = std::fs::remove_file(&w.part);
            m.art_saving = None;
            m.art = Some((path, None));
            return;
        }
        if !song {
            m.art = Some((path, None));
            return;
        }
        // the cover beside it: looked for once per song
        if m.sidecar.as_ref().is_none_or(|(f, _)| *f != path) {
            m.sidecar = Some((path.clone(), sidecar_cover(&path)));
        }
        if let Some(c) = m.sidecar.as_ref().and_then(|(_, c)| c.clone()) {
            m.art = Some((path, Some(c)));
            return;
        }
        if !shows_it {
            return;
        }
        let shown = *m.shown_since.get_or_insert_with(Instant::now);
        if !cover {
            // (a song with no picture at all sends none)
            m.art = Some((path, None));
            return;
        }
        if !m.drawn && shown.elapsed() < Duration::from_millis(400) {
            return;
        }
        let dir = crate::settings::cache_dir().join("mpris-art");
        let done = dir.join(cache_name(&path));
        if done.exists() {
            m.art = Some((path, Some(done)));
            return;
        }
        prune(&dir);
        let part = done.with_extension("part.jpg");
        let _ = std::fs::remove_file(&part);
        m.art_saving = Some(Saving { song: path, part: part.clone(), done, since: Instant::now(), size: 0, retried: false });
        let _ = self.engine.save_picture(&part);
    }

    fn mpris_do(&mut self, ui: &PlayerWindow, c: Command) {
        trace(&format!("mpris: {c:?}"));
        match c {
            Command::Raise => {
                crate::raise::bring_to_front(self, ui, &crate::raise::Activation::default());
            }
            Command::Quit => {
                ui.window().dispatch_event(slint::platform::WindowEvent::CloseRequested);
            }
            Command::Next => self.next(ui, true),
            Command::Previous => self.next(ui, false),
            Command::PlayPause => self.toggle_pause(),
            Command::Pause => {
                if !self.paused_now() {
                    self.toggle_pause();
                }
            }
            Command::Play => {
                if self.current.is_none() {
                    if !self.playlist.items.is_empty() {
                        self.open_plays = true;
                        self.load_current(ui);
                    }
                } else if self.paused_now() || self.engine.state().ended {
                    self.toggle_pause();
                }
            }
            Command::Stop => {
                if !self.paused_now() {
                    self.toggle_pause();
                }
                self.note_seek(ah_video::SeekPrecision::Keyframe);
                self.engine.seek(Seek::Absolute(0.0), ah_video::SeekPrecision::Keyframe);
                if let Some(m) = self.mpris.as_mut() {
                    m.stopped = true;
                }
            }
            Command::SeekBy(us) => self.seek_relative(ui, us as f64 / 1e6),
            Command::SeekTo(id, us) => {
                // (only for the track the desktop was told of: a stale id
                // is ignored)
                let told = self.mpris.as_ref().and_then(|m| m.last.as_ref()?.track.as_ref().map(|t| t.id));
                let (d, to) = (self.engine.state().duration, us as f64 / 1e6);
                if told == Some(id) && d > 0.0 && to <= d {
                    self.seek_release((to / d) as f32);
                }
            }
            Command::Open(p) => self.open_paths(ui, vec![p]),
            Command::Volume(v) => {
                if self.level_elsewhere() {
                    self.show_toast(ui, self.level_words().into());
                } else {
                    self.set_volume_target(ui, (v * 100.0).clamp(0.0, self.settings.volume_cap()));
                }
            }
            Command::Rate(r) => {
                if self.settings.bit_perfect {
                    self.show_toast(ui, "bit-perfect: speed stays 1×".into());
                } else {
                    self.engine.set_speed(r.clamp(RATE_MIN, RATE_MAX));
                    self.show_toast(ui, format!("speed {:.2}×", r.clamp(RATE_MIN, RATE_MAX)));
                }
            }
            Command::Shuffle(on) => {
                if (self.playlist.order == PlayOrder::Shuffle) != on {
                    self.toggle_shuffle(ui);
                }
            }
            Command::Repeat(r) => {
                // the player repeats the list or nothing: "this one" (Plasma's
                // cycle: nothing, the list, this one) turns the repeat over,
                // so the button can turn it off again
                let on = match r {
                    Repeat::Off => false,
                    Repeat::List => true,
                    Repeat::One => !self.settings.repeat_playlist,
                };
                if self.settings.repeat_playlist != on {
                    self.toggle_repeat(ui);
                }
            }
            Command::Fullscreen(on) => {
                if ui.window().is_fullscreen() != on {
                    self.toggle_fullscreen(ui);
                }
            }
        }
    }
}

/// A JPEG ends with its end-of-image mark (mpv writes the file as it
/// encodes: before the mark, the desktop would read half a picture).
fn jpeg_complete(p: &Path) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(p) else { return false };
    let mut end = [0u8; 2];
    f.seek(SeekFrom::End(-2)).is_ok() && f.read_exact(&mut end).is_ok() && end == [0xFF, 0xD9]
}
