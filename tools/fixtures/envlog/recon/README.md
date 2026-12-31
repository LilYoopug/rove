# envrecon corpus: reconstruction of encryption algorithms from the trace

Scripts (`scripts/`), each in up to four forms:

- `rNN-name.luau` plain; `-1l` one line (gen/obf.py oneline); `-vm` the source XOR-encrypted in a
  buffer and loadstring'd, builtins through tables (gen/obf.py vm);
- `r-name-mkvm.luau` (Feistel, XOR, RC4, TEA, LCG): compiled by gen/mkvm2.py (envfix3's mkvm.py plus
  sub/mul/mod/idiv/o[r]/o[r]=v/#/{}/< ops) from gen/prog_*.py: every script function is a closure of ONE
  interpreter proto, registers live in tables, constants are XOR-decoded at start (Luraph's shape).

`expected.json`: what the log's reconstruction must say per variant (verify / no_verify, structure and
algorithm substrings). r09 is the negative test (a branch seen only one way must never be "verified").
`feistel-recon.luau` / `rc4-recon.luau`: hand-written mocks of the emitted reconstruction; both run in
the worker and reproduce the recorded outputs.

Run: `gen/runall.sh <worker> <outdir> scripts/*.luau` (uses ~/relcheck/envfix3/repro/run.py), then
`gen/check.py expected.json <outdir>`: every variant's reconstruction against expected.json (verified or
not, the structure / algorithm substrings, the checked Feistel inverse). The unit test
`rust_host::envlog::recon::tests::recon_files` (ROVE_RECON_FILES=a:b ROVE_RECON_OUT=dir) writes
`<script>.recon` + `<script>.lua` that check.py reads the same way.
`gen/gencheck.py <outdir>` (review, 31 Dec): runs every reconstructed block standalone in a plain
`luau` (ROVE_LUAU), then on fresh inputs it never saw, against the original script's function on the
same inputs (math.random patched to the recorded draws); a verified block that does not generalise
fails it. r11-r14 (ARX with rotates, a 16-round Feistel incl. its mkvm form, an xorshift32
keystream, a shuffled substitution table) were written by the review without looking at the lifter.
Baseline (crypto build efee5bda5): every variant prints the same outputs as its plain form.
