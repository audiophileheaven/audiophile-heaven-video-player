// SPDX-License-Identifier: GPL-3.0-or-later
//! Another job on the graphics card (a render, a game): the
//! information card names it, so a busy card is never blamed on the Vision
//! Engine.
//!
//! The card's own load figure cannot tell: it is the share of time any
//! work runs, and the player alone at 4K 165 Hz keeps that near 97 %
//! (measured from outside with NVML, nothing else running). So the other
//! jobs' share is measured apart from ours:
//! - NVIDIA: one NVML session (libnvidia-ml, loaded at run time; no build
//!   dependency) and its per-process samples: the SM share of every
//!   process but this one, the desktop and browsers left out;
//! - AMD: the amdgpu driver's `gpu_busy_percent` in sysfs, less our own
//!   share from this process's DRM fdinfo (engine time);
//! - anything else (Intel, Windows for now): unknown, and the information
//!   card says so when it matters.
//!
//! A job in another container or sandbox is not in NVML's lists (its
//! process lives in another PID namespace): the card busy while gigabytes
//! of video memory are held by no process we can list counts as busy
//! elsewhere too.
//!
//! Asked only when it matters: every 5 s while the information card is
//! shown, and once after a late refresh (at most every 30 s, so lateness
//! cannot keep the sampling going). Polling nvidia-smi every 3 s through
//! playback cost late refreshes (0, 0, 0 without against 3, 0, 12 with,
//! 4K at 165 Hz); NVML queries every 3 s with the card open still showed
//! more late refreshes on a busy card (29 against 87 in four runs, not
//! clean), so the queries are fewer.

use std::ffi::{c_int, c_uint, c_ulonglong, c_void};
#[cfg(target_os = "linux")]
use std::ffi::{CString, c_char};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Desktops, compositors and browsers (name prefixes, any case): their
/// share of the card is part of normal use, never "another job" (a
/// compositor's process name varies: "gamescope-wl", "kwin_wayland_wr").
/// What is built on Chromium tells it itself (`draws_a_window`).
const DESKTOP: [&str; 25] = [
    "xorg", "xwayland", "kwin", "gnome-shell", "mutter", "plasmashell", "gamescope", "sway", "hyprland", "weston",
    "labwc", "niri", "cosmic-comp", "wayfire", "river", "kscreenlocker", "xdg-desktop-por", "ksmserver", "kded",
    "firefox", "chrome", "chromium", "steamwebhelper", "thunderbird", "spectacle",
];

/// Part of the desktop (never named, never counted as another job).
fn desktop(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    DESKTOP.iter().any(|d| n.starts_with(d))
}

/// The same by its process: a name of the desktop's, or the graphics process
/// of a program built on Chromium (browsers, chat programs, editors), which
/// draws that program's window whatever the program is called.
fn desktop_process(pid: u32) -> bool {
    desktop(&comm(pid)) || std::fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|c| draws_a_window(&c))
}

fn draws_a_window(cmdline: &[u8]) -> bool {
    // (such a process writes its line anew, with spaces in place of the ends)
    cmdline.split(|b| *b == 0 || *b == b' ').any(|a| a == b"--type=gpu-process")
}

/// A process this player may name: it lives in our PID namespace (so the
/// number NVML gave is that process) and it really holds the NVIDIA
/// device. Anything we cannot check (another user's process) is not named.
fn verified(pid: u32) -> bool {
    if !same_ns(pid) {
        return false;
    }
    let Ok(fds) = std::fs::read_dir(format!("/proc/{pid}/fd")) else { return false };
    fds.flatten().any(|e| std::fs::read_link(e.path()).is_ok_and(|t| t.to_string_lossy().starts_with("/dev/nvidia")))
}

/// The process lives in our PID namespace (its number is that process).
fn same_ns(pid: u32) -> bool {
    let ns = |p: &str| std::fs::read_link(format!("/proc/{p}/ns/pid")).ok();
    matches!((ns("self"), ns(&pid.to_string())), (Some(a), Some(b)) if a == b)
}

/// A sharer is named only from this share of the card up (%).
const NAME_FROM: u32 = 20;

#[derive(Clone, Debug, Default)]
pub struct Load {
    /// The card's own figure (%): the share of time any work ran.
    pub util: u32,
    /// The other jobs' share (%), apart from ours and the desktop's; None
    /// when the driver cannot tell processes apart.
    pub others_util: Option<u32>,
    /// Our own share (%), when known.
    pub own_util: Option<u32>,
    /// Other jobs on the card we could verify and may name: (name, their
    /// share %), the desktop left out.
    pub others: Vec<(String, u32)>,
    /// Video memory held by processes this player cannot see (MiB): a job
    /// in another container or sandbox, which the per-process numbers miss.
    pub unseen_mb: u64,
}

impl Load {
    /// Busy: other work takes a real share of the card.
    pub fn busy(&self) -> bool {
        // a job we cannot see: the card busy and gigabytes held by no
        // process we can list (as from inside a container)
        if self.util >= 60 && self.unseen_mb >= 2048 {
            return true;
        }
        match self.others_util {
            Some(o) => o >= 40,
            // no per-process numbers: only a named other job counts
            None => self.util >= 60 && !self.who().is_empty(),
        }
    }

    /// The share to show next to a named job: the busiest named job's own.
    pub fn named_share(&self) -> u32 {
        self.named().first().map(|x| x.1).unwrap_or(0)
    }

    /// The other jobs' share (%) when known, else the card's own figure.
    pub fn shown(&self) -> u32 {
        self.others_util.unwrap_or(self.util)
    }

    fn named(&self) -> Vec<&(String, u32)> {
        let mut v: Vec<&(String, u32)> = self.others.iter().filter(|(n, s)| *s >= NAME_FROM && !desktop(n)).collect();
        v.sort_by(|a, b| b.1.cmp(&a.1));
        v
    }

    /// The other job by name ("python3", "python3 and 1 more"): only a
    /// verified process taking at least a fifth of the card; "" otherwise.
    pub fn who(&self) -> String {
        let v = self.named();
        match v.len() {
            0 => String::new(),
            1 => v[0].0.clone(),
            n => format!("{} and {} more", v[0].0, n - 1),
        }
    }
}

fn comm(pid: u32) -> String {
    std::fs::read_to_string(format!("/proc/{pid}/comm")).map(|s| s.trim().to_string()).unwrap_or_else(|_| format!("process {pid}"))
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Util {
    gpu: c_uint,
    memory: c_uint,
}

/// nvmlProcessUtilizationSample_t
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ProcUtil {
    pid: c_uint,
    time_stamp: c_ulonglong,
    sm: c_uint,
    mem: c_uint,
    enc: c_uint,
    dec: c_uint,
}

type FnInit = unsafe extern "C" fn() -> c_int;
type FnHandle = unsafe extern "C" fn(c_uint, *mut *mut c_void) -> c_int;
type FnUtil = unsafe extern "C" fn(*mut c_void, *mut Util) -> c_int;
type FnProcUtil = unsafe extern "C" fn(*mut c_void, *mut ProcUtil, *mut c_uint, c_ulonglong) -> c_int;
type FnMem = unsafe extern "C" fn(*mut c_void, *mut Mem) -> c_int;
type FnProcs = unsafe extern "C" fn(*mut c_void, *mut c_uint, *mut ProcInfo) -> c_int;

/// nvmlMemory_t (bytes)
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct Mem {
    total: c_ulonglong,
    free: c_ulonglong,
    used: c_ulonglong,
}

/// nvmlProcessInfo_t (v3)
#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ProcInfo {
    pid: c_uint,
    used_memory: c_ulonglong,
    gpu_instance: c_uint,
    compute_instance: c_uint,
}

/// One NVML session (first GPU).
struct Nvml {
    device: *mut c_void,
    util: FnUtil,
    proc_util: FnProcUtil,
    mem: Option<FnMem>,
    compute: Option<FnProcs>,
    graphics: Option<FnProcs>,
    /// The newest per-process sample seen (NVML's microseconds).
    last_seen: c_ulonglong,
}

#[cfg(target_os = "linux")]
fn open() -> Option<Nvml> {
    unsafe {
        let name = CString::new("libnvidia-ml.so.1").ok()?;
        let lib = libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL);
        if lib.is_null() {
            return None;
        }
        let sym = |s: &str| -> *mut c_void {
            let c = CString::new(s).unwrap();
            libc::dlsym(lib, c.as_ptr() as *const c_char)
        };
        let (i, h, u, p) = (
            sym("nvmlInit_v2"),
            sym("nvmlDeviceGetHandleByIndex_v2"),
            sym("nvmlDeviceGetUtilizationRates"),
            sym("nvmlDeviceGetProcessUtilization"),
        );
        if i.is_null() || h.is_null() || u.is_null() || p.is_null() {
            return None;
        }
        let init: FnInit = std::mem::transmute(i);
        let handle: FnHandle = std::mem::transmute(h);
        if init() != 0 {
            return None;
        }
        let mut device = std::ptr::null_mut();
        if handle(0, &mut device) != 0 {
            return None;
        }
        let opt = |s: &str| {
            let x = sym(s);
            (!x.is_null()).then_some(x)
        };
        Some(Nvml {
            device,
            util: std::mem::transmute::<*mut c_void, FnUtil>(u),
            proc_util: std::mem::transmute::<*mut c_void, FnProcUtil>(p),
            mem: opt("nvmlDeviceGetMemoryInfo").map(|x| std::mem::transmute::<*mut c_void, FnMem>(x)),
            compute: opt("nvmlDeviceGetComputeRunningProcesses_v3").map(|x| std::mem::transmute::<*mut c_void, FnProcs>(x)),
            graphics: opt("nvmlDeviceGetGraphicsRunningProcesses_v3").map(|x| std::mem::transmute::<*mut c_void, FnProcs>(x)),
            last_seen: 0,
        })
    }
}

#[cfg(not(target_os = "linux"))]
fn open() -> Option<Nvml> {
    None
}

impl Nvml {
    fn util(&self) -> Option<u32> {
        let mut u = Util::default();
        (unsafe { (self.util)(self.device, &mut u) } == 0).then_some(u.gpu)
    }

    /// Video memory used on the card but held by no process we can list
    /// (MiB); 0 when unknown.
    fn unseen_mb(&self) -> u64 {
        let (Some(mem), Some(compute), Some(graphics)) = (self.mem, self.compute, self.graphics) else { return 0 };
        let mut m = Mem::default();
        if unsafe { mem(self.device, &mut m) } != 0 {
            return 0;
        }
        let mut listed: Vec<(u32, u64)> = Vec::new();
        for f in [compute, graphics] {
            let mut buf = [ProcInfo::default(); 64];
            let mut n: c_uint = 64;
            if unsafe { f(self.device, &mut n, buf.as_mut_ptr()) } != 0 {
                return 0;
            }
            for p in &buf[..(n as usize).min(64)] {
                // a process both computing and drawing is listed twice;
                // NVML_VALUE_NOT_AVAILABLE (all ones) counts as nothing
                if !listed.iter().any(|x| x.0 == p.pid) && p.used_memory != c_ulonglong::MAX {
                    listed.push((p.pid, p.used_memory));
                }
            }
        }
        let held: u64 = listed.iter().fold(0u64, |a, x| a.saturating_add(x.1));
        m.used.saturating_sub(held) / (1024 * 1024)
    }

    /// Every process's SM share since the last call: (pid, highest
    /// sample). None when the driver does not keep per-process samples.
    fn per_process(&mut self) -> Option<Vec<(u32, u32)>> {
        let mut buf = vec![ProcUtil::default(); 128];
        let mut n: c_uint = buf.len() as c_uint;
        let mut r = unsafe { (self.proc_util)(self.device, buf.as_mut_ptr(), &mut n, self.last_seen) };
        // 7: more samples than the buffer holds (n says how many)
        if r == 7 && (n as usize) > buf.len() {
            buf = vec![ProcUtil::default(); n as usize];
            r = unsafe { (self.proc_util)(self.device, buf.as_mut_ptr(), &mut n, self.last_seen) };
        }
        // 6: no sample newer than the last one (nothing ran)
        if r == 6 {
            return Some(Vec::new());
        }
        if r != 0 {
            return None;
        }
        let mut v: Vec<(u32, u32)> = Vec::new();
        for s in &buf[..(n as usize).min(buf.len())] {
            self.last_seen = self.last_seen.max(s.time_stamp);
            match v.iter_mut().find(|x| x.0 == s.pid) {
                Some(x) => x.1 = x.1.max(s.sm),
                None => v.push((s.pid, s.sm)),
            }
        }
        Some(v)
    }
}

/// Engine time (ns) of this process's DRM clients (fdinfo), for amdgpu
/// and other DRM drivers that report it.
fn own_drm_ns() -> Option<u64> {
    let mut total = 0u64;
    let mut any = false;
    for e in std::fs::read_dir("/proc/self/fdinfo").ok()?.flatten() {
        let Ok(t) = std::fs::read_to_string(e.path()) else { continue };
        if !t.contains("drm-driver:") {
            continue;
        }
        for l in t.lines() {
            if let Some(v) = l.strip_prefix("drm-engine-gfx:").or_else(|| l.strip_prefix("drm-engine-compute:")) {
                if let Some(ns) = v.trim().strip_suffix("ns").and_then(|x| x.trim().parse::<u64>().ok()) {
                    total += ns;
                    any = true;
                }
            }
        }
    }
    any.then_some(total)
}

/// Where the load comes from.
enum Source {
    Nvml(Nvml),
    /// amdgpu's `gpu_busy_percent` of the card with the most video memory,
    /// and our own last engine time (ns, at an instant).
    Sysfs(std::path::PathBuf, Option<(u64, Instant)>),
}

impl Source {
    fn open() -> Option<Self> {
        if let Some(n) = open() {
            return Some(Self::Nvml(n));
        }
        amd_busy_file().map(|p| Self::Sysfs(p, None))
    }

    fn sample(&mut self) -> Option<Load> {
        match self {
            Self::Nvml(n) => {
                let util = n.util()?;
                let me = std::process::id();
                // the process lists only when the card is busy
                let unseen_mb = if util >= 60 { n.unseen_mb() } else { 0 };
                let Some(procs) = n.per_process() else {
                    return Some(Load { util, unseen_mb, ..Default::default() });
                };
                let own = procs.iter().find(|p| p.0 == me).map(|p| p.1);
                // every other process: verified ones by name (the desktop
                // left out), unverified ones count as work but are never
                // named (their number may not be the process /proc shows)
                let mut others = Vec::new();
                let mut others_util = 0u32;
                for &(pid, sm) in procs.iter().filter(|p| p.0 != me && p.1 > 0) {
                    if sm >= NAME_FROM && verified(pid) {
                        let name = comm(pid);
                        if desktop_process(pid) {
                            continue;
                        }
                        others_util += sm;
                        others.push((name, sm));
                    } else if sm >= NAME_FROM {
                        // not ours to check (another user's process): still
                        // the desktop if its number is ours and its name says
                        // so (a root Xorg)
                        if !(same_ns(pid) && desktop_process(pid)) {
                            others_util += sm;
                        }
                    } else {
                        // small shares: the desktop's ordinary drawing,
                        // never "another job" on their own
                        if !desktop_process(pid) {
                            others_util += sm;
                        }
                    }
                }
                let others_util = others_util.min(100);
                Some(Load { util, others_util: Some(others_util), own_util: Some(own.unwrap_or(0)), others, unseen_mb })
            }
            Self::Sysfs(p, last) => {
                let util: u32 = std::fs::read_to_string(&*p).ok()?.trim().parse().ok()?;
                let now = Instant::now();
                let ns = own_drm_ns();
                let own = match (ns, *last) {
                    (Some(a), Some((b, t))) => {
                        let wall = now.duration_since(t).as_nanos().max(1) as f64;
                        Some(((a.saturating_sub(b)) as f64 / wall * 100.0).round().min(100.0) as u32)
                    }
                    _ => None,
                };
                *last = ns.map(|x| (x, now));
                Some(Load { util, others_util: own.map(|o| util.saturating_sub(o)), own_util: own, others: Vec::new(), unseen_mb: 0 })
            }
        }
    }
}

/// `/sys/class/drm/cardN/device/gpu_busy_percent` (amdgpu), the card with
/// the most video memory when there are two (a laptop's APU and its
/// discrete card).
fn amd_busy_file() -> Option<std::path::PathBuf> {
    let mut best: Option<(u64, std::path::PathBuf)> = None;
    for e in std::fs::read_dir("/sys/class/drm").ok()?.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = e.path().join("device");
        let busy = dev.join("gpu_busy_percent");
        if std::fs::read_to_string(&busy).is_err() {
            continue;
        }
        let vram = std::fs::read_to_string(dev.join("mem_info_vram_total")).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(0);
        if best.as_ref().is_none_or(|b| vram > b.0) {
            best = Some((vram, busy));
        }
    }
    best.map(|b| b.1)
}

struct Shared {
    /// The last sample and when it was taken.
    latest: Option<(Load, Instant)>,
    wanted_until: Option<Instant>,
    /// One sample asked for (a late refresh), and when the last such was.
    one_shot: bool,
    last_one_shot: Option<Instant>,
    /// None until first wanted; then whether the load can be read here.
    readable: Option<bool>,
}

/// Samples while wanted: one every this long (each NVML query briefly
/// holds the driver; fewer queries, fewer chances of a late refresh).
const EVERY: Duration = Duration::from_secs(5);
/// A late refresh asks for one sample at most this often (lateness must
/// not keep the sampling going, which could cause more lateness).
const ONE_SHOT_EVERY: Duration = Duration::from_secs(30);
/// A sample is shown for this long.
const SHOWN_FOR: Duration = Duration::from_secs(12);

pub struct GpuLoad {
    shared: Arc<Mutex<Shared>>,
}

impl GpuLoad {
    /// The watcher thread; it opens its source the first time it is wanted.
    pub fn start() -> Option<Self> {
        if std::env::var_os("AH_NO_GPU_LOAD").is_some() || !cfg!(target_os = "linux") {
            return None;
        }
        let shared = Arc::new(Mutex::new(Shared { latest: None, wanted_until: None, one_shot: false, last_one_shot: None, readable: None }));
        let s = shared.clone();
        std::thread::Builder::new()
            .name("gpu-load".into())
            .spawn(move || {
                let mut src: Option<Source> = None;
                let mut tried = false;
                let mut prev: Option<Load> = None;
                let mut last: Option<Instant> = None;
                loop {
                    let (wanted, shot) = match s.lock() {
                        Ok(mut g) => (g.wanted_until.is_some_and(|t| Instant::now() < t), std::mem::take(&mut g.one_shot)),
                        Err(_) => return,
                    };
                    let due = last.is_none_or(|t| t.elapsed() >= EVERY);
                    if !(shot || (wanted && due)) {
                        std::thread::sleep(Duration::from_millis(250));
                        continue;
                    }
                    last = Some(Instant::now());
                    if !tried {
                        tried = true;
                        src = Source::open();
                        if let Ok(mut g) = s.lock() {
                            g.readable = Some(src.is_some());
                        }
                    }
                    let Some(n) = src.as_mut() else { return };
                    if let Some(l) = n.sample() {
                        // the higher of the last two samples (a short job
                        // between two reads still shows)
                        let mut shown = l.clone();
                        if let Some(p) = prev.as_ref() {
                            shown.util = shown.util.max(p.util);
                            if let (Some(a), Some(b)) = (l.others_util, p.others_util) {
                                if b > a {
                                    shown.others_util = Some(b);
                                    shown.others = p.others.clone();
                                }
                            }
                        }
                        prev = Some(l);
                        if let Ok(mut g) = s.lock() {
                            g.latest = Some((shown, Instant::now()));
                        }
                    }
                }
            })
            .ok()?;
        Some(Self { shared })
    }

    /// One sample soon (a refresh came late), at most one every 30 s.
    pub fn want_once(&self) {
        if let Ok(mut g) = self.shared.lock() {
            if g.last_one_shot.is_none_or(|t| t.elapsed() >= ONE_SHOT_EVERY) {
                g.last_one_shot = Some(Instant::now());
                g.one_shot = true;
            }
        }
    }

    /// Keep sampling for this long (the information card is shown).
    pub fn want_for(&self, d: Duration) {
        if let Ok(mut g) = self.shared.lock() {
            let until = Instant::now() + d;
            g.wanted_until = Some(g.wanted_until.map_or(until, |t| t.max(until)));
        }
    }

    /// False once it is known that this machine's load cannot be read
    /// (no NVIDIA library, no amdgpu file); true before the first try.
    pub fn readable(&self) -> bool {
        self.shared.lock().ok().and_then(|g| g.readable).unwrap_or(true)
    }

    /// The last sample, while it is recent.
    pub fn get(&self) -> Option<Load> {
        let g = self.shared.lock().ok()?;
        g.latest.as_ref().filter(|(_, t)| t.elapsed() < SHOWN_FOR).map(|(l, _)| l.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_built_on_chromium_tells_it_itself() {
        // as such programs stand in /proc: one line with spaces, or an end after each word
        assert!(draws_a_window(b"/opt/An App/app --type=gpu-process --enable-crash-reporter=1\0"));
        assert!(draws_a_window(b"/usr/lib/browser/browser\0--type=gpu-process\0--x\0"));
        assert!(!draws_a_window(b"/opt/An App/app --type=renderer\0"));
        assert!(!draws_a_window(b"python3\0train.py\0--type=gpu-process-like\0"));
        assert!(!draws_a_window(b""));
    }

    #[test]
    fn the_desktop_by_name() {
        assert!(desktop("kwin_wayland_wr") && desktop("Xorg") && desktop("firefox-bin"));
        assert!(!desktop("python3") && !desktop("blender") && !desktop(""));
    }
}
