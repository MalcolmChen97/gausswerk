# Gausswerk

A modular toolbox for viewing, cleaning up and editing Gaussian splats, with support
for importing ordinary meshes alongside them. Runs natively and in the browser.

Built with Rust, [wgpu](https://wgpu.rs) and [egui](https://github.com/emilk/egui).

## Workspace

| Crate | Purpose |
|---|---|
| `gw-core` | Splat data model, layers, selection, commands/undo. No GPU or UI dependencies. |
| `gw-io` | Import/export: PLY, `.splat`, `.spz`, SOG, projects, glTF, OBJ, COLMAP. |
| `gw-render` | wgpu renderer: splat pipeline, GPU sort, meshes. |
| `gw-plugin-api` | Plugin traits and registry — the extension surface. |
| `gw-plugin-kit` | Helpers for plugins, built on the API: widgets, pickers, gizmo and overlay helpers. |
| `plugins/*` | The built-in tools and panels: a plugin crate each, written against the plugin API only. |
| `ops/*` | Headless algorithms more than their plugin runs (meshing, decimation, collision). |
| `gw-plugin-example` | A small plugin to start new ones from (`--features example-plugin`). |
| `gw-plugin-wasm` | Sandboxed plugins: WebAssembly components loaded at start-up (`--features wasm-plugins`). |
| `gw-threads` | Background work on threads, or Web Workers on the web. |
| `gausswerk` | The app shell (native + web entry points). |
| `gw-cli` | `gwcli`: inspect, convert and process splat files from the command line. |

## Running

Native:

```sh
cargo run
```

Command line (convert, decimate, reduce SH, transform, batches):

```sh
cargo run -p gw-cli --release -- run scan.ply --decimate 1M --sh 1 -o scan.sog
cargo run -p gw-cli --release -- --help
```

Web (requires [trunk](https://trunkrs.dev) and `rustup target add wasm32-unknown-unknown`):

```sh
cd crates/gausswerk
trunk serve --open
```

## Writing a plugin

Tools, panels, menu commands, file formats and GPU filters are all added through the
plugin API. [docs/plugins.md](docs/plugins.md) explains how, starting from
`crates/gw-plugin-example`. Plugins can also be sandboxed WebAssembly components, loaded
at run time and written in any language with WIT tooling (`plugins/wasm-example`).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md): where a change goes, the checks to run before a
commit, tests and docs.

## License

Gausswerk is licensed under the [MIT License](LICENSE). Unless you state otherwise,
any contribution you submit for inclusion is licensed under the same terms.

Dependencies must stay MIT-compatible: `cargo deny check licenses` enforces the allowlist in
[deny.toml](deny.toml). The dependencies' notices are shown in the app (Help → Licenses);
regenerate them when dependencies change with
`cargo about generate about.hbs -o crates/gausswerk/THIRD_PARTY_LICENSES.txt`.
