// SPDX-License-Identifier: MPL-2.0
use std::path::PathBuf;
use std::time::Duration;

pub fn double_click_time() -> Option<Duration> {
    let mut places: Vec<PathBuf> = super::dirs::settings().into_iter().collect();
    // the system's own defaults, after the user's
    match std::env::var_os("XDG_CONFIG_DIRS").filter(|v| !v.is_empty()) {
        Some(v) => places.extend(std::env::split_paths(&v).filter(|p| p.is_absolute())),
        None => places.push("/etc/xdg".into()),
    }
    let read = |file: &str, group: &str, key: &str| places.iter().find_map(|d| value(&std::fs::read_to_string(d.join(file)).ok()?, group, key)?.parse().ok());
    let ms: u64 = read("kdeglobals", "KDE", "DoubleClickInterval")
        .or_else(|| read("gtk-4.0/settings.ini", "Settings", "gtk-double-click-time"))
        .or_else(|| read("gtk-3.0/settings.ini", "Settings", "gtk-double-click-time"))?;
    // (0 or an hour is a damaged file, not a wish)
    (50..=5000).contains(&ms).then(|| Duration::from_millis(ms))
}

/// A key's value in its `[group]` of an ini file; the last one counts.
fn value<'a>(text: &'a str, group: &str, key: &str) -> Option<&'a str> {
    let mut inside = false;
    let mut found = None;
    for l in text.lines().map(str::trim) {
        if let Some(g) = l.strip_prefix('[') {
            inside = g.strip_suffix(']') == Some(group);
        } else if inside
            && let Some((k, v)) = l.split_once('=')
            && k.trim() == key
        {
            found = Some(v.trim());
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Folder, alone};

    #[test]
    fn the_users_double_click() {
        const ME: &str = "sys::prefs::tests::the_users_double_click";
        let d = Folder::new();
        let at = d.path().to_str().unwrap();
        let env = [("XDG_CONFIG_HOME", at), ("XDG_CONFIG_DIRS", "/none")];
        if std::env::var_os("AH_ALONE").is_some() {
            let want = std::env::var("WANT").unwrap().parse().ok().map(Duration::from_millis);
            assert_eq!(crate::prefs::double_click_time(), want);
            return;
        }
        let check = |want: &str| {
            alone(ME, &[env[0], env[1], ("WANT", want)]);
        };
        check("none");
        d.file("gtk-3.0/settings.ini", "[Settings]\ngtk-double-click-time = 350\n");
        check("350");
        // KDE's comes first, from its own group only
        d.file("kdeglobals", "[Other]\nDoubleClickInterval=1\n[KDE]\nDoubleClickInterval=520\n[KDE][x]\nDoubleClickInterval=2\n");
        check("520");
        d.file("kdeglobals", "[KDE]\nDoubleClickInterval=0\n");
        check("none");
    }
}
