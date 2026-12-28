#!/bin/bash
# Builds librove_lwrtc.a: Google's libwebrtc at the milestone the real Roblox 0.751
# client ships (M154, refs/branch-heads/8037, "WebRTC source stamp 2026-08-31T04:07:47",
# matched byte for byte against the string in the client binary) plus shim/rove_lwrtc.cc,
# as ONE complete static library, compiled against OpenSSL 3.5 (rtc_build_ssl=false: the
# real client links "OpenSSL 3.5.0 8 Apr 2025", not BoringSSL).
#
# Linux x64 only so far (Ubuntu 24.04, libstdc++, use_custom_libcxx=false). Other targets
# need their own args (see the notes at the end).
#
# usage: build-libwebrtc.sh <work dir> <out dir>
#   env: RBX_OPENSSL_DIR (OpenSSL 3.5 static install), JOBS (default 6)
# Footprint: ~16 GB checkout + ~4 GB build; delete <work dir> afterwards, keep <out dir>.
set -euo pipefail
WORK=${1:?work dir}
OUT=${2:?out dir}
HERE=$(cd "$(dirname "$0")" && pwd)
: "${RBX_OPENSSL_DIR:?set RBX_OPENSSL_DIR}"
JOBS=${JOBS:-6}
mkdir -p "$WORK" "$OUT"
cd "$WORK"
[ -d depot_tools ] || git clone -q --depth=1 https://chromium.googlesource.com/chromium/tools/depot_tools.git
export PATH=$WORK/depot_tools:$PATH DEPOT_TOOLS_UPDATE=0 DEPOT_TOOLS_METRICS=0
mkdir -p webrtc && cd webrtc
cat > .gclient <<'EOF'
solutions = [{
  "name": "src",
  "url": "https://webrtc.googlesource.com/src.git@refs/branch-heads/8037",
  "deps_file": "DEPS",
  "managed": False,
  "custom_deps": {},
  "custom_vars": {"checkout_android": False, "checkout_ios": False, "checkout_fuchsia": False},
}]
target_os = ["linux"]
EOF
gclient sync --no-history --shallow --nohooks -j 8 -r src@refs/branch-heads/8037
gclient runhooks
cd src
grep -q 'WebRTC source stamp 2026-08-31T04:07:47' call/version.cc
# Rove's shim is built as //rove inside the tree.
ln -sfn "$HERE/shim" rove
grep -q '//rove:rove_lwrtc' BUILD.gn || sed -i 's|deps = \[ ":webrtc" \]|deps = [ ":webrtc", "//rove:rove_lwrtc" ]|' BUILD.gn
# Patches: 000N-*.patch apply to the webrtc tree, build-*.patch to its build/ (chromium
# build config) checkout. They only make it build against libstdc++ and link with
# mold/ld (no behaviour change): see each file.
for p in "$HERE"/patches/0*.patch; do git apply --check "$p" 2>/dev/null && git apply "$p"; done
for p in "$HERE"/patches/build-*.patch; do git -C build apply --check "$p" 2>/dev/null && git -C build apply "$p"; done
mkdir -p out/rove
sed "s|@OPENSSL_INCLUDE@|$RBX_OPENSSL_DIR/include|g" "$HERE/args-linux-x64.gn" > out/rove/args.gn
gn gen out/rove
nice -n 10 ninja -C out/rove -j "$JOBS" rove:rove_lwrtc
cp out/rove/obj/rove/librove_lwrtc.a "$OUT/"
cp "$HERE/shim/rove_lwrtc.h" "$OUT/"
sha256sum "$OUT/librove_lwrtc.a" > "$OUT/librove_lwrtc.a.sha256"
echo "built $OUT/librove_lwrtc.a"

# Other targets (not built yet; what they need):
# - macOS arm64/x64: target_os="mac", use_custom_libcxx=false links the system libc++;
#   OpenSSL 3.5 static per arch; frameworks as in build.rs.
# - Windows x64: clang-cl from the checkout, use_custom_libcxx=false (MSVC STL),
#   is_clang=true; OpenSSL built `no-legacy no-module no-apps` (see rbx-rtcio CI notes);
#   rtc_include_internal_audio_device=false keeps the WASAPI/CoreAudio ADM out.
# - Android arm64: target_os="android" with the checkout's NDK (checkout_android=True,
#   +~10 GB); link c++_shared.
# The shim itself is portable C++ (no OS calls besides std::thread).
