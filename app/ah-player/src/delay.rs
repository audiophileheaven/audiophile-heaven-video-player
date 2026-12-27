// SPDX-License-Identifier: GPL-3.0-or-later
//! Sound and subtitle delay. The sound's delay belongs to the output (a
//! Bluetooth headset is late by its own amount), so it is remembered for
//! each output; the subtitles' belongs to the subtitle file, so it is
//! remembered for each video. The Sound and Subtitles panels have a Delay
//! row each; keys: Z / X subtitles earlier / later, Ctrl+− / Ctrl+= the
//! sound (Shift: 10 ms).

use ah_video::VideoEngine;

use crate::app::App;
use crate::trace::trace;
use crate::PlayerWindow;

/// One step of the panels' − and +, and of the keys (with Shift: 10 ms).
pub const STEP_MS: f64 = 50.0;
const AUDIO_MAX_MS: f64 = 2000.0;
const SUB_MAX_MS: f64 = 60_000.0;

/// "+150 ms", "−1.25 s", "0 ms"
pub fn fmt_ms(ms: f64) -> String {
    let sign = if ms > 0.5 { "+" } else if ms < -0.5 { "−" } else { "" };
    let a = ms.abs();
    if a >= 1000.0 {
        let s = format!("{:.2}", a / 1000.0);
        let s = s.trim_end_matches('0').trim_end_matches('.');
        format!("{sign}{s} s")
    } else {
        format!("{sign}{a:.0} ms")
    }
}

/// "150 ms earlier", "1.25 s later" (no sign; for sentences)
fn words(ms: f64) -> String {
    let a = fmt_ms(ms.abs());
    format!("{} {}", a.trim_start_matches('+'), if ms < 0.0 { "earlier" } else { "later" })
}

impl App {
    /// The output the sound goes to, as its delay is remembered: a chosen
    /// output by its own id; "System default" by the output the desktop's
    /// default is now (a Bluetooth headset that became the default keeps its
    /// own delay, apart from the speakers), when it is known and listed;
    /// else "auto".
    pub fn output_key(&self) -> String {
        let id = self.engine.audio_device();
        if id != "auto" {
            return id;
        }
        let sink = self.default_output.lock().ok().and_then(|s| s.1.clone()).unwrap_or_default();
        if sink.is_empty() {
            return id;
        }
        let listed = self.engine.audio_devices();
        ["pipewire", "pulse"]
            .iter()
            .map(|ao| format!("{ao}/{sink}"))
            .find(|k| listed.iter().any(|(i, _)| i == k))
            .unwrap_or(id)
    }

    /// Ask the desktop for its default output, off the window's thread (its
    /// answer is read by `output_key`; Linux: pactl, else wpctl).
    pub fn ask_default_output(&mut self) {
        self.default_asked_at = Some(std::time::Instant::now());
        #[cfg(target_os = "linux")]
        {
            // (numbered: an older answer landing last never wins)
            self.default_asked += 1;
            let seq = self.default_asked;
            let slot = self.default_output.clone();
            let _ = std::thread::Builder::new().name("ah-default-output".into()).spawn(move || {
                let name = default_sink().unwrap_or_default();
                if let Ok(mut s) = slot.lock() {
                    if seq > s.0 {
                        *s = (seq, Some(name));
                    }
                }
            });
        }
    }

    /// Every housekeeping tick (looked at twice a second): a changed output
    /// list (a headset came or went, the desktop's default may have moved)
    /// asks for the default again; when the output the sound goes to is
    /// another one, its own delay goes to mpv.
    pub fn delay_tick(&mut self) {
        if self.delay_checked.is_some_and(|t| t.elapsed() < std::time::Duration::from_millis(500)) {
            return;
        }
        self.delay_checked = Some(std::time::Instant::now());
        // the desktop's default: asked when the output list changes (and
        // again 1.5 s later: a headset is listed before the desktop makes it
        // the default), and every 3 s while the sound goes to it (the
        // default switched between outputs already listed)
        let list = format!("{:?}", self.engine.audio_devices());
        let every = std::time::Duration::from_secs(3);
        if list != self.outputs_seen {
            self.outputs_seen = list;
            self.ask_default_output();
            self.default_asked_at = std::time::Instant::now().checked_sub(std::time::Duration::from_millis(1500));
        } else if self.current.is_some() && self.engine.audio_device() == "auto" && self.default_asked_at.is_none_or(|t| t.elapsed() >= every) {
            self.ask_default_output();
        }
        if self.current.is_some() && self.output_key() != self.delay_key_applied {
            self.apply_delays();
        }
    }

    pub fn audio_delay_ms(&self) -> f64 {
        self.settings.audio_delays.get(&self.output_key()).copied().unwrap_or(0.0)
    }

    pub fn sub_delay_ms(&self) -> f64 {
        let Some(p) = self.current.as_ref() else { return 0.0 };
        self.store.get(&p.to_string_lossy()).map(|m| m.sub_delay).unwrap_or(0.0)
    }

    /// At a load and at a change of output: the remembered delays to mpv.
    pub fn apply_delays(&mut self) {
        self.delay_key_applied = self.output_key();
        // (a load: whether a text subtitle shows is looked up again)
        self.sub_checked = None;
        let (a, s) = (self.audio_delay_ms(), self.sub_delay_ms());
        self.engine.set_audio_delay(a / 1000.0);
        self.engine.set_sub_delay(s / 1000.0);
        if a != 0.0 || s != 0.0 {
            trace(&format!("delays: sound {} on {}, subtitles {}", fmt_ms(a), self.output_key(), fmt_ms(s)));
        }
    }

    /// The sound earlier (−) or later (+) by `step` ms; None: back to 0.
    pub fn nudge_audio_delay(&mut self, ui: &PlayerWindow, step: Option<f64>) {
        let key = self.output_key();
        let v = match step {
            Some(d) => ((self.audio_delay_ms() + d) / 5.0).round() * 5.0,
            None => 0.0,
        }
        .clamp(-AUDIO_MAX_MS, AUDIO_MAX_MS);
        if v == 0.0 {
            self.settings.audio_delays.remove(&key);
        } else {
            self.settings.audio_delays.insert(key.clone(), v);
        }
        self.save_settings();
        self.engine.set_audio_delay(v / 1000.0);
        trace(&format!("sound delay {} on {key}", fmt_ms(v)));
        let out = self.output_label();
        self.show_toast(ui, if v == 0.0 { format!("Sound in sync · {out}") } else { format!("Sound {} · {out}", words(v)) });
        self.refresh_sound_panels(ui);
    }

    /// The subtitles earlier (−) or later (+) by `step` ms; None: back to 0.
    pub fn nudge_sub_delay(&mut self, ui: &PlayerWindow, step: Option<f64>) {
        let Some(p) = self.current.clone() else { return };
        let v = match step {
            Some(d) => ((self.sub_delay_ms() + d) / 5.0).round() * 5.0,
            None => 0.0,
        }
        .clamp(-SUB_MAX_MS, SUB_MAX_MS);
        self.store.update(&p.to_string_lossy(), |m| m.sub_delay = v);
        self.redraw_paused_subs();
        self.engine.set_sub_delay(v / 1000.0);
        trace(&format!("subtitle delay {}", fmt_ms(v)));
        self.show_toast(ui, if v == 0.0 { "Subtitles on their own timing".into() } else { format!("Subtitles {}", words(v)) });
        self.refresh_sound_panels(ui);
    }

    /// The Delay rows' hints.
    pub fn audio_delay_hint(&self) -> String {
        let v = self.audio_delay_ms();
        if v == 0.0 { "For Bluetooth headphones; remembered for this output".into() } else { format!("Sound {} on this output", words(v)) }
    }

    pub fn sub_delay_hint(&self) -> String {
        let v = self.sub_delay_ms();
        if v == 0.0 { "When the words come early or late; for this video".into() } else { format!("Subtitles {} in this video", words(v)) }
    }
}

/// The desktop's default output's name (PipeWire's node.name), as mpv
/// lists it after "pipewire/" or "pulse/".
#[cfg(target_os = "linux")]
fn default_sink() -> Option<String> {
    let run = |cmd: &str, args: &[&str]| {
        std::process::Command::new(cmd)
            .args(args)
            .env_remove("FONTCONFIG_FILE")
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
    };
    if let Some(s) = run("pactl", &["get-default-sink"]).map(|s| s.trim().to_string()).filter(|s| !s.is_empty()) {
        return Some(s);
    }
    run("wpctl", &["inspect", "@DEFAULT_AUDIO_SINK@"]).and_then(|t| wpctl_node_name(&t))
}

/// node.name from `wpctl inspect`'s lines (`  * node.name = "bluez_output…"`).
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn wpctl_node_name(t: &str) -> Option<String> {
    t.lines().find_map(|l| {
        let l = l.trim().trim_start_matches('*').trim();
        l.strip_prefix("node.name = ").map(|v| v.trim().trim_matches('"').to_string()).filter(|v| !v.is_empty())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wpctl_names() {
        let t = "id 64, type PipeWire:Interface:Node\n    alsa.card = \"1\"\n  * node.description = \"WH-1000XM4\"\n  * node.name = \"bluez_output.88_C9_E8_00_00_00.1\"\n    node.nick = \"x\"\n";
        assert_eq!(wpctl_node_name(t).as_deref(), Some("bluez_output.88_C9_E8_00_00_00.1"));
        assert_eq!(wpctl_node_name("nothing here"), None);
    }

    #[test]
    fn formats() {
        assert_eq!(fmt_ms(0.0), "0 ms");
        assert_eq!(fmt_ms(150.0), "+150 ms");
        assert_eq!(fmt_ms(-150.0), "−150 ms");
        assert_eq!(fmt_ms(-1250.0), "−1.25 s");
        assert_eq!(fmt_ms(2000.0), "+2 s");
        assert_eq!(words(-150.0), "150 ms earlier");
    }
}
