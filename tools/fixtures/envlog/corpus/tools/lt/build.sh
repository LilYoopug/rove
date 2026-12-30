#!/bin/bash
# Rebuilds the corpus's LT_ scripts (s60-s66) from lt-plain.luau and the VM programs.
set -e
cd "$(dirname "$0")"; S=../../scripts
hdr() { printf -- '-- %s\n' "$1"; }
{ hdr "Surface (owner's LT_ test, plain): every handler kind the simulated input fires, hooks, pcall, objects."; cat lt-plain.luau; } > $S/s60-lt-plain.luau
python3 mkfnval.py lt-plain.luau /tmp/lt-fnval.$$ && { hdr "s60 on one line, every method called through its function value (sig.Connect(sig, f)); only part:GetFullName() is a namecall."; cat /tmp/lt-fnval.$$; } > $S/s61-lt-fnval-oneline.luau
python3 mkvm.py /tmp/lt-vm.$$ prog_lt.py >/dev/null && { hdr "s60 compiled to a Luraph-shaped VM (tools/lt/mkvm.py): one line, encoded constants, every function a closure of one proto."; cat /tmp/lt-vm.$$; } > $S/s62-lt-vm.luau
python3 mkvm.py /tmp/lt-vmh.$$ prog_hooks.py >/dev/null && { hdr "VM hooks (tools/lt/prog_hooks.py): two hookmetamethod replacements of one proto, pcall'd error, objects and a connection used later."; cat /tmp/lt-vmh.$$; } > $S/s63-lt-vm-hooks.luau
rm -f /tmp/lt-fnval.$$ /tmp/lt-vm.$$ /tmp/lt-vmh.$$
{ hdr "s60 with 'Stop when idle' off (idle_seconds 0, as env.rove.wtf sends it): the handlers must still get simulated input."; cat lt-plain.luau; } > $S/s64-lt-idle-stop-off.luau
{ hdr "s60 plus a background loop that writes an attribute every 0.5 s: the run never goes idle."; cat lt-plain.luau; echo 'task.spawn(function() while true do part:SetAttribute("Tick", os.clock()) task.wait(0.5) end end)'; } > $S/s65-lt-busy-loop.luau
{ hdr "s60 whose main thread never ends (while true do task.wait(1) end)."; cat lt-plain.luau; echo 'while true do task.wait(1) end'; } > $S/s66-lt-root-loop.luau
