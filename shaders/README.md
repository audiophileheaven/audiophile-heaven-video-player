# Shaders shipped with the player

Restore shaders used by the clarity presets, copied unchanged from upstream
(ArtCNN: MIT; FSRCNNX: LGPL-3.0-or-later; licences next to them).
The engine adapts them for mpv's legacy
renderer at run time (crates/ah-video/src/mpv/mod.rs, `adapt_for_legacy_gpu`);
the strength blend shaders are generated (app/ah-player/src/clarity.rs).

| File | Upstream | Commit |
|---|---|---|
| `artcnn/ArtCNN_C4F16_DS.glsl` | github.com/Artoriuz/ArtCNN (GLSL/) | 0837e53 (2026-10-22) |
| `fsrcnnx/FSRCNNX_x2_8-0-4-1.glsl` | github.com/igv/FSRCNN-TensorFlow (releases) | as downloaded 2026-12-02 |
