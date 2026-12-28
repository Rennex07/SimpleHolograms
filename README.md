# SimpleHolograms

Persistent holograms for Pumpkin, made of text, item and block displays. This is a port of [FancyHolograms](https://github.com/FancyMcPlugins/FancyHolograms); see `LICENSE` and `NOTICE` for attribution.

## Installation

Built for Pumpkin **0.3.0**. Put `pumpkin_holograms.wasm` in the server's `plugins` directory and restart.

The build uses Pumpkin's v0.2 plugin API and WASIp3.

The plugin requires `fs.read.data` and `fs.write.data` permissions for its configuration and saved holograms. On a headless server, approve them in `pumpkin.toml`:

```toml
[plugins.overrides.SimpleHolograms]
allowed_permissions = ["fs.read.data", "fs.write.data"]
```

PumpkinPIE is optional at runtime and supplies server and viewer placeholders when installed.

When upgrading from `pumpkinhologram`, stop the server and copy its data from `plugins/data/pumpkinhologram` to `plugins/data/SimpleHolograms`. Update permission grants from `pumpkinhologram:` to `SimpleHolograms:` and update any plugin permission override to the name above.

## Usage

| Command | What it does |
| --- | --- |
| `/hologram create <name> <text>` | Creates a hologram. `\n` starts a new line. |
| `/hologram edit <name> addline\|setline\|removeline\|insertbefore\|insertafter ...` | Edits lines. |
| `/hologram edit <name> additem <item> [size] [glint] [model=<id>]` | Adds an item. |
| `/hologram edit <name> addblock <block> [size]` | Adds a block, such as `oak_stairs[facing=east]`. |
| `/hologram edit <name> addspace [height]` | Adds a gap. |
| `/hologram page <name> add\|remove\|show\|list ...` | Manages pages. Edit a page as `<name>:<page>`. |
| `/hologram action <name> add\|remove\|clear\|list ...` | Manages what a right-click does. |
| `/hologram set <name> <property> <value>` | Changes a display setting. |
| `/hologram scale <name> <size>` | Resizes a hologram, from `0.1` to `100`. |
| `/hologram copy <name> <new name>` | Copies a hologram to your position. |
| `/hologram tp <name>` | Teleports you to a hologram. |
| `/hologram list`, `info`, `move`, `movehere`, `delete`, `reload` | Manage holograms. |

### Rows

Items, blocks and gaps are ordinary lines, so they can be placed anywhere with `setline` and `insertbefore`, or in `holograms.yml`:

```yaml
text:
- '<gradient:#55FFFF:#5555FF>Shop</gradient>'
- '#ITEM:diamond_sword 1 glint'
- '#SPACE:0.3'
- '#BLOCK:oak_stairs[facing=east] 0.5'
```

The number is the size, `0.5` by default. `#ITEM` also accepts `model=<namespace:path>` for a resource pack model.

### Text

Text accepts `&` codes, `&#RRGGBB`, `<#RRGGBB>`, `<red>`, `<bold>`, `<reset>`, `<gradient:#RRGGBB:#RRGGBB>` and `<rainbow>`.

`%player_name%`, `%online%`, `%page%` and `%pages%` are built in. PumpkinPIE adds its own placeholders when installed.

`%animation:<name>%` shows the frames of an animation from `config.yml`:

```yaml
animations:
  example:
    interval: 10
    frames:
      - '&aWelcome'
      - '&bWelcome'
```

### Click actions

Actions run in order when a player right-clicks the hologram:

`MESSAGE:<text>`, `COMMAND:<command>`, `CONSOLE:<command>`, `TELEPORT:<x> <y> <z> [yaw] [pitch]`, `SOUND:<sound> [volume] [pitch]`, `NEXT_PAGE`, `PREV_PAGE`, `PAGE:<number>` and `PERMISSION:<node> [message]`, which stops the remaining actions for players without that permission.

`COMMAND` runs as the player, `CONSOLE` as the console. Adding a `CONSOLE` action requires `SimpleHolograms:admin`.

### Display settings

`alignment`, `background`, `billboard`, `brightness`, `item_display`, `permission`, `rotation`, `see_through`, `shadow_radius`, `shadow_strength`, `text_shadow`, `translation`, `update_interval` and `visibility_distance`.

`permission` limits who sees the hologram. Blocks do not turn with the viewer.

## Compatibility

Holograms with a placeholder, more than one page, a click action or a view permission are drawn separately for each player, so everyone has their own text and page. They are visible to Java Edition 26.4 clients only. All other holograms are shared display entities.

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
