// SPDX-License-Identifier: GPL-3.0-or-later
fn main() {
    slint_build::compile("ui/player.slint").expect("slint compile");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|o| o == "windows") {
        windows_resources();
    }
}

/// The program's icon and version (packaging/windows). By the resource
/// compiler that comes with the tools: windres (llvm-mingw, GNU) or, for
/// Microsoft's, rc. AH_RC names another one.
fn windows_resources() {
    let from = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../packaging/windows");
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    println!("cargo:rerun-if-changed={}", from.display());
    println!("cargo:rerun-if-env-changed=AH_RC");
    let numbers = ["MAJOR", "MINOR", "PATCH"].map(|p| var(&format!("CARGO_PKG_VERSION_{p}"))).join(",") + ",0";
    let icon = from.join("ah-player.ico").display().to_string().replace('\\', "/");
    let text = std::fs::read_to_string(from.join("ah-player.rc.in")).expect("ah-player.rc.in");
    let rc = out.join("ah-player.rc");
    std::fs::write(&rc, text.replace("@ICON@", &icon).replace("@NUMBERS@", &numbers).replace("@VERSION@", &var("CARGO_PKG_VERSION"))).unwrap();
    let msvc = var("CARGO_CFG_TARGET_ENV") == "msvc";
    let made = out.join(if msvc { "ah-player.res" } else { "ah-player-rc.o" });
    let tool = std::env::var("AH_RC").unwrap_or_else(|_| if msvc { "rc".into() } else { format!("{}-w64-mingw32-windres", var("CARGO_CFG_TARGET_ARCH")) });
    let mut c = std::process::Command::new(&tool);
    if msvc {
        c.arg("/nologo").arg("/fo").arg(&made).arg(&rc);
    } else {
        c.arg("-i").arg(&rc).args(["-O", "coff", "-o"]).arg(&made);
    }
    match c.status() {
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", made.display()),
        // (the program is the same without them)
        other => println!("cargo:warning=no icon in the program: {tool}: {other:?}"),
    }
}
