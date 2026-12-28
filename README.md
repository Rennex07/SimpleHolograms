# SimpleHolograms

Simple persistent text holograms for Pumpkin. This is a port of [FancyHolograms](https://github.com/FancyMcPlugins/FancyHolograms); see `LICENSE` and `NOTICE` for attribution.

## Installation

Built for Pumpkin **0.3.0**. Put `pumpkin_holograms.wasm` in the server's `plugins` directory and restart.

The build uses Pumpkin?s v0.2 plugin API and WASIp3.

The plugin requires `fs.read.data` and `fs.write.data` permissions for its configuration and saved holograms. On a headless server, approve them in `pumpkin.toml`:

```toml
[plugins.overrides.SimpleHolograms]
allowed_permissions = ["fs.read.data", "fs.write.data"]
```

PumpkinPIE is optional at runtime and supplies server and viewer placeholders when installed.

When upgrading from `pumpkinhologram`, stop the server and copy its data from `plugins/data/pumpkinhologram` to `plugins/data/SimpleHolograms`. Update permission grants from `pumpkinhologram:` to `SimpleHolograms:` and update any plugin permission override to the name above.

## Usage

- `/hologram create <name> <text>` creates a text hologram.
- `/hologram edit <name> addline|setline|removeline|insertbefore|insertafter ...` edits lines. Tab completion suggests existing names, permitted edit operations, and line numbers (including append positions and `insertafter 0`).
- `/hologram scale <name> <size>` resizes a hologram. `1` is the normal size; sizes from `0.1` to `100` are accepted. It requires `SimpleHolograms:hologram.edit.scale`, which operators have by default.
- `/hologram list [page]`, `info`, `move`, `movehere`, `delete` and `reload` manage holograms.

Static holograms use shared text display entities. Text containing placeholders uses viewer-specific packets on Java Edition 26.4, with distance and dimension filtering and a one-second refresh. PumpkinPIE resolves placeholders in the context of each viewer. Bedrock personalized displays, view permissions, item/block/interactive holograms, PlaceholderAPI/MiniPlaceholders compatibility and commands for other display properties are not supported.

## Build

Use Rust 1.100.0 with `wasm32-wasip3`. The toolchain is pinned in `rust-toolchain.toml`. Cargo resolves the pinned Pumpkin 0.3.0 SDK and the compatible PumpkinPIE client.

```sh
rustup target add wasm32-wasip3
cargo fetch --locked
python tools/check_wit.py
cargo fmt --check
cargo clippy --locked --offline --all-targets -- -D warnings
cargo test --locked --offline
cargo build --locked --offline --release --target wasm32-wasip3
```
