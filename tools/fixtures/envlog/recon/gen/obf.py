#!/usr/bin/env python3
"""Obfuscated variants of the crypto test scripts (envcrypto design, 30 Dec).

  obf.py oneline IN OUT   one line, comments gone, tokens joined by spaces
  obf.py vm IN OUT        "VM-style": light builtins called through tables
                          (CALL path, no FASTCALL), the source XOR-encrypted in
                          a string, decoded with buffer.readu8/bit32.bxor/
                          buffer.writeu8 into a buffer and loadstring'd; the
                          whole thing on one line (Luraph's shape, not its VM)
"""
import re, sys, random

def tokens(src):
    i, n, out = 0, len(src), []
    while i < n:
        c = src[i]
        if c in ' \t\r\n':
            i += 1; continue
        if src.startswith('--', i):
            m = re.match(r'--\[(=*)\[', src[i:])
            if m:
                end = src.index(']' + m.group(1) + ']', i + len(m.group(0)))
                i = end + len(m.group(1)) + 2
            else:
                j = src.find('\n', i); i = n if j < 0 else j
            continue
        m = re.match(r'\[(=*)\[', src[i:])
        if m:
            end = src.index(']' + m.group(1) + ']', i) + len(m.group(1)) + 2
            out.append(src[i:end]); i = end; continue
        if c in '"\'':
            j = i + 1
            while src[j] != c:
                j += 2 if src[j] == '\\' else 1
            out.append(src[i:j + 1]); i = j + 1; continue
        m = re.match(r'0[xX][0-9a-fA-F_]+|0[bB][01_]+|\d[\d_]*(\.\d*)?([eE][+-]?\d+)?|\.\d+', src[i:])
        if m:
            out.append(m.group(0)); i += len(m.group(0)); continue
        m = re.match(r'[A-Za-z_][A-Za-z0-9_]*', src[i:])
        if m:
            out.append(m.group(0)); i += len(m.group(0)); continue
        for op in ('...', '..=', '//=', '==', '~=', '<=', '>=', '..', '::', '->', '+=', '-=', '*=', '/=', '%=', '^=', '//'):
            if src.startswith(op, i):
                out.append(op); i += len(op); break
        else:
            out.append(c); i += 1
    return out

def oneline(src):
    return ' '.join(tokens(src)) + '\n'

LIBS = {'bit32': '_B', 'string': '_S', 'buffer': '_U', 'math': '_M', 'table': '_T'}

def indirect(toks):
    used = {}
    out = []
    i = 0
    while i < len(toks):
        t = toks[i]
        if t in LIBS and i + 2 < len(toks) and toks[i + 1] == '.' and re.match(r'[A-Za-z_]\w*$', toks[i + 2]) and (i == 0 or toks[i - 1] not in ('.', ':')):
            names = used.setdefault(t, [])
            if toks[i + 2] not in names:
                names.append(toks[i + 2])
            out.append('%s[%d]' % (LIBS[t], names.index(toks[i + 2]) + 1)); i += 3; continue
        out.append(t); i += 1
    pre = []
    for lib, names in used.items():
        pre.append('local %s={%s}' % (LIBS[lib], ','.join('%s.%s' % (lib, n) for n in names)))
    return ' '.join(pre + out)

def vm(src, seed=7):
    payload = indirect(tokens(src)).encode()
    rnd = random.Random(seed)
    key = bytes(rnd.randrange(1, 256) for _ in range(13))
    enc = bytes(b ^ key[i % len(key)] for i, b in enumerate(payload))
    lit = lambda bs: '"' + ''.join('\\%d' % b for b in bs) + '"'
    outer = ('local _e=getfenv and getfenv() or _G local _X,_R,_W,_L,_C,_F,_Y=_e.bit32.bxor,_e.buffer.readu8,_e.buffer.writeu8,'
             '_e.buffer.len,_e.buffer.create,_e.buffer.fromstring,_e.string.byte '
             'local _d=_F(%s) local _k=%s local _n=_L(_d) local _o=_C(_n) '
             'for _i=0,_n-1 do _W(_o,_i,_X(_R(_d,_i),_Y(_k,_i%%#_k+1))) end '
             'return (_e.loadstring or _e.load)(_e.buffer.tostring(_o),"=payload")()') % (lit(enc), lit(key))
    return oneline(outer)

if __name__ == '__main__':
    mode, a, b = sys.argv[1:4]
    src = open(a).read()
    open(b, 'w').write(oneline(src) if mode == 'oneline' else vm(src))
