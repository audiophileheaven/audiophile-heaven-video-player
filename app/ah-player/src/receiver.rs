// SPDX-License-Identifier: GPL-3.0-or-later
//! Dolby and DTS to a receiver as they are in the file. Off until chosen.
//! The sound is then not decoded here, so nothing can be done to it: its
//! level is the receiver's, and while it is muted or the speed is changed,
//! it is decoded as ever. An output that does not take it (no receiver,
//! another device) gets the decoded sound, and the user is told once.
//!
//! mpv falls back by itself on paper; in 0.42 it can stop there for good
//! (its sound chain waits for a format that never comes), so the player looks
//! for itself and switches it off.

use std::time::Instant;

use ah_video::{TrackKind, VideoEngine};
use serde::{Deserialize, Serialize};

use crate::app::App;
use crate::trace::trace;
use crate::PlayerWindow;

/// How the receiver is connected, which says what can be sent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Receiver {
    #[default]
    None,
    /// S/PDIF: Dolby Digital and DTS
    Optical,
    /// through a TV (ARC): Dolby Digital Plus as well
    Tv,
    /// straight to it: TrueHD and DTS-HD as well
    Hdmi,
}

pub const RECEIVERS: [Receiver; 4] = [Receiver::None, Receiver::Optical, Receiver::Tv, Receiver::Hdmi];

impl Receiver {
    /// mpv's audio-spdif.
    fn takes(self) -> &'static str {
        match self {
            Receiver::None => "",
            Receiver::Optical => "ac3,dts",
            Receiver::Tv => "ac3,eac3,dts",
            Receiver::Hdmi => "ac3,eac3,dts-hd,truehd",
        }
    }

    /// Whether a track in this codec goes there untouched.
    #[cfg(test)]
    fn wants(self, codec: &str) -> bool {
        kind(codec).is_some_and(|k| self.takes().split(',').any(|c| kind(c) == Some(k)))
    }
}

/// An output has this long to open: time in which the window ran, so that a
/// busy computer, or a film slow to open, does not count against it.
const PATIENCE: f64 = 2.5;
const TICK: f64 = 0.05;

#[derive(Default)]
pub struct Sending {
    /// what mpv was told
    told: String,
    /// kinds of sound the output did not take, and how often: twice, and it
    /// is not asked again before something changes; once may be bad luck
    refused: Vec<(&'static str, u32)>,
    /// refused in this very file
    here: Option<&'static str>,
    /// how long the output has been awaited, and since the last tick
    waited: f64,
    tick: Option<Instant>,
    /// since when nothing goes to the receiver any more
    silent: Option<Instant>,
}

/// From one Dolby or DTS film to the next the output is closed for a moment:
/// the bar goes on saying "Receiver" so long, unless another sound comes.
const BETWEEN_FILMS: std::time::Duration = std::time::Duration::from_millis(2000);

impl Sending {
    pub fn another_file(&mut self) {
        (self.here, self.waited, self.tick) = (None, 0.0, None);
    }

    fn sent(&self, r: Receiver) -> String {
        let no = |c: &str| self.here == Some(c) || self.refused.iter().any(|x| x.0 == c && x.1 >= 2);
        let kinds: Vec<&str> = r.takes().split(',').filter(|c| !c.is_empty() && !no(kind(c).unwrap_or(""))).collect();
        kinds.join(",")
    }

    fn refuse(&mut self, k: &'static str) {
        self.here = Some(k);
        match self.refused.iter_mut().find(|x| x.0 == k) {
            Some(x) => x.1 += 1,
            None => self.refused.push((k, 1)),
        }
    }
}

/// One name for a kind of sound: a track's codec, or mpv's word for it.
fn kind(codec: &str) -> Option<&'static str> {
    Some(match codec {
        "ac3" => "ac3",
        "eac3" => "eac3",
        "truehd" => "truehd",
        "dts" | "dca" | "dts-hd" => "dts",
        _ => return None,
    })
}

/// The receiver's name for a format mpv sends ("spdif-eac3").
fn name_of(format: &str) -> &'static str {
    match format.trim_start_matches("spdif-") {
        "ac3" => "Dolby Digital",
        "eac3" => "Dolby Digital Plus",
        "truehd" => "Dolby TrueHD",
        "dtshd" | "dts-hd" => "DTS-HD",
        "dts" => "DTS",
        _ => "Sound",
    }
}

impl App {
    /// What goes to the receiver undecoded right now ("Dolby Digital").
    pub fn to_receiver(&self) -> Option<&'static str> {
        let f = &self.engine.state().audio.out_format;
        f.starts_with("spdif").then(|| name_of(f))
    }

    /// The level is not the player's: bit-perfect, or a receiver has it.
    pub fn level_elsewhere(&self) -> bool {
        self.settings.bit_perfect || self.to_receiver().is_some()
    }

    /// What a volume key says then.
    pub fn level_words(&self) -> &'static str {
        if self.to_receiver().is_some() { "The sound goes to the receiver as it is: set the level there" } else { "Bit-perfect: set the level on your DAC" }
    }

    /// Another receiver or output chosen: a refusal no longer counts.
    pub fn receiver_changed(&mut self) {
        self.sending.refused.clear();
        self.sending.another_file();
    }

    /// Every housekeeping tick.
    pub fn receiver_tick(&mut self, ui: &PlayerWindow) {
        let st = self.engine.state();
        let plain = !st.muted && (st.speed - 1.0).abs() < 1e-3;
        let r = self.settings.receiver;
        let want = if plain { self.sending.sent(r) } else { String::new() };
        if want != self.sending.told {
            trace(&format!("receiver: \"{want}\" (before: \"{}\")", self.sending.told));
            self.engine.set_passthrough(&want);
            self.sending.told = want;
            self.sending.waited = 0.0;
        }
        // is it open? (only for a sound that goes there, while it plays)
        let since = self.sending.tick.replace(Instant::now()).map_or(0.0, |t| t.elapsed().as_secs_f64());
        let st = self.engine.state();
        let goes = !self.sending.told.is_empty() && !st.paused && st.duration > 0.0 && !self.engine.changing() && self.engine.tracks_known();
        let sound = goes.then(|| self.engine.tracks().into_iter().find(|t| t.kind == TrackKind::Audio && t.selected)).flatten();
        let sound = sound.and_then(|t| kind(&t.codec)).filter(|k| self.sending.told.split(',').any(|c| kind(c) == Some(k)));
        match sound {
            Some(k) if st.audio.out_format.is_empty() => {
                self.sending.waited += since.min(TICK);
                if self.sending.waited > PATIENCE {
                    trace(&format!("receiver: the output did not open for {k}"));
                    self.sending.refuse(k);
                    self.sending.waited = 0.0;
                    self.show_toast(ui, format!("This output does not take {} as it is · decoded in the player", name_of(k)));
                }
            }
            _ => self.sending.waited = 0.0,
        }
        let elsewhere = self.level_elsewhere();
        if elsewhere {
            self.sending.silent = None;
        }
        if ui.get_volume_locked() != elsewhere {
            let closed = !self.sending.told.is_empty() && self.engine.state().audio.out_format.is_empty();
            if !elsewhere && closed && self.sending.silent.get_or_insert_with(Instant::now).elapsed() < BETWEEN_FILMS {
                return;
            }
            self.sending.silent = None;
            ui.set_volume_locked(elsewhere);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_goes_where() {
        let takes = |r: Receiver| ["ac3", "eac3", "dts", "dca", "truehd", "aac", "flac"].map(|c| r.wants(c));
        assert_eq!(takes(Receiver::None), [false; 7]);
        assert_eq!(takes(Receiver::Optical), [true, false, true, true, false, false, false]);
        assert_eq!(takes(Receiver::Tv), [true, true, true, true, false, false, false]);
        assert_eq!(takes(Receiver::Hdmi), [true, true, true, true, true, false, false]);
        assert_eq!(name_of("spdif-eac3"), "Dolby Digital Plus");
    }

    #[test]
    fn a_refusal_counts_for_its_kind_alone() {
        let mut s = Sending::default();
        let sent = |s: &Sending| s.sent(Receiver::Hdmi);
        assert_eq!(sent(&s), "ac3,eac3,dts-hd,truehd");
        s.refuse("truehd");
        assert_eq!(sent(&s), "ac3,eac3,dts-hd");
        // the next film: once may have been bad luck
        s.another_file();
        assert_eq!(sent(&s), "ac3,eac3,dts-hd,truehd");
        s.refuse("truehd");
        s.another_file();
        assert_eq!(sent(&s), "ac3,eac3,dts-hd");
        s.refuse("dts");
        assert_eq!(sent(&s), "ac3,eac3");
    }
}
