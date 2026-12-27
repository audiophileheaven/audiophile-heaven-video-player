#!/usr/bin/env bash
# The player for Windows, built and tried here: `build` compiles it with the engine repository's tools and the
# libmpv that `tools` made; `run` starts it under Wine inside the display it is called in, which has to be a
# headless one (scripts/headless.sh), with a Wine of its own and no sound. A release is never built this way.
#   scripts/windows.sh tools     ffmpeg.exe, ffprobe.exe and libmpv-2.dll (first, once: scripts/windows-tools.sh)
#   scripts/windows.sh build
#   scripts/windows.sh package   a folder that needs no installing, its zip and the source that has to be offered with it, into build/windows/
#   scripts/windows.sh source COMMIT FOLDER   that source alone (for a program built on GitHub)
# Anywhere else than on the computer it was written on, first of all: export AH_CI=1. Then, on Ubuntu 24.04 or its like, with Rust from rustup:
#   sudo apt install nasm meson ninja-build libarchive-tools cmake python3; rustup target add x86_64-pc-windows-gnullvm
#   scripts/windows.sh fetch       the compiler and the libraries' sources, from their makers, by their checksums
#   scripts/windows.sh tools; scripts/windows.sh build; AH_RELEASE=0.9.0 scripts/windows.sh package
#   scripts/headless.sh -W 1920 -H 1080 -r 60 -w -- scripts/windows.sh run --test-script FILE film.mkv
set -uo pipefail
root="$(cd "$(dirname "$0")/.." && pwd)"
data="$(cd "$(dirname "$(git -C "$root" rev-parse --path-format=absolute --git-common-dir 2>/dev/null || echo "$root/.git")")" && pwd)"
ci="${AH_CI:-}"
engine="$(dirname "$data")/AudiophileHeavenEngine"
if [[ -n "$ci" ]]; then ports="$data/.tools/win"; else ports="$engine/.tools/ports"; fi
mpv="$data/build/win-tools" # own/lib: to link with; bin: what goes beside the player
target=x86_64-pc-windows-gnullvm
copy="$data/build/win-src"
exe="$data/build/target-win/$target/release/ah-player.exe"
# the compiler for Windows, and cargo's own places (here: this repository's, and never the network)
tools_env() {
  if [[ -z "$ci" ]]; then
    source "$engine/tools/env.sh"; source "$engine/tools/env-ports.sh"
    export CARGO_HOME="$data/.tools/cargo" CARGO_BUILD_JOBS=8; offline=--offline
  else
    export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"; offline=--locked
    local b="$ports/llvm-mingw/bin"
    export CARGO_TARGET_X86_64_PC_WINDOWS_GNULLVM_LINKER="$b/x86_64-w64-mingw32-clang" AR_x86_64_pc_windows_gnullvm="$b/llvm-ar"
    export CC_x86_64_pc_windows_gnullvm="$b/x86_64-w64-mingw32-clang" CXX_x86_64_pc_windows_gnullvm="$b/x86_64-w64-mingw32-clang++"
  fi
}
# (a released version is called by its number alone, and its commit is the tag of the public source: AH_RELEASE=0.9.0, only if that is what Cargo.toml says)
version_of() {
  if [[ -n "${AH_RELEASE:-}" ]]; then
    grep -qx "version = \"$AH_RELEASE\"" "$root/Cargo.toml" || { echo "windows.sh: AH_RELEASE=$AH_RELEASE is not the version in Cargo.toml" >&2; exit 1; }
    echo "$AH_RELEASE"; return
  fi
  echo "$(git -C "$root" show "$1:Cargo.toml" | sed -n 's/^version = "\(.*\)"/\1/p' | head -1).r$(git -C "$root" rev-list --count "$1").g$(git -C "$root" rev-parse --short "$1")"
}
public=https://github.com/audiophileheaven/audiophile-heaven-video-player
# COMMIT VERSION FOLDER: what the GPL and the LGPL ask for, the whole source beside the program
source_archive() {
  "$root/tools/private-words.sh" "$1" || return 1
  local s="$3/Audiophile-Heaven-Video-Player-$2-source"; mkdir -p "$s"
  # (what it is built from and with; docs/, tests/ and the notes for working on it are no part of that)
  git -C "$root" archive --format=tar.gz --prefix=player/ -o "$s/player-$2.tar.gz" "$1" \
    Cargo.toml Cargo.lock LICENSE app crates third_party shaders packaging scripts tools/win tools/notices.py && TAR_OPTIONS="--owner=0 --group=0 --numeric-owner --sort=name" "$root/scripts/windows-tools.sh" source "$s" || return 1 # (or an archive names who packed it)
  tar -C "$3" --owner=0 --group=0 --numeric-owner -cf "$s.tar" "${s##*/}" && rm -r "${s:?}"
}
case "${1:-}" in
source)
  # COMMIT FOLDER: the source archive alone, for a program GitHub built from that commit
  mkdir -p "${3:?the folder}"; source_archive "$2" "$(version_of "$2")" "$(cd "$3" && pwd)" && ls -la "$3"/*-source.tar
  ;;
fetch)
  # (here everything lies ready, and nothing is downloaded)
  [[ -n "$ci" ]] || { echo "windows.sh: fetch is for GitHub's machine (AH_CI=1)" >&2; exit 2; }
  "$root/scripts/windows-tools.sh" compiler || exit 1
  [[ -e "$mpv/bin/libmpv-2.dll" ]] || "$root/scripts/windows-tools.sh" fetch
  ;;
build)
  # Nothing is downloaded: cargo asks for the package `schannel`, which no part of the player uses on Windows
  # (rustls-native-certs is for unix), so a throwaway copy of the source names an empty one.
  mkdir -p "$copy/.cargo" "$data/build/win-stub/src"
  rsync -a --delete --exclude .git --exclude target --exclude /build --exclude .cargo --exclude .tools "$root/" "$copy/"
  if [[ -z "$ci" ]]; then
    printf '[package]\nname = "schannel"\nversion = "0.1.30"\nedition = "2021"\n' > "$data/build/win-stub/Cargo.toml"
    echo 'compile_error!("a stand-in: scripts/windows.sh");' > "$data/build/win-stub/src/lib.rs"
    printf '[patch.crates-io]\nschannel = { path = "%s" }\n' "$data/build/win-stub" > "$copy/.cargo/config.toml"
  fi
  tools_env
  export CARGO_TARGET_DIR="$data/build/target-win" RUSTFLAGS="-L native=$mpv/own/lib"
  # (no path of this computer in the program: they stand in its error texts)
  RUSTFLAGS+=" --remap-path-prefix=$HOME=/usr/src --remap-path-prefix=$CARGO_HOME=/usr/src/cargo --remap-path-prefix=$copy=/usr/src/ah-player"
  export PATH="$ports/llvm-mingw/bin:$PATH"
  cd "$copy" && nice cargo build --release $offline --target $target -p ah-player && ls -la "$exe"
  ;;
tools)
  "$root/scripts/windows-tools.sh" build
  ;;
package)
  name="Audiophile Heaven Video Player"
  version="$(version_of HEAD)" || exit 1
  to="$data/build/windows/$version"; f="$to/$name"
  [[ -e "$to" ]] && { echo "windows.sh: $to is there already" >&2; exit 1; }
  mkdir -p "$f/data/fonts" "$f/licenses"
  cp "$exe" "$f/$name.exe"; cp "$mpv/bin/"{ffmpeg.exe,ffprobe.exe,libmpv-2.dll} "$root/packaging/windows/Read me.txt" "$f/" || exit 1
  cp -r "$root/shaders" "$f/data/"; cp "$root"/app/ah-player/ui/fonts/Manrope-{wght,Bold}.ttf "$f/data/fonts/"
  cp "$root/LICENSE" "$f/licenses/GPL-3.0.txt"; for l in artcnn fsrcnnx; do cp "$root/shaders/$l/LICENSE" "$f/licenses/$l.txt"; done
  cp "$root"/app/ah-player/ui/fonts/*-OFL.txt "$f/licenses/"; cp "$root/crates/heaven-vis/LICENSE" "$f/licenses/heaven-vis-MPL-2.0.txt"
  cp "$root/crates/ah-platform/LICENSE" "$f/licenses/ah-platform-MPL-2.0.txt"
  cp "$mpv/bin/licenses/"*.txt "$f/licenses/"
  { echo "What this folder is built from ($version), at these versions and nothing newer:"; echo
    echo "- $name.exe: the player itself, $([[ -n "${AH_RELEASE:-}" ]] && echo "GPL-3.0, the tag v$version of $public" || echo "GPL-3.0-or-later, commit $(git -C "$root" rev-parse HEAD)"); the crates in it: \"Rust crates.txt\", https://crates.io"
    "$root/scripts/windows-tools.sh" list | awk -F' \\| ' '{printf "- %s %s (%s), in %s: %s\n", $2, $3, $4, $1, $5}'
    echo "- the compilers: clang of the llvm-mingw above, $(tools_env; rustc -V)"
    echo; echo "All of it but the crates and the compilers is in the archive $([[ -n "${AH_RELEASE:-}" ]] && echo "audiophile-heaven-video-player-$version-windows-sources.tar" || echo "Audiophile-Heaven-Video-Player-$version-source.tar"), which is offered wherever this"
    echo "folder is. How it is built: scripts/windows.sh and scripts/windows-tools.sh in there."; } > "$f/licenses/Sources.txt"
  # the crates' own notices, and Rust's (from the copy that was built: scripts/windows.sh build)
  (tools_env; [[ -n "$ci" ]] || export CARGO_NET_OFFLINE=true
    python3 "$root/tools/notices.py" $target "$f/licenses/Rust crates.txt" "$copy") || exit 1
  # (counted: "grep -q" stops early, which pipefail takes for a failure)
  ours="$([[ -n "$ci" ]] && echo "$data" || echo "$HOME")"
  for p in "$f/"*.exe "$f/"*.dll; do n=$(strings -n 8 "$p" | grep -cF -- "$ours"); [[ "$n" == 0 ]] || { echo "windows.sh: a path of this computer $n times in $p" >&2; exit 1; }; done
  (cd "$to" && bsdtar --uid 0 --gid 0 -a -cf "Audiophile-Heaven-Video-Player-$version-windows-x64.zip" "$name")
  if [[ -z "$ci" ]]; then
    source_archive HEAD "$version" "$to" || exit 1
  fi
  du -sh "$f" "$to"/*.zip "$to"/*.tar 2>/dev/null; echo "$f"
  ;;
run)
  shift
  # never the desktop you work at: only inside scripts/headless.sh, whose isolated.sh has checked
  # the display
  [[ "${AH_ISOLATED:-}" == 1 && "${DISPLAY:-}" == :[0-9]* ]] || { echo "windows.sh: only inside scripts/headless.sh" >&2; exit 2; }
  export WINEPREFIX="${WINEPREFIX:-$data/build/wine}" WINEDEBUG="${WINEDEBUG:--all}" WINEDLLOVERRIDES="winemenubuilder.exe=d;mscoree=d;mshtml=d"
  # (a package has to bring all it needs: EXE= starts one)
  [[ -n "${EXE:-}" ]] || export WINEPATH="Z:$ports/llvm-mingw/x86_64-w64-mingw32/bin;Z:$mpv/bin"
  unset WAYLAND_DISPLAY DBUS_SESSION_BUS_ADDRESS PIPEWIRE_REMOTE
  export PULSE_SERVER=unix:/nonexistent ALSA_CONFIG_PATH=/dev/null
  # (its own home: Wine links Pictures and Downloads to the ones in $HOME)
  export HOME="$WINEPREFIX/home"
  mkdir -p "$WINEPREFIX" "$HOME"
  # OpenGL through GLX: Wine's newer way (EGL) finds none on an NVIDIA card in here
  [[ -e "$WINEPREFIX/.glx" ]] || { wine reg add 'HKCU\Software\Wine\X11 Driver' /v UseEGL /t REG_SZ /d N /f > /dev/null 2>&1; touch "$WINEPREFIX/.glx"; }
  exec wine "${EXE:-$exe}" "$@"
  ;;
*) sed -n 2,12p "$0"; exit 2 ;;
esac
