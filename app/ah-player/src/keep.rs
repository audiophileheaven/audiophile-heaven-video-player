// SPDX-License-Identifier: GPL-3.0-or-later
//! What is kept of a film besides one screenshot: the part that loops as a
//! clip, and a series of screenshots. Always new files, never over another
//! one; the film itself is only read. One at a time, on a thread of its own.
//!
//! A clip is copied, not encoded again: nothing is lost, and it takes a
//! moment. The price: a picture can only be the first one if it is whole in
//! the file (a keyframe), so the clip may begin a little before the part. It
//! says so when it does.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use ah_platform::{dirs, files};
use ah_video::mpv::MpvEngine;
use ah_video::{EngineEvent, Seek, SeekPrecision, VideoEngine};

use crate::app::App;
use crate::helpers;
use crate::part::fmt_tenths;
use crate::trace::trace;
use crate::PlayerWindow;

/// What is being saved, and what it says when it is done.
pub struct Saving {
    said: Arc<Mutex<Option<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

type Made = Result<String, String>;

impl Saving {
    fn start(what: &'static str, make: impl FnOnce(&AtomicBool) -> Made + Send + 'static) -> Option<Saving> {
        let (said, stop) = (Arc::new(Mutex::new(None)), Arc::new(AtomicBool::new(false)));
        let (said2, stop2) = (said.clone(), stop.clone());
        let thread = std::thread::Builder::new().name("ah-keep".into()).spawn(move || {
            let t0 = Instant::now();
            let made = make(&stop2);
            trace(&format!("{what} in {:.1} s: {made:?}", t0.elapsed().as_secs_f64()));
            *said2.lock().unwrap_or_else(|e| e.into_inner()) = Some(made.unwrap_or_else(|e| e));
        });
        Some(Saving { said, stop, thread: Some(thread.ok()?) })
    }

    /// At quit: nothing half made stays behind.
    pub fn end(mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// `name.ext`, or `name (2).ext`...: the first that is free, tried in one
/// step with what gives it the name.
fn free_name<T>(dir: &Path, name: &str, ext: &str, mut take: impl FnMut(&Path) -> std::io::Result<T>) -> std::io::Result<(PathBuf, T)> {
    for n in 1..1000 {
        let path = dir.join(if n == 1 { format!("{name}.{ext}") } else { format!("{name} ({n}).{ext}") });
        match take(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            r => return r.map(|t| (path, t)),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

/// The film's name, short enough that the times and an ending still fit
/// behind it (a file name has 255 bytes).
fn stem(file: &Path) -> String {
    let mut s = file.file_stem().map(|s| s.to_string_lossy().into_owned()).filter(|s| !s.is_empty()).unwrap_or_else(|| "video".into());
    let mut end = s.len().min(190);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    s
}

/// What a player that was killed left half made in this folder: hidden files
/// of ours (`.name.mkv.PID.part`) whose player is gone.
fn left_behind(dir: &Path) {
    let Ok(list) = std::fs::read_dir(dir) else { return };
    for e in list.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(rest) = name.strip_prefix('.').and_then(|n| n.strip_suffix(".part")) else { continue };
        let Some((clip, pid)) = rest.rsplit_once('.') else { continue };
        let ours = [".mkv", ".mp4", ".mka"].iter().any(|x| clip.ends_with(x)) && clip.contains(" to ");
        if ours && pid.parse().is_ok_and(|p| !ah_platform::process::is_alive(p)) {
            trace(&format!("clip: half made and left behind: {name}"));
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// ffmpeg's own words for a failure, the last line of them.
fn last_line(text: &[u8]) -> String {
    let t = String::from_utf8_lossy(text);
    t.lines().rev().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no reason given").chars().take(120).collect()
}

/// The ways to write it, best first: (ending, streams, the format's words).
fn ways(film: &Path, picture: bool) -> Vec<(&'static str, &'static [&'static str], &'static [&'static str])> {
    let ending = film.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut v: Vec<(&str, &[&str], &[&str])> = Vec::new();
    if !picture {
        return vec![("mka", &["0:a"], &["-f", "matroska"])];
    }
    if ["mp4", "m4v", "mov"].contains(&ending.as_str()) {
        v.push(("mp4", &["0:v:0", "0:a?", "0:s?"], &["-movflags", "+faststart", "-f", "mp4"]));
    }
    // (all of it, its subtitles' fonts too; else its picture and sound:
    // Matroska does not take every kind of subtitle)
    v.push(("mkv", &["0:v:0", "0:a?", "0:s?", "0:t?"], &["-f", "matroska"]));
    v.push(("mkv", &["0:v:0", "0:a?"], &["-f", "matroska"]));
    v
}

fn clip(film: &Path, dir: &Path, (a, b): (f64, f64), picture: bool, dolby: bool, stop: &AtomicBool) -> Made {
    std::fs::create_dir_all(dir).map_err(|e| format!("The clip's folder can't be made: {e}"))?;
    let name = format!("{} {} to {}", stem(film), fmt_tenths(a), fmt_tenths(b)).replace([':', '/'], ".");
    left_behind(dir);
    let mut why = String::new();
    for (ending, streams, format) in ways(film, picture) {
        let part = files::part_beside(&dir.join(format!("{name}.{ending}")));
        let mut c = helpers::command(helpers::ffmpeg());
        helpers::dies_with_us(&mut c);
        c.args(["-nostdin", "-v", "error", "-y", "-ss", &format!("{a:.4}"), "-to", &format!("{b:.4}"), "-i"]).arg(crate::vis::feed::file_arg(film));
        for s in streams {
            c.args(["-map", s]);
        }
        if dolby {
            // (else an MP4 loses the note that it is Dolby Vision, and with it
            // its colours)
            c.args(["-strict", "unofficial"]);
        }
        c.args(["-c", "copy", "-map_chapters", "-1"]).args(format).arg(crate::vis::feed::file_arg(&part));
        let mut child = match c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn() {
            Ok(c) => c,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err("Saving a clip needs the program ffmpeg".into()),
            Err(e) => return Err(format!("ffmpeg can't be started: {e}")),
        };
        // (read beside it: a full pipe would hold it up)
        let mut pipe = child.stderr.take();
        let words = std::thread::spawn(move || {
            let mut v = Vec::new();
            if let Some(p) = pipe.as_mut() {
                let _ = std::io::Read::read_to_end(p, &mut v);
            }
            v
        });
        let ok = loop {
            if stop.load(Ordering::Relaxed) {
                let _ = child.kill();
                let _ = child.wait();
                let _ = std::fs::remove_file(&part);
                return Err("The clip was not finished".into());
            }
            match child.try_wait() {
                Ok(Some(s)) => break s.success(),
                Ok(None) => std::thread::sleep(Duration::from_millis(30)),
                Err(_) => break false,
            }
        };
        let words = words.join().unwrap_or_default();
        if ok && std::fs::metadata(&part).is_ok_and(|m| m.len() > 0) {
            let long = length(&part);
            let (path, ()) = free_name(dir, &name, ending, |p| files::rename_no_replace(&part, p)).map_err(|e| {
                let _ = std::fs::remove_file(&part);
                format!("The clip can't be named: {e}")
            })?;
            let early = long.map_or(0.0, |l| l - (b - a));
            let where_ = crate::settings_ui::tilde(path.parent().unwrap_or(dir));
            return Ok(match early > 0.3 {
                true => format!("Clip saved in {where_} · it begins {early:.1} s earlier: without loss it can't be cut closer"),
                false => format!("Clip saved in {where_}"),
            });
        }
        let _ = std::fs::remove_file(&part);
        why = last_line(&words);
        trace(&format!("clip as {ending}: {why}"));
    }
    Err(format!("The clip can't be saved: {why}"))
}

fn length(file: &Path) -> Option<f64> {
    let o = helpers::command(helpers::ffprobe())
        .args(["-v", "error", "-show_entries", "format=duration", "-of", "default=nw=1:nk=1"])
        .arg(crate::vis::feed::file_arg(file))
        .stdin(Stdio::null())
        .output()
        .ok()?;
    String::from_utf8_lossy(&o.stdout).trim().parse().ok()
}

/// The middles of `n` equal pieces.
fn moments((a, b): (f64, f64), n: usize) -> Vec<f64> {
    (0..n).map(|i| a + (b - a) * (i as f64 + 0.5) / n as f64).collect()
}

/// A second mpv draws them, into files alone: what is on screen plays on.
/// `own`: a film in Dolby Vision that is nothing without its own colours, which
/// mpv does not give a saved picture (ah_video::mpv::still does; mpv then
/// writes it like any other).
fn series(film: &Path, dir: &Path, times: &[f64], ending: &str, comb: ah_video::CombPlan, own: bool, stop: &AtomicBool) -> Made {
    std::fs::create_dir_all(&dir).map_err(|e| format!("The screenshots' folder can't be made: {e}"))?;
    let failed = |e: &dyn std::fmt::Display| format!("The screenshots can't be made: {e}");
    let options =
        [("vo", "null"), ("ao", "null"), ("aid", "no"), ("sid", "no"), ("hwdec", "no"), ("pause", "yes"), ("hr-seek", "yes"), ("resume-playback", "no")];
    let mut mpv = MpvEngine::new(&options).map_err(|e| failed(&e))?;
    mpv.set_comb(film, comb);
    // until it says so; None: it never did, or the player is closing
    // (of a new file nothing counts until it is open, and the end of the one
    // before it is no end)
    let (before, loaded) = (Cell::new(false), Cell::new(true));
    let wait = |mpv: &mut MpvEngine, done: &dyn Fn(&MpvEngine, &EngineEvent) -> bool| -> Option<()> {
        let t0 = Instant::now();
        while t0.elapsed() < Duration::from_secs(30) && !stop.load(Ordering::Relaxed) {
            for e in mpv.poll() {
                match e {
                    EngineEvent::FileLoaded => loaded.set(true),
                    EngineEvent::EndOfFile if !loaded.get() && before.take() => {}
                    EngineEvent::EndOfFile => return None,
                    _ if loaded.get() && done(mpv, &e) => return Some(()),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        None
    };
    let (mut saved, mut raw) = (0, None);
    for (i, t) in times.iter().enumerate() {
        if own {
            let picture = match ah_video::mpv::still(helpers::ffmpeg_of_ours, Path::new(&crate::vis::feed::file_arg(film)), *t, Duration::from_secs(30), stop) {
                Ok(p) => p,
                Err(e) if i == 0 => return Err(failed(&e)),
                Err(_) => break,
            };
            raw.get_or_insert_with(|| Raw(std::env::temp_dir().join(format!("ah-still-{}.png", std::process::id()))));
            let Some(Raw(file)) = &raw else { break };
            hdr_png(file, &picture).map_err(|e| failed(&e))?;
            mpv.load(file, None).map_err(|e| failed(&e))?;
            before.set(i > 0);
            loaded.set(false);
        } else if i == 0 {
            mpv.load(film, Some(*t)).map_err(|e| failed(&e))?;
        } else {
            mpv.seek(Seek::Absolute(*t), SeekPrecision::Exact);
        }
        let Some(()) = wait(&mut mpv, &|_, e| matches!(e, EngineEvent::PlaybackRestart)) else { break };
        let name = format!("{} {}", stem(film), fmt_tenths(*t)).replace([':', '/'], ".");
        // (the name is taken with an empty file, which mpv then writes)
        let (path, _) = free_name(&dir, &name, ending, |p| std::fs::File::create_new(p)).map_err(|e| failed(&e))?;
        let _ = mpv.save_picture(&path);
        let t0 = Instant::now();
        while !mpv.settled() && t0.elapsed() < Duration::from_secs(30) {
            mpv.poll();
            std::thread::sleep(Duration::from_millis(5));
        }
        match std::fs::metadata(&path).map(|m| m.len()) {
            Ok(n) if n > 0 => saved += 1,
            _ => {
                let _ = std::fs::remove_file(&path);
                break;
            }
        }
    }
    let where_ = crate::settings_ui::tilde(&dir);
    match saved {
        0 => Err(failed(&"the film could not be read")),
        1 if times.len() == 1 => Ok(format!("screenshot saved to {where_}")),
        n if n < times.len() => Err(format!("Only {n} of {} screenshots were made, in {where_}", times.len())),
        n => Ok(format!("{n} screenshots saved in {where_}")),
    }
}

/// A picture on its way to mpv; gone when it is done with.
struct Raw(PathBuf);
impl Drop for Raw {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// 16 bits, with the note that its colours are BT.2020 and PQ.
fn hdr_png(path: &Path, p: &ah_video::mpv::Still) -> std::io::Result<()> {
    let mut e = png::Encoder::new(std::io::BufWriter::new(std::fs::File::create(path)?), p.width, p.height);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Sixteen);
    e.set_compression(png::Compression::Fastest);
    let mut w = e.write_header()?;
    w.write_chunk(png::chunk::ChunkType(*b"cICP"), &[9, 16, 0, 1])?;
    w.write_image_data(&p.rgb.iter().flat_map(|v| v.to_be_bytes()).collect::<Vec<u8>>())?;
    Ok(w.finish()?)
}

impl App {
    /// The film's colours are Dolby's own (on screen or not: a graphics card
    /// too old for them does not matter to a file).
    fn own_colours(&self) -> bool {
        self.engine.state().video.dolby.is_some()
    }

    /// One screenshot of such a film: false for any other, which mpv saves.
    pub fn save_own_picture(&mut self, ui: &PlayerWindow) -> bool {
        let Some(film) = self.current.clone().filter(|p| self.own_colours() && crate::vis::feed::local(p)) else { return false };
        let at = self.shown_frame_time().unwrap_or(self.engine.state().position);
        let (dir, ending, comb) = (self.screenshot_dir(), self.settings.screenshot_format.clone(), self.comb_plan(&film));
        self.keep(ui, "Saving the screenshot…".into(), "screenshot", move |stop| series(&film, &dir, &[at], &ending, comb, true, stop));
        true
    }

    pub fn clip_dir(&self) -> PathBuf {
        match self.settings.clip_dir.trim() {
            "" => dirs::user_folder(dirs::Folder::Videos).unwrap_or_else(std::env::temp_dir).join(crate::brand::SHOTS_DIR),
            d => crate::settings::typed_folder(d),
        }
    }

    fn keep(&mut self, ui: &PlayerWindow, says: String, what: &'static str, make: impl FnOnce(&AtomicBool) -> Made + Send + 'static) {
        if self.saving.is_some() {
            self.show_toast(ui, "Still saving the last one".into());
            return;
        }
        self.saving = Saving::start(what, make);
        self.show_toast(ui, says);
    }

    /// The part that loops, as a file of its own.
    pub fn save_clip(&mut self, ui: &PlayerWindow) {
        let (Some(film), Some(part)) = (self.current.clone().filter(|p| crate::vis::feed::local(p)), self.part.both()) else { return };
        let (dir, picture, dolby) = (self.clip_dir(), !self.audio_only(), self.engine.state().video.dolby.is_some());
        self.keep(ui, "Saving the clip…".into(), "clip", move |stop| clip(&film, &dir, part, picture, dolby, stop));
    }

    /// Screenshots spread evenly over the part that loops, else over the
    /// whole film: the pictures as they are in the file.
    pub fn save_series(&mut self, ui: &PlayerWindow) {
        let Some(film) = self.current.clone().filter(|p| crate::vis::feed::local(p) && !self.audio_only()) else {
            self.show_toast(ui, "There are no pictures here to save".into());
            return;
        };
        let whole = (0.0, self.engine.state().duration);
        let span = self.part.both().unwrap_or(whole);
        let n = self.settings.series_count.clamp(2, 60) as usize;
        if span.1 - span.0 <= 0.0 {
            return;
        }
        let over = if self.part.both().is_some() { "the loop" } else { "the video" };
        let (dir, ending, comb, own) = (self.screenshot_dir().join(stem(&film)), self.settings.screenshot_format.clone(), self.comb_plan(&film), self.own_colours());
        self.keep(ui, format!("Saving {n} screenshots across {over}…"), "series", move |stop| series(&film, &dir, &moments(span, n), &ending, comb, own, stop));
    }

    /// Every housekeeping tick.
    pub fn keep_tick(&mut self, ui: &PlayerWindow) {
        let Some(said) = self.saving.as_ref().and_then(|s| s.said.lock().unwrap_or_else(|e| e.into_inner()).take()) else { return };
        if let Some(mut s) = self.saving.take() {
            if let Some(t) = s.thread.take() {
                let _ = t.join();
            }
        }
        self.show_toast(ui, said);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_that_is_free() {
        let dir = std::env::temp_dir().join(format!("ah-keep-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let make = |name| free_name(&dir, name, "txt", |p| std::fs::File::create_new(p)).unwrap().0.file_name().unwrap().to_string_lossy().into_owned();
        assert_eq!([make("a"), make("a"), make("a"), make("b")], ["a.txt", "a (2).txt", "a (3).txt", "b.txt"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_that_fits() {
        assert_eq!(stem(Path::new("/x/film.mkv")), "film");
        let long = "初".repeat(80);
        let s = stem(Path::new(&format!("/x/{long}.mkv")));
        assert!(s.len() <= 190 && long.starts_with(&s), "{}", s.len());
    }

    #[test]
    fn only_what_a_dead_player_left() {
        let dir = std::env::temp_dir().join(format!("ah-keep-left-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let me = std::process::id();
        let names = [format!(".a 0.01.0 to 0.02.0.mkv.{me}.part"), ".a 0.01.0 to 0.02.0.mkv.999999999.part".into(), ".mine.999999999.part".into(), "a to b.mkv".into()];
        for n in &names {
            std::fs::write(dir.join(n), "x").unwrap();
        }
        left_behind(&dir);
        assert_eq!([0, 1, 2, 3].map(|i: usize| dir.join(&names[i]).exists()), [true, false, true, true]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn where_the_pictures_are_taken() {
        assert_eq!(moments((10.0, 20.0), 5), [11.0, 13.0, 15.0, 17.0, 19.0]);
    }

    #[test]
    fn how_a_clip_is_written() {
        let endings = |f: &str, p| ways(Path::new(f), p).iter().map(|w| w.0).collect::<Vec<_>>();
        assert_eq!(endings("a.MP4", true), ["mp4", "mkv", "mkv"]);
        assert_eq!(endings("a.webm", true), ["mkv", "mkv"]);
        assert_eq!(endings("a.flac", false), ["mka"]);
    }
}
