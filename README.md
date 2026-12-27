# Audiophile Heaven Video Player

An audiophile video player for Linux, with a first version for Windows, made for films and music videos on your own disks. It draws the picture with care, can pass the sound on untouched, and stays out of the way while you watch. It is free and open source.

![A film playing in fullscreen, with the control bar at the bottom: time, seek line, volume, previous, play, next, playlist, picture, subtitles and sound](pictures/player.jpg)

*Picture: Dance Gavin Dance, "Strawberry's Wake", official music video.*

**This is version 0.9.0, a test version.** It works on the computer it was made on, and has hardly been tried anywhere else. [What does not work yet](#what-does-not-work-yet) is written down below; please tell us what else you find.

## What It Does

- **Dolby Vision in its own colours.** Films in profile 5, the kind made for streaming, show as they were meant to on an ordinary screen, and not in green and purple.
- **Old television without comb lines.** The player looks at the pictures of a video and finds out by itself whether it is interlaced, whatever the file says about itself. Films that are not interlaced are left alone.
- **Bit-perfect sound.** Set the volume on your DAC, and every sample of lossless sound (FLAC, WAV, PCM) leaves the player as it is in the file. We compared them one by one, from 44.1 kHz with 16 bits to 192 kHz with 24, against a stand-in for a sound card. Or keep the volume in the player, where it is calculated with 64 bits.
- **Smooth motion, if you like:** the Vision Engine draws new pictures between the film's own, for fast screens, and does not touch the sound. It is off until you switch it on (Picture, Audiophile Heaven Vision Engine), and needs a graphics card with some strength.
- **A cleaner picture if you like:** smooth gradients from the start, and two ways to bring back fine detail in small or old videos.
- **A paused picture that stays.** What you stopped on stays on the screen, also when you go to fullscreen or change the size of the window.
- **Music without a picture** gets one: visualisers that follow what you hear.
- And what you expect: a playlist of the folder, subtitles with their own look, chapters, speed, repeating a part, zoom and rotation, screenshots, a small window that stays on top, and a key for nearly everything. Right-click for the menu.

<p>
<img src="pictures/playlist.jpg" width="49%" alt="The playlist at the right edge, with pictures, lengths and sizes of four music videos">
<img src="pictures/menu.jpg" width="49%" alt="The menu of the right mouse button: open, playlist, sound, subtitles, picture, deinterlacing, zoom, screenshots, settings">
</p>

*Pictures: Dance Gavin Dance, "Head Hunter", official music video.*

No adverts from others, no account, no tracking. We listened to every connection the player opens while it plays a film: none went to the internet. A place for news on the start page is built in, but it has no address yet and fetches nothing. When it has one, the start page will show our newest reviews with their photos, and now and then an announcement of our own; it will ask at most once a day, and a switch in the settings turns it off.

## Install It

Everything is on the [page of releases](https://github.com/audiophileheaven/audiophile-heaven-video-player/releases).

**Arch Linux, CachyOS and others that use pacman:** download the package, then

```bash
sudo pacman -U audiophile-heaven-video-player-0.9.0-1-x86_64.pkg.tar.zst
```

If you have one of our earlier test packages (their names end in `-git`), pacman asks whether to remove it. Say yes: your settings stay.

**Other Linux systems with glibc 2.35 or newer** (Ubuntu 22.04, Debian 12, Fedora 36 and later): download the AppImage, allow it to run, and start it. Nothing gets installed.

```bash
chmod +x Audiophile-Heaven-Video-Player-0.9.0-x86_64.AppImage
./Audiophile-Heaven-Video-Player-0.9.0-x86_64.AppImage
```

If it says something about FUSE, install your system's package `fuse3`, or start it with `--appimage-extract-and-run`. More in [`packaging/appimage/README.md`](packaging/appimage/README.md).

**Windows 10 and 11:** download the installer (`…-setup.exe`), or the zip if you would rather not install anything. **Nobody has run it on a real Windows PC with a graphics card and sound yet:** we could only try it on a machine that has neither. Windows will warn you, because the installer is not signed. What that looks like, and what we would like to know: [`packaging/windows/README.md`](packaging/windows/README.md).

**You need** a 64-bit PC (x86-64) and a graphics driver with OpenGL 3.3, which nearly every card since 2010 has. Some parts ask for more: Dolby Vision 4.2, the picture choice Detail 4.3, smooth motion and the Vision Engine 4.5.

## What Does Not Work Yet

- **HDR screens.** HDR films play, but always converted to ordinary range. Nothing is sent to the screen as HDR.
- **Other kinds of Dolby Vision** show the ordinary HDR picture they carry. Tried with profile 8.1 only.
- A Dolby Vision film is slightly too dark for about the first half second, and the small pictures of HDR films, in the playlist and above the seek line, look washed out.
- **AMD and Intel graphics cards** have not been tried. It draws correctly with Mesa, the driver these cards use, but we could try only its software renderer.
- **Desktops other than KDE Plasma** have not been tried, except that it starts and plays in a bare Ubuntu 22.04.
- **Windows on a real PC:** decoding on the graphics card, sound, media keys, several screens and scaling were never tried there.
- DVD and Blu-ray menus, and addresses on the internet. It is made for files.
- The words in the player are English only.

It was made and tried on one computer: CachyOS, KDE Plasma, an NVIDIA RTX 4090, on Wayland and X11.

## Something Is Wrong?

[Open an issue](https://github.com/audiophileheaven/audiophile-heaven-video-player/issues/new/choose), or write to audiophileheavenreviews@gmail.com. Three things help most:

1. What you did, what you saw, and what you expected.
2. The version (`ah-player --version`), your Linux, your desktop, your graphics card and its driver.
3. What kind of file it was. Press `i` in the player: the card at the top says it.

If the player closed by itself, it may have written down why in `~/.local/state/audiophile-heaven-video-player/last-fault.txt`. If that file is not there, `coredumpctl info ah-player` often knows more. Read either before you send it: the name of the film may be in it.

## Build It Yourself

You need Rust 1.95 or newer (we use 1.100.1), a C compiler, and libmpv (we use 0.42; 0.35 and newer should do). On Arch Linux:

```bash
sudo pacman -S --needed base-devel git rust mpv ffmpeg fontconfig freetype2 \
    libglvnd libxkbcommon libxkbcommon-x11 wayland libx11 libxcursor libxi libxrandr
git clone https://github.com/audiophileheaven/audiophile-heaven-video-player.git
cd audiophile-heaven-video-player
cargo build --release --locked -p ah-player
./target/release/ah-player film.mkv
```

| Also | How |
|---|---|
| The tests | `cargo test --release --locked` |
| The Arch package | `cd packaging/arch && makepkg -si` |
| The Windows version, on a Linux PC | `scripts/windows.sh` (its head says how) |
| The AppImage, with every library it carries | `packaging/appimage/build.sh`, followed by the folder `libraries` out of the release's sources archive (the head of the script says what it needs) |

| Folder | What is there |
|---|---|
| `app/ah-player` | the player: window, controls, settings, playlist, visualisers |
| `crates/ah-video` | everything that speaks to mpv, and Dolby Vision |
| `crates/ah-comb` | finds out whether a video is interlaced, and how |
| `crates/ah-interp` | the Vision Engine |
| `crates/ah-motion` | how things on the screen move |
| `crates/ah-platform` | what is asked of the desktop: files, media keys, staying awake |
| `crates/heaven-vis` | the sound analysis behind the visualisers |
| `shaders`, `third_party` | what comes from others |

The tests that drive the window and compare its pictures use films we may not pass on, so they are not in this copy. A few comments speak of tools and papers that are not here either.

## Licence And Thanks

Free software, without any warranty. Our source is under the **GNU General Public License, version 3** or, if you prefer, any later one ([`LICENSE`](LICENSE)); `crates/ah-platform` and `crates/heaven-vis` are under the Mozilla Public License 2.0. The finished program contains Slint, which offers version 3 only, so the program as a whole is under version 3.

**Not under these licences:** the name Audiophile Heaven and the player's icon. You may pass both on, unchanged, with the unchanged player; a changed version needs a name and an icon of its own. The pictures on this page show frames of music videos; those belong to the band and its label and are here only to show the player.

The player stands on the work of others: [mpv](https://mpv.io) and [FFmpeg](https://ffmpeg.org), which read and decode everything; [libplacebo](https://code.videolan.org/videolan/libplacebo), [libass](https://github.com/libass/libass) and [dav1d](https://code.videolan.org/videolan/dav1d); [Slint](https://slint.dev), which draws the window; Futatabi by Steinar H. Gunderson, where the motion engine began; ArtCNN and FSRCNNX. Who made what, and what we changed, is in [`BORROWED.md`](BORROWED.md). The films in the pictures are official music videos of Dance Gavin Dance.

The small program that starts the AppImage is the [AppImage project's](https://github.com/AppImage/type2-runtime), with libfuse, squashfuse, zstd, zlib, mimalloc and musl built in. Their licences, and a written offer for the source of libfuse (LGPL 2.1), are in the sources archive, `libraries/appimage-runtime/README.md`.

Made by [Audiophile Heaven](https://www.audiophile-heaven.com).
