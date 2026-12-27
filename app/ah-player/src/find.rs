// SPDX-License-Identifier: GPL-3.0-or-later
//! The search in the playlist: Ctrl+F opens the list with the cursor in its
//! field, and the list shows what matches as you type: in the name, or in the
//! folder when the list has files from several, any part of it, every word
//! written. Capitals and accents do not matter ("espanol" finds "Español"),
//! Cyrillic and full-width letters included. The first match is chosen: Enter
//! plays it, the arrows go to others, Esc clears the field, and a second Esc
//! closes the list. The rows keep their numbers in the folder.

use std::path::{Path, PathBuf};

use crate::app::{display_name, App};
use crate::trace::trace;
use crate::PlayerWindow;

/// One letter without its accent, small; None: nothing of it is left (an
/// accent that stands by itself, as in names from a Mac).
fn plain(c: char) -> Option<&'static str> {
    Some(match c {
        '\u{300}'..='\u{36f}' => return None,
        'à'..='å' | 'ā' | 'ă' | 'ą' | 'ǎ' | 'ạ' | 'ả' | 'ấ' | 'ầ' | 'ẩ' | 'ẫ' | 'ậ' | 'ắ' | 'ằ' | 'ẳ' | 'ẵ' | 'ặ' => "a",
        'æ' => "ae",
        'ç' | 'ć' | 'ĉ' | 'ċ' | 'č' => "c",
        'ð' | 'ď' | 'đ' => "d",
        'è'..='ë' | 'ē' | 'ĕ' | 'ė' | 'ę' | 'ě' | 'ẹ' | 'ẻ' | 'ẽ' | 'ế' | 'ề' | 'ể' | 'ễ' | 'ệ' => "e",
        'ĝ' | 'ğ' | 'ġ' | 'ģ' => "g",
        'ĥ' | 'ħ' => "h",
        'ì'..='ï' | 'ĩ' | 'ī' | 'ĭ' | 'į' | 'ı' | 'ỉ' | 'ị' => "i",
        'ĵ' => "j",
        'ķ' => "k",
        'ĺ' | 'ļ' | 'ľ' | 'ŀ' | 'ł' => "l",
        'ñ' | 'ń' | 'ņ' | 'ň' => "n",
        'ò'..='ö' | 'ø' | 'ō' | 'ŏ' | 'ő' | 'ơ' | 'ọ' | 'ỏ' | 'ố' | 'ồ' | 'ổ' | 'ỗ' | 'ộ' | 'ớ' | 'ờ' | 'ở' | 'ỡ' | 'ợ' => "o",
        'œ' => "oe",
        'ŕ' | 'ŗ' | 'ř' => "r",
        'ß' => "ss",
        'ś' | 'ŝ' | 'ş' | 'š' | 'ș' => "s",
        'ţ' | 'ť' | 'ŧ' | 'ț' => "t",
        'þ' => "th",
        'ù'..='ü' | 'ũ' | 'ū' | 'ŭ' | 'ů' | 'ű' | 'ų' | 'ư' | 'ụ' | 'ủ' | 'ứ' | 'ừ' | 'ử' | 'ữ' | 'ự' => "u",
        'ŵ' => "w",
        'ý' | 'ÿ' | 'ŷ' | 'ỳ' | 'ỵ' | 'ỷ' | 'ỹ' => "y",
        'ź' | 'ż' | 'ž' => "z",
        'ё' => "е",
        'й' => "и",
        'ї' => "і",
        'ў' => "у",
        'ґ' => "г",
        '’' | '‘' | '`' | '´' => "'",
        '“' | '”' | '„' => "\"",
        '–' | '—' | '−' => "-",
        '\u{3000}' | '\u{a0}' => " ",
        _ => "",
    })
}

/// A text as it is compared, and for each of its bytes the place in the text
/// it came from.
fn fold(s: &str) -> (String, Vec<usize>) {
    let (mut out, mut from) = (String::with_capacity(s.len()), Vec::with_capacity(s.len()));
    for (at, c) in s.char_indices() {
        // full-width letters and signs, as Japanese titles have them
        let c = match c as u32 {
            u @ 0xff01..=0xff5e => char::from_u32(u - 0xff01 + 0x21).unwrap_or(c),
            _ => c,
        };
        for c in c.to_lowercase() {
            match plain(c) {
                None => {}
                Some("") => out.push(c),
                Some(p) => out.push_str(p),
            }
        }
        from.resize(out.len(), at);
    }
    (out, from)
}

/// A file as it is searched.
struct Entry {
    path: PathBuf,
    name: String,
    folder: String,
}

/// What is looked for, and what was found.
#[derive(Default)]
pub struct Find {
    /// the field has the keys
    pub on: bool,
    text: String,
    words: Vec<String>,
    entries: Vec<Entry>,
    /// the matching files, by their place in the whole list
    found: Vec<usize>,
    /// the chosen one, by its place among them
    chosen: usize,
}

impl Find {
    /// Only matches are listed.
    pub fn filters(&self) -> bool {
        !self.words.is_empty()
    }

    /// There is a search, in the field or in the list.
    pub fn any(&self) -> bool {
        self.on || self.filters()
    }

    pub fn len(&self, all: usize) -> usize {
        if self.filters() { self.found.len() } else { all }
    }

    /// The file on this row, and the row of this file.
    pub fn file(&self, row: usize) -> usize {
        if self.filters() { self.found.get(row).copied().unwrap_or(usize::MAX) } else { row }
    }

    pub fn row(&self, file: usize) -> Option<usize> {
        if self.filters() { self.found.binary_search(&file).ok() } else { Some(file) }
    }

    pub fn is_chosen(&self, row: usize) -> bool {
        self.filters() && row == self.chosen
    }

    /// The files searched are these from here on.
    fn over(&mut self, files: &[PathBuf]) {
        if self.entries.len() != files.len() || self.entries.iter().zip(files).any(|(e, f)| e.path != *f) {
            let entry = |p: &PathBuf| Entry {
                name: fold(&display_name(p)).0,
                folder: p.parent().and_then(Path::file_name).map(|f| fold(&f.to_string_lossy()).0).unwrap_or_default(),
                path: p.clone(),
            };
            self.entries = files.iter().map(entry).collect();
            // (one folder says nothing about any of its files)
            if self.entries.windows(2).all(|e| e[0].path.parent() == e[1].path.parent()) {
                self.entries.iter_mut().for_each(|e| e.folder.clear());
            }
        }
    }

    /// Who matches now; this file, if it does, is the chosen one.
    fn look_from(&mut self, was: Option<PathBuf>) {
        let hit = |e: &Entry| self.words.iter().all(|w| e.name.contains(w) || e.folder.contains(w));
        self.found = if self.words.is_empty() { Vec::new() } else { self.entries.iter().enumerate().filter(|(_, e)| hit(e)).map(|(i, _)| i).collect() };
        let same = was.and_then(|w| self.found.iter().position(|i| self.entries[*i].path == w));
        self.chosen = same.unwrap_or(self.chosen.min(self.found.len().saturating_sub(1)));
    }

    fn write(&mut self, text: &str, files: &[PathBuf]) {
        self.text = text.to_string();
        self.words = fold(text).0.split_whitespace().map(str::to_string).collect();
        self.chosen = 0;
        self.over(files);
        self.look_from(None);
    }

    /// "3 of 845" for the field.
    fn count(&self, all: usize) -> String {
        if self.filters() { format!("{} of {all}", self.found.len()) } else { String::new() }
    }

    /// Where the first word stands in this title: before it, and it.
    pub fn mark(&self, title: &str) -> (String, String) {
        let Some((folded, from)) = self.filters().then(|| fold(title)) else { return Default::default() };
        let first = self.words.iter().filter_map(|w| folded.find(w.as_str()).map(|at| (at, w.len()))).min();
        let Some((at, len)) = first else { return Default::default() };
        let start = from[at];
        // to the end of the last letter that belongs to it
        let last = from[at + len - 1];
        let end = title[last..].char_indices().skip(1).find(|(_, c)| plain(*c).is_some()).map_or(title.len(), |(i, _)| last + i);
        (title[..start].to_string(), title[start..end].to_string())
    }
}

impl App {
    /// Ctrl+F.
    pub fn open_find(&mut self, ui: &PlayerWindow) {
        self.close_panels();
        self.pl.find.on = true;
        self.open_ghost(ui);
        // (what can't be seen yet can't have the keys: a trace of it shows
        // from here on)
        self.playlist_panel.value = self.playlist_panel.value.max(0.004);
        ui.set_playlist_panel(self.playlist_panel.value);
        ui.invoke_focus_find();
        trace("playlist search: opened");
    }

    /// The field was written in.
    pub fn find_written(&mut self, ui: &PlayerWindow, text: &str) {
        self.pl.find.on = true;
        let was = self.pl.find.filters();
        self.pl.find.write(text, &self.playlist.items);
        trace(&format!("playlist search: \"{text}\": {} of {}", self.pl.find.found.len(), self.playlist.items.len()));
        self.pl_cancel();
        self.found_changed(ui);
        if self.pl.find.filters() {
            self.pl_top(ui);
        } else if was {
            // (all of it again: where the list was, the playing file)
            self.pl_reveal(ui, self.playlist.index, true);
        }
    }

    fn found_changed(&mut self, ui: &PlayerWindow) {
        ui.set_find_count(self.pl.find.count(self.playlist.items.len()).into());
        ui.set_find_none(self.pl.find.filters() && self.pl.find.found.is_empty());
        self.playlist_marks_changed(ui);
    }

    /// The list is another one now (a file more, another order).
    pub fn find_again(&mut self, ui: &PlayerWindow) {
        if self.pl.find.filters() {
            let was = self.pl.find.found.get(self.pl.find.chosen).and_then(|i| self.pl.find.entries.get(*i)).map(|e| e.path.clone());
            self.pl.find.over(&self.playlist.items);
            self.pl.find.look_from(was);
            self.found_changed(ui);
        }
    }

    /// A key the field does not write with: Enter 0, up 1, down 2, Esc 3.
    pub fn find_key(&mut self, ui: &PlayerWindow, key: i32) {
        match key {
            // (a menu over the list: nothing under it moves or plays)
            0..=2 if self.overlays_open() => {}
            0 => {
                let row = if self.pl.find.filters() { Some(self.pl.find.chosen) } else { None };
                let file = row.map(|r| self.pl.find.file(r)).filter(|f| *f < self.playlist.items.len());
                let Some(file) = file else { return };
                trace(&format!("playlist search: plays {file}"));
                self.end_find(ui);
                self.play_index(ui, file);
                self.pl_reveal(ui, file, true);
            }
            1 | 2 if self.pl.find.filters() => {
                let (at, n) = (self.pl.find.chosen, self.pl.find.found.len());
                self.pl.find.chosen = if key == 1 { at.saturating_sub(1) } else { (at + 1).min(n.saturating_sub(1)) };
                self.playlist_marks_changed(ui);
                self.pl_reveal_row(ui, self.pl.find.chosen);
            }
            // (what lies over the list goes first)
            3 if self.overlays_open() => self.close_panels(),
            3 if self.pl.find.text.is_empty() => {
                // (away for now, as Esc closes anything: not for good)
                self.end_find(ui);
                if !self.playlist_always() {
                    self.close_ghost();
                }
            }
            3 => {
                ui.set_find_text("".into());
                self.find_written(ui, "");
            }
            _ => {}
        }
    }

    /// The keys are the player's again, and the whole list is there.
    pub fn end_find(&mut self, ui: &PlayerWindow) {
        if !self.pl.find.any() {
            return;
        }
        trace("playlist search: ended");
        self.pl.find = Find::default();
        ui.set_find_text("".into());
        self.found_changed(ui);
        ui.invoke_focus_keys();
    }

    /// The left button went down: anywhere but in the field, the keys are the
    /// player's again.
    pub fn find_pressed(&mut self, ui: &PlayerWindow) {
        let d = ui.get_d();
        let (x, y) = (self.pointer.0 - ui.get_pl_x() - 10.0 * d, self.pointer.1 - ui.get_pl_y() - 64.0 * d);
        let field = (0.0..ui.get_find_w()).contains(&x) && (0.0..38.0 * d).contains(&y);
        if self.pl.find.on && !field {
            self.leave_find(ui);
        }
    }

    /// The field got the keys, or lost them (Tab; not to another window).
    pub fn find_focus(&mut self, on: bool) {
        if on || self.focused {
            self.pl.find.on = on;
        }
    }

    /// A list that went away takes its search with it, and nothing more is
    /// drawn for it.
    pub fn find_tick(&mut self, ui: &PlayerWindow) {
        if self.playlist_panel.target() < 0.5 && self.playlist_panel.value < 0.01 {
            self.end_find(ui);
            self.pl_rest();
        }
    }

    /// A click elsewhere: the keys go back, the matches stay.
    pub fn leave_find(&mut self, ui: &PlayerWindow) {
        if std::mem::take(&mut self.pl.find.on) {
            ui.invoke_focus_keys();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(names: &[&str], text: &str) -> Vec<usize> {
        let files: Vec<PathBuf> = names.iter().map(|n| Path::new("/v").join(n)).collect();
        let mut f = Find::default();
        f.write(text, &files);
        f.found
    }

    #[test]
    fn what_is_written_and_what_it_finds() {
        let names = ["Español mix.mp4", "A Band - Sing To The Rivers.mkv", "Ёлка и Йод.mkv", "ＡＢＣ　song.mkv", "Cafe\u{301}.mkv", "Straße.mkv", "Țărm.mkv"];
        assert_eq!(found(&names, "espanol"), [0]);
        assert_eq!(found(&names, "ESPAÑOL"), [0]);
        assert_eq!(found(&names, "rivers band"), [1]);
        assert_eq!(found(&names, "елка иод"), [2]);
        assert_eq!(found(&names, "abc song"), [3]);
        assert_eq!(found(&names, "café"), [4]);
        assert_eq!(found(&names, "strasse"), [5]);
        assert_eq!(found(&names, "tarm"), [6]);
        // the folder, and nothing
        assert_eq!(found(&["Musică Bună/a.mkv", "Musică Bună/b.mkv", "x/a.mkv"], "musica buna"), [0, 1]);
        assert_eq!(found(&["Musică Bună/1.mkv", "Musică Bună/2.mkv", "x/1.mkv"], "musica 1"), [0]);
        assert_eq!(found(&["Musică Bună/a.mkv", "Musică Bună/b.mkv"], "musica").len(), 0);
        assert_eq!(found(&names, "rivers xyz"), [] as [usize; 0]);
    }

    #[test]
    fn what_is_underlined() {
        let mut f = Find::default();
        f.write("espanol", &[]);
        assert_eq!(f.mark("Mix Español 2"), ("Mix ".into(), "Español".into()));
        f.write("cafe", &[]);
        assert_eq!(f.mark("Cafe\u{301} Noir"), (String::new(), "Cafe\u{301}".into()));
        f.write("ss", &[]);
        assert_eq!(f.mark("Straße"), ("Stra".into(), "ß".into()));
        // the earliest of several words; none in the title (the folder has it)
        f.write("noir caf", &[]);
        assert_eq!(f.mark("Café Noir").1, "Caf");
        f.write("zzz", &[]);
        assert_eq!(f.mark("Café Noir"), Default::default());
        assert_eq!(Find::default().mark("x"), Default::default());
    }

    #[test]
    fn rows_and_files() {
        let files: Vec<PathBuf> = ["a1", "b", "a2", "c", "a3"].iter().map(|n| PathBuf::from(format!("/{n}.mkv"))).collect();
        let mut f = Find::default();
        assert_eq!((f.len(5), f.file(3), f.row(3)), (5, 3, Some(3)));
        f.write("a", &files);
        assert_eq!((f.len(5), f.file(1), f.row(4), f.row(1)), (3, 2, Some(2), None));
        assert!(f.is_chosen(0) && f.count(5) == "3 of 5");
    }
}
