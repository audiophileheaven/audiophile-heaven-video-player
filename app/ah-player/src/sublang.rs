// SPDX-License-Identifier: GPL-3.0-or-later
//! Which subtitles a file starts with. The user says which languages they
//! read. Sound in another one: the whole dialogue in the best of them. Sound
//! in one of them (a dub, a film in their own language): only what the
//! picture shows and the songs, when the file has such a track; or none, or
//! all of it, as chosen. Decided once, when the file opens. A track picked
//! by hand stays, and in the other files of its folder (a season) nothing is
//! decided for the user any more. With no languages given the file and mpv
//! decide, as ever.

use std::path::{Path, PathBuf};

use ah_video::{Track, TrackKind, VideoEngine};
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::trace::trace;

/// With sound in a language the user reads.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Known {
    #[default]
    Signs,
    Nothing,
    All,
}

pub const KNOWN: [Known; 3] = [Known::Signs, Known::Nothing, Known::All];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Pick {
    /// as mpv has it
    Leave,
    Off,
    Track(i64),
}

/// The codes of one language: ISO 639-1, 639-2 (both kinds), its name.
const LANGUAGES: [(&str, &str, &str, &str); 43] = [
    ("ar", "ara", "", "arabic"), ("bg", "bul", "", "bulgarian"), ("ca", "cat", "", "catalan"), ("cs", "ces", "cze", "czech"),
    ("da", "dan", "", "danish"), ("de", "deu", "ger", "german"), ("el", "ell", "gre", "greek"), ("en", "eng", "", "english"),
    ("es", "spa", "", "spanish"), ("et", "est", "", "estonian"), ("eu", "eus", "baq", "basque"), ("fa", "fas", "per", "persian"),
    ("fi", "fin", "", "finnish"), ("fr", "fra", "fre", "french"), ("he", "heb", "", "hebrew"), ("hi", "hin", "", "hindi"),
    ("hr", "hrv", "", "croatian"), ("hu", "hun", "", "hungarian"), ("id", "ind", "", "indonesian"), ("is", "isl", "ice", "icelandic"),
    ("it", "ita", "", "italian"), ("ja", "jpn", "", "japanese"), ("ko", "kor", "", "korean"), ("lt", "lit", "", "lithuanian"),
    ("lv", "lav", "", "latvian"), ("ms", "msa", "may", "malay"), ("nl", "nld", "dut", "dutch"), ("no", "nor", "nob", "norwegian"),
    ("pl", "pol", "", "polish"), ("pt", "por", "", "portuguese"), ("ro", "ron", "rum", "romanian"), ("ru", "rus", "", "russian"),
    ("sk", "slk", "slo", "slovak"), ("sl", "slv", "", "slovenian"), ("sr", "srp", "", "serbian"), ("sv", "swe", "", "swedish"),
    ("ta", "tam", "", "tamil"), ("th", "tha", "", "thai"), ("tl", "tgl", "fil", "tagalog"), ("tr", "tur", "", "turkish"),
    ("uk", "ukr", "", "ukrainian"), ("vi", "vie", "", "vietnamese"), ("zh", "zho", "chi", "chinese"),
];

/// One name for a language however it is written ("en-US", "eng",
/// "English"); None: not said.
fn language(code: &str) -> Option<String> {
    let c = code.trim().to_lowercase();
    let c = c.split(['-', '_']).next().unwrap_or("").to_string();
    if ["", "und", "mul", "zxx", "mis"].contains(&c.as_str()) {
        return None;
    }
    Some(LANGUAGES.iter().find(|l| [l.0, l.1, l.2, l.3].contains(&c.as_str())).map_or(c, |l| l.1.to_string()))
}

/// A track's: its tag, else a language named in its title.
fn language_of(t: &Track) -> Option<String> {
    language(&t.lang).or_else(|| {
        let title = t.title.to_lowercase();
        let mut words = title.split(|c: char| !c.is_alphabetic());
        words.find_map(|w| LANGUAGES.iter().find(|l| l.3 == w)).map(|l| l.1.to_string())
    })
}

/// Only what the picture shows and the songs, by the track's mark or name.
fn signs(t: &Track) -> bool {
    let title = t.title.to_lowercase();
    let has = |w: &[&str]| w.iter().any(|w| title.contains(w));
    !has(&["full", "dialog"]) && (t.forced || has(&["sign", "song", "forced", "s&s"]))
}

/// The plain dialogue before one for the hard of hearing or a commentary.
fn order(t: &Track) -> u32 {
    let title = t.title.to_lowercase();
    let special = ["sdh", "hearing", "closed caption", "commentary"].iter().any(|w| title.contains(w));
    special as u32 * 2 + !t.default as u32
}

fn pick(tracks: &[Track], reads: &[String], known: Known) -> Pick {
    let subs: Vec<&Track> = tracks.iter().filter(|t| t.kind == TrackKind::Subtitle).collect();
    if reads.is_empty() || subs.is_empty() {
        return Pick::Leave;
    }
    // (a subtitle file put beside the film, its language not said: the
    // user's)
    if subs.iter().any(|t| t.selected && t.external && language_of(t).is_none()) {
        return Pick::Leave;
    }
    let sound = tracks.iter().find(|t| t.kind == TrackKind::Audio && t.selected).and_then(language_of);
    let best = |only_signs: bool| {
        reads.iter().find_map(|l| {
            subs.iter().filter(|t| signs(t) == only_signs && language_of(t).as_ref() == Some(l)).min_by_key(|t| order(t)).map(|t| Pick::Track(t.id))
        })
    };
    let nameless = || subs.iter().find(|t| signs(t) && language_of(t).is_none()).map(|t| Pick::Track(t.id));
    match sound.filter(|s| reads.contains(s)) {
        Some(_) => match known {
            Known::Nothing => Pick::Off,
            Known::Signs => best(true).or_else(nameless).unwrap_or(Pick::Off),
            Known::All => best(false).unwrap_or(Pick::Off),
        },
        None => best(false).or_else(|| best(true)).unwrap_or(Pick::Leave),
    }
}

/// What was done about this file, and the last ones.
#[derive(Default)]
pub struct ByLanguage {
    done: bool,
    /// where one was picked by hand
    hand: Option<PathBuf>,
}

impl ByLanguage {
    pub fn by_hand(&mut self, file: Option<&Path>) {
        self.hand = file.and_then(Path::parent).map(Path::to_path_buf);
    }

    pub fn another_file(&mut self) {
        self.done = false;
    }
}

impl App {
    /// The file's tracks are known: its subtitles, once.
    pub fn sub_language_tick(&mut self) {
        // (while the next file opens under the last one's sound, the tracks
        // are still the last one's)
        if self.sub_language.done || self.current.is_none() || self.engine.changing() || !self.engine.tracks_known() {
            return;
        }
        self.sub_language.done = true;
        let folder = self.current.as_deref().and_then(Path::parent).map(Path::to_path_buf);
        if self.sub_language.hand.is_some() && self.sub_language.hand == folder {
            return;
        }
        self.sub_language.hand = None;
        let reads: Vec<String> = self.settings.sub_langs.split([',', ' ', ';']).filter_map(language).collect();
        let tracks = self.engine.tracks();
        let is = tracks.iter().find(|t| t.kind == TrackKind::Subtitle && t.selected).map(|t| t.id);
        let to = match pick(&tracks, &reads, self.settings.sub_known) {
            Pick::Leave => return,
            Pick::Off => None,
            Pick::Track(id) => Some(id),
        };
        trace(&format!("subtitles by language: {to:?} (mpv had {is:?})"));
        if to != is {
            self.engine.subtitle_of_this_file(to);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sub(id: i64, lang: &str, title: &str) -> Track {
        Track { id, kind: TrackKind::Subtitle, lang: lang.into(), title: title.into(), ..audio("") }
    }

    fn audio(lang: &str) -> Track {
        Track {
            id: 1,
            kind: TrackKind::Audio,
            title: String::new(),
            lang: lang.into(),
            codec: String::new(),
            external: false,
            external_file: String::new(),
            selected: true,
            albumart: false,
            forced: false,
            default: false,
        }
    }

    fn not_on(mut t: Track) -> Track {
        t.selected = false;
        t
    }

    fn reads(l: &[&str]) -> Vec<String> {
        l.iter().filter_map(|l| language(l)).collect()
    }

    #[test]
    fn an_anime_with_two_sounds() {
        let subs = [sub(1, "eng", "Signs & Songs"), sub(2, "eng", "Full Subtitles"), sub(3, "ger", "")].map(not_on);
        let with = |sound: &str, known| pick(&[&[audio(sound)][..], &subs[..]].concat(), &reads(&["en", "ro"]), known);
        assert_eq!(with("jpn", Known::Signs), Pick::Track(2));
        assert_eq!(with("eng", Known::Signs), Pick::Track(1));
        assert_eq!(with("en-US", Known::Nothing), Pick::Off);
        assert_eq!(with("eng", Known::All), Pick::Track(2));
        // the sound's language is not said: the dialogue
        assert_eq!(with("und", Known::Signs), Pick::Track(2));
    }

    #[test]
    fn the_best_language_first() {
        let subs = [sub(1, "en", ""), sub(2, "", "Romanian (SDH)"), sub(3, "rum", "")].map(not_on);
        let all = [&[audio("fre")][..], &subs[..]].concat();
        assert_eq!(pick(&all, &reads(&["ro", "en"]), Known::Signs), Pick::Track(3));
        assert_eq!(pick(&all, &reads(&["en", "ro"]), Known::Signs), Pick::Track(1));
        assert_eq!(pick(&all, &reads(&["hu"]), Known::Signs), Pick::Leave);
        // a film in a language the user reads, without a track for its signs
        assert_eq!(pick(&[&[audio("eng")][..], &subs[..]].concat(), &reads(&["en"]), Known::Signs), Pick::Off);
    }

    #[test]
    fn what_is_left_alone() {
        let subs = [sub(1, "eng", "")];
        assert_eq!(pick(&[&[audio("jpn")][..], &subs[..]].concat(), &[], Known::Signs), Pick::Leave);
        assert_eq!(pick(&[audio("jpn")], &reads(&["en"]), Known::Signs), Pick::Leave);
        // the user's own file beside the film
        let mut own = sub(4, "", "film.srt");
        own.external = true;
        assert_eq!(pick(&[audio("eng"), own, not_on(sub(1, "eng", ""))], &reads(&["en"]), Known::Nothing), Pick::Leave);
    }

    #[test]
    fn signs_by_name_and_mark() {
        for t in ["Signs/Songs", "S&S", "Forced", "English signs", "Songs"] {
            assert!(signs(&sub(1, "", t)), "{t}");
        }
        for t in ["Full + Signs", "Dialogue and signs", "English", ""] {
            assert!(!signs(&sub(1, "", t)), "{t}");
        }
        let mut marked = sub(1, "", "");
        marked.forced = true;
        assert!(signs(&marked));
    }
}
