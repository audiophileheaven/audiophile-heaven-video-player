// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The frame the renderers draw from: about 1.5 KB, one per 5 ms hop, stamped
//! with the sample it describes.

use crate::config::MAX_BANDS;

/// An onset peaks at this frame's sample.
pub const FLAG_ONSET: u32 = 1;
/// A spectrogram column was emitted for this frame's sample.
pub const FLAG_COLUMN: u32 = 2;

/// One analysis frame. `#[repr(C)]` so the WASM lab and the apps read the
/// same bytes; `Frame::layout()` gives the byte offsets.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Frame {
    /// Index of the sample this frame describes (counted from the stream
    /// start, in sample frames). FFT windows are centred on it; the meters
    /// have taken every sample before it.
    pub sample: f64,
    /// Frame number (sample / hop).
    pub index: u32,
    /// `FLAG_ONSET`, `FLAG_COLUMN`.
    pub flags: u32,
    /// Bands in use (60 or 120).
    pub n_bands: u32,
    /// Oversampling factor of the true-peak and scope stream.
    pub oversample: u32,
    /// Band levels in dB re a full-scale sine, tilted (−150 = silence).
    pub bands: [f32; MAX_BANDS],
    /// Band pan, −1 left to +1 right, from the band amplitudes.
    pub pan: [f32; MAX_BANDS],
    /// Coherence per band: the correlation of L and R inside it, +1 one source
    /// (anywhere in the panorama), 0 spread out, −1 out of phase; 120 ms.
    pub coherence: [f32; MAX_BANDS],
    /// VU needle per channel, linear (a sine of peak A reads A/√2).
    pub vu: [f32; 2],
    /// PPM Type I per channel, linear (a steady sine of peak A reads A).
    pub ppm1: [f32; 2],
    /// PPM Type II per channel, linear.
    pub ppm2: [f32; 2],
    /// Highest oversampled |x| in this hop, per channel.
    pub true_peak: [f32; 2],
    /// Highest sample |x| in this hop, per channel.
    pub sample_peak: [f32; 2],
    /// RMS of this hop, per channel.
    pub rms: [f32; 2],
    /// RMS of M = (L+R)/√2, 300 ms.
    pub mid_rms: f32,
    /// RMS of S = (L−R)/√2, 300 ms.
    pub side_rms: f32,
    /// Correlation, +1 mono to −1 out of phase, 300 ms.
    pub correlation: f32,
    /// Width S_rms / M_rms.
    pub width: f32,
    /// Spectral-flux novelty at this frame.
    pub onset: f32,
    /// The adaptive threshold novelty had to beat.
    pub onset_threshold: f32,
}

impl Default for Frame {
    fn default() -> Self {
        Frame {
            sample: 0.0,
            index: 0,
            flags: 0,
            n_bands: 0,
            oversample: 1,
            bands: [-150.0; MAX_BANDS],
            pan: [0.0; MAX_BANDS],
            coherence: [1.0; MAX_BANDS],
            vu: [0.0; 2],
            ppm1: [0.0; 2],
            ppm2: [0.0; 2],
            true_peak: [0.0; 2],
            sample_peak: [0.0; 2],
            rms: [0.0; 2],
            mid_rms: 0.0,
            side_rms: 0.0,
            correlation: 0.0,
            width: 0.0,
            onset: 0.0,
            onset_threshold: 0.0,
        }
    }
}

impl Frame {
    /// Size in bytes (the stride of a frame array).
    pub const BYTES: usize = std::mem::size_of::<Frame>();

    /// Byte offset of every field, for readers in other languages.
    pub fn layout() -> [(&'static str, usize); 21] {
        use std::mem::offset_of;
        [
            ("sample", offset_of!(Frame, sample)),
            ("index", offset_of!(Frame, index)),
            ("flags", offset_of!(Frame, flags)),
            ("n_bands", offset_of!(Frame, n_bands)),
            ("oversample", offset_of!(Frame, oversample)),
            ("bands", offset_of!(Frame, bands)),
            ("pan", offset_of!(Frame, pan)),
            ("coherence", offset_of!(Frame, coherence)),
            ("vu", offset_of!(Frame, vu)),
            ("ppm1", offset_of!(Frame, ppm1)),
            ("ppm2", offset_of!(Frame, ppm2)),
            ("true_peak", offset_of!(Frame, true_peak)),
            ("sample_peak", offset_of!(Frame, sample_peak)),
            ("rms", offset_of!(Frame, rms)),
            ("mid_rms", offset_of!(Frame, mid_rms)),
            ("side_rms", offset_of!(Frame, side_rms)),
            ("correlation", offset_of!(Frame, correlation)),
            ("width", offset_of!(Frame, width)),
            ("onset", offset_of!(Frame, onset)),
            ("onset_threshold", offset_of!(Frame, onset_threshold)),
            ("end", Frame::BYTES),
        ]
    }
}
