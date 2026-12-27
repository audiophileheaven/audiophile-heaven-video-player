// SPDX-License-Identifier: MPL-2.0
//! Is it the same file? Keys to compare names and paths by, the way a file system does.
//!
//! Two names with the same key are one name on a file system that ignores case ("ABBA", "Abba"), or that takes both
//! spellings of an accent for one (macOS writes "é" as e + accent, Linux and Windows as one character: a playlist
//! made on a Mac names files no other system finds byte for byte). A key is only for comparing and for maps; the name
//! on the disk stays what it is, and is what files are opened with.
//!
//! Letters are matched one to one, as FAT, exFAT and NTFS do: "ß" is not "ss". The dotless "ı" stays apart from "i".

use std::borrow::Cow;
use std::path::Path;

use icu_normalizer::ComposingNormalizerBorrowed;

use crate::filesystem::{Limits, System};

/// What is set aside when two names are compared.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Same {
    /// Capitals and small letters are the same.
    pub case: bool,
    /// Both spellings of an accented letter (or a voiced kana) are the same.
    pub form: bool,
}

impl Same {
    /// Byte for byte.
    pub const EXACT: Same = Same { case: false, form: false };
    /// Case set aside: FAT, exFAT, NTFS.
    pub const CASE: Same = Same { case: true, form: false };
    /// Accents' spelling set aside: what finds a Mac's file names on Linux and Windows.
    pub const FORM: Same = Same { case: false, form: true };
    /// Both: macOS.
    pub const LOOSE: Same = Same { case: true, form: true };
}

impl From<Limits> for Same {
    /// As the file system compares names.
    fn from(l: Limits) -> Same {
        Same { case: l.ignores_case, form: l.ignores_form }
    }
}

/// A name's (or a `/`-separated relative path's) key.
pub fn name_key(name: &str, same: Same) -> String {
    fold(name, same).into_owned()
}

/// Whether two names are the same.
pub fn same_name(a: &str, b: &str, same: Same) -> bool {
    a == b || fold(a, same) == fold(b, same)
}

/// A path's key: for `HashMap<PathKey, _>` where `PathBuf` would tell too much apart.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct PathKey(Box<[u8]>);

/// A path's key on this system. Like `Path`'s own comparison it sets aside doubled separators, `/./` and a separator
/// at the end; on Windows also `/` for `\`, the drive letter's case and the `\\?\` prefix. It does not look at the
/// disk: links and `..` stay as written.
pub fn path_key(path: &Path, same: Same) -> PathKey {
    key_on(path.as_os_str().as_encoded_bytes(), same, System::HERE)
}

fn key_on(path: &[u8], same: Same, system: System) -> PathKey {
    let windows = system == System::Windows;
    let is_sep = |b: &u8| *b == b'/' || windows && *b == b'\\';
    let mut out: Vec<u8> = Vec::with_capacity(path.len());
    let mut rest = path;
    let mut drive_relative = false;
    if windows {
        let slashed: Vec<u8> = path.iter().take(8).map(|&b| if b == b'\\' { b'/' } else { b }).collect();
        let mut share = false;
        if slashed.starts_with(b"//?/UNC/") {
            rest = &path[8..];
            share = true;
        } else if slashed.starts_with(b"//?/") {
            rest = &path[4..];
        } else if slashed.starts_with(b"//") {
            rest = &path[2..];
            share = true;
        }
        if share {
            out.extend(b"//");
        } else if rest.len() >= 2 && rest[0].is_ascii_alphabetic() && rest[1] == b':' {
            out.extend([rest[0].to_ascii_lowercase(), b':']);
            rest = &rest[2..];
            // ("C:x", a place under the drive's current folder, is not "C:\x")
            drive_relative = !rest.first().is_some_and(is_sep);
        }
    }
    let rooted = rest.first().is_some_and(is_sep);
    if rooted {
        out.push(b'/');
    }
    let mut first = true;
    for (i, part) in rest.split(is_sep).enumerate() {
        // a "." counts only as the very first part of a relative path, as Path has it
        if part.is_empty() || part == b"." && (rooted || i > 0 || drive_relative) {
            continue;
        }
        if !first {
            out.push(b'/');
        }
        first = false;
        for chunk in part.utf8_chunks() {
            out.extend(fold(chunk.valid(), same).as_bytes());
            // bytes that are no text are compared as they are
            out.extend(chunk.invalid());
        }
    }
    PathKey(out.into_boxed_slice())
}

fn fold(s: &str, same: Same) -> Cow<'_, str> {
    if s.is_ascii() {
        return if same.case && s.bytes().any(|b| b.is_ascii_uppercase()) { Cow::Owned(s.to_ascii_lowercase()) } else { Cow::Borrowed(s) };
    }
    const NFC: ComposingNormalizerBorrowed<'static> = ComposingNormalizerBorrowed::new_nfc();
    let formed = if same.form { NFC.normalize(s) } else { Cow::Borrowed(s) };
    if !same.case {
        return formed;
    }
    let small: String = formed.chars().map(small).collect();
    // (a capital can have a small letter that is written as one character with its accent, where it had none itself)
    if same.form && !NFC.is_normalized(&small) { Cow::Owned(NFC.normalize(&small).into_owned()) } else { Cow::Owned(small) }
}

/// The one small letter that stands for a letter's every case: through its capital, so "ς" and "σ" (both "Σ") agree. A
/// letter whose other case is more than one character stays as it is.
fn small(c: char) -> char {
    let one = |mut it: std::char::ToUppercase| (it.next(), it.next());
    if c.is_ascii() {
        return c.to_ascii_lowercase();
    }
    if c == '\u{131}' {
        return c;
    }
    let up = match one(c.to_uppercase()) {
        (Some(u), None) => u,
        _ => c,
    };
    let mut low = up.to_lowercase();
    match (low.next(), low.next()) {
        (Some(l), None) => l,
        _ => up,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const E1: &str = "Beyonc\u{e9}";
    const E2: &str = "Beyonce\u{301}";

    #[test]
    fn case_as_fat_has_it() {
        assert!(same_name("ABBA", "Abba", Same::CASE));
        assert!(!same_name("ABBA", "Abba", Same::EXACT));
        assert!(same_name("SFINȚII ÎNCHISORILOR", "Sfinții Închisorilor", Same::CASE));
        assert!(same_name("ЖАННА", "Жанна", Same::CASE));
        // a Greek word's last letter has a form of its own; its capital is the same
        assert!(same_name("ΟΔΟΣ", "οδος", Same::CASE) && same_name("ΟΔΟΣ", "οδοσ", Same::CASE));
        // full-width letters have cases too, kana do not
        assert!(same_name("ＡＢＣ", "ａｂｃ", Same::CASE));
        assert!(!same_name("つ", "っ", Same::CASE) && !same_name("ア", "あ", Same::LOOSE));
        // one letter for one letter
        assert!(!same_name("Straße", "STRASSE", Same::CASE));
        assert!(same_name("STRAẞE", "straße", Same::CASE));
        assert!(!same_name("Kapı", "Kapi", Same::CASE));
        // the Kelvin sign is a K
        assert!(same_name("\u{212a}", "k", Same::CASE));
        // case alone does not join the two spellings of an accent: on FAT they are two files
        assert!(!same_name(E1, E2, Same::CASE));
    }

    #[test]
    fn both_spellings_of_an_accent() {
        assert_ne!(E1, E2);
        assert!(same_name(E1, E2, Same::FORM) && !same_name(E1, E2, Same::EXACT));
        assert!(same_name(&E1.to_uppercase(), E2, Same::LOOSE) && !same_name(&E1.to_uppercase(), E2, Same::FORM));
        // Japanese: が as one character, and as か + voicing mark; ぱ with its half-voicing mark
        assert!(same_name("ガラスの夜", "カ\u{3099}ラスの夜", Same::FORM));
        assert!(same_name("ぱ", "は\u{309a}", Same::FORM));
        // Korean syllables and their letters
        assert!(same_name("한글", "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}", Same::FORM));
        // two marks, in either order of kinds that do not touch
        assert!(same_name("q\u{307}\u{323}", "q\u{323}\u{307}", Same::FORM));
        // a small letter that is one character with its accent though its capital is not
        assert!(same_name("J\u{30c}", "\u{1f0}", Same::LOOSE));
        // look-alikes stay apart
        assert!(!same_name("Ａ", "A", Same::LOOSE) && !same_name("ﬁ", "fi", Same::LOOSE));
    }

    #[test]
    fn a_key_is_its_own_key() {
        for s in ["ABBA", E1, E2, "ΟΔΥΣΣΕΥΣ", "İstanbul", "ı", "ŉ", "ß", "Ǆ", "ǅ", "ガ", "J\u{30c}", "\u{345}", "ᾳ", "\u{2126}", "\u{212b}"] {
            for same in [Same::EXACT, Same::CASE, Same::FORM, Same::LOOSE] {
                let k = name_key(s, same);
                assert_eq!(name_key(&k, same), k, "{s} {same:?}");
            }
        }
        assert_eq!(name_key("ΟΔΟΣ/Α", Same::EXACT), "ΟΔΟΣ/Α");
    }

    #[test]
    fn as_a_file_system_says() {
        use crate::filesystem::FileSystem;
        let on = |n, s| Same::from(FileSystem::named(n, s).limits());
        assert_eq!(on("vfat", System::Linux), Same::CASE);
        assert_eq!(on("ext4", System::Linux), Same::EXACT);
        assert_eq!(on("apfs", System::Mac), Same::LOOSE);
    }

    fn unix(p: &str, same: Same) -> PathKey {
        key_on(p.as_bytes(), same, System::Linux)
    }

    fn win(p: &str) -> PathKey {
        key_on(p.as_bytes(), Same::CASE, System::Windows)
    }

    #[test]
    fn unix_paths_compare_as_path_does() {
        let some = ["/a/b", "/a//b", "/a/b/", "/a/./b", "a/b", "./a/b", "/", "//", "", ".", "/a/../b", "/b", "a", "a/", "/a", "/A/b", "a/.", "./.", "..", "/."];
        for a in some {
            for b in some {
                assert_eq!(unix(a, Same::EXACT) == unix(b, Same::EXACT), Path::new(a) == Path::new(b), "{a:?} {b:?}");
            }
        }
        assert_eq!(unix(&format!("/m/{E1}/x.flac"), Same::FORM), unix(&format!("/m/{E2}/x.flac"), Same::FORM));
        // a backslash is a letter of a name here
        assert_ne!(unix("/a\\b", Same::LOOSE), unix("/a/b", Same::LOOSE));
    }

    #[test]
    fn windows_paths() {
        let a = win("C:\\Music\\ABBA\\Gold.flac");
        for b in ["c:/music/abba/gold.FLAC", "\\\\?\\C:\\Music\\ABBA\\Gold.flac", "C:\\Music\\\\ABBA\\.\\Gold.flac\\"] {
            assert_eq!(a, win(b), "{b}");
        }
        assert_eq!(win("\\\\nas\\Music\\x"), win("//NAS/music/X"));
        assert_eq!(win("\\\\?\\UNC\\nas\\music\\x"), win("\\\\nas\\music\\x"));
        for (x, y) in [("C:x", "C:\\x"), ("\\nas\\m", "\\\\nas\\m"), ("D:\\x", "C:\\x"), ("x", "\\x")] {
            assert_ne!(win(x), win(y), "{x} {y}");
        }
    }

    #[test]
    fn bytes_that_are_no_text_stay_apart() {
        let k = |b: &[u8]| key_on(b, Same::LOOSE, System::Linux);
        assert_ne!(k(b"/m/caf\xe9"), k(b"/m/caf\xe8"));
        assert_ne!(k(b"/m/caf\xe9"), k("/m/caf\u{fffd}".as_bytes()));
        assert_eq!(k(b"/M/CAF\xe9"), k(b"/m/caf\xe9"));
    }
}
