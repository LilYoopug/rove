#!/usr/bin/env bash
# Rove's stand-alone command-line download for Linux: rove-linux-x64.tar.gz.
#
#   scripts/release/linux/cli-archive.sh SOURCE_DIR ROVE WORKER OUT.tar.gz
#
# SOURCE_DIR is the Rove source tree the two programs were built from, ROVE the
# built `rove` and WORKER the built session worker (`rove-terminal`, built with
# --features embedded-worker). OUT.tar.gz unpacks to one folder:
#   rove-linux-x64/rove
#   rove-linux-x64/rove-session-worker
#   rove-linux-x64/data/vendor/roblox-player-scripts-751/
#
# The data folder is what lets the download run scripts. Both programs load the
# Roblox PlayerScripts they are pinned to from `data/` beside themselves, or
# from ROVE_DATA_ROOT. Without it they only know the source tree they were
# built from, which no user has (rust-client/src/runtime_sources.rs,
# require_data_root): the bare binaries cannot run a script.
#
# Before this returns, the archive is unpacked again and checked: it holds
# nothing outside its one folder, both programs are there and executable, and
# the data folder is the same, file for file, as SOURCE_DIR's. With
# SOURCE_DATE_EPOCH set, the same inputs give the same bytes.
set -euo pipefail

NAME=rove-linux-x64
BUNDLE=vendor/roblox-player-scripts-751

if [ $# -ne 4 ]; then
  awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "${BASH_SOURCE[0]}" >&2
  exit 2
fi

fail() {
  echo "cli-archive: $*" >&2
  exit 1
}

is_elf() {
  [ "$(head -c 4 "$1" 2>/dev/null | od -An -c | tr -d ' \n')" = '177ELF' ]
}

src="$(cd "$1" && pwd)" || fail "$1 is not a folder"
rove=$2
worker=$3
out=$4

[ -d "$src/$BUNDLE" ] || fail "$src has no $BUNDLE"
for f in provenance.json bytecode-v6-manifest.json; do
  [ -s "$src/$BUNDLE/$f" ] || fail "$src/$BUNDLE/$f is missing: the PlayerScripts bundle is incomplete"
done
is_elf "$rove" || fail "$rove is not a Linux program"
is_elf "$worker" || fail "$worker is not a Linux program"

tmp="$(mktemp -d)"
# Whatever stops this script, no half-made archive is left beside the output.
trap 'rm -rf "$tmp"; rm -f "$out.tmp"' EXIT

# ------------------------------------------------------------------ the folder
root="$tmp/pack/$NAME"
mkdir -p "$root/data/vendor"
install -m 0755 "$rove" "$root/rove"
install -m 0755 "$worker" "$root/rove-session-worker"
cp -R "$src/$BUNDLE" "$root/data/vendor/"
find "$root/data" -type d -exec chmod 0755 {} +
find "$root/data" -type f -exec chmod 0644 {} +

# ----------------------------------------------------------------- the archive
mtime=()
if [ -n "${SOURCE_DATE_EPOCH:-}" ]; then
  mtime=(--mtime="@$SOURCE_DATE_EPOCH")
fi
mkdir -p "$(dirname "$out")"
tar -C "$tmp/pack" --sort=name --owner=0 --group=0 --numeric-owner "${mtime[@]}" -cf - "$NAME" |
  gzip -n -9 > "$out.tmp"

# ------------------------------------------------------------------- the check
# The whole listing is read before it is searched. Searching the pipe directly
# would let grep stop at the first stray name while tar is still writing, and
# under pipefail tar's broken pipe would then read as "nothing found".
tar -tzf "$out.tmp" > "$tmp/listing"
if grep -qv "^$NAME/" "$tmp/listing"; then
  rm -f "$out.tmp"
  fail "the archive holds something outside $NAME/"
fi
mkdir "$tmp/check"
tar -C "$tmp/check" -xzf "$out.tmp"
got="$tmp/check/$NAME"
for f in rove rove-session-worker; do
  if [ ! -x "$got/$f" ] || ! is_elf "$got/$f"; then
    rm -f "$out.tmp"
    fail "$NAME/$f is missing from the archive, or is not executable"
  fi
done
if ! cmp -s "$rove" "$got/rove" || ! cmp -s "$worker" "$got/rove-session-worker"; then
  rm -f "$out.tmp"
  fail "a program in the archive differs from the one it was made from"
fi
if ! diff -r "$src/$BUNDLE" "$got/data/$BUNDLE" > "$tmp/data.diff"; then
  head -n 20 "$tmp/data.diff" >&2
  rm -f "$out.tmp"
  fail "$NAME/data/$BUNDLE differs from $src/$BUNDLE"
fi

mv -f "$out.tmp" "$out"
echo "$out: $(du -h "$out" | cut -f 1), $(find "$got/data" -type f | wc -l) data files, unpacks to $NAME/"
