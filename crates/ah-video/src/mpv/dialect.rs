// SPDX-License-Identifier: GPL-3.0-or-later
//! Older libmpv, from 0.35 (Debian 12) on: Linux distributions ship what they
//! froze (Ubuntu 24.04: 0.37, Debian 13 and Fedora 43: 0.40). Our code speaks
//! 0.42; this says the same in the words of the one that is there. From
//! mpv's DOCS/interface-changes.rst, read on 22 Dec 2026.

use std::cell::Cell;

/// What an option is called and how it is set in the mpv at hand.
#[derive(Debug)]
pub struct Dialect {
    /// 35 for 0.35; no more than 40 is told apart (nothing we say changed
    /// after it).
    age: u32,
    /// the subtitles' look is a box (0.38 and older have no name for it: a
    /// background colour that can be seen makes the box)
    boxed: Cell<bool>,
    /// `hwdec` takes several decoders, one after the other (asked of mpv: an
    /// older one takes the words too, and then decodes on the processor)
    pub lists: bool,
}

impl Dialect {
    /// Asked of mpv itself, before it is initialised (its version cannot be
    /// read by then, and a distribution's own version text need not be a
    /// number): `takes` sets an option and says whether it is known. Each of
    /// these came with the version beside it, is in every build of it (not only
    /// in those with Lua: our AppImage's has none), and is set to its default.
    pub fn of(takes: impl Fn(&str, &str) -> bool) -> Dialect {
        let marks =
            [(40, "sub-line-spacing", "0"), (39, "sub-border-style", "outline-and-shadow"), (38, "volume-gain", "0"), (37, "display-fps-override", "0")];
        let age = marks.iter().find(|(_, name, value)| takes(name, value)).map_or(35, |m| m.0);
        Dialect { age, boxed: Cell::new(false), lists: false }
    }

    /// Today's defaults that we rely on and that were others then.
    pub fn defaults(&self) -> &'static [(&'static str, &'static str)] {
        if self.age >= 37 {
            return &[];
        }
        &[
            ("dither-depth", "auto"),
            ("dscale", "hermite"),
            ("correct-downscaling", "yes"),
            ("linear-downscaling", "yes"),
            ("sigmoid-upscaling", "yes"),
        ]
    }

    /// An option or property of ours, as this mpv has it (none: it has no
    /// such thing and needs none).
    pub fn say(&self, name: &str, value: &str) -> Vec<(String, String)> {
        let is = |n: &str, v: &str| (n.to_string(), v.to_string());
        let same = vec![is(name, value)];
        let old = |below: u32| self.age < below;
        match name {
            // "as the file says": `no` meant square pixels then
            "video-aspect-override" if old(40) && value == "no" => vec![is(name, "-1")],
            "sub-border-style" => {
                self.boxed.set(value != "outline-and-shadow");
                if old(39) { vec![] } else { same }
            }
            "sub-outline-size" if old(39) => vec![is("sub-border-size", value)],
            "sub-outline-color" if old(39) => vec![is("sub-border-color", value)],
            "sub-back-color" if old(39) && !self.boxed.get() => vec![is(name, "#00000000"), is("sub-shadow-color", value)],
            "display-fps-override" if old(37) => vec![is("override-display-fps", value)],
            "screenshot-dir" if old(37) => vec![is("screenshot-directory", value)],
            // whole numbers only (down is higher on the screen: never into
            // the control bar they make room for)
            "sub-pos" if old(37) => vec![is(name, &value.parse::<f64>().map_or(value.to_string(), |v| format!("{:.0}", v.floor())))],
            // (its own order, then)
            "hwdec" if !self.lists && value.contains(',') => {
                vec![is(name, if value.split(',').all(|d| d.ends_with("-copy")) { "auto-copy" } else { "auto-safe" })]
            }
            // the colour planes follow it by themselves since
            "scale" if old(37) => vec![is(name, value), is("cscale", value)],
            _ => same,
        }
    }

    /// `loadfile` with options for this file alone.
    pub fn load<'a>(&self, path: &'a str, options: &'a str) -> Vec<&'a str> {
        // (an index came before them in 0.38)
        if self.age >= 38 { vec!["loadfile", path, "replace", "-1", options] } else { vec!["loadfile", path, "replace", options] }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn aged(age: u32) -> Dialect {
        let since = |n: &str| match n {
            "sub-line-spacing" => 40,
            "sub-border-style" => 39,
            "volume-gain" => 38,
            "display-fps-override" => 37,
            _ => 0,
        };
        Dialect::of(|n, _| since(n) <= age)
    }

    fn said(d: &Dialect, name: &str, value: &str) -> String {
        d.say(name, value).iter().map(|(n, v)| format!("{n}={v}")).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn how_old_it_is() {
        for (is, told) in [(35, 35), (36, 35), (37, 37), (38, 38), (39, 39), (40, 40), (42, 40)] {
            assert_eq!(aged(is).age, told);
        }
    }

    #[test]
    fn todays_mpv_hears_what_we_say() {
        let d = aged(42);
        for (n, v) in [("sub-border-style", "background-box"), ("sub-back-color", "#B8101114"), ("sub-pos", "97.500"), ("video-aspect-override", "no"), ("scale", "lanczos")] {
            assert_eq!(said(&d, n, v), format!("{n}={v}"));
        }
        assert_eq!(d.load("a", "start=1"), ["loadfile", "a", "replace", "-1", "start=1"]);
        assert!(d.defaults().is_empty());
    }

    #[test]
    fn several_decoders_only_where_it_takes_them() {
        let mut d = aged(42);
        assert_eq!(said(&d, "hwdec", "nvdec,nvdec-copy,vdpau-copy"), "hwdec=auto-safe");
        assert_eq!(said(&d, "hwdec", "nvdec-copy,vdpau-copy"), "hwdec=auto-copy");
        assert_eq!(said(&d, "hwdec", "vaapi"), "hwdec=vaapi");
        d.lists = true;
        assert_eq!(said(&d, "hwdec", "nvdec,nvdec-copy,vdpau-copy"), "hwdec=nvdec,nvdec-copy,vdpau-copy");
    }

    #[test]
    fn the_looks_in_the_old_words() {
        let d = aged(37);
        assert_eq!(said(&d, "sub-border-style", "outline-and-shadow"), "");
        assert_eq!(said(&d, "sub-outline-size", "1.8"), "sub-border-size=1.8");
        assert_eq!(said(&d, "sub-back-color", "#66000000"), "sub-back-color=#00000000 sub-shadow-color=#66000000");
        assert_eq!(said(&d, "sub-border-style", "background-box"), "");
        assert_eq!(said(&d, "sub-back-color", "#B8101114"), "sub-back-color=#B8101114");
        assert_eq!(said(&d, "sub-pos", "97.500"), "sub-pos=97.500");
    }

    #[test]
    fn the_oldest() {
        let d = aged(35);
        assert_eq!(said(&d, "sub-pos", "97.900"), "sub-pos=97");
        assert_eq!(said(&d, "screenshot-dir", "/a"), "screenshot-directory=/a");
        assert_eq!(said(&d, "scale", "lanczos"), "scale=lanczos cscale=lanczos");
        assert_eq!(said(&d, "video-aspect-override", "no"), "video-aspect-override=-1");
        assert_eq!(said(&d, "video-aspect-override", "1.5"), "video-aspect-override=1.5");
        assert_eq!(d.load("a", "start=1"), ["loadfile", "a", "replace", "start=1"]);
        assert!(!d.defaults().is_empty());
    }
}
