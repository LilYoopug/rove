#!/bin/bash
# Makes the obfuscator samples of the corpus (s70-s79 and their fixtures) from our own sources.
# Needs: lua5.1 + luac5.1 (apt), a Prometheus checkout (open source, github.com/prometheus-lua/Prometheus)
# in $PROMETHEUS. Nothing is downloaded or run from anywhere else.
set -e
cd "$(dirname "$0")"; O=$PWD; C=$(cd ../.. && pwd)
: "${PROMETHEUS:?set PROMETHEUS to a Prometheus checkout}"
T=$(mktemp -d); trap 'rm -rf $T' EXIT
prom() { lua5.1 "$O/prom-preset.lua" "$PROMETHEUS" $1 > $T/cfg-$1.lua; (cd "$PROMETHEUS" && lua5.1 cli.lua --nocolors --config $T/cfg-$1.lua "$O/$2" --out "$3" >/dev/null); }
hdr() { printf -- '-- %s\n' "$1"; cat "$2"; }
python3 to51.py src/obf-base.luau $T/base51.lua
python3 to51.py src/loader-payload.luau $T/payload51.lua
python3 to51.py $C/scripts/s60-lt-plain.luau $T/s60.lua
prom Weak src/obf-base.luau $T/weak.lua;     hdr "Corpus s70: tools/obf/src/obf-base.luau through Prometheus (open source), preset Weak (tools/obf/gen.sh)." $T/weak.lua > $C/scripts/s70-obf-prom-weak.luau
prom Vmify src/obf-base.luau $T/vmify.lua;   hdr "Corpus s71: tools/obf/src/obf-base.luau through Prometheus, preset Vmify (its register VM alone)." $T/vmify.lua > $C/scripts/s71-obf-prom-vmify.luau
prom Medium src/obf-base.luau $T/medium.lua; hdr "Corpus s72: tools/obf/src/obf-base.luau through Prometheus, preset Medium (VM, encrypted strings, anti-tamper, constant array)." $T/medium.lua > $C/scripts/s72-obf-prom-medium.luau
(cd "$PROMETHEUS" && lua5.1 cli.lua --nocolors --config "$O/wad-style.lua" "$O/src/obf-base.luau" --out $T/wad.lua >/dev/null)
hdr "Corpus s73: tools/obf/src/obf-base.luau through Prometheus with tools/obf/wad-style.lua (the WeAreDevs-style shape: base64 string array, VM)." $T/wad.lua > $C/scripts/s73-obf-wad-style.luau
python3 vm51.py ib2 $T/base51.lua $T/ib2.lua 31; hdr "Corpus s74: tools/obf/src/obf-base.luau as an IronBrew2-shaped bytecode VM (tools/obf/vm51.py ib2)." $T/ib2.lua > $C/scripts/s74-obf-ib2-shape.luau
python3 vm51.py ms $T/base51.lua $T/ms.lua 31;   hdr "Corpus s75: tools/obf/src/obf-base.luau as a MoonSec-shaped bytecode VM (tools/obf/vm51.py ms: per-closure pcall wrapper, encrypted constants, boxed upvalues)." $T/ms.lua > $C/scripts/s75-obf-ms-shape.luau
python3 vm51.py ib2 $T/s60.lua $T/s60ib2.lua 7;  hdr "Corpus s76: s60-lt-plain (the owner's LT_ test) as an IronBrew2-shaped bytecode VM (tools/obf/vm51.py ib2)." $T/s60ib2.lua > $C/scripts/s76-lt-ib2-shape.luau
python3 vm51.py ms $T/s60.lua $T/s60ms.lua 7;    hdr "Corpus s79: s60-lt-plain (the owner's LT_ test) as a MoonSec-shaped bytecode VM (tools/obf/vm51.py ms)." $T/s60ms.lua > $C/scripts/s79-lt-ms-shape.luau
python3 vm51.py ib2 $T/payload51.lua $C/fixtures/obf_payload_ib2.lua 77
prom Vmify src/loader-payload.luau "$C/fixtures/obf_payload_prom.lua"
cp src/s77-loader-httpget.luau $C/scripts/s77-loader-httpget-ib2.luau
cp src/s78-loader-request.luau $C/scripts/s78-loader-request-prom.luau
echo done
