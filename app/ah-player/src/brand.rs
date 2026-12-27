// SPDX-License-Identifier: GPL-3.0-or-later
//! The app's names, in one place ("Audiophile Heaven Video Player"). A
//! rename changes this file and, outside the code:
//! - packaging/linux/<APP_ID>.desktop and <APP_ID>.svg (file names + Name=),
//! - packaging/arch/PKGBUILD (`_slug`, `_appid` at the top),
//! - the README's heading.
//! The UI reads the on-screen name from `Tok.app-name`, set from here.

/// For the .desktop file, the about text and the news feed's user agent
/// (the app's name only: no version, no ID).
pub const NAME: &str = "Audiophile Heaven Video Player";
/// On screen: a name, so Title Case (the website's casing).
pub const NAME_UI: &str = "Audiophile Heaven Video Player";
/// Wayland app id / X11 class; ties the window to the .desktop file.
pub const APP_ID: &str = "com.audiophile_heaven.VideoPlayer";
/// Folders (config, state, cache, share), the socket, the package.
pub const SLUG: &str = "audiophile-heaven-video-player";
/// Folders of earlier names, moved to SLUG on the first start.
pub const OLD_SLUGS: &[&str] = &["audiophile-heaven-player"];
/// The screenshots folder inside Pictures.
pub const SHOTS_DIR: &str = "Audiophile Heaven Video Player";
/// Our motion engine ("Audiophile Heaven Vision Engine", or AHVE; a name, so
/// Title Case).
pub const ENGINE_NAME: &str = "Audiophile Heaven Vision Engine";
/// Its name on a switch, a menu row and the information card.
pub const ENGINE_SHORT: &str = "Vision Engine";
/// Its initials, for the geek hints.
#[allow(dead_code)]
pub const ENGINE_INITIALS: &str = "AHVE";
/// Its earlier name, renamed to SHOTS_DIR when first needed.
pub const OLD_SHOTS_DIRS: &[&str] = &["audiophile heaven video player"];
/// Audiophile Heaven's website: the domain the site's own posts use
/// (About's Website link, the news spot's site label).
pub const WEBSITE: &str = "https://www.audiophile-heaven.com";
