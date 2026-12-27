# Audiophile Heaven Video Player on any Linux: the AppImage

One file, nothing to install. It is for 64-bit PCs with a Linux that has glibc 2.35 or newer: Ubuntu 22.04, Debian 12, Linux Mint 21, Fedora 36 and what came
after them, Arch and its relatives, openSUSE Tumbleweed. Red Hat Enterprise Linux 9 and its relatives are too old for it.

## Start it

1. Put the file where you want to keep it, for example in a folder "Applications" in your home.
2. Allow it to run: right-click it, Properties, and switch on "Executable" (GNOME: "Executable as Program"; KDE: Permissions, "Is executable"). Or in a terminal:

   ```bash
   chmod +x Audiophile-Heaven-Video-Player-*.AppImage
   ```
3. Double-click it, then drop a video on the window. A video can also be named: `./Audiophile-Heaven-Video-Player-….AppImage film.mkv`

To have it in the menu and under "Open with", use a helper such as Gear Lever.

If it says something about FUSE, install your system's package `fuse3`, or start it with `--appimage-extract-and-run`.

## What it needs

| For | You need |
|---|---|
| Playing | a graphics driver with OpenGL 3.3 (nearly every card since 2010) |
| The picture choice Detail | OpenGL 4.3 |
| Smooth motion, and the Vision Engine (new frames between the film's own) | OpenGL 4.5 and a graphics card with some strength |
| Decoding by the card, NVIDIA | NVIDIA's own driver, 470.57.02 or newer |
| Decoding by the card, Intel and AMD | your system's VA-API driver (often there already; Debian and Ubuntu: `intel-media-va-driver` or `mesa-va-drivers`) |
| X11 instead of Wayland | `libxkbcommon-x11` (Debian and Ubuntu: `libxkbcommon-x11-0`), which most desktops have |
| Dolby Vision, profile 5 | OpenGL 4.2 |
| Sound | PipeWire, PulseAudio or plain ALSA |

Without a decoder for a film the processor does the work. Settings, Picture, "Hardware decoding" says which one is used.

FFmpeg, libmpv and all else it plays with are inside. Drivers, sound and fonts are your system's.

## Where it keeps things

Settings: `~/.config/audiophile-heaven-video-player`. Places in films: `~/.local/state/audiophile-heaven-video-player`. Small pictures: `~/.cache/audiophile-heaven-video-player`.
To remove the player, delete the file and these three folders. It does not update itself: a new version is a new file.

## Tried on

CachyOS with an NVIDIA RTX 4090, and with Mesa drawing without a card; a bare Ubuntu 22.04 on the same computer, Wayland and X11: it starts and plays. Real AMD and Intel cards, GNOME and other
distributions have not been tried yet: please tell us what you see.

Free software under the GNU GPL, version 3; the licences of its parts are inside (`--appimage-extract` unpacks them to `squashfs-root/usr/share/licenses`). The source of every part lies in the
sources archive of the same version, on the page of releases. `build.sh` in this folder makes the AppImage from it.
