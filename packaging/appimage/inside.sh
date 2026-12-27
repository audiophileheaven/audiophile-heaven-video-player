#!/usr/bin/env bash
# SPDX-License-Identifier: GPL-3.0-or-later
# Runs inside the Ubuntu 22.04 folder, called by build.sh: libmpv 0.42.0 with FFmpeg 9.1, libplacebo, libass, dav1d and their small parts into /w/own, then the player,
# then /w/AppDir with the program and what it carries. All of it together is under the GPL, version 3 (FFmpeg with --enable-gpl --enable-version3).
# /libraries: the sources, checked before; /meson: a newer meson than 22.04's; /w: the work. What is built once is not built again.
set -euo pipefail
own=/w/own; s=/w/libraries; h=/libraries/headers; j=$JOBS; mkdir -p "$own/lib/pkgconfig" "$s"
export PATH=/tmp/bin:$PATH PKG_CONFIG_PATH=$own/lib/pkgconfig CFLAGS="-O2 -fPIC -ffile-prefix-map=$s=/usr/src/libraries" CXXFLAGS="-O2 -fPIC -ffile-prefix-map=$s=/usr/src/libraries"
mkdir -p /tmp/bin; export PYTHONPATH=/meson PYTHONDONTWRITEBYTECODE=1; printf '#!/bin/sh\nexec python3 -m mesonbuild.mesonmain "$@"\n' > /tmp/bin/meson; chmod +x /tmp/bin/meson

src() { # name: its archive, unpacked once
  [[ -e $s/$1/.whole ]] && return
  mkdir -p "$s/$1"; tar --no-same-owner -xf "$(ls /libraries/"$1".tar.*)" -C "$s/$1" --strip-components=1; : > "$s/$1/.whole"
}
mes() { # name [options]: a meson project into /w/own
  local n=$1; shift; src "$n"; [[ -e $s/$n/.built ]] && return
  rm -rf "${s:?}/$n/b"; meson setup "$s/$n/b" "$s/$n" --prefix="$own" --libdir=lib --buildtype=release --wrap-mode=nodownload "$@" > "$s/$n.log" 2>&1 || { tail -30 "$s/$n.log"; exit 1; }
  { ninja -C "$s/$n/b" -j"$j" && ninja -C "$s/$n/b" install; } >> "$s/$n.log" 2>&1 || { grep -E "error|undefined" -A4 "$s/$n.log" | head -40; tail -5 "$s/$n.log"; exit 1; }
  : > "$s/$n/.built"; echo "$n"
}

# the small library that looks up the system's own at the start, in place of each of these
L=/usr/lib/x86_64-linux-gnu
gcc -O2 -fPIC -shared -Wall -Wl,-soname,libah-late.so -Wl,-z,now -o /w/late/libah-late.so /w/late/late.c -ldl
for l in libpipewire-0.3 libpulse libva libva-drm libva-x11 libva-wayland libvdpau libXpresent libXss libXrandr; do ln -sf /w/late/libah-late.so $L/$l.so; done

mes fribidi-1.0.18 -Ddefault_library=static -Ddocs=false -Dtests=false -Dbin=false
mes harfbuzz-15.2.0 -Ddefault_library=static -Dtests=disabled -Ddocs=disabled -Dutilities=disabled -Dglib=disabled -Dgobject=disabled -Dcairo=disabled -Dicu=disabled -Dfreetype=enabled
src libunibreak-8.0.1
[[ -e $s/libunibreak-8.0.1/.built ]] || { (cd "$s/libunibreak-8.0.1" && ./configure --prefix="$own" --disable-shared --enable-static && make -j"$j" install) > "$s/libunibreak.log" 2>&1 || { tail "$s/libunibreak.log"; exit 1; }
  : > "$s/libunibreak-8.0.1/.built"; echo libunibreak-8.0.1; }
mes libass-0.17.5 -Ddefault_library=static -Dfontconfig=enabled -Dlibunibreak=enabled -Drequire-system-font-provider=true
mes dav1d-1.5.4 -Ddefault_library=shared -Denable_tools=false -Denable_tests=false
mes lcms2-2.20 -Ddefault_library=static -Dtests=disabled -Djpeg=disabled -Dtiff=disabled -Dutils=false -Dfastfloat=false -Dthreaded=false
src uchardet-0.0.8
if [[ ! -e $s/uchardet-0.0.8/.built ]]; then
  { cmake -G Ninja -B "$s/uchardet-0.0.8/b" -S "$s/uchardet-0.0.8" -DCMAKE_INSTALL_PREFIX="$own" -DCMAKE_INSTALL_LIBDIR=lib -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DBUILD_STATIC=ON -DBUILD_BINARY=OFF \
    -DCMAKE_POSITION_INDEPENDENT_CODE=ON && ninja -C "$s/uchardet-0.0.8/b" -j"$j" install; } > "$s/uchardet.log" 2>&1 || { tail -20 "$s/uchardet.log"; exit 1; }
  sed -i 's/^Libs:.*/& -lstdc++/' "$own/lib/pkgconfig/uchardet.pc"; : > "$s/uchardet-0.0.8/.built"; echo uchardet-0.0.8
fi
mes libplacebo-7.387.0 -Ddefault_library=static -Dvulkan=disabled -Dopengl=enabled -Dlcms=enabled -Dshaderc=disabled -Dglslang=disabled -Dd3d11=disabled -Dlibdovi=disabled -Dxxhash=disabled -Dunwind=disabled \
  -Ddemos=false -Dtests=false -Dbench=false -Dfuzz=false

# NVIDIA's decoder: of the three lines of its headers that FFmpeg 9.1 takes the one that asks for the oldest driver, 470.57.02. (Headers only: libcuda.so.1 and
# libnvcuvid.so.1 are the driver's own, opened when a film asks for them.)
n=nv-codec-headers-11.1.5.4; src $n; make -C "$s/$n" PREFIX="$own" install > "$s/nv.log"
src ffmpeg-9.1
if [[ ! -e $s/ffmpeg-9.1/.built ]]; then
  cd "$s/ffmpeg-9.1"
  ./configure --prefix="$own" --enable-gpl --enable-version3 --enable-shared --disable-static --enable-libdav1d --enable-vaapi --enable-vdpau \
    --enable-ffnvcodec --enable-cuda --enable-nvdec --enable-cuvid --disable-nvenc --disable-doc --disable-ffplay --disable-network --disable-autodetect \
    --enable-zlib --enable-bzlib --enable-lzma --enable-libdrm --enable-alsa --extra-ldflags='-Wl,-rpath,XORIGIN' > ../ffmpeg.log 2>&1 || { tail -20 ../ffmpeg.log ffbuild/config.log; exit 1; }
  { make -j"$j" && make install; } >> ../ffmpeg.log 2>&1 || { grep -E "error" -A3 ../ffmpeg.log | head -40; exit 1; }
  : > .built; echo ffmpeg-9.1
fi

# Wayland: 1.24's headers and file formats over 22.04's libraries, so that decoded pictures reach the screen there too
mkdir -p "$own/include/wayland"; cp $h/wayland/wayland-*.h "$own/include/wayland/"
# (its "fixes" object is data only a 1.24 library has; mpv asks by these names whether to use it)
printf '#undef WL_FIXES_ACK_GLOBAL_REMOVE\n#undef WL_FIXES_DESTROY\n' >> "$own/include/wayland/wayland-client-protocol.h"
for l in client cursor egl; do
  printf 'Name: wayland-%s\nDescription: 22.04 library, newer headers\nVersion: %s\nCflags: -I%s/include/wayland\nLibs: -lwayland-%s\n' $l "$([[ $l == egl ]] && echo 18.1.0 || echo 1.24.0)" "$own" $l > "$own/lib/pkgconfig/wayland-$l.pc"
done
printf 'pkgdatadir=%s/wayland-protocols\nName: wayland-protocols\nDescription: files only\nVersion: 1.38\n' $h > "$own/lib/pkgconfig/wayland-protocols.pc"
# PipeWire: the headers of 1.6, its library looked up at the start
printf 'Name: libpipewire-0.3\nDescription: headers\nVersion: 1.6.0\nCflags: -I%s/pipewire-0.3 -I%s/spa-0.2 -D_REENTRANT\nLibs: -L/w/late -lpipewire-0.3\n' $h $h > "$own/lib/pkgconfig/libpipewire-0.3.pc"
src mpv-0.42.0
# (22.04's scanner reads these files)
sed -i "s/find_program('wayland-scanner', version: '>= 1.23.0'/find_program('wayland-scanner', version: '>= 1.20.0'/" "$s/mpv-0.42.0/meson.build"
mes mpv-0.42.0 -Dlibmpv=true -Dcplayer=false -Dgpl=true -Dgl=enabled -Degl=enabled -Dplain-gl=enabled -Dwayland=enabled -Degl-wayland=enabled -Dx11=enabled -Degl-x11=enabled -Dgl-x11=enabled \
  -Ddrm=disabled -Dgbm=disabled -Dvaapi=enabled -Dvaapi-wayland=enabled -Dvaapi-x11=enabled -Dcuda-hwaccel=enabled -Dcuda-interop=enabled -Dvdpau=enabled -Dvdpau-gl-x11=enabled \
  -Dpipewire=enabled -Dpulse=enabled -Dalsa=enabled -Dlcms2=enabled -Duchardet=enabled -Dzlib=enabled -Dvulkan=disabled -Dshaderc=disabled -Dspirv-cross=disabled \
  -Dlua=disabled -Djavascript=disabled -Dlibarchive=disabled -Drubberband=disabled -Dzimg=disabled -Dlibbluray=disabled -Ddvdnav=disabled -Dcdda=disabled -Djack=disabled -Dopenal=disabled -Dsndio=disabled \
  -Dsixel=disabled -Dcaca=disabled -Dvapoursynth=disabled -Dlibcurl=disabled -Dlibavdevice=disabled -Djpeg=disabled -Dxv=disabled -Dmanpage-build=disabled -Dc_link_args='-Wl,--exclude-libs,ALL -Wl,-rpath,$ORIGIN'
export LD_LIBRARY_PATH=$own/lib:/w/late
if ldd -r "$own/lib/libmpv.so.2" 2>&1 | grep "undefined symbol"; then exit 1; fi

# the player
cd /w/src
export CARGO_HOME=/opt/cargo CARGO_TARGET_DIR=/w/target CARGO_BUILD_JOBS=$j PATH=/opt/rust/bin:$PATH
export RUSTFLAGS="-L native=$own/lib -C link-arg=-Wl,-rpath-link,$own/lib:/w/late --remap-path-prefix=/w/src=/usr/src/audiophile-heaven-video-player --remap-path-prefix=/opt/cargo=/usr/src/cargo"
cargo build --offline --locked --release -p ah-player

# what it carries: what the program links and what those link, but for the system's own; each finds the others beside itself
a=/w/AppDir; rm -rf $a; mkdir -p $a/usr/bin $a/usr/lib/programs; install -m755 /w/target/release/ah-player $a/usr/bin/; install -m755 /w/late/libah-late.so $a/usr/lib/
system="linux-vdso ld-linux-x86-64 libc.so libm.so libdl.so libpthread.so librt.so libresolv.so libmvec.so libgcc_s.so libstdc++.so libah-late.so libasound.so.2 libdbus-1.so.3 libfontconfig.so.1
  libfreetype.so.6 libdrm.so.2 libGL.so.1 libEGL.so.1 libX11.so.6 libXext.so.6 libXfixes.so.3 libwayland libxkbcommon.so.0 libz.so.1"
: > /w/carried.txt; todo=("$a/usr/bin/ah-player")
for p in ffmpeg ffprobe; do install -m755 $own/bin/$p $a/usr/lib/programs/; strip $a/usr/lib/programs/$p; patchelf --set-rpath '$ORIGIN/..' $a/usr/lib/programs/$p; todo+=("$own/bin/$p"); done
while [[ ${#todo[@]} -gt 0 ]]; do
  f=${todo[0]}; todo=("${todo[@]:1}")
  for n in $(patchelf --print-needed "$f"); do
    for x in $system; do [[ $n != "$x"* ]] || continue 2; done
    [[ ! -e $a/usr/lib/$n ]] || continue
    p=$(ldd "$f" | awk -v n="$n" '$1 == n { print $3 }'); [[ -e $p ]] || { echo "not found: $n (for $f)" >&2; exit 1; }
    install -m755 "$(readlink -f "$p")" "$a/usr/lib/$n"; echo "$n $(readlink -f "$p")" >> /w/carried.txt; todo+=("$p")
  done
done
for f in $a/usr/lib/*.so*; do patchelf --set-rpath '$ORIGIN' "$f"; strip --strip-unneeded "$f"; done
patchelf --set-rpath '$ORIGIN/../lib' $a/usr/bin/ah-player
need() { objdump -T $a/usr/bin/* $a/usr/lib/*.so* $a/usr/lib/programs/* | grep -oE "$1_[0-9.]+" | sort -uV | tail -1; }
for x in GLIBC_2.35 GLIBCXX_3.4.30; do
  g=$(need "${x%_*}"); [[ $(printf '%s\n%s\n' "$g" $x | sort -V | tail -1) == "$x" ]] || { echo "asks for $g, more than 22.04 has" >&2; exit 1; }; echo "asks for $g at most"
done
