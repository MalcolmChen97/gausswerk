# Getting started with a compiled-in plugin

[← Plugin guide](../plugins.md) · Compiled-in plugins

A compiled-in plugin is a Rust crate that's built with the app. If others should be able to install
yours, [write a sandboxed one](first-plugin.md) instead.

Start by running the example, then keep its code open beside this guide:

```sh
cargo run -p gausswerk --example with_plugin
```

It's `crates/gw-plugin-example`. This guide names its files without their folder, such as
`probe_tool.rs`.

## The shape of a plugin

### The crate

```toml
# crates/plugins/my-plugin/Cargo.toml
[package]
name = "gw-plugin-my-plugin"
version.workspace = true
edition.workspace = true
license.workspace = true

[dependencies]
gw-plugin-api.workspace = true
gw-plugin-kit.workspace = true  # if you use its helpers
```

- **`gw-plugin-api`** is the contract: what a plugin can't do without the app.
- **`gw-plugin-kit`** has helpers built on it: widgets, surface pickers, gizmos.

The API re-exports what else you need, at the app's versions: `gw_core`, `glam`, `egui`, `serde`,
`serde_json` and `transform_gizmo_egui`. Use them through it, as in
`use gw_plugin_api::glam::Vec3;`.

### The plugin

One type implements `Plugin`, and registers the rest:

```rust
use gw_plugin_api::{Plugin, Registry};

pub struct MyPlugin;

impl Plugin for MyPlugin {
    fn id(&self) -> &str {
        "someone.my-plugin"
    }

    fn name(&self) -> &str {
        "My plugin"
    }

    fn register(&self, registry: &mut Registry) {
        registry.register_tool(MyTool::default());
        registry.register_panel(MyPanel::default());
        registry.register_menu_item(MyCommand);
    }
}

pub fn plugin() -> impl Plugin {
    MyPlugin
}
```

### Adding it to the app

Make it an optional dependency in `crates/gausswerk/Cargo.toml`:

```toml
[dependencies]
gw-plugin-my-plugin = { path = "../plugins/my-plugin", optional = true }
```

Then run it:

```sh
cargo run --features gw-plugin-my-plugin
```

The build script registers each `gw-plugin-*` crate whose feature is on, by its `plugin()`. Help →
Plugins shows what yours added.

> For a built-in plugin, `cargo xtask sync` writes that line, and adds the plugin to the default
> `builtin-plugins`.

## Ids

`author.plugin` is the plugin's id: lowercase letters, digits, `-` and `_`, in parts joined by dots. Each
tool, panel and menu item has an id of its own too, and the two together name it:
`someone.my-plugin/my-lasso`.

**Never change an id**, even when you rename the thing. Settings and data in projects are kept by it.

In a test, `Registry::tool_with_id` and `Registry::panel_with_id` find yours. `Registry::tool_id`,
`Registry::panel_id` and `Registry::menu_item_id` give the full id of the item at an index.

## What you can register

| Register | With | To add | Read |
|---|---|---|---|
| `Tool` | `register_tool` | A viewport tool, which has the left mouse button while it's active | [Tools](tools.md) |
| `Panel` | `register_panel` | A page, a section of the active object, or a command's panel | [Panels](panels.md) |
| `MenuItem` | `register_menu_item` | A one-click action in a menu | [Menu items](commands.md#menu-items) |
| `Command` | `register_command` | An operation with parameters, which recipes and `gwcli` run too | [Commands](commands.md#commands) |
| `SplatFormat` | `register_format` | A splat file format | [File formats](formats.md) |
| `MeshFormat` | `register_mesh_format` | A mesh file format | [File formats](formats.md) |
| `ProjectFormat` | `register_project_format` | A format for whole scenes | [File formats](formats.md) |
| `FrameHook` | `register_frame_hook` | Work at every frame, or on events | [Frame hooks](commands.md#frame-hooks) |

## Describing what you add

A tool, panel or menu item says what it is in `about()`. Build the answer from `new`, with `..`, so you
write only what differs from the defaults:

```rust
impl Tool for MyTool {
    // `'_`: the struct borrows its strings from the tool, so they can be
    // constants or the tool's own fields.
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            icon: icons::LASSO,
            role: Role::Select,
            description: "Selects the splats inside a loop drawn around them.",
            keywords: &["freehand"],
            ..ToolAbout::new("my-lasso", "My Lasso")
        }
    }
    // ...
}
```

Panels have `PanelAbout` and menu items `MenuAbout`.

| Field | What to write |
|---|---|
| `name` | A few words, without a full stop |
| `description` | One sentence, with a full stop: the tooltip. Built-in items must have one |
| `help` | Optional: a few more sentences on what it's for and how to get the most out of it |
| `keywords` | Words someone who doesn't know the name would search for ("trim" for Crop) |
| `order` | Its place among its neighbours: lower comes first |

The built-in items are numbered 0, 10, 20…, so yours can go between them. Without an `order`, yours
comes last.

[The list of features](../features.md) is made from the built-in plugins' `help` and `description`, by
`cargo xtask sync`.

## Keep the algorithm apart

Put it in a module that doesn't use egui, so it can be tested without the interface. Fill Holes has
`fill.rs` beside its panel in `lib.rs`.

If more than the plugin runs it, such as `gwcli`, it becomes a crate in `crates/ops/`, on `gw-core`
alone, like `gw-op-decimate`.

## In a repository of your own

You don't need a fork. The app is a library too, so a small program can run it with your plugin.

```toml
# Cargo.toml
[dependencies]
gausswerk = { git = "https://github.com/Mistale/gausswerk", tag = "vX.Y.Z" }
gw-plugin-api = { git = "https://github.com/Mistale/gausswerk", tag = "vX.Y.Z" }
gw-plugin-kit = { git = "https://github.com/Mistale/gausswerk", tag = "vX.Y.Z" }  # if you use its helpers

# Splats are slow to work through unoptimized.
[profile.dev.package."*"]
opt-level = 2
```

```rust
// src/main.rs
// No console window beside a release build on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gausswerk::Gausswerk::default() // with the built-in plugins
        .plugin(my_plugin::plugin())
        .run()
}
```

**Name the same tag for each crate**, as your plugin's API has to be the app's.
`crates/gausswerk/examples/with_plugin.rs` is such a program.

### Settings to copy

Cargo reads some settings from your repository only:

| For | Copy |
|---|---|
| Every build | `.cargo/config.toml` |
| An icon on Windows | What `crates/gausswerk/build.rs` does, in a build script of yours |
| The web | `index.html`, `assets/icon.ico` and `web` from `crates/gausswerk`, and `Trunk.toml` and `xtask`. Then run `cargo xtask web serve` |

### Good to know

- **Fewer built-in plugins:** they're Cargo features of `gausswerk`. `default-features = false` leaves
  them out, and `features` adds back those you name.
- **Shared settings:** your program shares its settings and sandboxed plugins with an installed
  Gausswerk.

## Across releases

While Gausswerk is at 0.x, a minor release may change the Rust API. `CHANGELOG.md` says what to change.
(Sandboxed plugins have [a contract that holds](sharing.md#versions).)

Most releases only add to the API. Written this way, your plugin keeps building:

| | Do |
|---|---|
| **Structs you build** | Start from the constructor, preset or `Default` their docs name, with `..` for the rest: `SelectionStep { mode, finish, ..SelectionStep::new(shape) }` |
| **Structs you're handed** | Read fields by name, and destructure only with `..` |
| **Enums you're handed** | Match with a `_` arm, or use their methods. Those that may grow are `#[non_exhaustive]`, such as `JobOutcome`, `Orientation` and `ViewImage` |
| **Enums you hand over** | The same, if you match on one: `ToolAction`, `Menu`, `Role` and `PanelKind` may grow too, though they aren't marked |

**The re-exported crates count as well.** `gw_core` changes more often than the API, and the changelog
lists that. When a release moves to a new egui, that's a breaking change, and egui's own changelog
says what to do.

## Rules

- **Depend on `gw-plugin-api` and `gw-plugin-kit` only**, plus `gw-io` or a crate in `crates/ops/` if you
  need it. Never on another plugin or the app. A test checks this for the built-in ones.
- **Keep the interface quick.** Heavy work goes on [the GPU](gpu.md) or in [a job](background.md#jobs),
  never in a panel's `ui`.
- **The web counts.** There, memory is capped at 4 GB, there are no folders, and `std::thread` doesn't
  work. Use rayon for parallel loops. [Jobs and answers](background.md#on-the-web) has the pitfalls.
- **egui is 0.36**, and most examples online are for older versions. `AGENTS.md` has notes.
- **New dependencies need a permissive license.** Check with `cargo deny check licenses`, then run
  `cargo xtask sync` to remake the notices. Never copy code from the Inria 3DGS repositories or their
  forks.

### When two plugins need the same code

It goes in `gw-plugin-kit`, which is written on the API's public items alone. If a helper seems to need
more than the API offers, a seam is missing: add that to the API first, then write the helper.
