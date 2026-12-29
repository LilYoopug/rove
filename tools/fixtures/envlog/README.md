# Env-log fixtures

Corpus for the env logger (DESIGN §12.4, `~/relcheck/envlog/DESIGN.md`):
`events/*.json` + `*.expected.lua` goldens (update with `ENVLOG_BLESS=1`) and
`scripts/*.luau` end-to-end sandbox scripts with `*.expect.toml`. Owned by the
corpus builder (#3).
