#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# The AppImage: one file for 64-bit PCs with a Linux from 2022 or newer (glibc 2.35), made of this source and the libraries' own.
#
#   packaging/appimage/build.sh LIBRARIES [OUT]
#
# LIBRARIES: the folder "libraries" out of the release's sources archive. OUT: build/appimage.
# You need: bubblewrap, curl, python3, meson 1.4 or newer, binutils, squashfs-tools with zstd, and Rust from rustup (1.95 or newer). About 3 GB of room.
#
# Everything is compiled inside a folder with Ubuntu 22.04, seen through bubblewrap: no home, no desktop and no network in there, nothing runs as root,
# nothing is installed on your computer. The folder is made the first time from Ubuntu's own archive (AH_BASE=FOLDER takes one that is there already).
#
# What is not carried, because it has to fit the system it runs on: glibc, GCC's two libraries, OpenGL, Wayland, X11, fontconfig, FreeType, dbus, ALSA.
# (An older libstdc++ in here would be found before the system's own, and Mesa, the driver of AMD and Intel cards, then fails to load.)
# libva, libvdpau, PipeWire and PulseAudio are looked up when the player starts (late.py): a system without one of them still starts it.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd); root=$(cd "$here/../.." && pwd)
libraries=$(cd "${1:?the folder with the libraries (libraries/ in the sources archive)}" && pwd)
mkdir -p "${2:-$root/build/appimage}"; out=$(cd "${2:-$root/build/appimage}" && pwd)
version=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version = "\(.*\)"/\1/p' "$root/Cargo.toml")
w=$out/work; tools=${AH_TOOLS:-$out/tools}; base=${AH_BASE:-$out/ubuntu-22.04}; mkdir -p "$w/late" "$w/target" "$tools"
slug=audiophile-heaven-video-player; appid=com.audiophile_heaven.VideoPlayer
(cd "$libraries" && sha256sum -c --quiet SHA256SUMS)

get() { # SHA256 FILE ADDRESS
  [[ -e $tools/$2 ]] || curl -fL --retry 3 -o "$tools/$2" "$3"
  echo "$1  $tools/$2" | sha256sum -c --quiet
}
inside() { # command ...: in the Ubuntu folder. BIND, RO: more folders to see, "from:to from:to". NET=1: with the network
  local a=(--unshare-user --uid 0 --gid 0 --unshare-pid --unshare-ipc --unshare-uts --die-with-parent --new-session --bind "$base" / --proc /proc --dev /dev
    --tmpfs /tmp --tmpfs /run --dir /root --clearenv --setenv PATH /usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin --setenv HOME /root --setenv LANG C.UTF-8
    --setenv DEBIAN_FRONTEND noninteractive --setenv JOBS "${JOBS:-$(nproc)}") x
  if [[ ${NET:-} == 1 ]]; then a+=(--ro-bind "$(readlink -f /etc/resolv.conf)" /etc/resolv.conf); else a+=(--unshare-net); fi
  for x in ${BIND:-}; do a+=(--bind "${x%%:*}" "${x#*:}"); done
  for x in ${RO:-}; do a+=(--ro-bind "${x%%:*}" "${x#*:}"); done
  bwrap "${a[@]}" "$@"
}

# 1. Ubuntu 22.04 with compilers and headers, once
if [[ ! -e $base/etc/ah-ready && -z ${AH_BASE:-} ]]; then
  get 242cd8898b33ea806ef5f13b1076ed7c76f9f989d18384452f7166692438ff1a ubuntu-base-22.04.5-base-amd64.tar.gz https://cdimage.ubuntu.com/ubuntu-base/releases/22.04/release/ubuntu-base-22.04.5-base-amd64.tar.gz
  mkdir -p "$base"; tar -xzf "$tools/ubuntu-base-22.04.5-base-amd64.tar.gz" -C "$base" --no-same-owner --exclude='dev/*'
  mkdir -p "$base/var/cache/apt/archives/partial" "$base/var/lib/apt/lists/partial"
  # (apt fetches and checks; the packages are only unpacked, their install scripts do not run)
  # shellcheck disable=SC2016
  NET=1 inside bash -c '
    set -e; o="-o APT::Sandbox::User=root -o Debug::NoLocking=1 -y -qq --no-install-recommends"
    apt-get $o update; apt-get $o --download-only install "$@"
    # (not dpkg-deb -x: it would put a folder where /lib is a link)
    for f in /var/cache/apt/archives/*.deb; do dpkg-deb --fsys-tarfile "$f" | tar -x -C / --no-same-owner --keep-directory-symlink; done
    ldconfig; ln -sf gcc /usr/bin/cc; ln -sf g++ /usr/bin/c++' _ $(grep -v '^#' "$here/packages.txt")
  : > "$base/etc/ah-ready"
fi

# 2. this source, and the small library that looks up the system's own
rm -rf "${w:?}/src" "${w:?}/late"; mkdir -p "$w/src" "$w/late"
(cd "$root" && cp -r Cargo.toml Cargo.lock LICENSE BORROWED.md app crates third_party shaders packaging tools "$w/src/")
l=$base/usr/lib/x86_64-linux-gnu
# (a PipeWire older than 0.3.50 lacks a call mpv lives by and counts as none: mpv goes on to PulseAudio, then ALSA)
late=("$l/libpipewire-0.3.so.0=pw_stream_get_time_n" "$l/libpulse.so.0" "$l/libva.so.2" "$l/libva-drm.so.2" "$l/libva-x11.so.2" "$l/libva-wayland.so.2" "$l/libvdpau.so.1" "$l/libXpresent.so.1"
  "$l/libXss.so.1" "$l/libXrandr.so.2")
# (22.04 has no PipeWire with that call: the list of its functions comes from the archive)
cp "$libraries/headers/pipewire-functions.txt" "$w/late/"; late[0]="$w/late/pipewire-functions.txt=pw_stream_get_time_n"
python3 -I "$here/late.py" "${late[@]}" > "$w/late/late.c"

# 3. libraries, player, and what it carries
rust=$(rustc --print sysroot); cargo=${CARGO_HOME:-$HOME/.cargo}
(cd "$root" && cargo fetch --locked --target x86_64-unknown-linux-gnu)
BIND="$w:/w" RO="$rust:/opt/rust $cargo:/opt/cargo $libraries:/libraries $here:/recipe $(python3 -c 'import mesonbuild, os; print(os.path.dirname(mesonbuild.__file__))'):/meson/mesonbuild" \
  inside bash /recipe/inside.sh

# 4. what stands beside the program
a=$w/AppDir; lic=$a/usr/share/licenses/$slug; v=$w/src
install -Dm644 "$v/packaging/linux/$appid.desktop" "$a/usr/share/applications/$appid.desktop"
install -Dm644 "$v/packaging/linux/$appid.svg" "$a/usr/share/icons/hicolor/scalable/apps/$appid.svg"
install -d "$a/usr/share/$slug/fonts" "$lic/libraries"; cp -r "$v/shaders" "$a/usr/share/$slug/"
install -m644 "$v"/app/ah-player/ui/fonts/Manrope-{wght,Bold}.ttf "$a/usr/share/$slug/fonts/"
install -m644 "$v/LICENSE" "$v/BORROWED.md" "$v"/app/ah-player/ui/fonts/*-OFL.txt "$lic/"
for f in artcnn:ArtCNN fsrcnnx:FSRCNNX; do install -m644 "$v/shaders/${f%:*}/LICENSE" "$lic/${f#*:}-LICENSE"; done
for f in heaven-vis ah-platform; do install -m644 "$v/crates/$f/LICENSE" "$lic/$f-MPL-2.0.txt"; done
(cd "$root" && CARGO_NET_OFFLINE=true python3 tools/notices.py x86_64-unknown-linux-gnu "$lic/Rust crates.txt")
# every library it carries is known, and its licence goes with it
{ echo "Libraries in this AppImage. The source of each lies in the sources archive beside it:"
  echo "https://github.com/audiophileheaven/audiophile-heaven-video-player/releases/tag/v$version"
  echo "Any of them can be replaced: unpack the image with --appimage-extract, put another build of the library into squashfs-root/usr/lib, start squashfs-root/AppRun."; echo
  while read -r n _; do
    line=$(grep "^$n|" "$here/carried.txt") || { echo "not in carried.txt: $n" >&2; exit 1; }
    IFS='|' read -r _ what licence text <<< "$line"; echo "$n: $what. $licence"
    if [[ $text == /w/* ]]; then text=$w/${text#/w/}; else text=$base$text; fi
    install -Dm644 "$text" "$lic/libraries/${n%%.so*}.txt"
  done < "$w/carried.txt"
  while IFS='|' read -r n what licence text; do [[ $n != in-libmpv ]] || { echo "inside libmpv.so.2: $what. $licence"; install -Dm644 "$w/${text#/w/}" "$lic/libraries/${what%% *}.txt"; }; done < "$here/carried.txt"
  echo "at the head of the AppImage: type2-runtime, commit fedfad5, MIT; with libfuse (LGPL-2.1), squashfuse (BSD-2-Clause), zstd (BSD-3-Clause), musl (MIT). Its source: https://github.com/AppImage/type2-runtime/tree/fedfad5"
} > "$lic/LIBRARIES.txt"
# (the ffmpeg and ffprobe in here come last on the path: the system's own first)
# shellcheck disable=SC2016
printf '#!/bin/sh\nhere=$(dirname "$(readlink -f "$0")")\nPATH="${PATH:-/usr/bin:/bin}:$here/usr/lib/programs" exec "$here/usr/bin/ah-player" "$@"\n' > "$a/AppRun"; chmod 755 "$a/AppRun"
cp "$a/usr/share/applications/$appid.desktop" "$a/"; cp "$a/usr/share/icons/hicolor/scalable/apps/$appid.svg" "$a/"; ln -sf "$appid.svg" "$a/.DirIcon"

# 5. the image
# (the small program at its head that opens it, the AppImage project's own, then the folder as one compressed file system)
f=$out/Audiophile-Heaven-Video-Player-$version-x86_64.AppImage; run=$libraries/appimage-runtime/runtime-x86_64; rm -f "$f"
mksquashfs "$a" "$f" -offset "$(stat -c %s "$run")" -comp zstd -Xcompression-level 19 -b 1M -root-owned -noappend -no-progress -quiet > "$w/mksquashfs.log" 2>&1 || { tail "$w/mksquashfs.log"; exit 1; }
dd if="$run" of="$f" conv=notrunc status=none; chmod 755 "$f"
sha256sum "$f"
