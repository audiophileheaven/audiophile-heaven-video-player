// SPDX-License-Identifier: MPL-2.0
use std::time::Duration;

use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;

pub fn double_click_time() -> Option<Duration> {
    // SAFETY: a plain question.
    let ms = unsafe { GetDoubleClickTime() };
    (ms > 0).then(|| Duration::from_millis(ms.into()))
}

#[cfg(test)]
mod tests {
    #[test]
    fn windows_always_has_one() {
        let t = crate::prefs::double_click_time().unwrap().as_millis();
        assert!((100..=5000).contains(&t), "{t}");
    }
}
