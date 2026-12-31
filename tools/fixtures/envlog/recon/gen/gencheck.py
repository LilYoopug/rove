#!/usr/bin/env python3
"""gencheck.py <outroot> [test ...]: generalisation check of every reconstruction (envrecon review, 31 Dec).

For each <outroot>/<variant>/envlog.lua, each reconstructed block is run standalone in plain Luau
(1) as emitted (its own replay asserts) and (2) with fresh, unseen inputs appended; the same fresh
inputs go through the ORIGINAL script's function (the plain source, math.random patched to the values
the run recorded). A block "generalises" if every fresh call gives the same result as the original.
<outroot>: runall.sh's output (<v>/envlog.lua) or the recon_files unit test's (<v>.lua).
"""
import os, re, sys, subprocess, json

LUAU = os.environ.get("ROVE_LUAU", os.path.expanduser("~/relcheck/tovek-v3/luau-dl/bin/luau"))  # a plain luau CLI
HERE = os.path.dirname(os.path.abspath(__file__))
SCRIPTS = os.path.join(os.path.dirname(HERE), "scripts")
TMP = os.environ.get("GENCHECK_TMP", "/tmp/gencheck-%d" % os.getuid()); os.makedirs(TMP, exist_ok=True)

SER = r'''
local function __ser(v, d)
	d = d or 0
	local t = type(v)
	if t == "string" then return "s:" .. (v:gsub(".", function(c) return string.format("%02x", c:byte()) end))
	elseif t == "number" then return "n:" .. string.format("%.17g", v)
	elseif t == "table" and d < 6 then
		local ks = {}
		for k in pairs(v) do ks[#ks + 1] = k end
		table.sort(ks, function(a, b) return tostring(a) < tostring(b) end)
		local o = {}
		for _, k in ipairs(ks) do o[#o + 1] = tostring(k) .. "=" .. __ser(v[k], d + 1) end
		return "{" .. table.concat(o, ",") .. "}"
	else return t .. ":" .. tostring(v) end
end
local function __gen(tag, f, ...)
	local r = table.pack(pcall(f, ...))
	local o = {}
	if not r[1] then o[1] = "ERR:" .. tostring(r[2]):gsub("^.*:%d+: ", "") else for i = 2, r.n do o[#o + 1] = __ser(r[i]) end end
	print("GEN|" .. tag .. "|" .. table.concat(o, " "))
end
'''

# test -> plain source, functions: orig name -> (arity, [fresh arg lists as Lua]), and a ref-call template
S = lambda *xs: list(xs)
SPEC = {
 "r00-feistel": {"fns": {"encrypt": (2, S("0, 0", "255, 255", "1, 2", "200, 13", "104, 105", "17, 240"))}, "random": True},
 "r01-xor-visibility": {"fns": {"encrypt": (2, S('"hello world", "k"', '"abcdefghij", "rove!x"', '"\\0\\255\\128", "zz"', '"a", "longkey12345"')),
                                 "toHex": (1, S('"hello"', '"\\0\\255"'))}},
 "r02-rc4": {"fns": {"rc4": (2, S('"Key", "Plaintext"', '"a", "hello world, longer data 1234567890"', '"0123456789abcdef0123456789abcdef", "x"', '"Secret", ""')),
                     "hex": (1, S('"hello"', '"\\0\\255"'))}},
 "r03-tea": {"fns": {"tea_encrypt": (3, S("0, 0, key", "0xFFFFFFFF, 1, {1, 2, 3, 4}", "0x12345678, 0x9abcdef0, {0, 0, 0, 0}")),
                     "word": (2, S('"abcdefgh", 1', '"abcdefgh", 5', '"\\255\\255\\255\\255", 1')),
                     "encrypt": (1, S('"x"', '"12345678"', '"attack at dawn!"', '"a much longer message, 3 blocks"'))}},
 "r04-xtea": {"fns": {"xtea": (2, S("0, 0", "1, 2", "0xFFFFFFFF, 0x80000000", "0x41424344, 0x45464748"))}},
 "r05-toy-spn": {"fns": {"encrypt": (2, S('"spn test", "k3y!"', '"hello", "abc"', '"abcdefghijkl", "longerkey123"', '"z", "q"')),
                         "round_keys": (1, S('"k3y!"', '"ab"')),
                         "spn_block": (2, S('{1, 2, 3, 4}, round_keys("k3y!")', '{255, 0, 255, 0}, round_keys("zz")'))}},
 "r06-lcg-stream": {"fns": {"lcg_crypt": (2, S('"hi", 1', '"", 5', '"the quick brown fox", 0', '"x", 2147483647')),
                            "hex": (1, S('"hello"',))}},
 "r06b-lcg-methods": {"fns": {"apply": (2, "function(st, d) return Cipher.apply(setmetatable(st, Cipher), d) end", S('{state = 12345}, "hello"', '{state = 0}, "abc"', '{state = 4294967295}, "the quick brown fox"')),
                              "new": (1, "Cipher.new", S('"hunter2"', '"x"', '""'))}},
 "r07-custom-b64": {"fns": {}},
 "r08-aes128": {"fns": {"fromHex": (1, S('"00ff10"', '"deadbeef"')),
                        "toHex": (1, S('{0, 255, 16}',)),
                        "expandKey": (1, S('fromHex("2b7e151628aed2a6abf7158809cf4f3c")', 'fromHex("00000000000000000000000000000000")')),
                        "encryptBlock": (2, S('expandKey(fromHex("000102030405060708090a0b0c0d0e0f")), fromHex("00112233445566778899aabbccddeeff")',)),
                        "ecbEncrypt": (2, S('fromHex("2b7e151628aed2a6abf7158809cf4f3c"), fromHex("00112233445566778899aabbccddeeff")',)),
                        "cbcEncrypt": (3, S('fromHex("2b7e151628aed2a6abf7158809cf4f3c"), fromHex("000102030405060708090a0b0c0d0e0f"), fromHex("00112233445566778899aabbccddeeff")',))}, "random": True},
 "r09-branch-trap": {"fns": {"enc": (2, S('"abcdef", 77', '"ABC", 77', '"Hello", 5'))}},
 "r10-stateful-nonce": {"fns": {"seal": (1, S('"abc"', '"hello"', 'string.rep("z", 40)'))}},
}
SPEC.update({
 "r11-arx": {"fns": {
    "arx_encrypt": (3, S("0, 0, schedule({1, 2, 3, 4})", "0x6c617669, 0x7565646c, schedule({0x03020100, 0x0b0a0908, 0x13121110, 0x1b1a1918})", "0xFFFFFFFF, 0x12345678, schedule({0, 0, 0, 0})")),
    "schedule": (1, S("{1, 2, 3, 4}", "{0xFFFFFFFF, 0, 0xFFFFFFFF, 0}")),
    "ror": (2, S("1, 8", "0x80000001, 3")), "rol": (2, S("1, 3", "0x80000001, 8"))}},
 "r12-feistel16": {"fns": {
    "feistel16": (2, S("0, 0", "0xFFFF, 0x1234", "0x6665, 0x6973", "1, 65535")),
    "F": (2, S("0, 0", "0xFFFF, 15", "1234, 7")),
    "seal": (1, S('"x"', '"feistel!"', '"a longer message here"'))}},
 "r13-xorshift": {"fns": {
    "xorshift_crypt": (2, S('"hi", 1', '"the quick brown fox jumps", 2463534242', '"x", 0xFFFFFFFF', '"", 7'))}},
 # the shuffled table: the log keeps only some of the 255 draws, so the original gets the table the block holds
 "r14-subst": {"random": True, "post_table": "perm", "fns": {
    "substitute": (1, S('"abc"', '"\\0\\255\\128 hello"', '""', 'string.rep("q", 50)'))}},
})

_D = "function(t) local o = {} for i = 1, #t do o[i] = string.char(bit32.bxor(t[i], (90 + i - 1) % 256)) end return table.concat(o) end"
for _n, _e in list(SPEC.items()):
    _e["fns"]["D"] = (1, _D, S("{1, 2, 3}", "{}", "{200, 100, 50, 25, 12, 6, 3, 1, 0}"))
for _n, _e in list(SPEC.items()):
    _e["fns"] = {k: (v if len(v) == 3 else (v[0], k, v[1])) for k, v in _e["fns"].items()}

def base_of(variant):
    for name in SPEC:
        if variant in (name, name + "-1l", name + "-vm"): return name
    m = re.match(r"r-(\w+)-mkvm$", variant)
    if m:
        k = {"feistel": "r00-feistel", "xor": "r01-xor-visibility", "rc4": "r02-rc4", "tea": "r03-tea", "lcg": "r06-lcg-stream", "feistel16": "r12-feistel16"}.get(m.group(1))
        return k
    for name, e in SPEC.items():
        if variant.startswith(name): return name
    return None

def blocks(log):
    lines = log.splitlines(); out = []; cur = None
    for l in lines:
        if l.startswith("-- ===== reconstructed algorithm"):
            m = re.match(r"-- ===== reconstructed algorithm \d+ of \d+: (\S+) \((\w+)", l)
            cur = {"name": m.group(1), "status": m.group(2), "head": l, "lines": [l]}; continue
        if cur is not None:
            cur["lines"].append(l)
            if l == "end": out.append(cur); cur = None
    return out

def run(src, tag):
    p = os.path.join(TMP, tag + ".luau"); open(p, "w").write(src)
    try:
        r = subprocess.run([LUAU, p], capture_output=True, text=True, timeout=20)
        return r.returncode, r.stdout, r.stderr
    except subprocess.TimeoutExpired:
        return -1, "", "timeout"

def gen_lines(out):
    return [l.split("|", 2)[1:] for l in out.splitlines() if l.startswith("GEN|")]

def fn_sigs(text):
    return re.findall(r"^\tlocal function (\w+)\(([^)]*)\)", text, re.M)

def recorded_randoms(log):
    return [int(x) for x in re.findall(r"^--\s+math\.random\([^)]*\)[^>]*--> (-?\d+)", log, re.M)]

def ref_program(spec, src, randoms, calls):
    pre = ""
    if randoms is not None:
        pre = "local __rv = {%s}; local __ri = 0; local __mr = math.random\nmath = setmetatable({random = function(...) __ri += 1; if __rv[__ri] ~= nil then return __rv[__ri] end return __mr(...) end}, {__index = math})\n" % ",".join(map(str, randoms))
    pre += "setclipboard = function() end\n"
    body = src.replace("\r", "")
    return pre + SER + body + "\n" + calls

def main():
    outroot = sys.argv[1]; only = sys.argv[2:]
    variants = sorted(set([d for d in os.listdir(outroot) if os.path.isdir(os.path.join(outroot, d))] + [d[:-4] for d in os.listdir(outroot) if d.endswith(".lua")]))
    report = []
    for v in variants:
        if only and not any(v.startswith(o) for o in only): continue
        base = base_of(v)
        if not base: continue
        spec = SPEC[base]
        logp = os.path.join(outroot, v, "envlog.lua")
        if not os.path.exists(logp): logp = os.path.join(outroot, v + ".lua")
        if not os.path.exists(logp): continue
        log = open(logp, errors="replace").read()
        src = spec["src"] if "src" in spec else open(os.path.join(SCRIPTS, base + ".luau")).read()
        rnd = recorded_randoms(log) if spec.get("random") else None
        for bi, b in enumerate(blocks(log)):
            text = "\n".join(b["lines"])
            sigs = fn_sigs(text)
            # which function is the block's own: its header name; map mkvm fn_L1 by arity
            own = [s for s in sigs if s[0] == b["name"]]
            if not own: own = sigs[-1:]
            fname, params = own[-1]
            ar = len([p for p in params.split(",") if p.strip()])
            cands = [o for o, (a, _, _) in spec["fns"].items() if (o == fname) or (a == ar and not any(s[0] == o for s in fn_sigs(src.replace("local function ", "\tlocal function ")) if False))]
            if fname in spec["fns"]: cands = [fname]
            else: cands = [o for o, (a, _, _) in spec["fns"].items() if a == ar]
            # 1: as emitted
            rc, so, se = run(SER + text + "\n", "%s.b%d.asis" % (v, bi))
            asis = "ok" if rc == 0 else "FAIL: " + (se.strip().splitlines() or ["?"])[-1][:200]
            res = {"variant": v, "block": b["name"], "status": b["status"], "fn": fname, "asis": asis}
            best = None
            for o in cands:
                args = spec["fns"][o][2]
                calls = "\n".join('__gen("%d", %s, %s)' % (i, spec["fns"][o][1], a) for i, a in enumerate(args))
                rcalls = "\n".join('__gen("%d", %s, %s)' % (i, fname, a) for i, a in enumerate(args))
                lines = b["lines"][:-1]
                # helpers some args use (round_keys/fromHex/expandKey/key) come from the original when missing
                rtext = "\n".join(lines) + "\n" + rcalls + "\nend\n"
                need = [h for h in ("round_keys", "fromHex", "expandKey", "schedule") if h in rcalls and not re.search(r"local function %s\(" % h, rtext)]
                prelude = ""
                if need or "key" in re.findall(r"\b(key)\b,", rcalls):
                    prelude = ""  # resolved below by wrapping the original's helpers
                if spec.get("post_table"):
                    # the shuffled table: the script's own (its random draws are not all in the log), as the recon block holds it
                    m = re.search(r"^\tlocal %s = (\{.*\}) --" % spec["post_table"], text, re.M)
                    if m: calls = "do local __p = %s; for k, v in pairs(__p) do %s[k] = v end end\n" % (m.group(1), spec["post_table"]) + calls
                rc1, o1, e1 = run(ref_program(spec, src, rnd, calls), "%s.b%d.%s.ref" % (v, bi, o))
                if need or re.search(r", key\)", rcalls):
                    # define the original's helpers first (only functions, no top-level effects)
                    helper = SER
                    for h in need:
                        m = re.search(r"local function %s\(.*?\n(end)\n" % h, src, re.S)
                        if m: helper += m.group(0)
                    if re.search(r", key\)", rcalls): helper += "local key = {0x01234567, 0x89ABCDEF, 0xFEDCBA98, 0x76543210}\n"
                    if "fromHex" in need or "expandKey" in need or "schedule" in need:
                        helper = SER + "\n".join(l for l in src.splitlines() if not l.startswith("print") and not l.startswith("setclipboard")) + "\n"
                        pass
                    rc2, o2, e2 = run(helper + rtext, "%s.b%d.%s.rec" % (v, bi, o))
                else:
                    rc2, o2, e2 = run(SER + rtext, "%s.b%d.%s.rec" % (v, bi, o))
                g1, g2 = gen_lines(o1), gen_lines(o2)
                if rc1 != 0 or not g1:
                    r = {"cand": o, "verdict": "REF-ERROR " + e1.strip()[-200:]}
                elif rc2 != 0 and not g2:
                    r = {"cand": o, "verdict": "RECON-ERROR " + e2.strip()[-200:]}
                else:
                    diffs = [(a[0], a[1][:120], (b2[1] if b2 else "missing")[:120]) for a, b2 in zip(g1, g2 + [None] * len(g1)) if not b2 or a[1] != b2[1]]
                    r = {"cand": o, "n": len(g1), "same": len(g1) - len(diffs), "diffs": diffs[:3]}
                    r["verdict"] = "GENERALISES" if not diffs else "DIFFERS %d/%d" % (len(diffs), len(g1))
                if best is None or r["verdict"] == "GENERALISES" or (best["verdict"].startswith(("REF", "RECON")) and not r["verdict"].startswith(("REF", "RECON"))):
                    best = r
                if r["verdict"] == "GENERALISES": break
            res["fresh"] = best or {"verdict": "no fresh spec"}
            report.append(res)
            print("%-28s %-14s %-9s asis=%-6s fresh[%s]=%s%s" % (v, b["name"], b["status"], asis[:40], (best or {}).get("cand", "-"), res["fresh"]["verdict"],
                  ("  " + str(res["fresh"].get("diffs", ""))[:300]) if res["fresh"].get("diffs") else ""))
    json.dump(report, open(os.path.join(TMP, "gencheck-%s.json" % os.path.basename(outroot.rstrip("/"))), "w"), indent=1)
    bad = [r for r in report if r["status"] == "verified" and (r["asis"] != "ok" or r["fresh"]["verdict"] not in ("GENERALISES", "no fresh spec"))]
    print("%d verified blocks, %d generalise, %d do not" % (sum(r["status"] == "verified" for r in report), sum(r["status"] == "verified" and r["fresh"]["verdict"] == "GENERALISES" for r in report), len(bad)))
    sys.exit(1 if bad else 0)

main()
