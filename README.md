# rove

**[rove.wtf](https://rove.wtf)** · [docs](https://docs.rove.wtf) · [downloads](https://github.com/alexkkork/rove/releases/latest)

a roblox client i'm working on in rust, using the official luau vm. it has world replication, scripting, local physics and a browser preview. the new engine bindings and vm host are in rust too.

### Stellar env logger

[Download the Windows x64 Player integration](stellar-sandbox/player/downloads/Rove-Stellar-Player-Windows-x64.zip). Extract the ZIP and run `.\rove-stellar.exe` in PowerShell for the logger commands. [Integration guide](stellar-sandbox/player/README.md)

### sunc update

more of the runtime is in rust now. this brings the latest scheduler fixes, script tracking, debug helpers, signals, and replicated property updates. there's also a terminal ui with game search, a luau console, and ram/ping graphs.

sunc compatibility is still being worked on. [test results and known issues](docs/sunc-update.md).

you'll need rust 1.88+, cmake and a c++17 compiler for the official vm. the rust host is the default build:

on windows, use the msvc toolchain and visual studio c++ build tools, then run `.\build-windows.ps1`. [windows setup and commands](docs/windows.md) cover the executable, preview, and private console files.

```sh
cargo build --release --locked --manifest-path rust-client/Cargo.toml --bin rove
rust-client/target/release/rove run --snapshot tests/fixtures/world_snapshot.json --script examples/hello.luau --json
```

that runs a tiny script against a local test world. for the browser preview:

```sh
rust-client/target/release/rove serve --snapshot tests/fixtures/world_snapshot.json
```

`client-core` holds the world and networking, `rust-client/src/rust_host` has the engine and host, `rust-runtime-sys` links the official vm, and `ui` has the preview. `animation-codec` decodes assets directly inside the rust client; [animation loading](docs/animation-loading.md) has a quick test.

the old c++ host stays in `runtime` for comparison with `--no-default-features`. it is not compiled by the normal build. some legacy compatibility helpers are still unported; [the migration notes](docs/rust-host.md) list the gaps and the local engine smoke command.

`--lightweight` is optional on live joins. it drops visual/audio asset properties to save ram, so in that mode scripts read those properties as their defaults (mostly an empty asset id) instead of the game's assets. this is still a work in progress.

to run the rust tests:

```sh
cargo test --locked --manifest-path client-core/Cargo.toml --features transport-test
cargo test --locked --manifest-path rust-client/Cargo.toml -- --test-threads=1
cargo test --locked --manifest-path rust-runtime-sys/Cargo.toml --test vm_boundary
```

upstream code and notices are listed in [THIRD_PARTY.md](THIRD_PARTY.md).

for the terminal ui, see [terminal/README.md](terminal/README.md). the optional `decompile` helper uses the pinned Tovek V3 backend: the macOS arm64 build is checked in, a Linux build is installed beside it (see `vendor/decompiler-installation.json`).

original rove code is licensed under the [Rove License](LICENSE): [PolyForm Noncommercial 1.0.0](https://polyformproject.org/licenses/noncommercial/1.0.0) plus visible credit, copyright (c) 2026 alexkkork. you can use, study, modify and share it for free for noncommercial stuff, as long as you credit it clearly ("Based on Rove by alexkkork - https://github.com/alexkkork/rove") in the product and on its page. selling it, selling access or hosted slots, or making money with it any other way needs a commercial licence: email alex@rove.wtf. versions released before this change keep the licence they came with. third-party code and assets keep their own licenses.

### supported roblox version

rove is checked against one roblox build (its login keys, client git hash, engine api and player scripts), written down in [supported-roblox.json](supported-roblox.json). the rust client includes it at compile time and the app imports it at build time. when roblox's live version (windows or mac) is a different build, the app, play.rove.wtf, rove.wtf and `rove join` warn that games may be able to detect rove until it's updated. change the version and its date together when rove moves to a new build (rove.wtf keeps a copy of the file).
