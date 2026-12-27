#!/usr/bin/env bash
# What the Windows player plays with, built from fixed versions (called by scripts/windows.sh tools): ffmpeg.exe and ffprobe.exe (LGPL) and
# our own libmpv-2.dll (GPL), by llvm-mingw, everything inside but Windows' own libraries. Nothing here comes ready-made, so the source
# we owe with them is this list, tools/win/iconv-detected.h and this script. The sums are the ones their makers' files had on 22 Dec 2026.
#   AH_CI=1 scripts/windows-tools.sh compiler  (GitHub's machine only, as the next: here everything lies ready)
#   AH_CI=1 scripts/windows-tools.sh fetch
#   scripts/windows-tools.sh build
#   scripts/windows-tools.sh list              what is in it: version, licence, where its source is
# (zlib, uchardet and win-iconv are for subtitles in old encodings, Little CMS for colour profiles.)
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
data="$(cd "$(dirname "$(git -C "$root" rev-parse --path-format=absolute --git-common-dir 2>/dev/null || echo "$root/.git")")" && pwd)"
ci="${AH_CI:-}" x=x86_64-w64-mingw32
if [[ -n "$ci" ]]; then ports="$data/.tools/win" dl="$data/.tools/win/dl" nv="$data/.tools/win/dl"
else ports="$data/../AudiophileHeavenEngine/.tools/ports" dl="$data/../AudiophileHeavenVideoPlayer-Mobile/native/dl" nv="$data/../AudiophileHeavenMusicPlayer-Desktop/.tools/appimage/src"; fi
w="$data/build/win-tools"; own="$w/own"; jobs=$(( $(nproc) > 12 ? 8 : $(nproc) ))
sources="\
686616b7c69eb88d44459391ab25cac13b6647a3b288835c5784e71c1514a5c5 dav1d-1.5.4.tar.xz https://downloads.videolan.org/pub/videolan/dav1d/1.5.4/dav1d-1.5.4.tar.xz
1a4d394ae63d190a526cd052eb4415c156b5c5e2df37efab41a7de0b8fde2433 ffmpeg-9.1.tar.xz https://ffmpeg.org/releases/ffmpeg-9.1.tar.xz
bcfebbfa2b65a6d88dc97ea18117831072373e38b5785a2afb874ed4df5070dd mpv-0.42.0.tar.gz https://github.com/mpv-player/mpv/archive/refs/tags/v0.42.0.tar.gz
2dca25c0e0c837ddf00b52011b3f82cac1e4ddd3ad018227806b0c2288864acc libass-0.17.5.tar.xz https://github.com/libass/libass/releases/download/0.17.5/libass-0.17.5.tar.xz
93cd47eb719c325107f2d3cf087d06299e944c3b48a40b55537302304dea1dd5 freetype-2.15.0.tar.xz https://download.savannah.gnu.org/releases/freetype/freetype-2.15.0.tar.xz
1de5e8073d035388b71d0b2d452b1da1f8caeea8a7702997b401fe1b6250727f fribidi-1.0.18.tar.xz https://github.com/fribidi/fribidi/releases/download/v1.0.18/fribidi-1.0.18.tar.xz
e2ec49090744383cdbe7df808c1cedaafba06a97be8dc4211fe546ba585f12cb harfbuzz-15.2.0.tar.xz https://github.com/harfbuzz/harfbuzz/releases/download/15.2.0/harfbuzz-15.2.0.tar.xz
ac0dcc96c395bc86ff7f86f6b91d8b45bc8c39db775f3f1e73f947a11520737b libunibreak-8.0.1.tar.gz https://github.com/adah1972/libunibreak/releases/download/libunibreak_8_0_1/libunibreak-8.0.1.tar.gz
4f11c512053d7bab8d9e9b89bde3575add3e4c50a383b42ef6cb837035fc5a7c zlib-1.4.tar.xz https://github.com/madler/zlib/releases/download/v1.4/zlib-1.4.tar.xz
e97a60cfc00a1c147a674b097bb1422abd9fa78a2d9ce3f3fdcc2e78a34ac5f0 uchardet-0.0.8.tar.xz https://www.freedesktop.org/software/uchardet/releases/uchardet-0.0.8.tar.xz
18ff5504fa9cc8a2b1f3591180d90ead16c8a2ea78e530523b46eab70e1ca6b9 lcms2-2.20.tar.gz https://github.com/mm2/Little-CMS/releases/download/lcms2.20/lcms2-2.20.tar.gz
"
placebo=f2aaccb203495407c7b7bd5c7d2f931bb4479f5c9f3df00e2487a0b8fe44e568 # libplacebo 7.387.0: its commit and its parts'
winiconv=70a279dcfe6318bbe63e019e33b3230b55c19762 # win-iconv 0.0.11: its commit
# in | version | licence | its source's page
parts="\
libmpv-2.dll | mpv | 0.42.0 | GPL-2.0-or-later | https://github.com/mpv-player/mpv
libmpv-2.dll, ffmpeg.exe, ffprobe.exe | FFmpeg | 9.1 | LGPL-2.1-or-later | https://ffmpeg.org
libmpv-2.dll, ffmpeg.exe, ffprobe.exe | dav1d | 1.5.4 | BSD-2-Clause | https://code.videolan.org/videolan/dav1d
libmpv-2.dll, ffmpeg.exe, ffprobe.exe | zlib | 1.4 | Zlib | https://github.com/madler/zlib
libmpv-2.dll | libplacebo (with glad, fast_float) | 7.387.0 | LGPL-2.1-or-later (MIT, MIT) | https://code.videolan.org/videolan/libplacebo
libmpv-2.dll | libass | 0.17.5 | ISC | https://github.com/libass/libass
libmpv-2.dll | FreeType | 2.15.0 | FTL | https://freetype.org
libmpv-2.dll | HarfBuzz | 15.2.0 | MIT (Old) | https://github.com/harfbuzz/harfbuzz
libmpv-2.dll | FriBidi | 1.0.18 | LGPL-2.1-or-later | https://github.com/fribidi/fribidi
libmpv-2.dll | libunibreak | 8.0.1 | Zlib | https://github.com/adah1972/libunibreak
libmpv-2.dll | uchardet | 0.0.8 | MPL-1.1 or GPL-2.0-or-later or LGPL-2.1-or-later | https://www.freedesktop.org/wiki/Software/uchardet
libmpv-2.dll | win-iconv | 0.0.11 | public domain | https://github.com/win-iconv/win-iconv
libmpv-2.dll | Little CMS | 2.20 | MIT | https://github.com/mm2/Little-CMS
libmpv-2.dll, ffmpeg.exe, ffprobe.exe | nv-codec-headers | 11.1.5.4 | MIT | https://github.com/FFmpeg/nv-codec-headers
every program | mingw-w64 with winpthreads, LLVM's runtime (llvm-mingw) | 20261215 | ZPL-2.1, MIT, Apache-2.0 with LLVM exception | https://github.com/mstorsjo/llvm-mingw"
# (NVIDIA's headers n11.1.5.4, MIT: the maker's archive, or one made from the tag)
nvidia="3651b887e2ada1d71b579b3dea22a7fda74e44919cf70dcff79b5b17fadc2078|d67b9e4abe4f2e9e7555e8120d963057089f477ed0c7181e8f5485ff3ddb1f6d"
die() { echo "windows-tools.sh: $*" >&2; exit 1; }
# where a source lies: with the phone player's, or in our own .tools/win-src
at() { local d; for d in "$dl" "$data/.tools/win-src"; do [[ ! -e "$d/$1" ]] || { echo "$d/$1"; return; }; done; die "no $1"; }
sum() { sha256sum "$1" | cut -d' ' -f1; }
placebo_sum() { (git -C "$1" rev-parse HEAD; git -C "$1" submodule status --recursive | awk '{print $1, $2}') | sha256sum | cut -d' ' -f1; }

case "${1:-}" in
compiler)
  [[ -n "$ci" ]] || die "compiler is for GitHub's machine (AH_CI=1); here it lies in the engine's .tools/ports"
  mkdir -p "$dl" "$ports/llvm-mingw"
  curl -fsSL --retry 3 -o "$dl/llvm-mingw.tar.xz" https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64.tar.xz
  [[ "$(sum "$dl/llvm-mingw.tar.xz")" == 7f4e94c4c3a22644d55d161c15c3c0cb4aae2373a83af87e460bb8c0af7058be ]] || die "the compiler did not come as it was"
  tar -xJf "$dl/llvm-mingw.tar.xz" -C "$ports/llvm-mingw" --strip-components=1; exit ;;
list) echo "$parts"; exit ;;
source)
  # the archives themselves, for whoever gets the program: into the folder named
  mkdir -p "$2"; while read -r s f url; do
    [[ -n "$s" ]] || continue
    a=$(at "$f") && [[ "$(sum "$a")" == "$s" ]] && cp "$a" "$2/" || die "$f is not the one we know"
  done <<< "$sources"
  [[ "$(sum "$nv/nv-codec-headers-11.1.5.4.tar.gz")" =~ ^($nvidia)$ ]] && cp "$nv/nv-codec-headers-11.1.5.4.tar.gz" "$2/" || die "NVIDIA's headers are not the ones we know"
  [[ "$(placebo_sum "$dl/libplacebo-7.387.0")" == "$placebo" ]] || die "libplacebo is not the one we know"
  a=$(at win-iconv-0.0.11) && [[ "$(git -C "$a" rev-parse HEAD)" == "$winiconv" ]] || die "win-iconv is not the one we know"
  tar -C "${a%/*}" --exclude=.git -cJf "$2/win-iconv-0.0.11.tar.xz" win-iconv-0.0.11 && tar -C "$dl" --exclude=.git -cJf "$2/libplacebo-7.387.0.tar.xz" libplacebo-7.387.0; exit ;;
fetch)
  [[ -n "$ci" ]] || die "fetch is for GitHub's machine (AH_CI=1); here nothing is downloaded"
  mkdir -p "$dl"
  while read -r s f url; do
    [[ -n "$s" ]] || continue
    curl -fsSL --proto '=https' --retry 3 -o "$dl/$f" "$url" && [[ "$(sum "$dl/$f")" == "$s" ]] || die "$f did not come as it was"
  done <<< "$sources"
  curl -fsSL --retry 3 -o "$dl/nv-codec-headers-11.1.5.4.tar.gz" https://github.com/FFmpeg/nv-codec-headers/releases/download/n11.1.5.4/nv-codec-headers-11.1.5.4.tar.gz || die "NVIDIA's headers did not come"
  git clone -q --depth 1 --recursive --shallow-submodules --branch v7.387.0 https://code.videolan.org/videolan/libplacebo.git "$dl/libplacebo-7.387.0" || die "libplacebo did not come"
  git clone -q --depth 1 --branch v0.0.11 https://github.com/win-iconv/win-iconv.git "$dl/win-iconv-0.0.11" || die "win-iconv did not come"
  ls "$dl"; exit ;;
build) ;;
*) sed -n 2,7p "$0"; exit 2 ;;
esac

mkdir -p "$own/lib/pkgconfig" "$own/include"
export PATH="$ports/llvm-mingw/bin:$PATH" PKG_CONFIG_LIBDIR="$own/lib/pkgconfig"
hide="-ffile-prefix-map=$w=/usr/src" # (no path of the building computer in what comes out)
args="['-I$own/include', '$hide', '-DHAVE_DXGI_DEBUG_D3D11=1']" # (the last: mpv asks for it only together with its Direct3D output)
# (iconv named here: meson looks for it as a part of the C library, or in the compiler's own folders)
printf '%s\n' '[binaries]' "c = '$x-clang'" "cpp = '$x-clang++'" "ar = 'llvm-ar'" "strip = '$x-strip'" "windres = '$x-windres'" "pkg-config = 'pkg-config'" \
  '[built-in options]' "c_args = $args" "cpp_args = $args" "c_link_args = ['-L$own/lib', '-static', '-liconv']" "cpp_link_args = ['-L$own/lib', '-static', '-liconv']" \
  '[host_machine]' "system = 'windows'" "cpu_family = 'x86_64'" "cpu = 'x86_64'" "endian = 'little'" > "$w/cross.txt"
src() { # name [folder]: its archive checked and unpacked once
  local to="$w/${2:-$1}" f; [[ -e "$to/.whole" ]] && return
  f=$(ls "$dl/$1".tar.* "$data/.tools/win-src/$1".tar.* 2>/dev/null | head -1); [[ -n "$f" ]] || die "no $1"; grep -q "^$(sum "$f") " <<< "$sources" || die "$1 is not the one we know"
  mkdir -p "$to" && tar --no-same-owner -xf "$f" -C "$to" --strip-components=1 && : > "$to/.whole"
}
mes() { # name [options]: a meson project into own/
  # (from there, by short names: mpv writes the whole line down in itself)
  local n=$1 b="$w/$1/b"; shift; [[ -e "$w/$n/.built" ]] && return
  cd "$w" && meson setup $([[ ! -e "$b/build.ninja" ]] || echo --reconfigure) "$n/b" "$n" --cross-file cross.txt --prefix=/ --libdir=lib --buildtype=release --wrap-mode=nodownload "$@" > "$w/$n.log" 2>&1 || { tail -25 "$w/$n.log"; exit 1; }
  { nice ninja -C "$b" -j"$jobs" && DESTDIR="$w/stage/$n" ninja -C "$b" install; } >> "$w/$n.log" 2>&1 || { grep -E "error|undefined" -A4 "$w/$n.log" | head -40; exit 1; }
  take "$n"; : > "$w/$n/.built"; echo "$n"
}
take() { # what a project put into its stage, into own/ (built for "/", so that no path of ours is in it)
  local s="$w/stage/$1" p; [[ ! -d "$s/usr" ]] || s="$s/usr"
  cp -r "$s"/. "$own/"; for p in "$own"/lib/pkgconfig/*.pc; do sed -i "s#^prefix=/\(usr\)\?\$#prefix=$own#" "$p"; done
}
pc() { # name version libs [cflags]: for the ones whose makefile writes none, or a wrong one
  printf '%s\n' "prefix=$own" 'libdir=${prefix}/lib' 'includedir=${prefix}/include' "Name: $1" "Description: $1" "Version: $2" "Libs: -L\${libdir} $3" "Cflags: -I\${includedir}$4" > "$own/lib/pkgconfig/$1.pc"
}
src zlib-1.4
if [[ ! -e "$w/zlib-1.4/.built" ]]; then
  make -C "$w/zlib-1.4" -f win32/Makefile.gcc -j"$jobs" CC=$x-clang AR=llvm-ar RC=$x-windres CFLAGS="-O3 $hide" libz.a > "$w/zlib.log" 2>&1 || { tail -20 "$w/zlib.log"; exit 1; }
  cp "$w/zlib-1.4/libz.a" "$own/lib/" && cp "$w/zlib-1.4/"{zlib,zconf}.h "$own/include/" && pc zlib 1.4 -lz "" && : > "$w/zlib-1.4/.built" && echo zlib-1.4 || exit 1
fi
if [[ ! -e "$w/win-iconv-0.0.11/.built" ]]; then
  a=$(at win-iconv-0.0.11) && [[ "$(git -C "$a" rev-parse HEAD)" == "$winiconv" ]] || die "win-iconv is not the one we know"
  mkdir -p "$w/win-iconv-0.0.11" && cp "$a"/*.{c,h,txt} "$w/win-iconv-0.0.11/" && cp "$root/tools/win/iconv-detected.h" "$w/win-iconv-0.0.11/" && python3 - "$w/win-iconv-0.0.11/win_iconv.c" <<'PY' &&
import sys
p = sys.argv[1]; s = open(p, encoding="utf-8").read()
def put(before, what):
    global s
    if s.count(before) != 1: sys.exit(f"win-iconv is not as we know it: {before!r}")
    s = s.replace(before, what + before)
put("static int\nwin_iconv_open(rec_iconv_t *cd, const char *tocode, const char *fromcode)\n{", '#include "iconv-detected.h"\n\n')
put("    if (cv->codepage == 1200 || cv->codepage == 1201)\n    {\n        cv->mbtowc = utf16_mbtowc;", """    if (cv->codepage == -1 || !IsValidCodePage(cv->codepage))
        if (detected_codepage(name) != -1)
            cv->codepage = detected_codepage(name);
    if (detected_table(cv->codepage))
    {
        cv->mbtowc = table_mbtowc;
        cv->wctomb = table_wctomb;
        cv->mblen = sbcs_mblen;
    }
    else
""")
open(p, "w", encoding="utf-8").write(s)
PY
    (cd "$w/win-iconv-0.0.11" && $x-clang -O2 "$hide" -DWINICONV_CONST= -c win_iconv.c -o win_iconv.o && llvm-ar rcs "$own/lib/libiconv.a" win_iconv.o && cp iconv.h "$own/include/") || exit 1
  : > "$w/win-iconv-0.0.11/.built"; echo win-iconv-0.0.11
fi
src uchardet-0.0.8
if [[ ! -e "$w/uchardet-0.0.8/.built" ]]; then
  (cd "$w/uchardet-0.0.8" && cmake -G Ninja -B b -S . -DCMAKE_SYSTEM_NAME=Windows -DCMAKE_SYSTEM_PROCESSOR=x86_64 -DCMAKE_C_COMPILER=$x-clang -DCMAKE_CXX_COMPILER=$x-clang++ -DCMAKE_RC_COMPILER=$x-windres \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=OFF -DBUILD_BINARY=OFF -DCMAKE_POLICY_VERSION_MINIMUM=3.5 "-DCMAKE_CXX_FLAGS=$hide" &&
    ninja -C b libuchardet && DESTDIR="$w/stage/uchardet-0.0.8" ninja -C b install) > "$w/uchardet.log" 2>&1 || { tail -20 "$w/uchardet.log"; exit 1; }
  # (LLVM's C++ library, not GNU's as its own .pc says)
  take uchardet-0.0.8; pc uchardet 0.0.8 "-luchardet -lc++" /uchardet; : > "$w/uchardet-0.0.8/.built"; echo uchardet-0.0.8
fi
src lcms2-2.20; mes lcms2-2.20 -Ddefault_library=static -Dtests=disabled -Djpeg=disabled -Dtiff=disabled -Dutils=false -Dfastfloat=false -Dthreaded=false
src dav1d-1.5.4; mes dav1d-1.5.4 -Ddefault_library=static -Denable_tools=false -Denable_tests=false
src fribidi-1.0.18; mes fribidi-1.0.18 -Ddefault_library=static -Ddocs=false -Dtests=false -Dbin=false
src freetype-2.15.0; mes freetype-2.15.0 -Ddefault_library=static -Dzlib=system -Dpng=disabled -Dbzip2=disabled -Dbrotli=disabled -Dharfbuzz=disabled
src harfbuzz-15.2.0; mes harfbuzz-15.2.0 -Ddefault_library=static -Dtests=disabled -Ddocs=disabled -Dutilities=disabled -Dglib=disabled -Dgobject=disabled -Dcairo=disabled -Dicu=disabled -Dfreetype=enabled -Dsubset=disabled
src libunibreak-8.0.1
if [[ ! -e "$w/libunibreak-8.0.1/.built" ]]; then
  (cd "$w/libunibreak-8.0.1" && CC=$x-clang AR=llvm-ar RANLIB=llvm-ranlib CFLAGS="-O2 $hide" ./configure --host=$x --prefix=/usr --disable-shared --enable-static && make -j"$jobs" && make install DESTDIR="$w/stage/libunibreak-8.0.1") > "$w/libunibreak.log" 2>&1 || { tail -20 "$w/libunibreak.log"; exit 1; }
  take libunibreak-8.0.1; : > "$w/libunibreak-8.0.1/.built"; echo libunibreak-8.0.1
fi
src libass-0.17.5; mes libass-0.17.5 -Ddefault_library=static -Dfontconfig=disabled -Ddirectwrite=enabled -Dlibunibreak=enabled
if [[ ! -e "$w/libplacebo-7.387.0/.whole" ]]; then
  [[ "$(placebo_sum "$dl/libplacebo-7.387.0")" == "$placebo" ]] || die "libplacebo is not the one we know"
  mkdir -p "$w/libplacebo-7.387.0"; tar -C "$dl/libplacebo-7.387.0" --exclude=.git -cf - . | tar --no-same-owner -xf - -C "$w/libplacebo-7.387.0"; : > "$w/libplacebo-7.387.0/.whole"
fi
mes libplacebo-7.387.0 -Ddefault_library=static -Dvulkan=disabled -Dopengl=enabled -Dlcms=disabled -Dshaderc=disabled -Dglslang=disabled -Dd3d11=disabled -Dlibdovi=disabled -Dxxhash=disabled -Dunwind=disabled -Ddemos=false -Dtests=false
if [[ ! -e "$own/lib/pkgconfig/ffnvcodec.pc" ]]; then
  n=nv-codec-headers-11.1.5.4; [[ "$(sum "$nv/$n.tar.gz")" =~ ^($nvidia)$ ]] || die "NVIDIA's headers are not the ones we know"
  mkdir -p "$w/$n"; tar --no-same-owner -xf "$nv/$n.tar.gz" -C "$w/$n" --strip-components=1; make -C "$w/$n" PREFIX="$own" install > "$w/nv.log" || exit 1
fi
# FFmpeg: any film or song read, a picture as PNG, plain samples, a part copied into a new file; Windows' and NVIDIA's decoders. No GPL
# or non-free part, no network, nothing found by itself.
src ffmpeg-9.1
if [[ ! -e "$w/ffmpeg-9.1/.built" ]]; then
  cd "$w/ffmpeg-9.1"
  ./configure --prefix=/usr --enable-cross-compile --cross-prefix=$x- --cc=$x-clang --cxx=$x-clang++ --ar=llvm-ar --ranlib=llvm-ranlib --nm=llvm-nm --target-os=mingw32 --arch=x86_64 \
    --pkg-config=pkg-config --pkg-config-flags=--static --disable-autodetect --disable-network --disable-doc --disable-ffplay --disable-debug --disable-avdevice --enable-static --disable-shared \
    --enable-zlib --enable-libdav1d --enable-d3d11va --enable-dxva2 --enable-ffnvcodec --enable-cuvid --enable-nvdec \
    --extra-cflags=-I../own/include --extra-ldflags="-L../own/lib -static" > ../ffmpeg.log 2>&1 || { tail -5 ../ffmpeg.log; tail -30 ffbuild/config.log; exit 1; }
  { nice make -j"$jobs" && make install-libs install-headers DESTDIR="$w/stage/ffmpeg-9.1"; } >> ../ffmpeg.log 2>&1 || { grep -E "error" -A4 ../ffmpeg.log | tail -40; exit 1; }
  take ffmpeg-9.1; : > .built; echo ffmpeg-9.1
fi
# mpv, as in the AppImage: only what the player calls, and Windows' own sound output
src mpv-0.42.0
if [[ ! -e "$w/mpv-0.42.0/.patched" ]]; then
  # (its Direct3D filter is built even without the Direct3D output whose parts it calls; the player uses neither)
  sed -i "/'video\/d3d.c',\$/{N;s/,\n *'video\/filter\/vf_d3d11vpp.c')/)/}" "$w/mpv-0.42.0/meson.build"
  sed -i '/^#if HAVE_D3D_HWACCEL$/{N;s/^#if HAVE_D3D_HWACCEL\n    &vf_d3d11vpp,/#if 0\n    \&vf_d3d11vpp,/}' "$w/mpv-0.42.0/filters/user_filters.c"
  ! grep -q vf_d3d11vpp "$w/mpv-0.42.0/meson.build" && grep -A1 "^#if 0" "$w/mpv-0.42.0/filters/user_filters.c" | grep -q vf_d3d11vpp || die "mpv is not as the patch expects it"
  : > "$w/mpv-0.42.0/.patched"
fi
off=(d3d11 direct3d egl-angle egl-angle-lib egl-angle-win32 vulkan shaderc spirv-cross win32-smtc lua javascript libarchive rubberband zimg libbluray dvdnav cdda openal sixel caca vapoursynth
  libcurl libavdevice jpeg manpage-build subrandr amf vaapi)
mes mpv-0.42.0 -Dlibmpv=true -Dcplayer=false -Dgpl=true -Dtests=false -Dbuild-date=false -Ddefault_library=shared -Dprefer_static=true -Dgl=enabled -Dgl-win32=enabled -Dplain-gl=enabled \
  -Dgl-dxinterop=enabled -Dd3d-hwaccel=enabled -Dd3d9-hwaccel=enabled -Dgl-dxinterop-d3d9=enabled -Dcuda-hwaccel=enabled -Dcuda-interop=enabled -Dwasapi=enabled -Dwin32-threads=enabled -Dzlib=enabled -Diconv=enabled -Duchardet=enabled -Dlcms2=enabled \
  $(printf " -D%s=disabled" "${off[@]}")
mkdir -p "$w/bin/licenses"; cp "$w"/ffmpeg-9.1/{ffmpeg,ffprobe}.exe "$own/bin/libmpv-2.dll" "$w/bin/"; llvm-strip "$w/bin/"*.exe "$w/bin/"*.dll
l() { cp "$w/$1" "$w/bin/licenses/$2.txt" || die "no licence $1"; }
l ffmpeg-9.1/COPYING.LGPLv2.1 ffmpeg-LGPL-2.1; l dav1d-1.5.4/COPYING dav1d; l mpv-0.42.0/LICENSE.GPL mpv-GPL-2.0; l libass-0.17.5/COPYING libass; l freetype-2.15.0/docs/FTL.TXT freetype
l ffmpeg-9.1/LICENSE.md ffmpeg-about; l ffmpeg-9.1/CREDITS ffmpeg-credits; l mpv-0.42.0/Copyright mpv-copyright; l mpv-0.42.0/LICENSE.LGPL mpv-LGPL-2.1
l zlib-1.4/LICENSE zlib; l uchardet-0.0.8/COPYING uchardet; l lcms2-2.20/LICENSE lcms2; l win-iconv-0.0.11/readme.txt win-iconv
l libplacebo-7.387.0/3rdparty/glad/LICENSE glad; l libplacebo-7.387.0/3rdparty/fast_float/LICENSE-MIT fast_float
sed -n '1,/\*\//p' "$w/nv-codec-headers-11.1.5.4/include/ffnvcodec/dynlink_loader.h" > "$w/bin/licenses/nv-codec-headers.txt"
m="$ports/llvm-mingw/$x/share/mingw32"
{ cp "$m/COPYING" "$w/bin/licenses/mingw-w64.txt" && cp "$m/COPYING.MinGW-w64-runtime.txt" "$w/bin/licenses/mingw-w64-runtime.txt" && cp "$m/COPYING.winpthreads.txt" "$w/bin/licenses/winpthreads.txt"; } || die "no licence of Windows' runtime"
cp "$ports/llvm-mingw/LICENSE.TXT" "$w/bin/licenses/llvm-mingw.txt" || die "no licence of the compiler's runtime"
l fribidi-1.0.18/COPYING fribidi-LGPL-2.1; l harfbuzz-15.2.0/COPYING harfbuzz; l libunibreak-8.0.1/LICENCE libunibreak; l libplacebo-7.387.0/LICENSE libplacebo-LGPL-2.1
# (on GitHub only this folder's: the compiler was built there too, and names that machine's home)
ours="$HOME"; [[ -z "$ci" ]] || ours="$data"
# (counted, not "grep -q": that one stops early, which pipefail takes for a failure, and the check passed everything)
for f in "$w/bin/"*.exe "$w/bin/"*.dll; do
  n=$(strings -n 8 "$f" | grep -cF -- "$ours"); [[ "$n" == 0 ]] || die "a path of this computer $n times in $f: $(strings -n 8 "$f" | grep -oE -m1 ".{0,40}$ours.{0,120}")"
done
ls -la "$w/bin"
