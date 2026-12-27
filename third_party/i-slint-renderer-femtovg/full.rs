// SPDX-License-Identifier: GPL-3.0-only OR LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0
//! Audiophile Heaven, 2026-12-10: the video memory is full and the screen's buffers do
//! not fit ("Error swapping buffers: out of memory"). Upstream ends the
//! program with that error. Here the program is asked to make room, step by
//! step, and the frame is tried again after each; a frame that still does
//! not fit is lost, and the program goes on.

use crate::opengl::OpenGLInterface;
use std::cell::{Cell, RefCell};

type Failure = Box<dyn std::error::Error + Send + Sync>;
type MakeRoom = Box<dyn FnMut(u32) -> bool>;

thread_local! {
    static MAKE_ROOM: RefCell<Option<MakeRoom>> = const { RefCell::new(None) };
    static LOST: Cell<u32> = const { Cell::new(0) };
    static SWAPS: Cell<u32> = const { Cell::new(0) };
}

/// Called with 0, 1, 2 ... while the screen's buffers do not fit, the GL
/// context current: let go of some video memory. False: there is no more.
pub fn set_make_room(make_room: impl FnMut(u32) -> bool + 'static) {
    MAKE_ROOM.with(|m| *m.borrow_mut() = Some(Box::new(make_room)));
}

/// How many frames were lost so far. A window that lost one may wait for a
/// compositor's answer to a frame that never reached it: commit its surface.
pub fn frames_lost() -> u32 {
    LOST.get()
}

fn out_of_memory(e: &Failure) -> bool {
    let e = e.to_string().to_lowercase();
    e.contains("out of memory") || e.contains("[3003]") // EGL_BAD_ALLOC
}

fn swap(gl: &dyn OpenGLInterface) -> Result<(), Failure> {
    // tests: AH_TEST_SWAPS_FAIL=AFTER:COUNT fails so many swaps
    static FAIL: std::sync::OnceLock<Option<(u32, u32)>> = std::sync::OnceLock::new();
    let fail = FAIL.get_or_init(|| {
        let v = std::env::var("AH_TEST_SWAPS_FAIL").ok()?;
        let (a, b) = v.split_once(':')?;
        Some((a.parse().ok()?, b.parse().ok()?))
    });
    if let Some((after, count)) = fail {
        let n = SWAPS.get();
        SWAPS.set(n + 1);
        if n >= *after && n - *after < *count {
            return Err("Error swapping buffers: out of memory (a test)".into());
        }
    }
    gl.swap_buffers()
}

pub(crate) fn present(gl: &dyn OpenGLInterface) -> Result<(), Failure> {
    let Err(mut e) = swap(gl) else { return Ok(()) };
    if !MAKE_ROOM.with(|m| m.borrow().is_some()) {
        return Err(e);
    }
    for step in 0.. {
        if !out_of_memory(&e) {
            return Err(e);
        }
        let more = MAKE_ROOM.with(|m| m.borrow_mut().as_mut().is_some_and(|m| m(step)));
        match swap(gl) {
            Ok(()) => return Ok(()),
            Err(again) => e = again,
        }
        if !more {
            break;
        }
    }
    LOST.set(LOST.get() + 1);
    // (no swap, no wait for the screen: a refresh's worth instead)
    std::thread::sleep(std::time::Duration::from_millis(16));
    Ok(())
}
