#!/usr/bin/env python3
"""lt-plain.luau -> lt-fnval.luau: comments dropped, every method call written through its function
value (sig:Connect(f) -> sig.Connect(sig, f), game:GetService(x) -> game.GetService(game, x)),
except the one namecall the __namecall hook must see (part:GetFullName()), all on one line."""
import re, sys
src = open(sys.argv[1]).read()
out = []
for line in src.splitlines():
    s = line.strip()
    if not s or s.startswith("--"):
        continue
    if "part:GetFullName()" not in s:
        s = re.sub(r"([A-Za-z_][\w\.]*):(\w+)\(\)", r"\1.\2(\1)", s)
        s = re.sub(r"([A-Za-z_][\w\.]*):(\w+)\(", r"\1.\2(\1, ", s)
    out.append(s)
one = " ".join(out)
assert ":Connect" not in one
open(sys.argv[2], "w").write(one + "\n")
