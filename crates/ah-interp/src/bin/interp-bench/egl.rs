// SPDX-License-Identifier: GPL-3.0-or-later
//! A headless OpenGL 4.6 core context: EGL on the device platform (no window
//! system, no surface), falling back to the surfaceless platform. Nothing
//! ever appears on the desktop.

use std::ffi::{CStr, CString, c_void};

type EGLDisplay = *mut c_void;
type EGLConfig = *mut c_void;
type EGLContext = *mut c_void;
type EGLDeviceEXT = *mut c_void;
type EGLint = i32;
type EGLBoolean = u32;
type EGLenum = u32;

const EGL_NONE: EGLint = 0x3038;
const EGL_SURFACE_TYPE: EGLint = 0x3033;
const EGL_PBUFFER_BIT: EGLint = 0x0001;
const EGL_RENDERABLE_TYPE: EGLint = 0x3040;
const EGL_OPENGL_BIT: EGLint = 0x0008;
const EGL_OPENGL_API: EGLenum = 0x30A2;
const EGL_OPENGL_ES_API: EGLenum = 0x30A0;
const EGL_OPENGL_ES3_BIT: EGLint = 0x0040;
const EGL_CONTEXT_MAJOR_VERSION: EGLint = 0x3098;
const EGL_CONTEXT_MINOR_VERSION: EGLint = 0x30FB;
const EGL_CONTEXT_OPENGL_PROFILE_MASK: EGLint = 0x30FD;
const EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT: EGLint = 0x1;
const EGL_PLATFORM_DEVICE_EXT: EGLenum = 0x313F;
const EGL_PLATFORM_SURFACELESS_MESA: EGLenum = 0x31DD;
const EGL_EXTENSIONS: EGLint = 0x3055;
const EGL_VENDOR: EGLint = 0x3053;

#[link(name = "EGL")]
unsafe extern "C" {
    fn eglGetProcAddress(name: *const i8) -> *const c_void;
    fn eglInitialize(dpy: EGLDisplay, major: *mut EGLint, minor: *mut EGLint) -> EGLBoolean;
    fn eglChooseConfig(dpy: EGLDisplay, attribs: *const EGLint, configs: *mut EGLConfig, size: EGLint, n: *mut EGLint) -> EGLBoolean;
    fn eglBindAPI(api: EGLenum) -> EGLBoolean;
    fn eglCreateContext(dpy: EGLDisplay, cfg: EGLConfig, share: EGLContext, attribs: *const EGLint) -> EGLContext;
    fn eglMakeCurrent(dpy: EGLDisplay, draw: *mut c_void, read: *mut c_void, ctx: EGLContext) -> EGLBoolean;
    fn eglQueryString(dpy: EGLDisplay, name: EGLint) -> *const i8;
    fn eglGetError() -> EGLint;
}

type QueryDevices = unsafe extern "C" fn(EGLint, *mut EGLDeviceEXT, *mut EGLint) -> EGLBoolean;
type GetPlatformDisplay = unsafe extern "C" fn(EGLenum, *mut c_void, *const EGLint) -> EGLDisplay;
type QueryDeviceString = unsafe extern "C" fn(EGLDeviceEXT, EGLint) -> *const i8;

pub struct Headless {
    pub gl: glow::Context,
    pub how: String,
}

unsafe fn proc_addr(name: &str) -> *const c_void {
    let c = CString::new(name).unwrap();
    unsafe { eglGetProcAddress(c.as_ptr()) }
}

unsafe fn try_display(platform: EGLenum, native: *mut c_void) -> Option<(EGLDisplay, String)> {
    unsafe {
        let gpd: GetPlatformDisplay = std::mem::transmute(proc_addr("eglGetPlatformDisplayEXT"));
        let dpy = gpd(platform, native, [EGL_NONE].as_ptr());
        if dpy.is_null() {
            return None;
        }
        let (mut ma, mut mi) = (0, 0);
        if eglInitialize(dpy, &mut ma, &mut mi) == 0 {
            return None;
        }
        let vendor = CStr::from_ptr(eglQueryString(dpy, EGL_VENDOR)).to_string_lossy().into_owned();
        Some((dpy, format!("EGL {ma}.{mi} ({vendor})")))
    }
}

/// Create the context and make it current on this thread. `es`: OpenGL ES 3.2
/// (or 3.1) instead of OpenGL 4.6.
pub fn create(es: bool) -> Result<Headless, String> {
    unsafe {
        let mut found: Option<(EGLDisplay, String)> = None;
        // 1. device platform: prefer an NVIDIA device.
        let qd = proc_addr("eglQueryDevicesEXT");
        if !qd.is_null() {
            let qd: QueryDevices = std::mem::transmute(qd);
            let qds = proc_addr("eglQueryDeviceStringEXT");
            let mut devs = [std::ptr::null_mut(); 16];
            let mut n = 0;
            if qd(16, devs.as_mut_ptr(), &mut n) != 0 {
                let mut order: Vec<usize> = (0..n as usize).collect();
                if !qds.is_null() {
                    let qds: QueryDeviceString = std::mem::transmute(qds);
                    let is_nv = |d: EGLDeviceEXT| {
                        let s = qds(d, EGL_EXTENSIONS);
                        !s.is_null() && CStr::from_ptr(s).to_string_lossy().contains("EGL_NV_device_cuda")
                    };
                    order.sort_by_key(|&i| if is_nv(devs[i]) { 0 } else { 1 });
                }
                for i in order {
                    if let Some((d, v)) = try_display(EGL_PLATFORM_DEVICE_EXT, devs[i]) {
                        found = Some((d, format!("{v}, device platform, device {i} of {n}")));
                        break;
                    }
                }
            }
        }
        // 2. surfaceless platform (Mesa drivers)
        if found.is_none() {
            if let Some((d, v)) = try_display(EGL_PLATFORM_SURFACELESS_MESA, std::ptr::null_mut()) {
                found = Some((d, format!("{v}, surfaceless platform")));
            }
        }
        let (dpy, how) = found.ok_or_else(|| format!("no EGL display (error 0x{:x})", eglGetError()))?;
        if eglBindAPI(if es { EGL_OPENGL_ES_API } else { EGL_OPENGL_API }) == 0 {
            return Err("eglBindAPI failed".into());
        }
        let bit = if es { EGL_OPENGL_ES3_BIT } else { EGL_OPENGL_BIT };
        let cfg_attr = [EGL_SURFACE_TYPE, EGL_PBUFFER_BIT, EGL_RENDERABLE_TYPE, bit, EGL_NONE];
        let mut cfg: EGLConfig = std::ptr::null_mut();
        let mut n = 0;
        if eglChooseConfig(dpy, cfg_attr.as_ptr(), &mut cfg, 1, &mut n) == 0 || n < 1 {
            // surfaceless contexts need no surface type at all
            let cfg_attr = [EGL_RENDERABLE_TYPE, bit, EGL_NONE];
            if eglChooseConfig(dpy, cfg_attr.as_ptr(), &mut cfg, 1, &mut n) == 0 || n < 1 {
                return Err("no EGL config".into());
            }
        }
        let mut ctx = std::ptr::null_mut();
        for minor in if es { [2, 1] } else { [6, 5] } {
            let es_attr = [EGL_CONTEXT_MAJOR_VERSION, 3, EGL_CONTEXT_MINOR_VERSION, minor, EGL_NONE];
            let ctx_attr = [
                EGL_CONTEXT_MAJOR_VERSION,
                4,
                EGL_CONTEXT_MINOR_VERSION,
                minor,
                EGL_CONTEXT_OPENGL_PROFILE_MASK,
                EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT,
                EGL_NONE,
            ];
            ctx = eglCreateContext(dpy, cfg, std::ptr::null_mut(), if es { es_attr.as_ptr() } else { ctx_attr.as_ptr() });
            if !ctx.is_null() {
                break;
            }
        }
        if ctx.is_null() {
            return Err(format!("eglCreateContext failed (0x{:x})", eglGetError()));
        }
        if eglMakeCurrent(dpy, std::ptr::null_mut(), std::ptr::null_mut(), ctx) == 0 {
            return Err(format!("eglMakeCurrent (surfaceless) failed (0x{:x})", eglGetError()));
        }
        let gl = glow::Context::from_loader_function(|s| proc_addr(s));
        Ok(Headless { gl, how })
    }
}
