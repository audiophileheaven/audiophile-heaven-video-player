// SPDX-License-Identifier: GPL-3.0-or-later
//! What the Turntable needs to know about the whole song: its name, who plays
//! it, and its loudness from start to end, left and right: POINTS values a
//! side, 0 to 1, where 1 is the song's own loud passages (its 98th
//! percentile). Read once per song, quietly, by ffprobe and ffmpeg in a
//! thread of its own.

use super::AudioStream;
use crate::helpers;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};

pub const POINTS: usize = 2048;
/// The decode's rate: loudness needs no more.
const RATE: usize = 22050;
/// Frames summed together while reading, at first (the curve is binned from these).
const BLOCK: usize = 64;

#[derive(Clone, Default)]
pub struct Curve {
    /// From its tags (empty without them).
    pub title: String,
    pub artist: String,
    pub left: Option<Arc<Vec<f32>>>,
    pub right: Option<Arc<Vec<f32>>>,
    /// The amplitude (RMS) that reads 1.
    pub reference: f32,
    /// Goes up whenever something above changes.
    pub version: u64,
}

#[derive(Default)]
struct Shared {
    curve: Curve,
    /// The read under way (its number), if one is.
    reading: Option<u64>,
    reads: u64,
}

pub struct Song {
    s: Arc<Mutex<Shared>>,
    file: PathBuf,
    stream: Option<AudioStream>,
}

impl Song {
    pub fn new() -> Self {
        Song { s: Arc::new(Mutex::new(Shared::default())), file: PathBuf::new(), stream: None }
    }

    /// The song on screen (read once when it changes). Files on this
    /// computer only: a stream would be fetched a second time, and a live
    /// one never ends.
    /// The song wanted: its file, and its stream once heard (None: not yet:
    /// read once it is). The same file with no stream known is no change.
    pub fn want(&mut self, file: &Path, stream: Option<AudioStream>) {
        let same = self.file == file;
        if same && (stream.is_none() || self.stream == stream) {
            return;
        }
        // (the first stream heard of the song shown: its read begins, the
        // record is not cleared a second time)
        let fresh = !(same && self.stream.is_none());
        self.file = file.to_path_buf();
        self.stream = stream;
        {
            // (a read of the song before stops)
            let mut g = self.s.lock().unwrap();
            g.reading = None;
            if fresh {
                let v = g.curve.version + 1;
                g.curve = Curve { version: v, ..Default::default() };
            }
        }
        let Some(stream) = stream.filter(|s| *s != AudioStream::Unreadable) else { return };
        if !super::feed::local(file) {
            return;
        }
        crate::trace::trace(&format!("visualizer: reading the song {} ({stream:?})", file.display()));
        let me = {
            let mut g = self.s.lock().unwrap();
            g.reads += 1;
            g.reading = Some(g.reads);
            g.reads
        };
        let (s, file) = (self.s.clone(), file.to_path_buf());
        let _ = std::thread::Builder::new().name("vis-song".into()).spawn(move || {
            // (the song is read for a picture, never ahead of what plays; its
            // helper programs inherit it)
            let _ = ah_platform::thread::background(ah_platform::thread::Background::Processor);
            read(&s, &file, stream, me);
            let mut g = s.lock().unwrap();
            if g.reading == Some(me) {
                g.reading = None;
            }
        });
    }

    /// No longer wanted (another visualizer, a video, hidden): a read
    /// under way stops (asked again, it starts again); a finished one stays.
    pub fn stop(&mut self) {
        let mut g = self.s.lock().unwrap();
        if g.reading.take().is_some() {
            self.file = PathBuf::new();
        }
    }

    /// Its read was begun, or is done.
    pub fn asked(&self) -> bool {
        self.stream.is_some()
    }

    /// Its read ended, and there was nothing to be had (no ffmpeg, a file
    /// it can't read).
    pub fn unreadable(&self) -> bool {
        let g = self.s.lock().unwrap();
        self.asked() && g.reading.is_none() && g.curve.left.is_none()
    }

    pub fn version(&self) -> u64 {
        self.s.lock().unwrap().curve.version
    }

    pub fn now(&self) -> Curve {
        self.s.lock().unwrap().curve.clone()
    }
}

/// Into the curve, if this read (`me`) is still the one wanted.
fn publish(s: &Mutex<Shared>, me: u64, f: impl FnOnce(&mut Curve)) -> bool {
    let mut g = s.lock().unwrap();
    if g.reading != Some(me) {
        return false;
    }
    f(&mut g.curve);
    g.curve.version += 1;
    true
}

/// The song's loudness as it is read: blocks of frames summed (squares, left
/// and right, and how many), merged in pairs whenever there are too many, so
/// a ten-hour file takes no more than a short one.
#[derive(Default)]
pub struct Blocks {
    pub blocks: Vec<(f64, f64, u64)>,
    /// Frames a block, now.
    size: u64,
    open: (f64, f64, u64),
}

/// At most this many blocks are kept (then two become one).
const MOST: usize = 4 * POINTS;

impl Blocks {
    pub fn new() -> Self {
        Blocks { size: BLOCK as u64, ..Default::default() }
    }

    pub fn push(&mut self, l: f64, r: f64) {
        self.open = (self.open.0 + l * l, self.open.1 + r * r, self.open.2 + 1);
        if self.open.2 >= self.size {
            self.blocks.push(std::mem::take(&mut self.open));
            if self.blocks.len() >= MOST {
                self.blocks = self.blocks.chunks(2).map(|c| c.iter().fold((0.0, 0.0, 0), |a, b| (a.0 + b.0, a.1 + b.1, a.2 + b.2))).collect();
                self.size *= 2;
            }
        }
    }

    /// The curve: POINTS values a side over the song's 98th percentile, and
    /// that reference (None: nothing was read).
    pub fn curve(mut self) -> Option<(Vec<f32>, Vec<f32>, f32)> {
        if self.open.2 > 0 {
            self.blocks.push(self.open);
        }
        let nb = self.blocks.len();
        if nb == 0 {
            return None;
        }
        let (mut left, mut right) = (vec![0f32; POINTS], vec![0f32; POINTS]);
        for i in 0..POINTS {
            let a = (i * nb / POINTS).min(nb - 1);
            let b = ((i + 1) * nb / POINTS).max(a + 1).min(nb);
            let (l, r, n) = self.blocks[a..b].iter().fold((0.0, 0.0, 0), |x, y| (x.0 + y.0, x.1 + y.1, x.2 + y.2));
            let n = n.max(1) as f64;
            left[i] = (l / n).sqrt() as f32;
            right[i] = (r / n).sqrt() as f32;
        }
        let mut all: Vec<f32> = left.iter().chain(&right).copied().collect();
        all.sort_by(f32::total_cmp);
        let reference = all[(all.len() as f32 * 0.98) as usize].max(1e-4);
        for v in left.iter_mut().chain(right.iter_mut()) {
            *v = (*v / reference).min(1.0);
        }
        Some((left, right, reference))
    }
}

fn read(s: &Mutex<Shared>, file: &Path, stream: AudioStream, me: u64) {
    let input = super::feed::file_arg(file);
    // its tags: title and artist (ffprobe comes with ffmpeg)
    if let Ok(o) = helpers::command(helpers::ffprobe())
        .args(["-v", "error", "-show_entries", "format_tags=title,artist:stream_tags=title,artist", "-of", "default=nw=1"])
        .arg(&input)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
    {
        let text = String::from_utf8_lossy(&o.stdout);
        let tag = |k: &str| {
            text.lines()
                .find_map(|l| l.split_once('=').filter(|(a, _)| a.eq_ignore_ascii_case(&format!("TAG:{k}"))).map(|(_, v)| v.trim().to_string()))
                .filter(|v| !v.is_empty())
        };
        let (title, artist) = (tag("title"), tag("artist"));
        if title.is_some() || artist.is_some() {
            let ok = publish(s, me, |c| {
                if let Some(t) = title {
                    c.title = t;
                }
                c.artist = artist.unwrap_or_default();
            });
            if !ok {
                return;
            }
        }
    }
    // its loudness, start to end
    let Ok(mut child) = helpers::command(helpers::ffmpeg())
        .args(["-nostdin", "-v", "error", "-i"])
        .arg(&input)
        .args(["-vn", "-map", &super::feed::map_of(stream), "-ac", "2", "-ar", &RATE.to_string(), "-f", "f32le", "-"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    else {
        return;
    };
    let mut pipe = child.stdout.take().unwrap();
    let t0 = std::time::Instant::now();
    let mut frames = 0u64;
    let mut buf = vec![0u8; BLOCK * 8 * 64];
    let mut blocks = Blocks::new();
    let mut carry: Vec<u8> = Vec::new();
    loop {
        let k = match pipe.read(&mut buf) {
            Ok(0) => break,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
            Ok(k) => k,
        };
        carry.extend_from_slice(&buf[..k]);
        let whole = carry.len() / 8 * 8;
        for c in carry[..whole].chunks_exact(8) {
            blocks.push(f32::from_le_bytes([c[0], c[1], c[2], c[3]]) as f64, f32::from_le_bytes([c[4], c[5], c[6], c[7]]) as f64);
        }
        frames += (whole / 8) as u64;
        carry.drain(..whole);
        // (another song or stream came, or the Turntable is no longer shown)
        if s.lock().unwrap().reading != Some(me) {
            let _ = child.kill();
            let _ = child.wait();
            crate::trace::trace(&format!("visualizer: the song's read stopped at {:.0} s of it", frames as f64 / RATE as f64));
            return;
        }
    }
    let _ = child.wait();
    crate::trace::trace(&format!("visualizer: the song read whole ({:.0} s) in {:.0} ms", frames as f64 / RATE as f64, t0.elapsed().as_secs_f64() * 1000.0));
    let Some((left, right, reference)) = blocks.curve() else { return };
    publish(s, me, |c| {
        c.left = Some(Arc::new(left));
        c.right = Some(Arc::new(right));
        c.reference = reference;
    });
}
