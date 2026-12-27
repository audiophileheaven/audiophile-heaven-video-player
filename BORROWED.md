# What Comes From Others

Everything here fits the player's own licence, GPL-3.0-or-later. Each file taken over or ported keeps its author's notice.

## In This Source

| Part | From | Licence | What was changed |
|---|---|---|---|
| Nine shaders of the motion engine, `crates/ah-interp/src/shaders/`: `sobel`, `motion_search`, `densify`, `prewarp`, `derivatives`, `diffusivity`, `equations`, `sor`, `add_flow`; and the handling of areas hidden in one of the two frames in `compose`, the idea of `splat` | Futatabi, part of [Nageru](https://nageru.sesse.net) 2.3.4, © 2015 Steinar H. Gunderson | GPL-3.0-or-later | rewritten from vertex and fragment shaders as compute shaders; the head of each file says what else |
| The colours of Dolby Vision, `crates/ah-video/src/mpv/dolby.glsl`, and the same steps in `dolby_still.rs` | [libplacebo](https://code.videolan.org/videolan/libplacebo) 7.387, © Niklas Haas and others | LGPL-2.1-or-later | written anew as a shader for mpv, and in Rust |
| `third_party/i-slint-renderer-femtovg` | [Slint](https://slint.dev) 1.19.1, © SixtyFPS GmbH | GPL-3.0 (one of the licences it offers) | three small changes for smooth edges, still text and a full graphics memory: `third_party/README.md` |
| `shaders/artcnn` | [ArtCNN](https://github.com/Artoriuz/ArtCNN), © João Chrisóstomo and Kacper Michajłow | MIT | nothing; fitted to mpv's renderer when the player starts |
| `shaders/fsrcnnx` | [FSRCNNX](https://github.com/igv/FSRCNN-TensorFlow), © 2017-2021 igv | LGPL-3.0-or-later | the same |
| Manrope, JetBrains Mono (`app/ah-player/ui/fonts`) | The Manrope Project Authors, The JetBrains Mono Project Authors | SIL Open Font License 1.1 | nothing |

The motion engine's method is the one of the paper "Fast Optical Flow using Dense Inverse Search" by Kroeger, Timofte, Dai and Van Gool. The program its authors published was not used.

## Not Under The Player's Licence

The name Audiophile Heaven and the player's icon (`packaging/linux/*.svg`, `packaging/windows/ah-player.ico`), © Audiophile Heaven, may be passed on unchanged with the unchanged player. The frames in `pictures/` are from official music videos of Dance Gavin Dance; they belong to the band and its label.

## What It Plays With

[mpv](https://mpv.io) (libmpv) and [FFmpeg](https://ffmpeg.org) do the reading, the decoding and the sound. The Arch package uses the system's own. The AppImage carries them, with
[libplacebo](https://code.videolan.org/videolan/libplacebo), [libass](https://github.com/libass/libass), [dav1d](https://code.videolan.org/videolan/dav1d), HarfBuzz, FriBidi, libunibreak, Little CMS and uchardet;
their licences are listed in the image, `usr/share/licenses/audiophile-heaven-video-player/LIBRARIES.txt`, and the source of each lies in the sources archive of the same version.

The Windows version carries the same (libmpv, FFmpeg and their parts, with FreeType, zlib and win-iconv): `licenses\Sources.txt` beside the program names each with its version and licence, and `audiophile-heaven-video-player-0.9.0-windows-sources.tar` holds the source of each.

The window is made with Slint. The Rust crates and their versions are in `Cargo.lock`; their licence texts are in the packages, `Rust crates.txt`. Two things in them come from elsewhere: the font Cantarell (© Understanding Limited, Jakub Steiner; SIL Open Font License 1.1), for the window's title where the desktop leaves the title bar to the program, and the description of KDE's window protocol "blur" (© Martin Gräßlin, Marco Martin; LGPL-2.1-or-later).

## Which Licence The Finished Program Is Under

The source written here is GPL-3.0-or-later. Slint offers version 3 of the GPL and not "or later", so the built program as a whole is under version 3.
