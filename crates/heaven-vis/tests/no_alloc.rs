// SPDX-License-Identifier: MPL-2.0
// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at https://mozilla.org/MPL/2.0/.

//! The per-frame path never allocates: count allocations while pushing.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use heaven_vis::signals::pink;
use heaven_vis::{Analyzer, Config, Frame, Sink};

struct Counting;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(l) }
    }
    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        unsafe { System.dealloc(p, l) }
    }
    unsafe fn realloc(&self, p: *mut u8, l: Layout, n: usize) -> *mut u8 {
        ALLOCS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(p, l, n) }
    }
}

#[global_allocator]
static A: Counting = Counting;

struct Count(usize, usize, usize);
impl Sink for Count {
    fn frame(&mut self, _f: &Frame) {
        self.0 += 1;
    }
    fn column(&mut self, _s: f64, _r: &[f32]) {
        self.1 += 1;
    }
    fn scope(&mut self, _f: f64, _o: usize, lr: &[f32]) {
        self.2 += lr.len();
    }
}

#[test]
fn push_does_not_allocate() {
    let fs = 48_000.0;
    let x = pink(fs, 1 << 18, 0.1, 20.0, 1);
    let y = pink(fs, 1 << 18, 0.1, 20.0, 2);
    let mut an = Analyzer::new(Config::new(fs, 2));
    let mut out_l = vec![0.0f32; 128];
    let mut out_r = vec![0.0f32; 128];
    let mut sink = Count(0, 0, 0);
    // Warm up (first FFT calls, everything reached at least once).
    for i in (0..48_000).step_by(128) {
        an.push_through(
            &x[i..i + 128],
            Some(&y[i..i + 128]),
            &mut out_l,
            &mut out_r,
            &mut sink,
        );
    }
    let before = ALLOCS.load(Ordering::Relaxed);
    for i in (48_000..x.len() - 128).step_by(128) {
        an.push_through(
            &x[i..i + 128],
            Some(&y[i..i + 128]),
            &mut out_l,
            &mut out_r,
            &mut sink,
        );
    }
    // Big chunks too (the engine may push 4096 at a time).
    an.push(&x[..16_384], Some(&y[..16_384]), &mut sink);
    let after = ALLOCS.load(Ordering::Relaxed);
    println!(
        "{} frames, {} columns, {} scope values: {} allocations",
        sink.0,
        sink.1,
        sink.2,
        after - before
    );
    assert_eq!(after - before, 0);
}
