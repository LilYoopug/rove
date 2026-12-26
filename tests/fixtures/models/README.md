# Model files as Roblox delivers them

Two small binary model files (`<roblox!`), byte for byte as Roblox's asset
delivery served them on 30 Nov 2026. Both are animations published by the
Roblox account itself; each holds one KeyframeSequence.

| File | Asset | Bytes | What is in it |
| --- | --- | --- | --- |
| `roblox-animation-182393478.rbxm` | 182393478, "ToolLoopAnimation" | 796 | 3 classes, 11 instances, 14 chunks, written by an older Roblox: only the properties an animation needs |
| `roblox-animation-507768375.rbxm` | 507768375, "R15Tool" | 3331 | 4 classes, 13 instances, 45 chunks, written by a newer Roblox: also attributes, tags, capabilities, 64-bit ids and binary strings |

Every chunk but the last is LZ4-compressed, as in almost every model Roblox
serves.

They are what `game:GetObjects` must read, and what the tests in
`rust-client/src/rust_host/source_helpers_tests.rs` cut short and change one
bit at a time: a model file that a script wrote may hold anything, and none of
it may stop the program.
