// SPDX-License-Identifier: MPL-2.0
//! A file's address (`file:///home/me/a%20b.flac`) and back: drag and drop, the clipboard, media controls, playlists.
//!
//! Pure rules, with each system's own form of a path: `file:///D:/Music/x.flac` for `D:\Music\x.flac`,
//! `file://server/share/x.flac` for `\\server\share\x.flac`. A name keeps every byte it has, UTF-8 or not.

use std::path::{Path, PathBuf};

use crate::filesystem::System;

/// The path's `file://` address: made absolute first (links stay as they are), every byte but letters, digits, `-`,
/// `_`, `.`, `~` and `/` written as `%XX`.
pub fn to_url(path: &Path) -> String {
    let p = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    encode(p.as_os_str().as_encoded_bytes(), System::HERE)
}

/// The path a `file://` address names. None for any other address, for a file on another computer (Linux and macOS;
/// on Windows that is a share) and for a damaged one.
pub fn from_url(url: &str) -> Option<PathBuf> {
    let bytes = decode(url, System::HERE)?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;
        Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
    }
    #[cfg(not(unix))]
    String::from_utf8(bytes).ok().map(PathBuf::from)
}

/// The text with every byte but `A-Z a-z 0-9 - _ . ~` as `%XX`: a search word in an address.
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    push_escaped(&mut out, text.as_bytes(), b"");
    out
}

fn push_escaped(out: &mut String, bytes: &[u8], also: &[u8]) {
    for &b in bytes {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) || also.contains(&b) {
            out.push(b as char);
        } else {
            out.push('%');
            for d in [b >> 4, b & 15] {
                out.push(char::from_digit(d as u32, 16).unwrap_or('0').to_ascii_uppercase());
            }
        }
    }
}

/// `C:` or `C|` at the start.
fn drive(b: &[u8]) -> bool {
    b.len() >= 2 && b[0].is_ascii_alphabetic() && matches!(b[1], b':' | b'|') && b.get(2).is_none_or(|c| matches!(c, b'/' | b'\\'))
}

fn encode(path: &[u8], system: System) -> String {
    let mut out = String::from("file://");
    if system != System::Windows {
        push_escaped(&mut out, path, b"/");
        return out;
    }
    let p: Vec<u8> = path.iter().map(|&b| if b == b'\\' { b'/' } else { b }).collect();
    // the long form's prefix is no part of the address
    let (share, p) = match p.strip_prefix(b"//?/") {
        Some(rest) => match rest.strip_prefix(b"UNC/") {
            Some(share) => (true, share),
            None => (false, rest),
        },
        None => match p.strip_prefix(b"//") {
            Some(share) => (true, share),
            None => (false, &p[..]),
        },
    };
    if share {
        // file://server/share/...
        push_escaped(&mut out, p, b"/");
    } else if drive(p) {
        out.push('/');
        out.push(p[0] as char);
        out.push(':');
        push_escaped(&mut out, &p[2..], b"/");
    } else {
        if !p.starts_with(b"/") {
            out.push('/');
        }
        push_escaped(&mut out, p, b"/");
    }
    out
}

fn decode(url: &str, system: System) -> Option<Vec<u8>> {
    let url = url.trim();
    let scheme = url.get(..5).filter(|s| s.eq_ignore_ascii_case("file:"))?;
    let rest = &url[scheme.len()..];
    // "file:/x" (one slash) is allowed too
    let (host, path) = match rest.strip_prefix("//") {
        Some(r) => r.split_at(r.find('/').unwrap_or(r.len())),
        None => ("", rest),
    };
    let mut p = unescape(path);
    if p.contains(&0) || p.is_empty() {
        return None;
    }
    let local = host.is_empty() || host.eq_ignore_ascii_case("localhost");
    if system != System::Windows {
        return (local && p[0] == b'/').then_some(p);
    }
    for b in &mut p {
        if *b == b'/' {
            *b = b'\\';
        }
    }
    if !local {
        // another computer's share
        let mut unc = b"\\\\".to_vec();
        unc.extend(unescape(host));
        unc.extend(p);
        return Some(unc);
    }
    if p[0] == b'\\' && drive(&p[1..]) {
        p.remove(0);
        p[1] = b':';
        if p.len() == 2 {
            p.push(b'\\');
        }
    }
    Some(p)
}

/// `%XX` back to its byte; anything else as it is (a lone `%` too).
fn unescape(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let hex = |i: usize| b.get(i).and_then(|&c| (c as char).to_digit(16)).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(h), Some(l)) = (hex(i + 1), hex(i + 2))
        {
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn there(p: &str, s: System) -> String {
        encode(p.as_bytes(), s)
    }

    fn back(u: &str, s: System) -> Option<String> {
        decode(u, s).map(|b| String::from_utf8(b).unwrap())
    }

    #[test]
    fn unix_paths_both_ways() {
        for (p, u) in [
            ("/a b/c#d%e.flac", "file:///a%20b/c%23d%25e.flac"),
            ("/m/Café/初音.mkv", "file:///m/Caf%C3%A9/%E5%88%9D%E9%9F%B3.mkv"),
            ("/m/x-y_z~.v", "file:///m/x-y_z~.v"),
            ("/m/a\\b", "file:///m/a%5Cb"),
            ("/", "file:///"),
        ] {
            assert_eq!(there(p, System::Linux), u);
            assert_eq!(back(u, System::Linux).as_deref(), Some(p));
        }
        let l = |u| back(u, System::Linux);
        assert_eq!(l("file://localhost/a%20b").as_deref(), Some("/a b"));
        assert_eq!(l("FILE:/a").as_deref(), Some("/a"));
        // cut short, or no code at all: as written
        assert_eq!(l("file:///end%2").as_deref(), Some("/end%2"));
        assert_eq!(l("file:///100%zz").as_deref(), Some("/100%zz"));
        // another computer's file, another scheme, nothing, a NUL
        for u in ["file://server/x", "http://x/y", "file://", "file://localhost", "file:x", "/x", "", "file:///a%00b", "é"] {
            assert_eq!(l(u), None, "{u}");
        }
    }

    #[test]
    fn windows_paths_both_ways() {
        for (p, u) in [
            ("D:\\Music\\a b.flac", "file:///D:/Music/a%20b.flac"),
            ("C:\\", "file:///C:/"),
            ("\\\\nas\\music\\é.flac", "file://nas/music/%C3%A9.flac"),
        ] {
            assert_eq!(there(p, System::Windows), u);
            assert_eq!(back(u, System::Windows).as_deref(), Some(p));
        }
        assert_eq!(there("\\\\?\\C:\\x", System::Windows), "file:///C:/x");
        assert_eq!(there("\\\\?\\UNC\\nas\\music", System::Windows), "file://nas/music");
        assert_eq!(back("file:///C|/x", System::Windows).as_deref(), Some("C:\\x"));
        assert_eq!(back("file:///c:", System::Windows).as_deref(), Some("c:\\"));
        assert_eq!(back("file://localhost/C:/x", System::Windows).as_deref(), Some("C:\\x"));
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_not_utf8_keeps_its_bytes() {
        use std::os::unix::ffi::OsStrExt;
        let p = Path::new(std::ffi::OsStr::from_bytes(b"/m/caf\xe9.flac"));
        assert_eq!(to_url(p), "file:///m/caf%E9.flac");
        assert_eq!(from_url("file:///m/caf%E9.flac").as_deref(), Some(p));
        // a relative path is made absolute
        assert!(to_url(Path::new("rel.mkv")).starts_with("file:///"));
    }

    #[test]
    fn words_in_an_address() {
        assert_eq!(escape("Björk Who? #1/2"), "Bj%C3%B6rk%20Who%3F%20%231%2F2");
    }
}
