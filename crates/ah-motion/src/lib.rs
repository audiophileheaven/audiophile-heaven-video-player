// SPDX-License-Identifier: GPL-3.0-or-later
//! Motion with weight.
//!
//! Three curves, one state (position + velocity), so a value can change curve
//! mid-flight without a jolt:
//! - **spring**: critically damped. Starts from rest, settles with no
//!   overshoot. Used for anything that follows a target (hover, press,
//!   pointer, seek handle, reveal).
//! - **fall**: constant acceleration from the current velocity. Exits and
//!   leaves accelerate.
//! - **snap**: only for "turned off by the user" (no animation at all).
//!
//! The spring is integrated with its closed-form solution, so it is exact and
//! stable at any frame time (60, 120, 240 Hz or a dropped frame).

/// Spring stiffness presets, as angular frequency in rad/s.
/// Settling time to ~1% is about `6.6 / omega` seconds.
pub mod omega {
    /// Tap responses (press, menus): done in ~0.12 s.
    pub const TAP: f32 = 55.0;
    /// Hover glow / lift: ~0.18 s.
    pub const HOVER: f32 = 36.0;
    /// Summoned panels and the control bar rising: ~0.22 s.
    pub const REVEAL: f32 = 30.0;
    /// Things that follow the pointer (seek preview, split divider).
    pub const FOLLOW: f32 = 40.0;
    /// Finger or button down: the control sinks and lightens, settled in
    /// ~0.10 s (critically damped, no overshoot; the action never waits for
    /// it).
    pub const PRESS: f32 = 66.0;
    /// Release: the control springs back to rest in ~0.25 s, no overshoot.
    pub const RELEASE: f32 = 27.0;
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Mode {
    Spring { omega: f32 },
    Fall { accel: f32 },
    Glide { from: f32, speed: f32, at: f32, time: f32 },
}

/// The website's glide, cubic-bezier(.4, 0, .2, 1): how far it is at this
/// share of its time.
pub fn glide(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    let b = |t: f32, p1: f32, p2: f32| ((1.0 - 3.0 * p2 + 3.0 * p1) * t + 3.0 * p2 - 6.0 * p1) * t * t + 3.0 * p1 * t;
    let (mut lo, mut hi) = (0.0, 1.0);
    for _ in 0..24 {
        let m = (lo + hi) * 0.5;
        if b(m, 0.4, 0.2) < x { lo = m } else { hi = m }
    }
    b((lo + hi) * 0.5, 0.0, 1.0)
}

/// One animated scalar.
#[derive(Clone, Copy, Debug)]
pub struct Motion {
    pub value: f32,
    pub velocity: f32,
    target: f32,
    mode: Mode,
    /// Set when a motion leaves rest: its first step must not include the
    /// time before the event (the frame after an idle stretch can carry
    /// 30+ ms of dt, which would make the first frame jump).
    leaving_rest: bool,
}

/// How long a glide's leftover speed takes to run out.
const RUN_OUT: f32 = 0.06;

/// Longest first step of a motion that leaves rest: one 120 Hz frame.
const FIRST_STEP_MAX: f32 = 1.0 / 120.0;

impl Motion {
    pub fn new(value: f32) -> Self {
        Self { value, velocity: 0.0, target: value, mode: Mode::Spring { omega: omega::HOVER }, leaving_rest: false }
    }

    pub fn target(&self) -> f32 {
        self.target
    }

    /// Follow `target` on a critically damped spring. Keeps the current
    /// velocity, so reversing mid-flight is smooth.
    pub fn spring_to(&mut self, target: f32, omega: f32) {
        self.leaving_rest |= self.is_settled() && target != self.target;
        self.target = target;
        self.mode = Mode::Spring { omega };
    }

    /// Leave toward `target` with constant acceleration chosen so that the
    /// trip takes `seconds`. Keeps the current velocity; a speed still
    /// heading away is turned back within the same time (it used to count
    /// only the distance: a fade that had just begun to rise, told to leave,
    /// climbed far past full and stayed for seconds).
    pub fn fall_to(&mut self, target: f32, seconds: f32) {
        self.leaving_rest |= self.is_settled() && target != self.target;
        let distance = (target - self.value).abs().max(1e-6);
        let dir = (target - self.value).signum();
        let away = (-self.velocity * dir).max(0.0);
        // x(T) = target: distance = -away T + accel T^2 / 2
        let accel = 2.0 * (distance + away * seconds) / (seconds * seconds);
        self.target = target;
        self.mode = Mode::Fall { accel };
    }

    /// Go to `target` on the website's glide, in `seconds`: at rest at both
    /// ends. A speed it already has runs out in the first moments (`RUN_OUT`),
    /// so turning back in the middle has no jolt, and what the pointer left
    /// does not go on brightening.
    pub fn glide_to(&mut self, target: f32, seconds: f32) {
        if target == self.target && matches!(self.mode, Mode::Glide { .. }) && !self.is_settled() {
            return;
        }
        self.leaving_rest |= self.is_settled() && target != self.target;
        self.target = target;
        self.mode = Mode::Glide { from: self.value, speed: self.velocity, at: 0.0, time: seconds.max(0.01) };
    }

    /// Jump with no motion (only when the user switched animation off).
    pub fn snap(&mut self, value: f32) {
        self.value = value;
        self.target = value;
        self.velocity = 0.0;
    }

    /// At rest on its target (within a visual epsilon).
    pub fn is_settled(&self) -> bool {
        // (a glide starts at no speed beside its start: only its time tells)
        if let Mode::Glide { at, time, .. } = self.mode {
            if at < time && self.value != self.target {
                return false;
            }
        }
        // (relative for large values: a list's scroll in the hundreds has
        // f32 steps of 6e-5, and at 165 Hz it stopped short of its target
        // for ever, a redraw every refresh)
        let big = self.target.abs();
        (self.value - self.target).abs() < 1e-4_f32.max(big * 1e-6) && self.velocity.abs() < 1e-3_f32.max(big * 3e-5)
    }

    /// Advance by `dt` seconds. Returns true while still moving.
    pub fn step(&mut self, dt: f32) -> bool {
        if self.is_settled() {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }
        let dt = if std::mem::take(&mut self.leaving_rest) { dt.clamp(0.0, FIRST_STEP_MAX) } else { dt.clamp(0.0, 0.1) };
        match self.mode {
            Mode::Spring { omega } => {
                // x(t) = T + (d + (v0 + w d) t) e^{-w t}
                // v(t) = (v0 - w (v0 + w d) t) e^{-w t}
                let d = self.value - self.target;
                let b = self.velocity + omega * d;
                let e = (-omega * dt).exp();
                self.value = self.target + (d + b * dt) * e;
                self.velocity = (self.velocity - omega * b * dt) * e;
            }
            Mode::Glide { from, speed, at, time } => {
                let at = at + dt;
                if at >= time {
                    self.value = self.target;
                    self.velocity = 0.0;
                    return false;
                }
                let place = |at: f32| {
                    let (out, s) = (time.min(RUN_OUT), at / time);
                    let q = (at / out).min(1.0);
                    from + (self.target - from) * glide(s) + speed * out * q * (1.0 - q) * (1.0 - q)
                };
                let (a, b) = (place(at), place((at + 0.001).min(time)));
                self.velocity = (b - a) / ((at + 0.001).min(time) - at).max(1e-5);
                self.value = a;
                self.mode = Mode::Glide { from, speed, at, time };
            }
            Mode::Fall { accel } => {
                let dir = (self.target - self.value).signum();
                self.velocity += dir * accel * dt;
                let next = self.value + self.velocity * dt;
                // Arrive: clamp at the target (an exit ends when it is gone).
                if (self.target - next) * dir <= 0.0 {
                    self.value = self.target;
                    self.velocity = 0.0;
                } else {
                    self.value = next;
                }
            }
        }
        !self.is_settled()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spring_starts_from_rest_and_never_overshoots() {
        let mut m = Motion::new(0.0);
        m.spring_to(1.0, omega::HOVER);
        let mut prev = 0.0;
        let mut first_step = None;
        for _ in 0..240 {
            m.step(1.0 / 120.0);
            assert!(m.value <= 1.0 + 1e-6, "overshoot: {}", m.value);
            assert!(m.value >= prev - 1e-6, "went backwards");
            if first_step.is_none() {
                first_step = Some(m.value - prev);
            }
            prev = m.value;
        }
        // First 1/120 s moves less than a linear 0.18 s ramp would (1/21.6).
        assert!(first_step.unwrap() < 1.0 / 21.6);
        assert!(m.is_settled());
    }

    #[test]
    fn reversal_keeps_velocity() {
        let mut m = Motion::new(0.0);
        m.spring_to(1.0, omega::HOVER);
        for _ in 0..6 {
            m.step(1.0 / 120.0);
        }
        let v = m.velocity;
        m.spring_to(0.0, omega::HOVER);
        m.step(1.0 / 1000.0);
        // Still moving up right after the reversal: no instant direction flip.
        assert!(m.velocity > 0.0 && (m.velocity - v).abs() < v);
    }

    #[test]
    fn glide_takes_its_time_and_turns_back_without_a_jolt() {
        // the curve itself: slow at both ends, the browsers' numbers
        assert!((glide(0.0)).abs() < 1e-4 && (glide(1.0) - 1.0).abs() < 1e-4);
        assert!((glide(0.25) - 0.235).abs() < 0.01 && (glide(0.5) - 0.775).abs() < 0.01, "{} {}", glide(0.25), glide(0.5));
        let dt = 1.0 / 165.0;
        let mut m = Motion::new(0.0);
        m.glide_to(1.0, 0.3);
        let (mut n, mut prev, mut most) = (0, 0.0, 0.0f32);
        while m.step(dt) {
            n += 1;
            assert!(m.value >= prev - 1e-6 && m.value <= 1.0 + 1e-6);
            most = most.max(m.value - prev);
            prev = m.value;
        }
        assert!((n as f32 * dt - 0.3).abs() < 0.02, "{}", n as f32 * dt);
        assert!(m.is_settled() && m.value == 1.0);
        // back in the middle: no step is larger than a full trip's largest
        m.snap(0.0);
        m.glide_to(1.0, 0.3);
        for _ in 0..20 {
            m.step(dt);
        }
        let mut last = m.value;
        let speed = m.velocity;
        assert!(speed > 1.0);
        m.glide_to(0.0, 0.45);
        m.step(dt);
        assert!(m.value > last, "it still moves on for a moment");
        last = m.value;
        while m.step(dt) {
            assert!((m.value - last).abs() <= most * 1.3);
            last = m.value;
        }
        assert_eq!(m.value, 0.0);
        // turned back early, with any times: hardly further than it was
        for (up, back) in [(0.3, 0.45), (0.05, 0.8), (0.8, 0.05)] {
            for left in 1..20 {
                m.snap(0.0);
                m.glide_to(1.0, up);
                for _ in 0..left {
                    m.step(dt);
                }
                let (was, speed) = (m.value, m.velocity);
                m.glide_to(0.0, back);
                let mut top = was;
                while m.step(dt) {
                    top = top.max(m.value);
                }
                assert!(top - was <= speed * RUN_OUT * 0.15 + 1e-3, "{up}/{back}, left after {left}: {was} -> {top}");
            }
        }
        // asked again on the way, it does not begin anew
        m.snap(0.0);
        m.glide_to(1.0, 0.3);
        for _ in 0..100 {
            m.glide_to(1.0, 0.3);
            m.step(dt);
        }
        assert_eq!(m.value, 1.0);
    }

    #[test]
    fn fall_accelerates_and_lands_in_time() {
        let mut m = Motion::new(1.0);
        m.fall_to(0.0, 0.25);
        let mut t = 0.0;
        let mut last_speed = 0.0;
        while m.step(1.0 / 240.0) {
            t += 1.0 / 240.0;
            assert!(m.velocity.abs() >= last_speed);
            last_speed = m.velocity.abs();
            assert!(t < 0.3);
        }
        assert_eq!(m.value, 0.0);
    }

    #[test]
    fn fall_against_its_own_speed_still_lands_in_time() {
        // a fast flick over the seek bar: the preview starts to rise and
        // the pointer is gone one tick later. The fall's pull came from the
        // distance alone (0.02 here), far too weak for the speed upward, so
        // the value climbed past 2 and stayed shown for seconds.
        let mut m = Motion::new(0.0);
        m.spring_to(1.0, omega::HOVER);
        for _ in 0..2 {
            m.step(1.0 / 240.0);
        }
        assert!(m.velocity > 5.0 && m.value < 0.05, "{} {}", m.value, m.velocity);
        m.fall_to(0.0, 0.18);
        let mut t = 0.0;
        let mut peak: f32 = 0.0;
        while m.step(1.0 / 240.0) {
            t += 1.0 / 240.0;
            peak = peak.max(m.value);
            assert!(t < 0.19, "still at {} after {t} s", m.value);
        }
        assert_eq!(m.value, 0.0);
        // it turns back smoothly (no dead stop): a brief rise while the
        // bar is still up, never past half
        assert!(peak < 0.5, "rose to {peak}");
    }

    #[test]
    fn first_step_after_idle_does_not_jump() {
        // the frame after an idle stretch may come 33 ms after the last one
        let mut late = Motion::new(0.0);
        late.spring_to(1.0, omega::TAP);
        late.step(0.033);
        let mut on_time = Motion::new(0.0);
        on_time.spring_to(1.0, omega::TAP);
        on_time.step(1.0 / 120.0);
        assert!((late.value - on_time.value).abs() < 1e-6);
        assert!(late.value < 0.1, "first frame moved {}", late.value);
    }

    #[test]
    fn frame_rate_independent() {
        let mut a = Motion::new(0.0);
        let mut b = Motion::new(0.0);
        a.spring_to(1.0, omega::REVEAL);
        b.spring_to(1.0, omega::REVEAL);
        // the first step out of rest is one 120 Hz frame for both (by design)
        a.step(1.0 / 120.0);
        b.step(1.0 / 60.0);
        for _ in 0..12 {
            a.step(1.0 / 120.0);
        }
        for _ in 0..6 {
            b.step(1.0 / 60.0);
        }
        assert!((a.value - b.value).abs() < 1e-5);
    }

    #[test]
    fn large_values_come_to_rest() {
        for hz in [60.0f32, 120.0, 165.0, 240.0] {
            for target in [0.5f32, 45.0, 300.0, 700.0, 1234.5, 1999.0] {
                let mut m = Motion::new(0.0);
                m.spring_to(target / 2.0, omega::REVEAL);
                for _ in 0..12 {
                    m.step(1.0 / hz);
                }
                m.spring_to(target, omega::REVEAL);
                let mut n = 0;
                while m.step(1.0 / hz * (0.97 + 0.06 * ((n % 7) as f32 / 7.0))) {
                    n += 1;
                    assert!(n < (hz * 3.0) as i32, "{target} at {hz} Hz still moving after 3 s: {m:?}");
                }
                // at rest: the next refresh has it exactly, and asks no more
                assert!(!m.step(1.0 / hz));
                assert_eq!(m.value, target);
            }
        }
    }
}
