// SPDX-License-Identifier: GPL-3.0-or-later
//! Pictures in the playlist. On Linux they come from the desktop's own
//! thumbnail cache (freedesktop: the file manager has filled it for most
//! folders already), so they are there at once; one that is missing is made
//! with ffmpeg, a frame from a quarter into the file or a song's cover, and
//! put into the same cache, one at a time, at the lowest priority, only for
//! the rows in view. Elsewhere the player keeps its own. Nothing of a file is
//! changed.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, UNIX_EPOCH};

use slint::{Rgba8Pixel, SharedPixelBuffer};

use crate::helpers;
use crate::trace::trace;

/// This many are kept ready.
const KEPT: usize = 400;
/// One file may take this long, and a file without a picture is looked at
/// again after this (it may still have been on its way).
const LIMIT: Duration = Duration::from_secs(20);
const AGAIN: Duration = Duration::from_secs(30);

/// MD5 (RFC 1321): the cache names its files by it. For nothing else.
fn md5(data: &[u8]) -> String {
    const S: [u32; 16] = [7, 12, 17, 22, 5, 9, 14, 20, 4, 11, 16, 23, 6, 10, 15, 21];
    let k: Vec<u32> = (0..64).map(|i| ((i as f64 + 1.0).sin().abs() * 4294967296.0) as u32).collect();
    let mut m = data.to_vec();
    m.push(0x80);
    while m.len() % 64 != 56 {
        m.push(0);
    }
    m.extend_from_slice(&(data.len() as u64 * 8).to_le_bytes());
    let mut h = [0x67452301u32, 0xefcdab89, 0x98badcfe, 0x10325476];
    for block in m.chunks_exact(64) {
        let w: Vec<u32> = block.chunks_exact(4).map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
        let [mut a, mut b, mut c, mut d] = h;
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let turned = a.wrapping_add(f).wrapping_add(k[i]).wrapping_add(w[g]).rotate_left(S[i / 16 * 4 + i % 4]);
            (a, d, c, b) = (d, c, b, b.wrapping_add(turned));
        }
        h = [h[0].wrapping_add(a), h[1].wrapping_add(b), h[2].wrapping_add(c), h[3].wrapping_add(d)];
    }
    h.iter().flat_map(|v| v.to_le_bytes()).map(|b| format!("{b:02x}")).collect()
}

/// A file's address as the desktops write it, for the picture's name. They
/// disagree about a few signs: GNOME's way, then Qt's (brackets as they are).
fn addresses(path: &Path) -> [String; 2] {
    // (the name's own bytes: not every one is text)
    let bytes = path.as_os_str().as_encoded_bytes();
    let write = |plain: &[u8]| {
        let mut s = String::from("file://");
        for &b in bytes {
            match b {
                b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' => s.push(b as char),
                _ if plain.contains(&b) => s.push(b as char),
                _ => s.push_str(&format!("%{b:02X}")),
            }
        }
        s
    };
    [write(b"!$&'()*+,-./:=@_~"), write(b"!$&'()*+,-./:=@_~;[]")]
}

/// The cache's folder.
fn cache() -> Option<PathBuf> {
    if cfg!(target_os = "linux") { ah_platform::dirs::cache("thumbnails") } else { Some(crate::settings::cache_dir().join("pictures")) }
}

/// The one we write: 512 pixels.
const OURS: &str = "x-large";

fn changed(path: &Path) -> Option<u64> {
    std::fs::metadata(path).ok()?.modified().ok()?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

/// A picture of the cache, if it is of the file as it is now.
fn cached(path: &Path, time: u64) -> Option<image::DynamicImage> {
    let dir = cache()?;
    for address in addresses(path) {
        let name = format!("{}.png", md5(address.as_bytes()));
        // (large enough first; the small one only when there is no other)
        for size in ["x-large", "large", "xx-large", "normal"] {
            let Ok(bytes) = std::fs::read(dir.join(size).join(&name)) else { continue };
            let Ok(reader) = png::Decoder::new(std::io::Cursor::new(&bytes)).read_info() else { continue };
            let of = reader.info().uncompressed_latin1_text.iter().find(|t| t.keyword == "Thumb::MTime").map(|t| t.text.clone());
            if of.is_some_and(|t| t.split('.').next().and_then(|t| t.parse().ok()) != Some(time)) {
                continue;
            }
            if let Ok(i) = image::load_from_memory(&bytes) {
                return Some(i);
            }
        }
    }
    None
}

/// Such a film's picture says so: one without this has its false colours.
const OWN_COLOURS: &str = "Dolby Vision, its own colours";

/// Made now, and kept in the cache.
fn made(path: &Path, time: u64, length: Option<f64>, song: bool, own: bool) -> Option<image::DynamicImage> {
    if own || (!song && ah_video::mpv::needs_own_colours(path)) {
        let at = length.or_else(|| crate::durations::probe(path)).map_or(0.0, |l| l * 0.25);
        let (w, h, px) = ah_video::mpv::still(helpers::ffmpeg_of_ours, Path::new(&crate::vis::feed::file_arg(path)), at, LIMIT, &Default::default()).ok()?.small(512);
        let i = image::DynamicImage::from(image::RgbImage::from_raw(w, h, px)?);
        keep(path, time, &i.to_rgba8(), Some(OWN_COLOURS));
        return Some(i);
    }
    // (None: it took too long. Then nothing is kept: the first frame in its
    // place, often black, would stay for good)
    let frame = |at: Option<f64>| -> Option<Option<image::DynamicImage>> {
        let mut c = helpers::command(helpers::ffmpeg());
        c.args(["-nostdin", "-v", "error"]);
        if let Some(at) = at {
            c.args(["-ss", &format!("{at:.2}")]);
        }
        c.arg("-i").arg(crate::vis::feed::file_arg(path));
        // (as it is seen: a DVD's pixels are not square)
        let shape = "scale=iw*sar:ih,setsar=1,scale=512:512:force_original_aspect_ratio=decrease:force_divisible_by=2";
        c.args(["-map", "0:v:0", "-frames:v", "1", "-vf", shape, "-f", "image2pipe", "-c:v", "png", "-"]);
        helpers::dies_with_us(&mut c);
        helpers::output_within(&mut c, LIMIT).map(|o| image::load_from_memory(&o).ok())
    };
    let i = if song {
        frame(None)??
    } else {
        // (not known yet: asked here, for a frame at the start may be black)
        let at = length.or_else(|| crate::durations::probe(path)).map(|l| l * 0.25);
        let there = match at {
            Some(at) => frame(Some(at))?,
            None => None,
        };
        match there {
            Some(i) => i,
            None => frame(None)??,
        }
    };
    keep(path, time, &i.to_rgba8(), None);
    Some(i)
}

fn keep(path: &Path, time: u64, i: &image::RgbaImage, note: Option<&str>) {
    let Some(dir) = cache().map(|d| d.join(OURS)) else { return };
    let address = addresses(path)[0].clone();
    let mut bytes = Vec::new();
    {
        let mut e = png::Encoder::new(&mut bytes, i.width(), i.height());
        e.set_color(png::ColorType::Rgba);
        e.set_depth(png::BitDepth::Eight);
        let told = [("Thumb::URI", address.clone()), ("Thumb::MTime", time.to_string()), ("Software", crate::brand::NAME_UI.to_string())];
        let note = note.map(|n| ("Description", n.to_string()));
        if told.into_iter().chain(note).any(|(k, v)| e.add_text_chunk(k.into(), v).is_err()) {
            return;
        }
        let Ok(mut w) = e.write_header() else { return };
        if w.write_image_data(i.as_raw()).is_err() {
            return;
        }
    }
    put(&dir, &format!("{}.png", md5(address.as_bytes())), &bytes);
}

/// Into the cache whole or not at all, for this user's eyes alone (the
/// specification: folders 0700, files 0600).
fn put(dir: &Path, name: &str, bytes: &[u8]) {
    use std::io::Write;
    let mut folders = std::fs::DirBuilder::new();
    folders.recursive(true);
    let mut open = std::fs::OpenOptions::new();
    open.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        std::os::unix::fs::DirBuilderExt::mode(&mut folders, 0o700);
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);
    }
    let _ = folders.create(dir);
    let whole = dir.join(name);
    let part = ah_platform::files::part_beside(&whole);
    let written = open.open(&part).and_then(|mut f| f.write_all(bytes)).and_then(|()| ah_platform::files::rename_replacing(&part, &whole));
    if written.is_err() {
        let _ = std::fs::remove_file(&part);
    }
}

/// Cut to 16:9 around its middle, at this many pixels, its corners round
/// (8 of its 104 units; done here once, not by a clipped layer in every
/// frame). A song's cover stays whole, in the middle.
fn cut(i: image::DynamicImage, (w, h): (u32, u32), whole: bool) -> SharedPixelBuffer<Rgba8Pixel> {
    let how = image::imageops::FilterType::CatmullRom;
    let mut i = if whole { i.resize(w, h, how) } else { i.resize_to_fill(w, h, how) }.to_rgba8();
    let r = w as f32 * 8.0 / 104.0;
    let (wf, hf) = (i.width() as f32, i.height() as f32);
    for (x, y, p) in i.enumerate_pixels_mut() {
        let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
        let (dx, dy) = ((r - px).max(px - (wf - r)), (r - py).max(py - (hf - r)));
        if dx > 0.0 && dy > 0.0 {
            let covered = (r - dx.hypot(dy) + 0.5).clamp(0.0, 1.0);
            p.0[3] = (p.0[3] as f32 * covered) as u8;
        }
    }
    if i.dimensions() != (w, h) {
        let mut all = image::RgbaImage::new(w, h);
        image::imageops::replace(&mut all, &i, (w.saturating_sub(i.width()) / 2) as i64, (h.saturating_sub(i.height()) / 2) as i64);
        i = all;
    }
    SharedPixelBuffer::clone_from_slice(i.as_raw(), w, h)
}

struct Wanted {
    path: PathBuf,
    length: Option<f64>,
    song: bool,
    size: (u32, u32),
    /// mpv says that it has false colours without Dolby's numbers
    own: bool,
}

#[derive(Default)]
struct Shared {
    /// the rows in view, from the top; the newest wish counts
    wanted: Option<Vec<Wanted>>,
    /// whatever the cache has of it
    anew: Vec<Wanted>,
    done: Vec<(PathBuf, Option<SharedPixelBuffer<Rgba8Pixel>>)>,
}

/// The list's pictures: those ready, and the thread that gets the others.
#[derive(Default)]
pub struct Pictures {
    ready: HashMap<PathBuf, (slint::Image, u64)>,
    /// files that have none, and since when that is known
    without: HashMap<PathBuf, Instant>,
    size: (u32, u32),
    uses: u64,
    asked: Vec<PathBuf>,
    shared: Option<Arc<(Mutex<Shared>, Condvar)>>,
}

impl Pictures {
    pub fn get(&mut self, path: &Path) -> Option<slint::Image> {
        self.uses += 1;
        let now = self.uses;
        self.ready.get_mut(path).map(|p| {
            p.1 = now;
            p.0.clone()
        })
    }

    /// These rows are in view: what is missing of them comes.
    pub fn want(&mut self, rows: impl Iterator<Item = (PathBuf, Option<f64>, bool)>, size: (u32, u32)) {
        if size != self.size {
            // (another window or screen: drawn for its pixels)
            self.size = size;
            self.ready.clear();
            self.asked.clear();
        }
        let mut rows: Vec<_> = rows.filter(|r| !self.ready.contains_key(&r.0) && self.without.get(&r.0).is_none_or(|t| t.elapsed() > AGAIN)).collect();
        // (those that had none before come after the others)
        rows.sort_by_key(|r| self.without.contains_key(&r.0));
        if rows.iter().map(|r| &r.0).eq(self.asked.iter()) {
            return;
        }
        self.ask(rows, size);
    }

    /// This film turned out to have false colours without Dolby's numbers: if
    /// that is how the cache has it (from another program, or an older version
    /// of this one), its picture is made again.
    pub fn own_colours(&mut self, path: &Path, length: f64) {
        let Some(dir) = cache().map(|d| d.join(OURS)) else { return };
        let ours = dir.join(format!("{}.png", md5(addresses(path)[0].as_bytes())));
        let told = |b: Vec<u8>| {
            let all = png::Decoder::new(std::io::Cursor::new(b)).read_info().map(|r| r.info().uncompressed_latin1_text.clone()).unwrap_or_default();
            let says = |k: &str, v: &str| all.iter().any(|t| t.keyword == k && t.text == v);
            says("Description", OWN_COLOURS) && changed(path).is_some_and(|t| says("Thumb::MTime", &t.to_string()))
        };
        if std::fs::read(ours).is_ok_and(told) {
            return;
        }
        self.ready.remove(path);
        let size = if self.size.0 == 0 { (16, 9) } else { self.size };
        let shared = self.shared.get_or_insert_with(start);
        shared.0.lock().unwrap_or_else(|e| e.into_inner()).anew.push(Wanted { path: path.to_path_buf(), length: Some(length).filter(|l| *l > 0.0), song: false, size, own: true });
        shared.1.notify_one();
    }

    /// Nobody sees the list: nothing more is made.
    pub fn rest(&mut self) {
        if !self.asked.is_empty() {
            self.ask(Vec::new(), self.size);
        }
    }

    fn ask(&mut self, rows: Vec<(PathBuf, Option<f64>, bool)>, size: (u32, u32)) {
        self.asked = rows.iter().map(|r| r.0.clone()).collect();
        let shared = self.shared.get_or_insert_with(start);
        shared.0.lock().unwrap_or_else(|e| e.into_inner()).wanted = Some(rows.into_iter().map(|(path, length, song)| Wanted { path, length, song, size, own: false }).collect());
        shared.1.notify_one();
    }

    /// What has come since; true: rows change.
    pub fn poll(&mut self) -> bool {
        let Some(shared) = self.shared.as_ref() else { return false };
        let done = std::mem::take(&mut shared.0.lock().unwrap_or_else(|e| e.into_inner()).done);
        let any = !done.is_empty();
        for (path, picture) in done {
            self.asked.retain(|p| *p != path);
            match picture {
                Some(p) if (p.width(), p.height()) == self.size => {
                    self.uses += 1;
                    self.ready.insert(path, (slint::Image::from_rgba8(p), self.uses));
                }
                Some(_) => {}
                None => {
                    self.without.insert(path, Instant::now());
                }
            }
        }
        if self.ready.len() > KEPT {
            let mut ages: Vec<u64> = self.ready.values().map(|p| p.1).collect();
            ages.sort_unstable();
            let old = ages[self.ready.len() - KEPT * 3 / 4];
            self.ready.retain(|_, p| p.1 >= old);
        }
        any
    }
}

fn start() -> Arc<(Mutex<Shared>, Condvar)> {
    let shared: Arc<(Mutex<Shared>, Condvar)> = Default::default();
    let (mine, name) = (shared.clone(), "list-pictures".to_string());
    let _ = std::thread::Builder::new().name(name).spawn(move || {
        // (what plays comes first; ffmpeg inherits it)
        let _ = ah_platform::thread::background(ah_platform::thread::Background::Work);
        // first the rows whose pictures are there, then the others are made
        let mut to_make: Vec<Wanted> = Vec::new();
        let mut anew: Vec<Wanted> = Vec::new();
        loop {
            let next = {
                let mut g = mine.0.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    anew.append(&mut g.anew);
                    if let Some(rows) = g.wanted.take() {
                        // (another view: what was to be made for the last
                        // one is asked again when it is seen again)
                        to_make.clear();
                        break Some(rows);
                    }
                    if !anew.is_empty() || !to_make.is_empty() {
                        break None;
                    }
                    g = mine.1.wait(g).unwrap_or_else(|e| e.into_inner());
                }
            };
            let tell = |path: PathBuf, picture| mine.0.lock().unwrap_or_else(|e| e.into_inner()).done.push((path, picture));
            match next {
                Some(rows) => {
                    for r in rows {
                        match changed(&r.path).map(|t| cached(&r.path, t)) {
                            Some(Some(i)) => tell(r.path, Some(cut(i, r.size, r.song))),
                            Some(None) => to_make.push(r),
                            None => tell(r.path, None),
                        }
                    }
                }
                None => {
                    let r = if anew.is_empty() { to_make.remove(0) } else { anew.remove(0) };
                    let t0 = Instant::now();
                    let i = changed(&r.path).and_then(|t| made(&r.path, t, r.length, r.song, r.own));
                    trace(&format!("list picture made in {:.0} ms: {} ({})", t0.elapsed().as_secs_f64() * 1e3, r.path.display(), if i.is_some() { "ok" } else { "none" }));
                    tell(r.path, i.map(|i| cut(i, r.size, r.song)));
                }
            }
        }
    });
    shared
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_as_the_cache_has_them() {
        assert_eq!(md5(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5(b"message digest"), "f96b697d7cb7938d525a2f31aaf161d0");
        assert_eq!(md5(b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"), "57edf4a22be3c955ac49da2e2107b67a");
        // the example of the freedesktop specification
        assert_eq!(md5(addresses(Path::new("/home/jens/photos/me.png"))[0].as_bytes()), "c6ee772d9e49320e97ec29a7eb5b1697");
        assert_eq!(addresses(Path::new("/a b/ț [x];(1)'.mkv")), ["file:///a%20b/%C8%9B%20%5Bx%5D%3B(1)'.mkv", "file:///a%20b/%C8%9B%20[x];(1)'.mkv"]);
    }

    #[test]
    fn cut_to_the_middle() {
        let p = cut(image::DynamicImage::new_rgba8(400, 400), (208, 116), false);
        assert_eq!((p.width(), p.height()), (208, 116));
        let white = cut(image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(64, 64, image::Rgba([255; 4]))), (208, 116), false);
        let a = |x: usize, y: usize| white.as_slice()[y * 208 + x].a;
        assert_eq!((a(0, 0), a(207, 115), a(100, 0), a(0, 58), a(20, 20)), (0, 0, 255, 255, 255));
        // a cover: whole, 116 by 116 in the middle, round too
        let cover = cut(image::DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(64, 64, image::Rgba([255; 4]))), (208, 116), true);
        let a = |x: usize, y: usize| cover.as_slice()[y * 208 + x].a;
        assert_eq!((a(20, 58), a(46, 0), a(104, 0), a(47, 58), a(170, 58)), (0, 0, 255, 255, 0));
    }

    #[cfg(unix)]
    #[test]
    fn only_this_user_sees_them() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("ah-pictures-{}", std::process::id()));
        put(&dir.join("thumbnails/x-large"), "a.png", b"x");
        let mode = |p: &str| std::fs::metadata(dir.join(p)).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode("thumbnails"), mode("thumbnails/x-large"), mode("thumbnails/x-large/a.png")), (0o700, 0o700, 0o600));
        assert_eq!(std::fs::read_dir(dir.join("thumbnails/x-large")).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
