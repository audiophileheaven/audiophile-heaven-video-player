// SPDX-License-Identifier: GPL-3.0-or-later
//! The visualizers and every one of their settings: every setting of the lab
//! is a user setting, its default the lab's.

use std::collections::BTreeMap;

/// When a setting shows: always, or only with one of the two analyses.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum When {
    Always,
    Standard,
    Fine,
}

pub struct Param {
    pub id: &'static str,
    pub label: &'static str,
    pub min: f64,
    pub max: f64,
    pub step: f64,
    pub value: f64,
    /// "%", "s", "dBFS", ... (empty: a plain number)
    pub unit: &'static str,
    pub help: &'static str,
    /// A choice (its names, for `min..=max`); empty: a slider.
    pub options: &'static [&'static str],
    pub when: When,
    /// 0 reads "Off".
    pub off: bool,
    /// The colour choice (drawn as swatches).
    pub colour: bool,
}

const fn slider(id: &'static str, label: &'static str, min: f64, max: f64, step: f64, value: f64, unit: &'static str, help: &'static str) -> Param {
    Param { id, label, min, max, step, value, unit, help, options: &[], when: When::Always, off: false, colour: false }
}
const fn choice(id: &'static str, label: &'static str, min: f64, options: &'static [&'static str], value: f64, help: &'static str) -> Param {
    Param { id, label, min, max: min + options.len() as f64 - 1.0, step: 1.0, value, unit: "", help, options, when: When::Always, off: false, colour: false }
}
const fn only(mut p: Param, when: When) -> Param {
    p.when = when;
    p
}
const fn off(mut p: Param) -> Param {
    p.off = true;
    p
}

/// The colour choice of Spectrum, Bars and Silk.
pub const PALETTE_NAMES: [&str; 5] = ["Gold", "Neon green", "Ice blue", "Violet", "Silver"];
const COLOUR: Param = Param {
    id: "colour",
    label: "Colour",
    min: 0.0,
    max: 4.0,
    step: 1.0,
    value: 0.0,
    unit: "",
    help: "The colour of the light; gold is the original.",
    options: &PALETTE_NAMES,
    when: When::Always,
    off: false,
    colour: true,
};
const ANALYSIS: Param = choice("analysis", "Analysis", 0.0, &["Standard", "Fine"], 0.0, "Fine tells up to 229 pitches apart in place of 55, for twice the analysis work.");

pub struct Kind {
    pub id: &'static str,
    pub title: &'static str,
    /// Its name where room is short (Settings' choice).
    pub short: &'static str,
    /// One line under its name in the panel.
    pub hint: &'static str,
    pub params: &'static [Param],
    /// The two settings the panel's first page shows.
    pub main: [&'static str; 2],
}

pub const BARS: usize = 0;
pub const SPECTRUM: usize = 1;
pub const VU: usize = 2;
pub const SILK: usize = 3;
pub const TURNTABLE: usize = 4;

pub const KINDS: [Kind; 5] = [
    Kind {
        id: "stage-bars",
        title: "Soundstage Bars",
        short: "Bars",
        hint: "Each sound stands where it comes from",
        params: &[
            ANALYSIS,
            slider("across", "Bars across", 9.0, 81.0, 4.0, 81.0, "", "From the left speaker to the right one. Few and thick, or many and fine."),
            only(slider("deep", "Rows", 4.0, 55.0, 1.0, 40.0, "", "How finely the pitches are split, front to back."), When::Standard),
            only(
                slider("deepFine", "Rows", 4.0, 229.0, 1.0, 120.0, "", "Up to every pitch the fine analysis tells apart; below 200 Hz a row is 12 Hz wide, as the analysis hears it."),
                When::Fine,
            ),
            slider("high", "Height", 30.0, 200.0, 10.0, 150.0, "%", "How tall a loud sound stands."),
            off(slider("cap", "Peak caps", 0.0, 3.0, 0.1, 0.0, "s", "How long the plates hang over the bars before they sink. Off at 0.")),
            slider("view", "Camera", 0.0, 100.0, 5.0, 100.0, "%", "From the front row, or from high on the balcony."),
            slider("bend", "Bend of the scale", 0.0, 100.0, 5.0, 100.0, "%", "Spreads the bass out wide, and draws voices and treble in. At 0 all distances are to scale; left and right are right at any setting."),
            COLOUR,
        ],
        main: ["high", "view"],
    },
    Kind {
        id: "stage-spectrum",
        title: "Soundstage Spectrum",
        short: "Spectrum",
        hint: "Every pitch a string, lifted where you hear it",
        params: &[
            ANALYSIS,
            only(slider("lines", "Strings", 24.0, 54.0, 2.0, 44.0, "", "How finely the pitches are split. Few and bold, or many and fine."), When::Standard),
            only(
                slider("linesFine", "Strings", 24.0, 228.0, 4.0, 120.0, "", "Up to every pitch the fine analysis can tell apart; the bass keeps its 19 strings, as wide as the analysis hears them."),
                When::Fine,
            ),
            slider("high", "Height", 30.0, 160.0, 10.0, 130.0, "%", "How high a loud sound lifts its string."),
            slider("bend", "Bend of the scale", 0.0, 100.0, 5.0, 100.0, "%", "Spreads the bass out wide and tall, and draws voices and treble in. At 0 all distances are to scale; left and right are right at any setting."),
            slider("depth", "Depth", 0.0, 100.0, 5.0, 0.0, "%", "Flat like a chart, or going back into the room."),
            slider("release", "Release", 0.1, 2.0, 0.1, 0.2, "s", "How slowly a string sinks back once its sound ends."),
            slider("glow", "Light under the strings", 0.0, 200.0, 10.0, 180.0, "%", "How brightly the hill under a string is lit."),
            COLOUR,
        ],
        main: ["high", "release"],
    },
    Kind {
        id: "vu",
        title: "VU Pair",
        short: "VU Pair",
        hint: "How loud left and right are, on two needles",
        params: &[
            slider("ref", "0 VU reference", -24.0, -6.0, 1.0, -9.0, "dBFS", "The sine level that reads 0 VU. −18 is the broadcast standard; loud masters need −14 to −6."),
            slider("lamp", "Lamp", 20.0, 160.0, 5.0, 125.0, "%", "How bright the dials are lit."),
            slider("breath", "Lamp breathing", 0.0, 100.0, 5.0, 75.0, "%", "How much the lamp follows the level."),
            off(slider("dust", "Dust", 0.0, 200.0, 10.0, 70.0, "%", "Motes in the light, stirred by the bass.")),
            off(slider("sparks", "Sparks", 0.0, 200.0, 10.0, 0.0, "%", "Struck off the filament by the highest true peaks.")),
            slider("glass", "Glass reflection", 0.0, 100.0, 5.0, 85.0, "%", "The window reflected in the dial glass."),
            choice("ppm", "Peak meter type", 1.0, &["Type I", "Type II"], 1.0, "Type I (DIN, quicker fall) or Type II (BBC, slower fall)."),
        ],
        main: ["ref", "lamp"],
    },
    Kind {
        id: "silk",
        title: "Silk",
        short: "Silk",
        hint: "Bass to treble as flowing cloth",
        params: &[
            choice("style", "Style", 0.0, &["Curve", "Fine bars"], 0.0, "One flowing sheet, or sixty fine ribbons."),
            slider("tilt", "Tilt", 3.0, 6.0, 0.5, 4.5, "dB per octave", "How much the treble is lifted. At 3 a balanced noise looks level; 4.5 is livelier."),
            slider("release", "Release", 0.08, 1.0, 0.02, 0.08, "s", "How quickly a note falls back once it ends."),
            slider("span", "Length of the cloth", 1.0, 7.0, 0.5, 7.0, "s", "How much of the past recedes behind the edge."),
            slider("reflect", "Reflection", 0.0, 100.0, 5.0, 15.0, "%", "The mirror under the floor line."),
            off(slider("ghost", "Peak ghost", 0.0, 100.0, 5.0, 0.0, "%", "A faint line that remembers the recent peaks. Off at 0.")),
            COLOUR,
        ],
        main: ["span", "tilt"],
    },
    Kind {
        id: "turntable",
        title: "Turntable",
        short: "Turntable",
        hint: "The song as a record, the needle where you are",
        params: &[
            slider("lamp", "Lamp", 20.0, 180.0, 5.0, 50.0, "%", "How bright the record is lit."),
            slider("breath", "Lamp breathing", 0.0, 100.0, 5.0, 50.0, "%", "How much the lamp follows the loudness."),
            slider("sheen", "Groove shine", 20.0, 200.0, 5.0, 50.0, "%", "How strongly the groove catches the lamp."),
            slider("light", "Light at the needle", 0.0, 300.0, 5.0, 200.0, "%", "What is being heard, glowing in the groove as it leaves the needle."),
            slider("height", "Camera height", 24.0, 76.0, 1.0, 50.0, "°", "From low across the record to almost straight above."),
        ],
        main: ["lamp", "light"],
    },
];

pub fn index_of(id: &str) -> Option<usize> {
    KINDS.iter().position(|k| k.id == id)
}

/// One visualizer's values, every setting present and in its range.
#[derive(Clone, Debug, PartialEq)]
pub struct Values(pub BTreeMap<&'static str, f64>);

impl Values {
    pub fn defaults(k: &Kind) -> Self {
        Values(k.params.iter().map(|p| (p.id, p.value)).collect())
    }
    /// From what was saved (unknown keys dropped, missing ones the default).
    pub fn from_saved(k: &Kind, saved: Option<&BTreeMap<String, f64>>) -> Self {
        let mut v = Self::defaults(k);
        if let Some(s) = saved {
            for p in k.params {
                if let Some(x) = s.get(p.id).copied().filter(|x| x.is_finite()) {
                    v.0.insert(p.id, snap(p, x));
                }
            }
        }
        v
    }
    pub fn get(&self, id: &str) -> f64 {
        self.0.get(id).copied().unwrap_or(0.0)
    }
    pub fn saved(&self) -> BTreeMap<String, f64> {
        self.0.iter().map(|(k, v)| (k.to_string(), *v)).collect()
    }
    /// The fine analysis is chosen.
    pub fn fine(&self) -> bool {
        self.get("analysis") == 1.0
    }
}

/// A value on the setting's steps, in its range.
pub fn snap(p: &Param, x: f64) -> f64 {
    let v = p.min + ((x - p.min) / p.step).round() * p.step;
    // (0.1 steps: keep the decimals clean)
    (v.clamp(p.min, p.max) * 1e6).round() / 1e6
}

/// Whether a setting shows with these values.
pub fn shown(p: &Param, v: &Values) -> bool {
    match p.when {
        When::Always => true,
        When::Standard => !v.fine(),
        When::Fine => v.fine(),
    }
}

/// As the panel writes it: "150 %", "0.2 s", "−9 dBFS", "Off", "Type I".
pub fn format(p: &Param, v: f64) -> String {
    if !p.options.is_empty() {
        return p.options.get((v - p.min).round() as usize).copied().unwrap_or("").to_string();
    }
    if p.off && v <= 0.0 {
        return "Off".into();
    }
    let decimals = if p.step >= 1.0 { 0 } else if p.step < 0.1 { 2 } else { 1 };
    let mut s = format!("{v:.decimals$}");
    if s.starts_with('-') {
        s = s.replacen('-', "−", 1);
    }
    match p.unit {
        "" => s,
        "°" => format!("{s}°"),
        u => format!("{s} {u}"),
    }
}
