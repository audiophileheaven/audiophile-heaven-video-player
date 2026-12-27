// SPDX-License-Identifier: MPL-2.0
//! What the tests share. The rule for all of them: never the desktop of whoever runs them. No session or system bus but
//! one the test started, no program but one it wrote itself, no drive but made-up ones, no window that can be seen.

#![cfg_attr(not(target_os = "linux"), allow(dead_code))]

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

/// A folder of the test's own, gone with it.
pub struct Folder(PathBuf);

impl Folder {
    pub fn new() -> Folder {
        static N: AtomicU32 = AtomicU32::new(0);
        let p = std::env::temp_dir().join(format!("ah-platform-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        std::fs::create_dir_all(&p).unwrap();
        Folder(crate::files::real_path(&p).unwrap())
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// A file with this text, its folders made.
    pub fn file(&self, name: &str, text: &str) -> PathBuf {
        let p = self.0.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }

    /// The names in it, sorted.
    pub fn names(&self) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(&self.0).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        v.sort();
        v
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn again(before: &[&str], test: &str, env: &[(&str, &str)]) -> std::process::Output {
    let exe = std::env::current_exe().unwrap();
    let mut c = match before {
        [] => Command::new(exe),
        [program, args @ ..] => {
            let mut c = Command::new(program);
            c.args(args).arg(exe);
            c
        }
    };
    c.args(["--exact", test, "--nocapture", "--test-threads=1"]).env("AH_ALONE", test).envs(env.iter().copied()).stdin(Stdio::null()).output().unwrap()
}

fn said(o: &std::process::Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// Another process that does nothing for a while: end it.
pub fn sleeper() -> std::process::Child {
    let mut c = Command::new(std::env::current_exe().unwrap());
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut c, 0x0800_0000); // CREATE_NO_WINDOW
    c.args(["--exact", "testing::sleeps", "--nocapture"]).env("AH_ALONE", "testing::sleeps").stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.spawn().unwrap()
}

#[test]
fn sleeps() {
    if is_alone("testing::sleeps") {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

fn is_alone(test: &str) -> bool {
    std::env::var_os("AH_ALONE").is_some_and(|t| t == *test)
}

/// Runs the test again in a process of its own with these variables: true there. False in the first one, once the other
/// has passed (it panics when it hasn't).
#[cfg(unix)]
pub fn alone(test: &str, env: &[(&str, &str)]) -> bool {
    if is_alone(test) {
        return true;
    }
    let o = again(&[], test, env);
    assert!(o.status.success() && said(&o).contains("1 passed"), "{env:?}\n{}", said(&o));
    false
}

/// As [`alone`], where it may mount: its mounts are seen by no one else. False without running it where the system
/// doesn't let a user do that.
#[cfg(target_os = "linux")]
pub fn own_mounts(test: &str, env: &[(&str, &str)]) -> bool {
    if is_alone(test) {
        return true;
    }
    let jail = ["unshare", "--user", "--map-root-user", "--mount", "--propagation", "private"];
    if !Command::new(jail[0]).args(&jail[1..]).arg("true").stderr(Stdio::null()).status().is_ok_and(|s| s.success()) {
        eprintln!("no mount namespace of one's own here: {test} not tested");
        return false;
    }
    let o = again(&jail, test, env);
    assert!(o.status.success() && said(&o).contains("1 passed"), "{}", said(&o));
    if said(&o).contains("not tested") {
        eprintln!("{}", said(&o));
    }
    false
}

/// A folder in memory that ignores case, in a test under [`own_mounts`]; false when the kernel has none.
#[cfg(target_os = "linux")]
pub fn mount_casefold(at: &Path) -> bool {
    let ok = |c: &mut Command| c.stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
    ok(Command::new("mount").args(["-t", "tmpfs", "-o", "casefold", "tmpfs"]).arg(at)) && ok(Command::new("chattr").arg("+F").arg(at))
}

#[cfg(all(target_os = "linux", feature = "desktop"))]
pub use desktop::{Bus, Programs};

#[cfg(all(target_os = "linux", feature = "desktop"))]
mod desktop {
    use super::Folder;
    use std::io::{BufRead, BufReader};
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use zbus::blocking::Connection;

    /// A bus of the test's own, for this thread's calls, gone with it. It knows no services to start: what isn't faked
    /// in the test isn't there.
    pub struct Bus {
        daemon: Child,
        address: String,
        _at: Folder,
    }

    impl Bus {
        pub fn new() -> Bus {
            let at = Folder::new();
            let config = at.file(
                "bus.conf",
                &format!(
                    "<!DOCTYPE busconfig PUBLIC \"-//freedesktop//DTD D-Bus Bus Configuration 1.0//EN\" \"http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd\">
<busconfig><type>session</type><listen>unix:path={}/bus</listen><auth>EXTERNAL</auth>
<policy context=\"default\"><allow send_destination=\"*\" eavesdrop=\"true\"/><allow eavesdrop=\"true\"/><allow own=\"*\"/></policy></busconfig>",
                    at.path().display()
                ),
            );
            let mut c = Command::new("dbus-daemon");
            c.arg(format!("--config-file={}", config.display())).args(["--nofork", "--print-address"]);
            c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::null()).env_clear();
            // SAFETY: one plain system call between fork and exec: the bus ends when this test does.
            unsafe {
                c.pre_exec(|| {
                    libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
                    Ok(())
                });
            }
            let mut daemon = c.spawn().expect("dbus-daemon");
            let mut address = String::new();
            BufReader::new(daemon.stdout.take().unwrap()).read_line(&mut address).unwrap();
            let address = address.trim().to_string();
            assert!(address.starts_with("unix:path="), "no bus: {address}");
            crate::sys::bus::for_tests::set(Some(address.clone()));
            Bus { daemon, address, _at: at }
        }

        /// A connection for a fake service, with these names.
        pub fn service(&self, names: &[&str]) -> Connection {
            let c = zbus::blocking::connection::Builder::address(self.address.as_str()).unwrap().build().unwrap();
            names.iter().for_each(|n| c.request_name(*n).unwrap());
            c
        }
    }

    impl Drop for Bus {
        fn drop(&mut self) {
            crate::sys::bus::for_tests::set(None);
            let _ = self.daemon.kill();
            let _ = self.daemon.wait();
        }
    }

    /// Helper programs of the test's own, for this thread's calls: shell scripts that write down what they were given.
    pub struct Programs(Folder);

    impl Programs {
        pub fn new() -> Programs {
            let f = Folder::new();
            crate::sys::program::for_tests::set(Some(f.path().to_path_buf()));
            Programs(f)
        }

        /// A program that then does this.
        pub fn add(&self, name: &str, then: &str) {
            let log = self.0.path().join("log");
            self.0.file(name, &format!("#!/bin/sh\nprintf '%s' {name} >> '{0}'\nfor a in \"$@\"; do printf '|%s' \"$a\" >> '{0}'; done\necho >> '{0}'\n{then}\n", log.display()));
        }

        /// What was run so far, a line each: the program and its arguments between `|`.
        pub fn log(&self) -> String {
            std::fs::read_to_string(self.0.path().join("log")).unwrap_or_default()
        }
    }

    impl Drop for Programs {
        fn drop(&mut self) {
            crate::sys::program::for_tests::set(None);
        }
    }
}

/// True on real Windows. Under Wine it says what that can't show, and the test goes on without it.
#[cfg(windows)]
pub fn not_under_wine(what: &str) -> bool {
    use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    // SAFETY: a look for a name in a library every process has.
    let wine = unsafe { GetModuleHandleW(windows::core::w!("ntdll.dll")).is_ok_and(|m| GetProcAddress(m, windows::core::s!("wine_get_version")).is_some()) };
    if wine {
        eprintln!("NOT PROVEN UNDER WINE: {what}");
    }
    !wine
}

#[cfg(not(windows))]
pub fn not_under_wine(_what: &str) -> bool {
    true
}
