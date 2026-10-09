# Gausswerk

A modular toolbox for viewing, cleaning up and editing Gaussian splats, with support
for importing ordinary meshes alongside them. Runs natively and in the browser.

Built with Rust, [wgpu](https://wgpu.rs) and [egui](https://github.com/emilk/egui).

## Workspace

| Crate | Purpose |
|---|---|
| `gw-core` | Splat data model, selection, commands/undo. No GPU or UI dependencies. |
| `gw-io` | Import/export: PLY, `.splat`, `.spz`, glTF, OBJ, ... |
| `gw-render` | wgpu renderer: splat pipeline, GPU sort, meshes. |
| `gw-plugin-api` | Plugin traits and registry — the extension surface. |
| `gw-tools` | Built-in tools, registered through the plugin API. |
| `gausswerk` | The app shell (native + web entry points). |

## Running

Native:

```sh
cargo run
```

Web (requires [trunk](https://trunkrs.dev) and `rustup target add wasm32-unknown-unknown`):

```sh
cd crates/gausswerk
trunk serve --open
```
