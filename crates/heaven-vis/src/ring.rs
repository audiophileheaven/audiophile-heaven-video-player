// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! Sample history: a power-of-two ring per channel, addressed by absolute
//! sample index. Indexes before the stream start read zeros.

pub(crate) struct Ring {
    data: [Vec<f32>; 2],
    mask: usize,
}

impl Ring {
    pub fn new(min_len: usize) -> Self {
        let len = min_len.next_power_of_two();
        Ring {
            data: [vec![0.0; len], vec![0.0; len]],
            mask: len - 1,
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.mask + 1
    }

    pub fn clear(&mut self) {
        for d in &mut self.data {
            d.fill(0.0);
        }
    }

    #[inline]
    pub fn set(&mut self, ch: usize, idx: u64, v: f32) {
        let m = self.mask;
        self.data[ch][(idx as usize) & m] = v;
    }

    #[inline]
    pub fn get(&self, ch: usize, idx: i64) -> f32 {
        self.data[ch][(idx as u64 as usize) & self.mask]
    }

    /// `dst[..win.len()] = x[start..] * win`, the rest of `dst` zero (padding).
    pub fn windowed(&self, ch: usize, start: i64, win: &[f32], dst: &mut [f32]) {
        let n = win.len();
        let len = self.len();
        let s = (start as u64 as usize) & self.mask;
        let data = &self.data[ch];
        let first = (len - s).min(n);
        for ((d, x), w) in dst[..first]
            .iter_mut()
            .zip(&data[s..s + first])
            .zip(&win[..first])
        {
            *d = x * w;
        }
        for ((d, x), w) in dst[first..n]
            .iter_mut()
            .zip(&data[..n - first])
            .zip(&win[first..])
        {
            *d = x * w;
        }
        for d in &mut dst[n..] {
            *d = 0.0;
        }
    }
}
