// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! heaven-vis: the sound analysis behind the Audiophile Heaven visualizers.
//!
//! One module for every player: the engine runs it on a copy of the decoded
//! PCM (it never touches the sound path), and the lab (a test page in the
//! browser) runs the same code as WASM in an AudioWorklet. It gives, every 5
//! ms, a [`Frame`] stamped with the sample it describes:
//! - 1/6-octave (or 1/12) display bands from three FFT tiers (Hann), calibrated
//!   so a full-scale sine reads 0 dB in its band and pink noise reads flat;
//! - a spectrogram column of up to 512 log-spaced rows (Blackman–Harris);
//! - VU (IEC 60268-17 ballistics), PPM Type I and II, true peak (oversampled);
//! - spectral-flux onsets; stereo correlation, width, mid/side, band pan;
//! - a stage map: how loud it is at every place between the speakers, per pitch;
//! - the oversampled L/R trace for the stereo scope.
//!
//! Frame contract: `frame.rs`.
#![forbid(unsafe_code)]

mod analyzer;
mod config;
mod fine;
mod frame;
mod layout;
mod meters;
mod onset;
mod ring;
pub mod signals;
mod stage;
mod stereo;
mod tier;

pub use analyzer::{Analyzer, Sink, TierSummary};
pub use config::{BandRes, Config, MAX_BANDS, MAX_ROWS, PINK_TILT};
pub use fine::{FINE_DB, FINE_EVERY, FINE_PLACES};
pub use frame::{FLAG_COLUMN, FLAG_ONSET, Frame};
pub use meters::{
    OS_TAPS, Oversampler, PPM1_TAU, PPM2_TAU, Ppm, PpmType, VU_OMEGA, VU_SCALE, VU_ZETA, Vu,
};
pub use stage::{STAGE_BANDS, STAGE_EVERY, STAGE_PLACES, STAGE_SPAN};
pub use stereo::STEREO_TAU;

/// Linear amplitude to dB (floor −150).
pub fn db(x: f32) -> f32 {
    if x <= 0.0 {
        -150.0
    } else {
        (20.0 * x.log10()).max(-150.0)
    }
}
