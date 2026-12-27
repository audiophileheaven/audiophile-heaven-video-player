// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Analysis settings.

/// Most display bands a frame carries (1/12 octave, 20 Hz to 20 kHz).
pub const MAX_BANDS: usize = 120;
/// Most spectrogram rows a column carries.
pub const MAX_ROWS: usize = 512;
/// The tilt at which pink noise reads flat: 10·log10(2) ≈ 3.01 dB per octave.
///
/// The display bands are constant-Q energies, which already rise 3.01 dB/oct
/// against a constant-bandwidth (FFT bin) display. So this tilt is built in:
/// the bands need no correction for it, and a full-scale sine reads 0 dB in
/// its band at every frequency. Other tilts (4.5 dB/oct, Voxengo SPAN's
/// default) add `(tilt - PINK_TILT)` dB per octave around 1 kHz.
pub const PINK_TILT: f32 = 3.010_3;

/// Display band resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BandRes {
    /// 1/6 octave: 60 bands centred on 1 kHz, 22.1 Hz to 20.2 kHz (the instruments).
    Sixth,
    /// 1/12 octave: 120 bands centred on 1 kHz, 22.1 Hz to 21.4 kHz.
    Twelfth,
}

impl BandRes {
    pub fn count(self) -> usize {
        match self {
            BandRes::Sixth => 60,
            BandRes::Twelfth => 120,
        }
    }
}

/// How the analysis runs. `Config::new` gives the defaults the lab uses.
#[derive(Clone, Debug)]
pub struct Config {
    /// Sample rate of the stream, Hz.
    pub sample_rate: f64,
    /// 1 (mono) or 2 (stereo).
    pub channels: usize,
    pub band_res: BandRes,
    /// Display tilt in dB per octave around 1 kHz (`PINK_TILT` = pink reads flat).
    pub tilt_db_per_oct: f32,
    /// Spectrogram rows, log-spaced from 20 Hz to Nyquist (16..=512).
    pub spec_rows: usize,
    /// One spectrogram column every this many 5 ms hops (2 = 10 ms).
    pub spec_every: usize,
    /// Make the fine stage map too (`Sink::fine`).
    pub fine: bool,
    /// A band takes the shortest FFT window whose resolution (fs / window) fits
    /// into the band this many times. 2.5 keeps 97.5% of a Hann-windowed sine
    /// inside a band centred on it (−0.11 dB).
    pub resolve_bins: f64,
    /// Zero padding factor before the FFT (1 or 2).
    pub zero_pad: usize,
    /// Hops of look-ahead for onset peak picking (6 hops = 30 ms).
    pub onset_lead: usize,
}

impl Config {
    pub fn new(sample_rate: f64, channels: usize) -> Self {
        Config {
            sample_rate,
            channels: channels.clamp(1, 2),
            band_res: BandRes::Sixth,
            tilt_db_per_oct: PINK_TILT,
            spec_rows: MAX_ROWS,
            spec_every: 2,
            fine: false,
            resolve_bins: 2.5,
            zero_pad: 2,
            onset_lead: 6,
        }
    }
}
