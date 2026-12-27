// SPDX-License-Identifier: GPL-3.0-or-later
//! Hardware decoding choices for Linux and Windows.
//!
//! The list is ours, not mpv's raw one: "auto" is the recommended choice
//! (mpv's `auto-safe` order: on NVIDIA nvdec, on Intel and AMD vaapi, on
//! Windows d3d11va), then each API on its own. videotoolbox (macOS) and
//! cuda (the older NVIDIA path, replaced by nvdec) are left out. A CPU
//! filter (heavy blocks) needs the frames in system memory: the `-copy`
//! variant is then used automatically (see `mpv_value`).
//!
//! Each choice says whether this machine can use it and why not. Tested by
//! us: NVIDIA desktop (nvdec), software. Intel iGPUs and laptop GPUs are
//! still to be tried; vaapi on AMD is untested by us.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

#[derive(Clone, Debug)]
pub struct Choice {
    /// value kept in settings
    pub id: &'static str,
    pub label: &'static str,
    /// why it is greyed here ("" = usable)
    pub unavailable: String,
}

pub const IDS: [&str; 7] = ["auto", "nvdec", "vaapi", "vulkan", "d3d11va", "dxva2", "no"];

fn nvidia() -> bool {
    Path::new("/proc/driver/nvidia/version").exists()
}

fn render_node() -> bool {
    (128..136).any(|i| Path::new(&format!("/dev/dri/renderD{i}")).exists())
}

/// A VA-API driver installed (any of the usual names, in the usual dirs).
fn va_driver() -> Option<&'static str> {
    let dirs = ["/usr/lib/dri", "/usr/lib64/dri", "/usr/lib/x86_64-linux-gnu/dri"];
    let names = [
        ("iHD_drv_video.so", "intel"),
        ("i965_drv_video.so", "intel (old)"),
        ("radeonsi_drv_video.so", "amd"),
        ("nvidia_drv_video.so", "nvidia via nvidia-vaapi-driver"),
    ];
    for (n, who) in names {
        if dirs.iter().any(|d| Path::new(d).join(n).exists()) {
            return Some(who);
        }
    }
    None
}

fn vulkan_loader() -> bool {
    ["/usr/lib/libvulkan.so.1", "/usr/lib64/libvulkan.so.1", "/usr/lib/x86_64-linux-gnu/libvulkan.so.1"]
        .iter()
        .any(|p| Path::new(p).exists())
}

pub fn choices() -> Vec<Choice> {
    let linux = cfg!(target_os = "linux");
    let windows = cfg!(target_os = "windows");
    let mut out = Vec::new();
    // the last argument is the one-line note for the help text (kept here
    // with its choice, shown in the settings "?" of hardware decoding)
    let mut push = |id, label, unavailable: String, _note: &str| out.push(Choice { id, label, unavailable });
    push(
        "auto",
        "Auto (recommended)",
        String::new(),
        "tries the right one for your gpu in a tested order and falls back to the cpu when a file needs it",
    );
    push(
        "nvdec",
        "NVDEC · NVIDIA",
        if !linux && !windows || nvidia() || windows { String::new() } else { "No NVIDIA driver".into() },
        "nvidia's decoder; the fastest path on geforce cards",
    );
    push(
        "vaapi",
        "VA-API · Intel, AMD",
        if !linux {
            "Linux only".into()
        } else if !render_node() {
            "No GPU render node".into()
        } else if va_driver().is_none() {
            "No VA-API driver".into()
        } else {
            String::new()
        },
        "intel and amd decoders (nvidia through nvidia-vaapi-driver); amd is untested by us",
    );
    push(
        "vulkan",
        "Vulkan Video",
        if !vulkan_loader() { "No Vulkan loader".into() } else { String::new() },
        "newest api; with our opengl renderer the frames are copied back (vulkan-copy)",
    );
    push(
        "d3d11va",
        "D3D11VA · Windows",
        if windows { String::new() } else { "Windows only".into() },
        "the windows decoder for every gpu",
    );
    push(
        "dxva2",
        "DXVA2 · older Windows",
        if windows { String::new() } else { "Windows only".into() },
        "older windows api; only for gpus without d3d11va",
    );
    push("no", "Off (processor)", String::new(), "decodes on the processor: slower, but every file and filter works");
    out
}

/// Whether the CUDA interop is all this start needs. mpv's render API loads
/// every interop it has, so VA-API too, and libva then opens NVIDIA's
/// stand-in for it (nvidia_drv_video.so, itself on top of NVDEC), which
/// brings nothing here: one crash at a start came right after that failed.
/// Only with NVIDIA's own driver, and only while its two decoding libraries
/// are there. (VA-API picked by hand goes through memory there: mpv refuses
/// the stand-in's own frames as emulated.)
#[cfg(target_os = "linux")]
pub fn cuda_alone(gl_vendor: &str) -> bool {
    // (kept open: mpv opens them a moment later)
    let there = |lib: &std::ffi::CStr| !unsafe { libc::dlopen(lib.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL) }.is_null();
    gl_vendor.starts_with("NVIDIA") && there(c"libcuda.so.1") && there(c"libnvcuvid.so.1")
}

#[cfg(not(target_os = "linux"))]
pub fn cuda_alone(_gl_vendor: &str) -> bool {
    false
}

static NO_VAAPI: AtomicBool = AtomicBool::new(false);

/// This run's renderer has no VA-API: "auto" passes it over, and picked by
/// hand it goes through memory.
pub fn leave_vaapi_out() {
    NO_VAAPI.store(true, Ordering::Relaxed);
}

/// A graphics chip of another maker beside NVIDIA's: its VA-API may decode
/// what NVDEC cannot (through memory, so it needs no part in the renderer).
fn other_card() -> bool {
    static OTHER: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
        (128..136).any(|i| std::fs::read_to_string(format!("/sys/class/drm/renderD{i}/device/vendor")).is_ok_and(|v| v.trim() != "0x10de"))
    });
    *OTHER
}

/// mpv's value for a choice; `copy` when a CPU filter needs the frames.
pub fn mpv_value(id: &str, copy: bool) -> String {
    value(id, copy, NO_VAAPI.load(Ordering::Relaxed).then(other_card))
}

/// `alone`: NVIDIA's driver without VA-API, and whether another maker's chip
/// is there too.
fn value(id: &str, copy: bool, alone: Option<bool>) -> String {
    match (id, alone) {
        ("auto" | "", Some(other)) => {
            return format!("{}nvdec-copy,{}vdpau-copy", if copy { "" } else { "nvdec," }, if other { "vaapi-copy," } else { "" });
        }
        ("vaapi", Some(_)) => return "vaapi-copy".into(),
        _ => {}
    }
    let base = match id {
        "auto" | "" => "auto-safe",
        "no" => "no",
        // our renderer is OpenGL: vulkan frames always come back through memory
        "vulkan" => return "vulkan-copy".into(),
        other => other,
    };
    match (base, copy) {
        ("no", _) => "no".into(),
        ("auto-safe", true) => "auto-copy".into(),
        (b, true) => format!("{b}-copy"),
        (b, false) => b.into(),
    }
}

/// Older settings stored mpv's own values; map them to ours.
pub fn normalise(v: &str) -> &'static str {
    match v {
        "auto-safe" | "auto" | "" => "auto",
        "nvdec" | "nvdec-copy" | "cuda" | "cuda-copy" => "nvdec",
        "vaapi" | "vaapi-copy" => "vaapi",
        "vulkan" | "vulkan-copy" => "vulkan",
        "d3d11va" | "d3d11va-copy" => "d3d11va",
        "dxva2" | "dxva2-copy" => "dxva2",
        _ => "no",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoders_as_ever_and_without_vaapi() {
        let said = |no: Option<bool>| ["auto", "nvdec", "vaapi", "vulkan", "no"].map(|id| format!("{} {}", value(id, false, no), value(id, true, no)));
        assert_eq!(said(None), ["auto-safe auto-copy", "nvdec nvdec-copy", "vaapi vaapi-copy", "vulkan-copy vulkan-copy", "no no"]);
        assert_eq!(
            said(Some(false)),
            ["nvdec,nvdec-copy,vdpau-copy nvdec-copy,vdpau-copy", "nvdec nvdec-copy", "vaapi-copy vaapi-copy", "vulkan-copy vulkan-copy", "no no"]
        );
        assert_eq!(said(Some(true))[0], "nvdec,nvdec-copy,vaapi-copy,vdpau-copy nvdec-copy,vaapi-copy,vdpau-copy");
    }

    #[test]
    fn other_cards_keep_every_way() {
        for vendor in ["Intel", "AMD", "Mesa", "nouveau", ""] {
            assert!(!cuda_alone(vendor), "{vendor}");
        }
    }
}
