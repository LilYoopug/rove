# Obfuscator samples (s70-s79)

The env logger must stay complete, ordered, named and replayable for scripts that went through a
real protector. These samples are **our own corpus scripts** run through open-source tools and
through two generators written here; nothing is downloaded from or run on behalf of a third party,
and nothing here tries to undo a protection (the logger records what runs).

| Entry | Made from | Shape |
|---|---|---|
| s70-obf-prom-weak | `src/obf-base.luau` | Prometheus preset Weak (control-flow flattening, string array) |
| s71-obf-prom-vmify | `src/obf-base.luau` | Prometheus preset Vmify (its register VM alone) |
| s72-obf-prom-medium | `src/obf-base.luau` | Prometheus preset Medium (VM, encrypted strings, anti-tamper, constant array) |
| s73-obf-wad-style | `src/obf-base.luau` | Prometheus with `wad-style.lua`: the WeAreDevs-style shape (a Prometheus derivative) |
| s74-obf-ib2-shape | `src/obf-base.luau` | `vm51.py ib2`: IronBrew2-shaped Lua 5.1 bytecode VM |
| s75-obf-ms-shape | `src/obf-base.luau` | `vm51.py ms`: MoonSec-shaped VM (per-closure pcall wrapper re-raising errors, encrypted constants, boxed upvalues, proxy env) |
| s76-lt-ib2-shape | `../../scripts/s60-lt-plain.luau` | the owner's LT_ test, IronBrew2-shaped |
| s77-loader-httpget-ib2 | `src/s77-loader-httpget.luau` + `fixtures/obf_payload_ib2.lua` | `loadstring(game:HttpGet(url))()` of an IB2-shaped library that chains a second stage |
| s78-loader-request-prom | `src/s78-loader-request.luau` + `fixtures/obf_payload_prom.lua` | `request()` + `loadstring(body, "=hub")` + pcall of a Prometheus Vmify library |
| s79-lt-ms-shape | `../../scripts/s60-lt-plain.luau` | the owner's LT_ test, MoonSec-shaped |

`gen.sh` makes all of them again (deterministic: fixed seeds). It needs `lua5.1`/`luac5.1` and a
Prometheus checkout (`PROMETHEUS=...`; only its output is kept here: s70-s73 and fixtures/obf_payload_prom.lua).
Prometheus' license asks whoever distributes its output for this attribution:

> Based on Prometheus by Elias Oelschner, https://github.com/prometheus-lua/Prometheus
 `to51.py` turns a Luau script into Lua 5.1 source for the bytecode VMs
(compound assignments, Prometheus' Minify strips types); `vm51.py` compiles it with `luac5.1` and
emits the VM. Not covered: Prometheus Strong (like Medium plus flattening of the VM, ~360 KB;
`PROM_PRESET=Strong`), commercial protectors (Luraph, Luarmor, MoonSec itself): their shapes are
imitated, never their code.

What the VMs do differently from plain Luau, and what the log must cope with:
- methods are called through their values (`obj.Method(obj, ...)`): no `__namecall`, so a
  namecall hook never sees them (s60's LT_29 cannot print under a VM; the samples use an
  `__index` hook instead);
- every script function is a closure of one VM proto (`Wrap`'s inner function);
- globals come from `getfenv(0)` (Prometheus: `getfenv()` on every global and `setfenv` on
  every closure, a `newproxy(true)` per closure);
- upvalues are boxed: IB2-shaped through a `setmetatable({}, {__index, __newindex})` proxy per
  closure, MoonSec-shaped in `{stack, register}` cells;
- MoonSec-shaped: every closure body runs under the wrapper's `pcall` and a failure is raised
  again as `Sec:<message>`;
- constants are decrypted at load (IB2) or on every use (MoonSec-shaped: `string.byte`/`char`
  in the quiet calls).
