#!/usr/bin/env python3
"""Luau -> Lua 5.1 source for the bytecode-VM sample generators: compound assignments
(`x += y`) become plain ones and `continue` becomes a goto-free repeat/until-true
wrapper where it is simple. Then Prometheus' Minify (Luau parser) strips types.
usage: to51.py in.luau out.lua  (exit 1 when luac5.1 still rejects the result)"""
import re, subprocess, sys, os, tempfile
PROM = os.environ["PROMETHEUS"]  # a Prometheus checkout (gen.sh requires it)
src = open(sys.argv[1]).read()
def comp(m):
    ind, lhs, op, rhs = m.group(1), m.group(2), m.group(3), m.group(4)
    rhs, sep, comment = rhs.partition(" --")
    return "%s%s = %s %s (%s)%s" % (ind, lhs, lhs, op, rhs.strip(), (" --" + comment) if sep else "")
src = re.sub(r'^(\s*)([A-Za-z_][\w\.]*(?:\[[^\]\n]+\])*)\s*(\+|-|\*|/|%|\^|\.\.)=\s*(.+)$', comp, src, flags=re.M)
# mid-line `x += y` with a simple operand (`for ... do farm += i task.wait() end`)
src = re.sub(r'(?<![\w\.\]"\'])([A-Za-z_][\w\.]*)\s*(\+|-|\*|/|%|\.\.)=\s*([A-Za-z_][\w\.]*|[\d\.]+|"[^"\n]*")', r'\1 = \1 \2 \3', src)
with tempfile.TemporaryDirectory() as d:
    a = os.path.join(d, "a.lua"); b = os.path.join(d, "b.lua")
    open(a, "w").write(src)
    subprocess.run(["lua5.1", "cli.lua", "--LuaU", "--nocolors", "--preset", "Minify", a, "--out", b],
                   cwd=PROM, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
    if not os.path.exists(b):
        sys.exit("prometheus failed")
    out = open(b).read()
open(sys.argv[2], "w").write(out)
r = subprocess.run(["luac5.1", "-p", sys.argv[2]], capture_output=True, text=True)
if r.returncode:
    sys.stderr.write(r.stderr); sys.exit(1)
