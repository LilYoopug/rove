#!/usr/bin/env python3
# check.py <expected.json> <outdir>: the corpus expectations against the reconstruction of each script:
#   <outdir>/<script>.recon (+ <script>.lua), from the unit test recon_files, or
#   <outdir>/<script>/envlog.lua, from gen/runall.sh (a worker run)
import json, sys, os, re
exp = json.load(open(sys.argv[1])); out = sys.argv[2]
short = {"r00-feistel": "feistel", "r01-xor-visibility": "xor", "r02-rc4": "rc4", "r03-tea": "tea", "r06-lcg-stream": "lcg", "r12-feistel16": "feistel16"}
fails = 0; total = 0
for name, e in exp.items():
    if name.startswith("_"): continue
    for v in e["variants"]:
        base = {"plain": name, "1l": name + "-1l", "vm": name + "-vm", "mkvm": "r-%s-mkvm" % short.get(name, "?")}[v]
        rp = os.path.join(out, base + ".recon"); lp = os.path.join(out, base + ".lua")
        wp = os.path.join(out, base, "envlog.lua")
        if os.path.exists(rp):
            r = open(rp, errors="replace").read(); log = open(lp, errors="replace").read() if os.path.exists(lp) else ""
        elif os.path.exists(wp):
            log = open(wp, errors="replace").read(); lines = []
            for l in log.splitlines():
                m = re.match(r"-- ===== reconstructed algorithm \d+ of \d+: (.*) =====$", l)
                if m: lines.append("== " + m.group(1)); continue
                for pre in ("structure:", "partial:", "inverse:"):
                    if l.startswith("-- " + pre): lines.append(l[3:])
                if l.lstrip().startswith("local ") and "--" not in l.split("=")[0]: lines.append(l.strip())
            r = "\n".join(lines)
        else:
            print("MISSING", base); fails += 1; continue
        heads = [l for l in r.splitlines() if l.startswith("== ")]
        verified = [h for h in heads if re.match(r"== \S+ \(verified", h)]
        text = "\n".join(l for l in r.splitlines() if l.startswith(("== ", "structure:", "partial:", "inverse:")) or "-- from math.random" in l or l.strip().startswith("local "))
        probs = []
        if v in e.get("verify", []) and not verified: probs.append("not verified")
        if v in e.get("no_verify", []) and verified: probs.append("verified but must not be: " + verified[0])
        for k in ("alg", "structure", "captured"):
            for sub in e.get(v + "_" + k, e.get(k, [])):
                if sub not in text: probs.append("%s missing %r" % (k, sub))
        for sub in e.get(v + "_absent", e.get("absent", [])):
            if sub in text: probs.append("must not say %r" % sub)
        for sub in e.get("also", []):
            if sub not in log: probs.append("log missing %r" % sub)
        if e.get("inverse") and "recovers the inputs" not in r: probs.append("no checked inverse")
        total += 1
        if probs: fails += 1
        print(("FAIL " if probs else "ok   ") + base + ("  " + "; ".join(probs) if probs else "") + "  [" + ", ".join(h.split(" (")[0][3:] + "=" + h.split(" (")[1].split(":")[0] for h in heads) + "]")
print("%d/%d pass" % (total - fails, total))
