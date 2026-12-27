// SPDX-License-Identifier: MPL-2.0
//! File names every target takes: a card from a music player, a phone, Windows, a Mac.
//!
//! Pure rules, the same on every system. [`safe_name`] is the one to use for anything that may leave this computer:
//! its result is a name Windows, macOS, Linux, Android and every file system in [`crate::filesystem`] can store.
//! [`NameRules`] says what one target refuses, for telling the user why.

/// What one operating system or file system refuses in a file's name. `/`, NUL, an empty name, `.` and `..` are
/// refused everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NameRules {
    /// Characters it refuses besides `/` and NUL.
    pub forbidden: &'static str,
    /// It refuses control characters.
    pub no_control: bool,
    /// It refuses, or silently drops, a dot or a space at the end.
    pub no_end_dot: bool,
    /// It takes `CON`, `NUL`, `COM1` and the like for devices, with any extension.
    pub no_devices: bool,
    /// The longest name it stores.
    pub longest: Longest,
}

/// How a name's length is counted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Longest {
    /// In UTF-8 bytes (Linux file systems, APFS): 255 bytes are 85 Japanese characters.
    Bytes(usize),
    /// In UTF-16 units (FAT32, exFAT, NTFS, HFS+): 255 units are 255 Japanese characters.
    Utf16(usize),
}

/// What is wrong with a name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    /// Empty, `.` or `..`.
    NoName,
    /// This character is refused.
    Character(char),
    /// It ends with a dot or a space.
    EndDot,
    /// It is a device on Windows (`NUL.flac`).
    Device,
    /// It is too long.
    TooLong,
}

impl NameRules {
    /// Linux's own file systems and APFS.
    pub const UNIX: NameRules = NameRules { forbidden: "", no_control: false, no_end_dot: false, no_devices: false, longest: Longest::Bytes(255) };
    /// Windows, on any of its file systems (FAT32, exFAT, NTFS), and what a player's or phone's card has to follow
    /// to be read there.
    pub const WINDOWS: NameRules = NameRules { forbidden: "\"*:<>?\\|", no_control: true, no_end_dot: true, no_devices: true, longest: Longest::Utf16(255) };
    /// Every target at once: Windows' characters and Linux's 255 bytes.
    pub const EVERYWHERE: NameRules = NameRules { longest: Longest::Bytes(255), ..NameRules::WINDOWS };

    /// What is wrong with a name (one folder's or file's, not a path) here; None when it can be stored as it is.
    pub fn problem(&self, name: &str) -> Option<Problem> {
        if matches!(name, "" | "." | "..") {
            return Some(Problem::NoName);
        }
        if let Some(c) = name.chars().find(|&c| self.refuses(c)) {
            return Some(Problem::Character(c));
        }
        if self.no_end_dot && name.ends_with(['.', ' ']) {
            return Some(Problem::EndDot);
        }
        if self.no_devices && device(name).is_some() {
            return Some(Problem::Device);
        }
        (!self.fits(name)).then_some(Problem::TooLong)
    }

    /// The name with as little changed as these rules need: `_` for a refused character, no dot or space at the end,
    /// `_` after a device's name (`NUL_.flac`), a long name cut before its extension. Never empty. A name without a
    /// problem comes back as it was.
    pub fn safe(&self, name: &str) -> String {
        let mut s: String = name.chars().map(|c| if self.refuses(c) { '_' } else { c }).collect();
        if self.no_end_dot {
            s.truncate(s.trim_end_matches(['.', ' ']).len());
        }
        if matches!(s.as_str(), "" | "." | "..") {
            return "_".into();
        }
        if self.no_devices
            && let Some(at) = device(&s)
        {
            s.insert(at, '_');
        }
        if !self.fits(&s) {
            s = self.shorten(&s);
        }
        s
    }

    fn refuses(&self, c: char) -> bool {
        matches!(c, '/' | '\0') || self.forbidden.contains(c) || self.no_control && c.is_control()
    }

    fn fits(&self, s: &str) -> bool {
        self.size(s) <= self.room()
    }

    fn room(&self) -> usize {
        match self.longest {
            Longest::Bytes(n) | Longest::Utf16(n) => n,
        }
    }

    fn size(&self, s: &str) -> usize {
        match self.longest {
            Longest::Bytes(_) => s.len(),
            Longest::Utf16(_) => s.encode_utf16().count(),
        }
    }

    /// Cut to the longest that fits: the extension kept, no letter cut from its accents.
    fn shorten(&self, s: &str) -> String {
        let (stem, ext) = s.split_at(extension_at(s));
        let room = self.room().saturating_sub(self.size(ext));
        let mut used = 0;
        let mut end = 0;
        for (i, c) in stem.char_indices() {
            used += match self.longest {
                Longest::Bytes(_) => c.len_utf8(),
                Longest::Utf16(_) => c.len_utf16(),
            };
            if used > room {
                break;
            }
            end = i + c.len_utf8();
        }
        // a letter whose accents (or voicing mark) no longer fit goes with them
        while stem[end..].chars().next().is_some_and(joins_the_letter_before) {
            let Some(c) = stem[..end].chars().next_back() else { break };
            end -= c.len_utf8();
            if !joins_the_letter_before(c) {
                break;
            }
        }
        let stem = stem[..end].trim_end_matches(['.', ' ']);
        if stem.is_empty() && ext.is_empty() { "_".into() } else { format!("{stem}{ext}") }
    }
}

/// A name every system and file system takes: no `"*:<>?\|/` and no control characters, no dot or space at the end,
/// no `CON`, `NUL`, `COM1` and the like (with any extension), at most 255 bytes with the extension kept.
///
/// One name, not a path: a `/` in it becomes `_`. For a path use [`safe_path`].
pub fn safe_name(name: &str) -> String {
    NameRules::EVERYWHERE.safe(name)
}

/// A relative path (parts between `/`) made safe part by part; empty parts, `.` and `..` are left out, so the result
/// never leads outside the folder it is joined to.
pub fn safe_path(path: &str) -> String {
    path.split('/').filter(|p| !matches!(*p, "" | "." | "..")).map(safe_name).collect::<Vec<_>>().join("/")
}

/// Where the extension starts (its dot), the name's end when it has none. ".m3u8.part" ends in ".part"; what follows
/// the dot in "No. 5 in C minor" is no extension.
fn extension_at(s: &str) -> usize {
    match s.rfind('.') {
        Some(i) if i > 0 && (2..=11).contains(&(s.len() - i)) && s[i + 1..].bytes().all(|b| b.is_ascii_alphanumeric()) => i,
        _ => s.len(),
    }
}

/// When Windows takes the name for a device: where its name ends ("NUL .flac": 3). It looks at what stands before the
/// first dot, without the spaces at its end, in any case.
fn device(name: &str) -> Option<usize> {
    let base = name.split('.').next().unwrap_or("").trim_end_matches(' ');
    let up = base.to_ascii_uppercase();
    let numbered = |p: &str| {
        up.strip_prefix(p).is_some_and(|n| {
            let mut c = n.chars();
            matches!((c.next(), c.next()), (Some('0'..='9' | '\u{b9}' | '\u{b2}' | '\u{b3}'), None))
        })
    };
    (matches!(up.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$") || numbered("COM") || numbered("LPT")).then_some(base.len())
}

/// Marks drawn on the letter before them: accents written apart (macOS's names), the Japanese voicing marks,
/// variation selectors, the joiner in emoji.
fn joins_the_letter_before(c: char) -> bool {
    matches!(c, '\u{300}'..='\u{36f}' | '\u{483}'..='\u{489}' | '\u{591}'..='\u{5bd}' | '\u{64b}'..='\u{65f}' | '\u{1ab0}'..='\u{1aff}' | '\u{1dc0}'..='\u{1dff}'
        | '\u{200d}' | '\u{20d0}'..='\u{20ff}' | '\u{3099}' | '\u{309a}' | '\u{fe00}'..='\u{fe0f}' | '\u{fe20}'..='\u{fe2f}' | '\u{1f3fb}'..='\u{1f3ff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refused_characters_become_a_line() {
        assert_eq!(safe_name("AC:DC?"), "AC_DC_");
        assert_eq!(safe_name("AC/DC"), "AC_DC");
        assert_eq!(safe_name("a\"b*c:d<e>f?g\\h|i"), "a_b_c_d_e_f_g_h_i");
        assert_eq!(safe_name("tab\there\u{7f}"), "tab_here_");
        // as they are: every other script and sign
        for n in ["Țărmul Însorit.flac", "初音ミク.flac", "Café – “live” (2024) [24-96].flac", "...And Justice for All", ".hidden", "Ænima", "🎧.mp3", "100% #1 & co.flac"] {
            assert_eq!(safe_name(n), n);
            assert_eq!(NameRules::EVERYWHERE.problem(n), None, "{n}");
        }
    }

    #[test]
    fn paths_are_made_safe_part_by_part() {
        assert_eq!(safe_path("Rock/AC:DC/1980 - Back In Black./01 - Hells Bells?.flac"), "Rock/AC_DC/1980 - Back In Black/01 - Hells Bells_.flac");
        assert_eq!(safe_path("../x/./y"), "x/y");
        assert_eq!(safe_path("//x//"), "x");
        assert_eq!(safe_path("../.."), "");
        assert_eq!(safe_path("con/aux.d/NUL.flac"), "con_/aux_.d/NUL_.flac");
    }

    #[test]
    fn no_dot_or_space_at_the_end() {
        assert_eq!(safe_name("Back In Black."), "Back In Black");
        assert_eq!(safe_name("Wait. . ."), "Wait");
        assert_eq!(safe_name("..."), "_");
        assert_eq!(safe_name(" . "), "_");
        assert_eq!(safe_name(""), "_");
        assert_eq!(NameRules::WINDOWS.problem("x."), Some(Problem::EndDot));
        assert_eq!(NameRules::UNIX.problem("x."), None);
        assert_eq!(NameRules::UNIX.safe(".."), "_");
        // the ideographic space is an ordinary character to Windows
        assert_eq!(safe_name("夜\u{3000}"), "夜\u{3000}");
    }

    #[test]
    fn windows_devices_are_no_files() {
        for (n, safe) in [
            ("CON", "CON_"),
            ("nul", "nul_"),
            ("NUL.flac", "NUL_.flac"),
            ("Aux.tar.gz", "Aux_.tar.gz"),
            ("COM1.flac", "COM1_.flac"),
            ("lpt9", "lpt9_"),
            ("COM\u{b9}.mp3", "COM\u{b9}_.mp3"),
            ("NUL .flac", "NUL_ .flac"),
            ("CON.", "CON_"),
            ("PRN . .", "PRN_"),
            ("conin$", "conin$_"),
        ] {
            assert_eq!(safe_name(n), safe);
            assert!(NameRules::WINDOWS.problem(n).is_some(), "{n}");
            assert_eq!(NameRules::UNIX.problem(n), None, "{n}");
        }
        for n in ["CONcert.flac", "Con Air.flac", "COM10.flac", "COM.flac", "NULL", "01 - NUL.flac", "Auxerre", "COM1x", "LPT\u{b9}\u{b9}"] {
            assert_eq!(safe_name(n), n);
        }
    }

    #[test]
    fn long_names_are_cut_at_255_bytes_with_the_extension_kept() {
        let ascii = format!("{}.flac", "a".repeat(300));
        let s = safe_name(&ascii);
        assert_eq!((s.len(), &s[s.len() - 6..]), (255, "a.flac"));
        // exactly 255: as it is; 256: one shorter
        let fits = format!("{}.flac", "a".repeat(250));
        assert_eq!(safe_name(&fits), fits);
        assert_eq!(safe_name(&format!("{}.flac", "a".repeat(251))), fits);
        // Japanese: three bytes a letter, never cut inside one
        let ja = format!("{}.flac", "音".repeat(120));
        let s = safe_name(&ja);
        assert_eq!(s, format!("{}.flac", "音".repeat(83)));
        assert!(s.len() <= 255);
        // Windows alone counts UTF-16: the same name fits
        assert_eq!(NameRules::WINDOWS.problem(&ja), None);
        assert_eq!(NameRules::EVERYWHERE.problem(&ja), Some(Problem::TooLong));
        // a character outside the first plane is two units
        assert_eq!(NameRules::WINDOWS.problem(&"🎧".repeat(127)), None);
        assert_eq!(NameRules::WINDOWS.problem(&"🎧".repeat(128)), Some(Problem::TooLong));
        assert_eq!(NameRules::WINDOWS.safe(&"🎧".repeat(128)), "🎧".repeat(127));
        // no extension: the end cut leaves no dot or space
        let s = safe_name(&format!("{}. {}", "b".repeat(253), "c".repeat(20)));
        assert_eq!(s, "b".repeat(253));
        // a dot in a title is not an extension
        let s = safe_name(&format!("No. {}", "5 in C ".repeat(60)));
        assert!(s.len() == 255 && s.starts_with("No. 5 in C 5") && s.ends_with(" C"));
    }

    #[test]
    fn a_cut_takes_a_letter_with_its_marks() {
        // "é" as e + accent (three bytes) straddling the limit: gone whole, not left as "e"
        let s = safe_name(&format!("{}e\u{301}x", "a".repeat(253)));
        assert_eq!(s, "a".repeat(253));
        // "が" as か + voicing mark, six bytes, 252 before it
        let s = safe_name(&format!("{}か\u{3099}", "a".repeat(252)));
        assert_eq!(s, "a".repeat(252));
        // it fits whole: kept whole
        let whole = format!("{}か\u{3099}", "a".repeat(249));
        assert_eq!(safe_name(&whole), whole);
    }

    #[test]
    fn a_safe_name_is_safe_and_stays_the_same() {
        let long = "ガ".repeat(100);
        for n in ["", ".", "..", "/", "NUL", "nul.", "con .x", "a/b", "x. .", "COM¹", "é".repeat(200).as_str(), long.as_str(), "\u{301}\u{301}", "a\0b", &"\u{301}".repeat(200), &format!("{}.", "x".repeat(255)), &format!("con{}", " ".repeat(300))] {
            for r in [NameRules::EVERYWHERE, NameRules::WINDOWS, NameRules::UNIX] {
                let s = r.safe(n);
                assert_eq!(r.problem(&s), None, "{n:?} -> {s:?}");
                assert_eq!(r.safe(&s), s);
            }
        }
    }
}
