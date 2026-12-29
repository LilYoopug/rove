#!/usr/bin/env bash
# Run the env logger corpus through fresh offline sandbox workers and check expected.json.
#
#   tools/run-corpus.sh [--worker BIN] [--mode envlog|plain|both|validate] [--only GLOB]...
#                       [--jobs N] [--out DIR] [--no-fake-cookie] [--include-slow] [--list]
#
#   envlog    (default) env-log each script and check flags/categories/callees/.lua/leaks
#   both      envlog, plus a plain run of the compare_plain scripts (I1: PROBE| lines equal)
#   plain     no env logging: checks the corpus itself runs in today's sandbox
#   validate  no worker: checks expected.json against the scripts and the schema enums
#
# The worker is an embedded-worker rove-terminal (cargo build --release --locked
# --manifest-path terminal/Cargo.toml --features embedded-worker). Default: $ROVE_WORKER,
# else the envlog worker worktree's build, else ~/rove-upstream's.
# Every worker gets a dead SOCKS proxy, so no script can reach the network.
# Exit: 0 all pass, 1 failures or invalid corpus, 2 no env logger in the worker (all SKIP).
set -euo pipefail
here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
if [[ -z "${ROVE_WORKER:-}" ]]; then
  for cand in \
    "$HOME/rove-upstream/.claude/worktrees/envlog-worker/terminal/target/release/rove-terminal" \
    "$HOME/relcheck/envlog/target/release/rove-terminal" \
    "$HOME/rove-upstream/terminal/target/release/rove-terminal"; do
    if [[ -x "$cand" ]]; then export ROVE_WORKER="$cand"; break; fi
  done
fi
command -v zstd >/dev/null || { echo "run-corpus: needs the zstd CLI (apt install zstd)" >&2; exit 1; }
exec python3 -I "$here/corpus_driver.py" "$@"
