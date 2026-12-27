// SPDX-License-Identifier: MPL-2.0
//! What the user set on the desktop: the double-click time, light or dark.

use std::time::Duration;

/// How long after a click a second one still makes it a double-click, as the user set it. None when the desktop has no
/// such setting or it was never touched: use the app's own.
///
/// Linux: KDE's setting, else GTK's, from their files. Reads a file: ask once, at the start.
pub fn double_click_time() -> Option<Duration> {
    crate::sys::prefs::double_click_time()
}

/// Light or dark.
#[cfg(feature = "desktop")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    /// The desktop is dark.
    Dark,
    /// The desktop is light.
    Light,
    /// It has no preference, or doesn't say.
    Unset,
}

/// The desktop's theme now. Asks the desktop: off the window's thread.
#[cfg(feature = "desktop")]
pub fn theme() -> crate::Result<Theme> {
    crate::sys::theme::theme()
}

/// The theme now and at every change, on a thread of the crate's own, until the result is dropped. Returns at once; with
/// no one to ask, `news` is called once with [`Theme::Unset`].
#[cfg(feature = "desktop")]
pub fn watch_theme(news: impl Fn(Theme) + Send + 'static) -> crate::Result<crate::Watch> {
    crate::sys::theme::watch(Box::new(news))
}
