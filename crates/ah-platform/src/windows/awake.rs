// SPDX-License-Identifier: MPL-2.0
//! A power request: Windows shows it with its reason in `powercfg /requests`, and drops it when the app ends.

use std::sync::mpsc::Sender;

use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Power::{POWER_REQUEST_TYPE, PowerClearRequest, PowerCreateRequest, PowerRequestDisplayRequired, PowerRequestSystemRequired, PowerSetRequest};
use windows::Win32::System::SystemServices::POWER_REQUEST_CONTEXT_VERSION;
use windows::Win32::System::Threading::{POWER_REQUEST_CONTEXT_SIMPLE_STRING, REASON_CONTEXT, REASON_CONTEXT_0};
use windows::core::{Owned, PWSTR};

use super::wide;
use crate::Result;
use crate::awake::{Heard, Keep, News};

struct Request(Owned<HANDLE>, &'static [POWER_REQUEST_TYPE]);
// SAFETY: a handle of the process, not of a thread.
unsafe impl Send for Request {}
unsafe impl Sync for Request {}

impl Drop for Request {
    fn drop(&mut self) {
        for t in self.1 {
            // SAFETY: the handle is open.
            let _ = unsafe { PowerClearRequest(*self.0, *t) };
        }
    }
}

/// (Windows says nothing of a request that stands.)
pub enum Word {}

pub struct Ask(String);

impl Ask {
    pub fn new(app: &str) -> Result<Ask> {
        Ok(Ask(app.into()))
    }

    pub fn heard(&mut self, w: Word) -> Heard {
        match w {}
    }

    pub fn take(&mut self, what: Keep, reason: &str, _news: &Sender<News>) -> Result<Taken> {
        Ok(Taken { by: "Windows", lit: true, all: true, _request: ask(what, &format!("{}: {reason}", self.0))? })
    }
}

/// What is held, let go of when it is dropped.
pub struct Taken {
    pub by: &'static str,
    pub lit: bool,
    pub all: bool,
    _request: Request,
}

fn ask(what: Keep, reason: &str) -> Result<Request> {
    let mut text = wide(reason);
    let context = REASON_CONTEXT {
        Version: POWER_REQUEST_CONTEXT_VERSION,
        Flags: POWER_REQUEST_CONTEXT_SIMPLE_STRING,
        Reason: REASON_CONTEXT_0 { SimpleReasonString: PWSTR(text.as_mut_ptr()) },
    };
    // SAFETY: the text lives until the call has copied it.
    let mut r = Request(unsafe { Owned::new(PowerCreateRequest(&context)?) }, &[]);
    // (a lit screen alone does not keep the computer awake)
    let kinds: &'static [_] = match what {
        Keep::Computer => &[PowerRequestSystemRequired],
        Keep::Screen => &[PowerRequestDisplayRequired, PowerRequestSystemRequired],
    };
    for (i, t) in kinds.iter().enumerate() {
        // SAFETY: the handle is open.
        unsafe { PowerSetRequest(*r.0, *t) }?;
        r.1 = &kinds[..=i];
    }
    Ok(r)
}

#[cfg(test)]
mod tests {
    use crate::awake::{Hold, Keep, Keeper, State, hold, hold_while};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    const LONG: Duration = Duration::from_secs(10);

    fn held(h: &Hold, real: bool) {
        match h.wait(LONG) {
            State::Held(by) => assert_eq!(by, "Windows"),
            State::Refused(why) => assert!(!real && !why.is_empty(), "{why}"),
            s => panic!("{s:?}"),
        }
    }

    #[test]
    fn held_and_let_go() {
        let real = crate::testing::not_under_wine("keeping the computer and its screen awake");
        for what in [Keep::Computer, Keep::Screen] {
            let mut h = hold(what, "ah-platform's tests", "a test of a moment").unwrap();
            held(&h, real);
            h.change(Keep::Computer, "a test of another");
            held(&h, real);
            let t = Instant::now();
            h.let_go(LONG);
            assert!(t.elapsed() < LONG);
        }
    }

    #[test]
    fn a_keeper_told_often() {
        let mut k = Keeper::new("ah-platform's tests", Duration::from_secs(20), || true).unwrap();
        let until = |k: &Keeper, nothing: bool| {
            let end = Instant::now() + LONG;
            while (k.state() == State::Nothing) != nothing {
                assert!(Instant::now() < end, "{:?}", k.state());
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        assert_eq!(k.state(), State::Nothing);
        for _ in 0..50 {
            k.keep(Some((Keep::Screen, "a test of a moment")));
        }
        until(&k, false);
        k.keep(None);
        assert_ne!(k.state(), State::Nothing);
        until(&k, true);
        k.let_go(LONG);
    }

    #[test]
    fn an_app_that_is_stuck() {
        let well = Arc::new(AtomicBool::new(false));
        let w = well.clone();
        let h = hold_while(Keep::Computer, "ah-platform's tests", "a test of a moment", Duration::from_millis(20), move || w.load(Ordering::Relaxed)).unwrap();
        let until = |stuck: bool| {
            let end = Instant::now() + LONG;
            while (h.state() == State::Stuck) != stuck {
                assert!(Instant::now() < end, "{:?}", h.state());
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        until(true);
        well.store(true, Ordering::Relaxed);
        until(false);
    }
}
