// SPDX-License-Identifier: GPL-3.0-or-later
//! Clarity presets: which restore shader chain runs, and how strongly.
//!
//! The presets:
//! - Original: mpv's own scaler and nothing else;
//! - Clean (default): EWA Lanczos sharp + deband;
//! - Detail: ArtCNN C4F16 DS at 50 % + deband;
//! - Crisp: FSRCNNX x2 8-0-4-1 + deband (similar scores to ArtCNN at 50 %, a
//!   more traditional look).
//!
//! Strength blends the chain's result with the original picture upscaled by
//! a Catmull-Rom cubic: 100 % = the chain alone, 0 % = no restore. It is two
//! small generated shaders around the chain: one saves the plane before the
//! chain, one mixes after it. The choice holds for every file.

use std::path::{Path, PathBuf};

use crate::settings::{ClarityPreset, cache_dir};

/// Find the shader folder: $AH_SHADER_DIR, the installed share folder,
/// or the source's own `shaders/` (development).
pub fn shader_dir() -> Option<PathBuf> {
    if let Some(d) = std::env::var_os("AH_SHADER_DIR").map(PathBuf::from) {
        return Some(d);
    }
    let exe = std::env::current_exe().ok()?;
    // (a build in its own tree uses the tree's, whatever is installed)
    let tree = exe.ancestors().skip(1).map(|d| d.join("shaders"));
    let installed = ah_platform::dirs::installed(crate::brand::SLUG).into_iter().map(|d| d.join("shaders"));
    tree.chain(installed).chain([PathBuf::from("shaders")]).find(|d| d.join("artcnn/ArtCNN_C4F16_DS.glsl").exists())
}

/// The hooked plane a preset works on (for the strength blend).
fn plane(p: ClarityPreset) -> &'static str {
    match p {
        ClarityPreset::LiveAction | ClarityPreset::LiveClassic => "LUMA",
        _ => "MAIN",
    }
}

fn chain_files(p: ClarityPreset, dir: &Path) -> Vec<PathBuf> {
    match p {
        ClarityPreset::Off | ClarityPreset::Natural | ClarityPreset::HeavyBlocks | ClarityPreset::Anime => vec![],
        ClarityPreset::LiveAction => vec![dir.join("artcnn/ArtCNN_C4F16_DS.glsl")],
        ClarityPreset::LiveClassic => vec![dir.join("fsrcnnx/FSRCNNX_x2_8-0-4-1.glsl")],
    }
}

fn write_once(path: &Path, text: &str) -> Option<PathBuf> {
    if !path.exists() {
        std::fs::create_dir_all(path.parent()?).ok()?;
        std::fs::write(path, text).ok()?;
    }
    Some(path.to_path_buf())
}

fn base_shader(plane: &str) -> String {
    format!(
        "// Audiophile Heaven Video Player: keep the {plane} plane before the clarity chain\n\
         //!HOOK {plane}\n//!BIND HOOKED\n//!SAVE AHBASE\n//!DESC ah clarity base ({plane})\n\
         vec4 hook() {{ return HOOKED_texOff(0); }}\n"
    )
}

fn blend_shader(plane: &str, strength: f32) -> String {
    format!(
        "// Audiophile Heaven Video Player: clarity strength {pct:.0} %\n\
         // mix(original upscaled with Catmull-Rom, chain output, strength)\n\
         //!HOOK {plane}\n//!BIND HOOKED\n//!BIND AHBASE\n//!DESC ah clarity strength ({plane})\n\
         vec4 ah_cubic(vec2 pos) {{\n\
         \x20   vec2 p = pos * AHBASE_size - 0.5;\n\
         \x20   vec2 f = fract(p);\n\
         \x20   vec2 i = floor(p);\n\
         \x20   vec2 w0 = f * (-0.5 + f * (1.0 - 0.5 * f));\n\
         \x20   vec2 w1 = 1.0 + f * f * (-2.5 + 1.5 * f);\n\
         \x20   vec2 w2 = f * (0.5 + f * (2.0 - 1.5 * f));\n\
         \x20   vec2 w3 = f * f * (-0.5 + 0.5 * f);\n\
         \x20   vec4 r = vec4(0.0);\n\
         \x20   for (int y = 0; y < 4; y++) {{\n\
         \x20       float wy = y == 0 ? w0.y : y == 1 ? w1.y : y == 2 ? w2.y : w3.y;\n\
         \x20       for (int x = 0; x < 4; x++) {{\n\
         \x20           float wx = x == 0 ? w0.x : x == 1 ? w1.x : x == 2 ? w2.x : w3.x;\n\
         \x20           r += AHBASE_tex((i + vec2(float(x) - 1.0, float(y) - 1.0) + 0.5) * AHBASE_pt) * (wx * wy);\n\
         \x20       }}\n\
         \x20   }}\n\
         \x20   return r;\n\
         }}\n\
         vec4 hook() {{\n\
         \x20   return mix(ah_cubic(HOOKED_pos), HOOKED_texOff(0), {s:.4});\n\
         }}\n",
        pct = strength * 100.0,
        s = strength,
    )
}

/// The shader files for a preset at a strength (0..=1). Empty for natural.
pub fn chain(p: ClarityPreset, strength: f32, dir: Option<&Path>) -> Vec<PathBuf> {
    let Some(dir) = dir else { return vec![] };
    let files = chain_files(p, dir);
    if files.is_empty() {
        return files;
    }
    let s = (strength.clamp(0.0, 1.0) * 100.0).round() / 100.0;
    if s >= 0.995 {
        return files;
    }
    let pl = plane(p);
    let dir_gen = cache_dir().join("clarity");
    let mut out = Vec::new();
    if let Some(b) = write_once(&dir_gen.join(format!("base-{}.glsl", pl.to_lowercase())), &base_shader(pl)) {
        out.push(b);
    }
    out.extend(files);
    if let Some(m) =
        write_once(&dir_gen.join(format!("blend-{}-{:03}.glsl", pl.to_lowercase(), (s * 100.0) as u32)), &blend_shader(pl, s))
    {
        out.push(m);
    }
    out
}

/// Deband for a preset (None when the user switched deband off).
pub fn deband(p: ClarityPreset, enabled: bool) -> Option<ah_video::Deband> {
    match p {
        ClarityPreset::Off => None,
        _ if enabled => Some(ah_video::Deband::STANDARD),
        _ => None,
    }
}

/// The main scaler: mpv's own default for Off, EWA Lanczos sharp otherwise.
pub fn scaler(p: ClarityPreset) -> &'static str {
    if p == ClarityPreset::Off { "lanczos" } else { "ewa_lanczossharp" }
}

/// CPU deblock for a preset.
pub fn deblock(_p: ClarityPreset) -> Option<ah_video::Deblock> {
    // none asks for it now; the engine keeps the capability for a later one
    None
}

/// The names: Original, Clean, Detail, Crisp.
pub fn name(p: ClarityPreset) -> &'static str {
    match p.current() {
        ClarityPreset::Off => "Original",
        ClarityPreset::LiveAction => "Detail",
        ClarityPreset::LiveClassic => "Crisp",
        _ => "Clean",
    }
}

/// One plain line under each name in the Picture panel.
pub fn hint(p: ClarityPreset) -> &'static str {
    match p.current() {
        ClarityPreset::Off => "The picture exactly as the file has it",
        ClarityPreset::LiveAction => "Restores fine detail in real footage",
        ClarityPreset::LiveClassic => "Sharper edges, the classic upscaler look",
        _ => "Sharp scaling, gradients without steps",
    }
}

/// The exact technique, for geeks (the second line in the panel).
pub fn algo(p: ClarityPreset) -> &'static str {
    match p.current() {
        ClarityPreset::Off => "Lanczos, no deband",
        ClarityPreset::LiveAction => "ArtCNN C4F16 DS + deband",
        ClarityPreset::LiveClassic => "FSRCNNX x2 8-0-4-1 + deband",
        _ => "EWA Lanczos sharp + deband",
    }
}

/// The information card's Picture line. `scale` is the picture's
/// on-screen height over its own: the restore shaders run above 1.3×
/// (their //!WHEN), so at 1:1 the line says Detail is idle rather than
/// naming a shader that is not running.
pub fn describe(p: ClarityPreset, strength: f32, deband: bool, scale: f32) -> String {
    let db = if deband && p.current() != ClarityPreset::Off { " + deband" } else { "" };
    match p.current() {
        ClarityPreset::Off => "Original: Lanczos, no deband".into(),
        ClarityPreset::LiveAction | ClarityPreset::LiveClassic if scale > 0.0 && scale <= 1.3 => format!(
            "{}: idle at {:.2}× (it works above 1.3×){db}",
            name(p),
            scale
        ),
        ClarityPreset::LiveAction => format!("Detail: ArtCNN C4F16 DS at {:.0} %{db}", strength * 100.0),
        ClarityPreset::LiveClassic => format!("Crisp: FSRCNNX x2 8-0-4-1 at {:.0} %{db}", strength * 100.0),
        _ => format!("Clean: EWA Lanczos sharp{db}"),
    }
}
