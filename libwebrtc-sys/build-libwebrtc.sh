#!/bin/bash
# Builds librove_lwrtc.a: Google's libwebrtc at the milestone the real Roblox 0.751
# client ships (M154, refs/branch-heads/8037, "WebRTC source stamp 2026-08-31T04:07:47",
# matched byte for byte against the string in the client binary) plus shim/rove_lwrtc.cc,
# as ONE complete static library, compiled against OpenSSL 3.5 (rtc_build_ssl=false: the
# real client links "OpenSSL 3.5.0 8 Apr 2025", not BoringSSL).
#
# Targets (third argument, default linux-x64):
#   linux-x64   Ubuntu 24.04 host, the system libstdc++ (use_custom_libcxx=false).
#   mac-arm64   macOS host (Apple Silicon or Intel), the macOS SDK's libc++
#   mac-x64     (use_custom_libcxx=false), compiled by the checkout's own clang. Needs
#               only the Command Line Tools, not Xcode (patches/build-0004).
#               MACOSX_DEPLOYMENT_TARGET (default
#               12.0, the desktop app's minimumSystemVersion) becomes
#               mac_deployment_target. One checkout serves both CPUs: run the script
#               twice with the same <work dir>.
# Other targets need their own args (see the notes at the end).
#
# usage: build-libwebrtc.sh <work dir> <out dir> [target]
#   env: RBX_OPENSSL_DIR (OpenSSL 3.5 static install for the target's CPU; only its
#        headers are read here, the libs are linked later by build.rs), JOBS (default 6)
# Footprint: ~16 GB checkout + ~4 GB build per target; delete <work dir> afterwards, keep
# <out dir>.
set -euo pipefail
WORK=${1:?work dir}
OUT=${2:?out dir}
TARGET=${3:-linux-x64}
HERE=$(cd "$(dirname "$0")" && pwd)
: "${RBX_OPENSSL_DIR:?set RBX_OPENSSL_DIR}"
JOBS=${JOBS:-6}
MAC_MIN=${MACOSX_DEPLOYMENT_TARGET:-12.0}
case "$TARGET" in
  linux-x64) GCLIENT_OS=linux ;;
  mac-arm64 | mac-x64)
    GCLIENT_OS=mac
    [ "$(uname -s)" = Darwin ] || { echo "$TARGET builds on a macOS host" >&2; exit 1; }
    ;;
  *) echo "unknown target $TARGET (linux-x64, mac-arm64, mac-x64)" >&2; exit 1 ;;
esac
[ -f "$HERE/args-$TARGET.gn" ] || { echo "no $HERE/args-$TARGET.gn" >&2; exit 1; }
[ -f "$RBX_OPENSSL_DIR/include/openssl/ssl.h" ] || { echo "no OpenSSL headers in $RBX_OPENSSL_DIR/include" >&2; exit 1; }
sha256() { if command -v sha256sum > /dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
mkdir -p "$WORK" "$OUT"
cd "$WORK"
[ -d depot_tools ] || git clone -q --depth=1 https://chromium.googlesource.com/chromium/tools/depot_tools.git
export PATH=$WORK/depot_tools:$PATH DEPOT_TOOLS_UPDATE=0 DEPOT_TOOLS_METRICS=0
# With updates off, nothing bootstraps depot_tools' own python, which its gn and ninja
# wrappers need (a fresh clone on macOS stops at gn gen without it).
[ -f depot_tools/python3_bin_reldir.txt ] || (cd depot_tools && ./ensure_bootstrap)
mkdir -p webrtc && cd webrtc
cat > .gclient <<EOF
solutions = [{
  "name": "src",
  "url": "https://webrtc.googlesource.com/src.git@refs/branch-heads/8037",
  "deps_file": "DEPS",
  "managed": False,
  "custom_deps": {},
  "custom_vars": {"checkout_android": False, "checkout_ios": False, "checkout_fuchsia": False},
}]
target_os = ["$GCLIENT_OS"]
EOF
# A rerun (or the second CPU) reuses the checkout: undo this script's own edits first,
# or gclient refuses to sync over "uncommitted changes". out/ is kept.
if [ -d src/.git ]; then
  git -C src checkout -q -- .
  git -C src/build checkout -q -- .
  rm -f src/rove
fi
gclient sync --no-history --shallow --nohooks -j 8 -r src@refs/branch-heads/8037
gclient runhooks
cd src
grep -q 'WebRTC source stamp 2026-08-31T04:07:47' call/version.cc
# Rove's shim is built as //rove inside the tree.
ln -sfn "$HERE/shim" rove
# (perl, not sed -i: BSD sed on macOS has no bare -i)
grep -q '//rove:rove_lwrtc' BUILD.gn || perl -pi -e 's|deps = \[ ":webrtc" \]|deps = [ ":webrtc", "//rove:rove_lwrtc" ]|' BUILD.gn
# Patches: 000N-*.patch apply to the webrtc tree, build-*.patch to its build/ (chromium
# build config) checkout. The same set on every target: two libstdc++ build fixes (plain
# C++ fixes, harmless with libc++), the relay-only port allocator, the verbose-only RTCP
# tap, no CREL (inside an is_linux branch, so a no-op on macOS), and the SDK lookup on a
# Mac with only the Command Line Tools (macOS-only scripts, unused on Linux). See each file.
# Every patch must apply (the tree was reset above); a silent skip would ship a library
# without, say, the relay-only port allocator.
for p in "$HERE"/patches/0*.patch; do git apply "$p" || { echo "patch $p does not apply" >&2; exit 1; }; done
for p in "$HERE"/patches/build-*.patch; do git -C build apply "$p" || { echo "patch $p does not apply" >&2; exit 1; }; done
# linux-x64 keeps its old out/rove; every other target has its own, so one checkout can
# hold several builds.
BUILD=out/rove
[ "$TARGET" = linux-x64 ] || BUILD=out/rove-$TARGET
mkdir -p "$BUILD"
sed -e "s|@OPENSSL_INCLUDE@|$RBX_OPENSSL_DIR/include|g" -e "s|@MAC_DEPLOYMENT_TARGET@|$MAC_MIN|g" \
  "$HERE/args-$TARGET.gn" > "$BUILD/args.gn"
gn gen "$BUILD"
nice -n 10 ninja -C "$BUILD" -j "$JOBS" rove:rove_lwrtc
cp "$BUILD/obj/rove/librove_lwrtc.a" "$OUT/"
cp "$HERE/shim/rove_lwrtc.h" "$OUT/"
(cd "$OUT" && sha256 librove_lwrtc.a > librove_lwrtc.a.sha256)
# What it was built from and with.
{
  echo "target:     $TARGET"
  echo "built:      $(date -u '+%Y-%m-%d %H:%M:%S UTC') on $(uname -sm)"
  echo "webrtc:     $(git rev-parse HEAD) (refs/branch-heads/8037), $(grep -o 'WebRTC source stamp [0-9T:-]*' call/version.cc)"
  echo "clang:      $(third_party/llvm-build/Release+Asserts/bin/clang --version | head -1)"
  echo "openssl:    $(grep -o '"OpenSSL [^"]*"' "$RBX_OPENSSL_DIR/include/openssl/opensslv.h" | head -1) ($RBX_OPENSSL_DIR)"
  case "$TARGET" in
    mac-*) echo "macos sdk:  $(xcrun --sdk macosx --show-sdk-version) ($(xcrun --sdk macosx --show-sdk-build-version)), $(cd "$(xcrun --sdk macosx --show-sdk-path)" && pwd -P)"
           echo "deployment: $MAC_MIN" ;;
  esac
  echo "patches:"
  (cd "$HERE/patches" && sha256 *.patch | sed 's/^/  /')
  echo "shim:"
  (cd "$HERE/shim" && sha256 * | sed 's/^/  /')
  echo "args.gn:"
  sed 's/^/  /' "$BUILD/args.gn"
  echo "sha256:     $(cut -d' ' -f1 "$OUT/librove_lwrtc.a.sha256")"
} > "$OUT/build-info.txt"
case "$TARGET" in
  mac-*)
    # Every object must be for this CPU and target exactly the deployment target.
    want=arm64
    [ "$TARGET" = mac-x64 ] && want=x86_64
    got=$(lipo -archs "$OUT/librove_lwrtc.a")
    [ "$got" = "$want" ] || { echo "librove_lwrtc.a is $got, not $want" >&2; exit 1; }
    mins=$(otool -l "$OUT/librove_lwrtc.a" | awk '/LC_BUILD_VERSION/ {b = 1} b && $1 == "minos" {print $2; b = 0}' | sort -u | tr '\n' ' ')
    [ "$mins" = "$MAC_MIN " ] || { echo "objects carry minos $mins(want $MAC_MIN)" >&2; exit 1; }
    ;;
esac
echo "built $OUT/librove_lwrtc.a ($TARGET)"

# Other targets (not built yet; what they need):
# - Windows x64: clang-cl from the checkout, use_custom_libcxx=false (MSVC STL),
#   is_clang=true; OpenSSL built `no-legacy no-module no-apps` (see rbx-rtcio CI notes);
#   rtc_include_internal_audio_device=false keeps the WASAPI/CoreAudio ADM out.
# - Android arm64: target_os="android" with the checkout's NDK (checkout_android=True,
#   +~10 GB); link c++_shared.
# The shim itself is portable C++ (no OS calls besides std::thread).
