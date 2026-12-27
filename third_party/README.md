# Third-party code we build from source with a change

## i-slint-renderer-femtovg 1.19.1 (Slint's femtovg renderer)

- **Source:** the crates.io package `i-slint-renderer-femtovg` 1.19.1, unchanged
  except for the three changes below (Slint git `5d235f5fbf237c74d18c1c6af4dd1821fe46acd0`,
  `internal/renderers/femtovg`). Licence as upstream: `GPL-3.0-only OR
  LicenseRef-Slint-Royalty-free-2.0 OR LicenseRef-Slint-Software-3.0` (texts in
  `LICENSES/`); we take it under the same option as the rest of Slint.
- **Used through:** `[patch.crates-io]` in the workspace `Cargo.toml`.
- **The change (`lib.rs`, in `internal_render_transformed`), 2026-12-09:** femtovg's
  device-pixel ratio is `1.0` instead of `window.scale_factor().ceil()`.
  Slint's item renderer already multiplies every coordinate by the scale
  factor, so femtovg draws in device pixels and its anti-aliasing fringe is
  `1 / ratio` of them. Upstream's rounded-up ratio makes that half a device
  pixel at any scale in (1, 2] and a third in (2, 3]: about half of every
  curved edge's pixels then come out fully on or off. On a 4K screen at KDE's
  125 % the round Play button and the icons were jagged while every headless
  render at scale 1 was smooth.
  femtovg 0.28 renders glyph runs (all Slint text) by 8x supersampling with the
  fringe off, so text does not depend on the ratio. Tried: the Play button's
  edge at scales 1 to 2.25.
- **The second change (`itemrenderer.rs`: `layer_shift`, and its three uses), 2026-12-10:** a fading
  item is drawn into a layer whose origin may lie between two device pixels; the layer was then put on a rounded
  one, so every text in it sat up to a pixel off and snapped over when the fade ended (seen in the playlist at
  125 %). Now the layer's content keeps the screen's pixel grid. Tried
  at 125 %: 29,135 changed pixels before, 2 after.
- **The third change (`full.rs`, one line in `opengl.rs`, one in `lib.rs`), 2026-12-10:** upstream ends the program
  when the screen's buffers do not fit into the video memory ("FemtoVG: Error swapping buffers: [3003] out of
  memory": seen at 4K fullscreen with 23.3 of 24.6 GB used). Now the player is asked to make room step by step
  (`make_room` in `main.rs`: the second player and the preview's, then the motion engine's ring, then decoding on
  the processor), the frame is tried again after each, and a frame that still does not fit is lost. Tried
  with `AH_TEST_SWAPS_FAIL=150:60` in the environment (frames 150 to 209 fail). The real thing,
  a card filled by other programs, is not tested.
- **Updating Slint:** check whether upstream still rounds the ratio up
  (`grep -n "scale_factor().ceil()" lib.rs` in the new version). If it does,
  copy the new crate here and make the three changes; if all are fixed upstream
  (the second: a layer's origin kept on whole pixels; the third: a failed swap is not the end), delete this folder and the `[patch.crates-io]` entry.
