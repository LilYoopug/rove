#!/bin/bash
# usage: runall.sh <worker> <outroot> [files...]  runs each test through the env logger (3 at a time)
W=$1; O=$2; shift 2
run1() { f=$1; b=$(basename $f .luau); mkdir -p $O/$b; timeout 300 python3 ~/relcheck/envfix3/repro/run.py $f $O/$b 2 40 0 $W > $O/$b.run 2>&1; }
export -f run1; export W O
printf '%s\n' "$@" | xargs -P 3 -I{} bash -c 'run1 {}'
for f in "$@"; do b=$(basename $f .luau); echo "== $b $(sed -n 3p $O/$b/envlog.lua | grep -o '[0-9,.]* \(ms\|s\), ended: [a-z]*')"; grep -h '^\(CRYPTO\|RECON\|Ciphertext\|Encrypted\|Decrypted\)' $O/$b/output.txt | cut -c1-100; done
