// SPDX-License-Identifier: GPL-3.0-or-later
//! A folder plays as a playlist, in natural order ("ep 2" before "ep 10"),
//! so next/previous walks episodes, or an album's songs: one kind per list
//! (a FLAC opened from its album would else be a list of one, with nowhere
//! to skip to). A video opened from its folder gets the folder's videos, a
//! song the folder's songs.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use crate::settings::PlayOrder;

pub const VIDEO_EXTS: &[&str] = &[
    "mkv", "mp4", "m4v", "webm", "mov", "avi", "wmv", "flv", "ts", "m2ts", "mts", "mpg", "mpeg", "vob", "ogv",
    "3gp", "divx", "rmvb", "asf", "y4m", "av1", "hevc", "h264", "mxf",
];

/// Music the player plays (libmpv; bit-perfect where the output allows).
pub const AUDIO_EXTS: &[&str] = &[
    "flac", "mp3", "m4a", "m4b", "aac", "alac", "wav", "wave", "w64", "rf64", "bwf", "aif", "aiff", "aifc", "ape", "wv",
    "ogg", "oga", "opus", "spx", "dsf", "dff", "wma", "mka", "mpc", "tta", "tak", "ac3", "eac3", "dts", "mp2", "mp1",
    "caf", "mlp", "thd", "amr", "au", "snd",
];

/// What a list holds: videos or songs, never both.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Song,
}

pub const SUB_EXTS: &[&str] = &["srt", "ass", "ssa", "sup", "vtt", "sub", "idx", "smi", "lrc"];

pub fn is_subtitle(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUB_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn is_video(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| VIDEO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

pub fn is_audio(p: &Path) -> bool {
    p.extension()
        .and_then(|e| e.to_str())
        .map(|e| AUDIO_EXTS.contains(&e.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

/// A file's kind by its name (None: neither a video nor a song).
pub fn kind_of(p: &Path) -> Option<Kind> {
    if is_video(p) {
        Some(Kind::Video)
    } else if is_audio(p) {
        Some(Kind::Song)
    } else {
        None
    }
}

/// Natural comparison: digit runs compare by value, the rest
/// case-insensitively.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ai, mut bi) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ai.peek().copied(), bi.peek().copied()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let mut na = String::new();
                while let Some(c) = ai.peek().copied().filter(|c| c.is_ascii_digit()) {
                    na.push(c);
                    ai.next();
                }
                let mut nb = String::new();
                while let Some(c) = bi.peek().copied().filter(|c| c.is_ascii_digit()) {
                    nb.push(c);
                    bi.next();
                }
                let ta = na.trim_start_matches('0');
                let tb = nb.trim_start_matches('0');
                let o = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                if o != Ordering::Equal {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                let o = x.to_lowercase().cmp(y.to_lowercase());
                if o != Ordering::Equal {
                    return o;
                }
                ai.next();
                bi.next();
            }
        }
    }
}

#[derive(Default, Clone)]
pub struct Playlist {
    pub items: Vec<PathBuf>,
    pub index: usize,
    /// The folder the playlist came from (for its remembered order).
    pub folder: Option<PathBuf>,
    pub order: PlayOrder,
    /// While shuffled: the order and the list shuffle goes back to.
    before_shuffle: Option<(PlayOrder, Vec<PathBuf>)>,
}

/// Small xorshift for shuffle (no extra crate; quality is plenty here).
fn shuffle(v: &mut [PathBuf], mut seed: u64) {
    for i in (1..v.len()).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        v.swap(i, (seed % (i as u64 + 1)) as usize);
    }
}

impl Playlist {
    /// Re-sort, keeping the playing file current. Shuffle puts the playing
    /// file first and plays every other one once.
    pub fn sort(&mut self, order: PlayOrder) {
        let current = self.current().cloned();
        if order != PlayOrder::Shuffle {
            self.before_shuffle = None;
        } else if self.order != PlayOrder::Shuffle {
            self.before_shuffle = Some((self.order, self.items.clone()));
        }
        let meta = |p: &PathBuf| std::fs::metadata(p).ok();
        let time = |m: Option<std::fs::Metadata>, created: bool| {
            m.and_then(|m| if created { m.created().or_else(|_| m.modified()).ok() } else { m.modified().ok() })
                .unwrap_or(std::time::UNIX_EPOCH)
        };
        match order {
            PlayOrder::Natural => self.items.sort_by(|a, b| {
                natural_cmp(&a.file_name().unwrap_or_default().to_string_lossy(), &b.file_name().unwrap_or_default().to_string_lossy())
            }),
            PlayOrder::Newest => self.items.sort_by_cached_key(|p| std::cmp::Reverse(time(meta(p), false))),
            PlayOrder::Oldest => self.items.sort_by_cached_key(|p| time(meta(p), false)),
            PlayOrder::Added => self.items.sort_by_cached_key(|p| std::cmp::Reverse(time(meta(p), true))),
            PlayOrder::Size => self.items.sort_by_cached_key(|p| std::cmp::Reverse(meta(p).map(|m| m.len()).unwrap_or(0))),
            // the user's own order is kept as it is (see apply_custom)
            PlayOrder::Custom => {}
            PlayOrder::Shuffle => {
                let seed = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|d| d.as_nanos() as u64)
                    .unwrap_or(0x9e3779b97f4a7c15)
                    | 1;
                shuffle(&mut self.items, seed);
                if let Some(c) = current.as_ref() {
                    if let Some(i) = self.items.iter().position(|p| p == c) {
                        let item = self.items.remove(i);
                        self.items.insert(0, item);
                    }
                }
            }
        }
        self.order = order;
        self.index = current.and_then(|c| self.items.iter().position(|p| *p == c)).unwrap_or(0);
    }

    /// The order, or while shuffled the one that comes back after it.
    pub fn order_beside_shuffle(&self) -> PlayOrder {
        match (self.order, &self.before_shuffle) {
            (PlayOrder::Shuffle, Some((order, _))) => *order,
            (PlayOrder::Shuffle, None) => PlayOrder::Natural,
            (order, _) => order,
        }
    }

    /// Shuffle off: the list exactly as it was before it (files opened one
    /// by one have no other order to go back to), the playing file current.
    /// Returns the order it is in now.
    pub fn unshuffle(&mut self) -> PlayOrder {
        match self.before_shuffle.take() {
            Some((order, list)) if list.len() == self.items.len() => {
                let current = self.current().cloned();
                self.items = list;
                self.order = order;
                self.index = current.and_then(|c| self.items.iter().position(|p| *p == c)).unwrap_or(0);
            }
            _ => self.sort(PlayOrder::Natural),
        }
        self.order
    }
}

impl Playlist {
    /// The files of one kind directly inside `dir` (no subfolders),
    /// naturally sorted.
    pub fn scan_dir(dir: &Path, kind: Kind) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.is_file() && kind_of(p) == Some(kind)).collect())
            .unwrap_or_default();
        v.sort_by(|a, b| {
            natural_cmp(
                &a.file_name().unwrap_or_default().to_string_lossy(),
                &b.file_name().unwrap_or_default().to_string_lossy(),
            )
        });
        v
    }

    /// A folder opened as a whole: its videos, or its songs when it holds
    /// more songs than videos (an album with a music video plays the album).
    pub fn scan_folder(dir: &Path) -> Vec<PathBuf> {
        let (videos, songs) = (Self::scan_dir(dir, Kind::Video), Self::scan_dir(dir, Kind::Song));
        if songs.len() > videos.len() { songs } else { videos }
    }

    /// Build from what the user opened: one folder, several files, or one
    /// file (whose folder's files of its kind become the playlist when
    /// `folder` is on).
    pub fn from_paths(paths: &[PathBuf], folder: bool) -> Self {
        if paths.len() == 1 && paths[0].is_dir() {
            return Playlist { items: Self::scan_folder(&paths[0]), index: 0, folder: Some(paths[0].clone()), order: PlayOrder::Natural, ..Default::default() };
        }
        if paths.len() == 1 && folder {
            let file = &paths[0];
            if let (Some(dir), Some(kind)) = (file.parent(), kind_of(file)) {
                let items = Self::scan_dir(dir, kind);
                if let Some(i) = items.iter().position(|p| p == file) {
                    return Playlist { items, index: i, folder: Some(dir.to_path_buf()), order: PlayOrder::Natural, ..Default::default() };
                }
            }
        }
        let mut items = Vec::new();
        for p in paths {
            if p.is_dir() {
                items.extend(Self::scan_folder(p));
            } else {
                items.push(p.clone());
            }
        }
        Playlist { items, index: 0, folder: None, order: PlayOrder::Natural, ..Default::default() }
    }

    pub fn current(&self) -> Option<&PathBuf> {
        self.items.get(self.index)
    }
    pub fn has_next(&self) -> bool {
        self.index + 1 < self.items.len()
    }
    pub fn has_prev(&self) -> bool {
        self.index > 0 && !self.items.is_empty()
    }

    /// Put the items in a remembered custom order (file names); files not
    /// in it follow in natural order.
    pub fn apply_custom(&mut self, names: &[String]) {
        let current = self.current().cloned();
        let pos = |p: &PathBuf| {
            let n = p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
            names.iter().position(|x| *x == n).unwrap_or(usize::MAX)
        };
        self.items.sort_by(|a, b| {
            pos(a).cmp(&pos(b)).then_with(|| {
                natural_cmp(&a.file_name().unwrap_or_default().to_string_lossy(), &b.file_name().unwrap_or_default().to_string_lossy())
            })
        });
        self.order = PlayOrder::Custom;
        self.before_shuffle = None;
        self.index = current.and_then(|c| self.items.iter().position(|p| *p == c)).unwrap_or(0);
    }

    /// Move a row (drag in the playlist): `to` is the insertion point
    /// between rows, 0..=len. The playing file stays the playing file.
    pub fn move_item(&mut self, from: usize, to: usize) -> bool {
        let n = self.items.len();
        if from >= n || to > n || to == from || to == from + 1 {
            return false;
        }
        let current = self.current().cloned();
        let item = self.items.remove(from);
        let at = if to > from { to - 1 } else { to };
        self.items.insert(at, item);
        // in a shuffled list it only moves there: the shuffle stays, and
        // what it goes back to
        if self.order != PlayOrder::Shuffle {
            self.order = PlayOrder::Custom;
        }
        self.index = current.and_then(|c| self.items.iter().position(|p| *p == c)).unwrap_or(0);
        true
    }

    pub fn names(&self) -> Vec<String> {
        self.items.iter().map(|p| p.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default()).collect()
    }

    /// The index next/previous would play, without moving. With `repeat`,
    /// the list wraps around (a shuffled list wraps into a new shuffle,
    /// which is not known yet: None).
    pub fn peek(&self, forward: bool, repeat: bool) -> Option<usize> {
        let n = self.items.len();
        if n == 0 {
            return None;
        }
        if forward {
            if self.index + 1 < n {
                Some(self.index + 1)
            } else if repeat && self.order != PlayOrder::Shuffle && n > 1 {
                Some(0)
            } else {
                None
            }
        } else if self.index > 0 {
            Some(self.index - 1)
        } else if repeat && n > 1 {
            Some(n - 1)
        } else {
            None
        }
    }

    /// Move to the next/previous file. With `repeat` the end wraps to the
    /// start (Haruna's default); a shuffled list starts a new shuffle there,
    /// never with the file that just played.
    pub fn advance(&mut self, forward: bool, repeat: bool) -> bool {
        let n = self.items.len();
        if forward && self.index + 1 >= n && repeat && self.order == PlayOrder::Shuffle && n > 1 {
            let last = self.items[self.index].clone();
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos() as u64)
                .unwrap_or(0x9e3779b97f4a7c15)
                | 1;
            shuffle(&mut self.items, seed);
            if self.items[0] == last {
                self.items.swap(0, n - 1);
            }
            self.index = 0;
            return true;
        }
        match self.peek(forward, repeat) {
            Some(i) => {
                self.index = i;
                true
            }
            None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn shuffle_keeps_current_first_and_every_file_once() {
        let items: Vec<PathBuf> = (0..50).map(|i| PathBuf::from(format!("/x/{i}.mkv"))).collect();
        let mut p = Playlist { items: items.clone(), index: 17, folder: None, order: PlayOrder::Natural, ..Default::default() };
        p.sort(PlayOrder::Shuffle);
        assert_eq!(p.index, 0);
        assert_eq!(p.items[0], items[17]);
        let mut a = p.items.clone();
        a.sort();
        let mut b = items.clone();
        b.sort();
        assert_eq!(a, b);
        p.sort(PlayOrder::Natural);
        assert_eq!(p.current(), Some(&items[17]));
    }

    #[test]
    fn repeat_wraps_both_ways_and_reshuffles() {
        let items: Vec<PathBuf> = (0..5).map(|i| PathBuf::from(format!("/x/{i}.mkv"))).collect();
        let mut p = Playlist { items: items.clone(), index: 4, folder: None, order: PlayOrder::Natural, ..Default::default() };
        assert!(!p.clone().advance(true, false));
        assert!(p.advance(true, true));
        assert_eq!(p.index, 0);
        assert!(p.advance(false, true));
        assert_eq!(p.index, 4);
        p.sort(PlayOrder::Shuffle);
        p.index = 4;
        let last = p.items[4].clone();
        assert_eq!(p.peek(true, true), None);
        assert!(p.advance(true, true));
        assert_eq!(p.index, 0);
        assert_ne!(p.items[0], last);
        let mut a = p.items.clone();
        a.sort();
        assert_eq!(a, items);
    }

    #[test]
    fn move_keeps_the_playing_file_and_custom_order_restores() {
        let items: Vec<PathBuf> = (0..5).map(|i| PathBuf::from(format!("/x/{i}.mkv"))).collect();
        let mut p = Playlist { items: items.clone(), index: 1, folder: None, order: PlayOrder::Natural, ..Default::default() };
        assert!(p.move_item(4, 0)); // 4 0 1 2 3
        assert_eq!(p.current(), Some(&items[1]));
        assert_eq!(p.index, 2);
        assert!(p.move_item(0, 5)); // 0 1 2 3 4
        assert_eq!(p.items, items);
        assert!(!p.move_item(2, 3));
        p.move_item(3, 1); // 0 3 1 2 4
        let names = p.names();
        let mut q = Playlist { items: items.clone(), index: 0, folder: None, order: PlayOrder::Natural, ..Default::default() };
        q.apply_custom(&names);
        assert_eq!(q.items, p.items);
        assert_eq!(q.order, PlayOrder::Custom);
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["ep 10.mkv", "ep 2.mkv", "Ep 1.mkv", "ep 02b.mkv"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["Ep 1.mkv", "ep 2.mkv", "ep 02b.mkv", "ep 10.mkv"]);
    }
}

#[cfg(test)]
mod shuffle_tests {
    use super::*;

    #[test]
    fn shuffle_off_gives_back_the_list_it_shuffled() {
        // opened one by one, in no sorted order
        let items: Vec<PathBuf> = ["c.mkv", "a.mkv", "d.mkv", "b.mkv", "e.mkv"].iter().map(PathBuf::from).collect();
        let mut p = Playlist { items: items.clone(), index: 2, ..Default::default() };
        p.sort(PlayOrder::Shuffle);
        // shuffled again (Reshuffle, or a wrap): still goes back to the first
        p.sort(PlayOrder::Shuffle);
        assert_eq!(p.index, 0);
        assert_eq!(p.current(), Some(&items[2]));
        p.index = 3;
        let playing = p.items[3].clone();
        assert_eq!(p.unshuffle(), PlayOrder::Natural);
        assert_eq!(p.items, items);
        assert_eq!(p.current(), Some(&playing));
        // the user's own order comes back too
        p.move_item(0, 3);
        let own = p.items.clone();
        p.sort(PlayOrder::Shuffle);
        // a row dragged while shuffled stays a shuffle
        p.move_item(1, 4);
        assert_eq!(p.order, PlayOrder::Shuffle);
        assert_eq!(p.unshuffle(), PlayOrder::Custom);
        assert_eq!(p.items, own);
    }

    /// A folder for the tests below, made fresh (its files are empty).
    fn folder(name: &str, files: &[&str]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ah-pl-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        for f in files {
            std::fs::write(d.join(f), b"").unwrap();
        }
        d
    }

    #[test]
    fn a_song_opened_from_its_album_walks_the_album() {
        // (a FLAC was a list of one once)
        let d = folder("album", &["10 Ten.flac", "2 Two.flac", "1 One.FLAC", "cover.jpg", "booklet.pdf", "3 Three.mp3", "clip.mkv"]);
        let mut pl = Playlist::from_paths(&[d.join("2 Two.flac")], true);
        let names = |pl: &Playlist| pl.items.iter().map(|p| p.file_name().unwrap().to_string_lossy().to_string()).collect::<Vec<_>>();
        assert_eq!(names(&pl), ["1 One.FLAC", "2 Two.flac", "3 Three.mp3", "10 Ten.flac"]);
        assert_eq!(pl.index, 1);
        assert_eq!(pl.folder.as_deref(), Some(d.as_path()));
        assert!(pl.advance(true, false) && pl.advance(true, false));
        assert_eq!(pl.current().unwrap().file_name().unwrap(), "10 Ten.flac");
        assert!(!pl.advance(true, false), "the album's end is the list's end");
        // a video opened from the same folder: its list stays videos
        let pl = Playlist::from_paths(&[d.join("clip.mkv")], true);
        assert_eq!(names(&pl), ["clip.mkv"]);
        // the folder opened whole: more songs than videos, the songs
        assert_eq!(Playlist::from_paths(&[d.clone()], true).items.len(), 4);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_video_folder_stays_videos() {
        let d = folder("videos", &["ep 10.mkv", "ep 2.mkv", "ep 1.webm", "theme.flac", "ep 1.srt"]);
        let pl = Playlist::from_paths(&[d.join("ep 2.mkv")], true);
        assert_eq!(pl.items.len(), 3);
        assert_eq!(pl.index, 1);
        assert_eq!(Playlist::from_paths(&[d.clone()], true).items.len(), 3);
        // the song beside them: the folder's songs (here, itself)
        assert_eq!(Playlist::from_paths(&[d.join("theme.flac")], true).items.len(), 1);
        let _ = std::fs::remove_dir_all(&d);
    }
}
