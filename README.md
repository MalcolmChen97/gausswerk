# Gausswerk

A modular toolbox for viewing, cleaning up and editing Gaussian splats, with ordinary
meshes alongside them. Runs on Windows, macOS (Apple silicon) and Linux, and in the browser.

<p align="center"><img src="docs/media/demo.webp" alt="Isolating a backpack from a splat scan in Gausswerk (4× speed)" width="784"></p>

<p align="center"><i>The full minute, at normal speed with notes:</i></p>

https://github.com/user-attachments/assets/22b3054f-073f-4627-bd2a-ebb9e67fbb37

**[Download the latest release](https://github.com/Mistale/gausswerk/releases/latest)**

> Gausswerk is at 0.x and changing quickly. Files and projects from one release open in
> the next, but the plugin API may change between minor releases (each change is listed in
> [CHANGELOG.md](CHANGELOG.md)).

## Features

- **Cleanup:** box, brush and lasso selection, Select Similar (click the sky and select
  all of it), Separate (an object apart from the floor it stands on, from a stroke on
  each), Select Linked (a floater's whole island, or everything but the floaters),
  selection by attributes (color, opacity, size, shape, position) with live histograms,
  crop boxes and spheres, and hide, lock and delete. Every edit can be undone.
- **Editing:** move, rotate and scale with a gizmo or numbers, lattice deformation, paint
  and tint, cut/copy/paste between layers, and primitives made of splats or triangles.
- **Scene setup:** level the scene from the floor, give it a real-world scale from one
  measurement, align scans to each other from matching points, and organise them into layers.
- **Processing:** decimate to fewer splats that still look like the original, fill holes,
  turn splats into a closed mesh, and bake a lit mesh into splats.
- **Meshes:** glTF and OBJ import with a node outliner, face painting, and lighting from an
  environment map and sun, with shadows. Splats can be relit to match.
- **Capture data:** attach the COLMAP dataset a scan was trained from, show its cameras
  and check the splats' depth against it.
- **Formats:** 3DGS PLY, compressed PLY, `.spz`, `.splat`, SOG and `.ksplat` (read) for
  splats; glTF/GLB, OBJ and PLY for meshes, glTF with splats (`KHR_gaussian_splatting`);
  `.gwproj` projects.
- **Command line:** `gwcli` inspects, converts and batch-processes splat files: decimate,
  reduce SH bands, transform.
- **Plugins:** every tool above is a plugin written against a public API. You can add your
  own, either compiled in or as sandboxed WebAssembly components loaded at start-up.

## Download

Each [release](https://github.com/Mistale/gausswerk/releases) has:

| Package | Contents |
|---|---|
| `gausswerk-vX.Y.Z-windows-x64.zip` | `gausswerk.exe` (the app) and `gwcli.exe`. |
| `gausswerk-vX.Y.Z-macos-arm64.zip` | `Gausswerk.app` and `gwcli`, for Macs with Apple silicon (M1 and later). |
| `gausswerk-vX.Y.Z-linux-x64.tar.gz` | `gausswerk` and `gwcli`. |
| `gausswerk-vX.Y.Z-web.zip` | The web app, to put on any static web server. |

There's nothing to install: unpack the archive and run the app. The macOS app isn't signed
by an Apple developer account, so macOS stops it the first time: open it once, then in
System Settings → Privacy & Security choose Open Anyway (on macOS 14 and earlier,
Control-click the app and choose Open). The web app needs a browser
with WebGPU. It uses several threads when the server sends the cross-origin isolation
headers (`Cross-Origin-Opener-Policy: same-origin`,
`Cross-Origin-Embedder-Policy: require-corp`). Without them it switches to a slower
single-threaded build.

## Command line

```sh
gwcli info scan.ply
gwcli run scan.ply --decimate 1M --sh 1 -o scan.sog
gwcli --help
```

## Building from source

Built with Rust, [wgpu](https://wgpu.rs) and [egui](https://github.com/emilk/egui).
The toolchain is pinned in `rust-toolchain.toml`.

```sh
cargo run                                   # the app
cargo run -p gw-cli --release -- --help     # gwcli
```

Web (requires [trunk](https://trunkrs.dev) and `rustup target add wasm32-unknown-unknown`):

```sh
cd crates/gausswerk
trunk serve --open
```

### Workspace

| Crate | Purpose |
|---|---|
| `gw-core` | Splat data model, layers, selection, commands/undo. No GPU or UI dependencies. |
| `gw-maths` | The maths plugins of both kinds share: planes, angles, lengths as text. |
| `gw-io` | Import/export: PLY (plain and compressed), `.splat`, `.spz`, SOG, `.ksplat` (read), projects, glTF (with splats), OBJ, COLMAP. |
| `gw-render` | wgpu renderer: splat pipeline, GPU sort, meshes. |
| `gw-plugin-api` | Plugin traits and registry — the extension surface. |
| `gw-plugin-kit` | Helpers for plugins, built on the API: widgets, pickers, gizmo and overlay helpers. |
| `plugins/*` | The built-in tools and panels: a plugin crate each, written against the plugin API only. |
| `ops/*` | Headless algorithms more than their plugin runs (meshing, decimation, collision). |
| `gw-plugin-example` | A small plugin to start new ones from (`cargo run -p gausswerk --example with_plugin`). |
| `gw-plugin-wasm` | Sandboxed plugins: WebAssembly components loaded at start-up (feature `wasm-plugins`, which the default build includes). |
| `gw-session` | The editing session: the open document, its undo history and what happened to it, without a window. |
| `gw-threads` | Background work on threads, or Web Workers on the web. |
| `gausswerk` | The app shell (native + web entry points). |
| `gw-cli` | `gwcli`: inspect, convert and process splat files from the command line. |

## Writing a plugin

To make a plugin others can install in the Gausswerk they have, write a sandboxed one: a
WebAssembly component with tools, panels, menu commands, file formats or jobs, in any
language with WIT tooling. Start from `plugins/starter` (Rust), or `plugins/wasm-go` (Go).

The app's own tools are plugins compiled in, written against the Rust plugin API; start one
from `crates/gw-plugin-example`. [docs/plugins.md](docs/plugins.md) explains both, and which
to choose.

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md): where a change goes, the checks to run before a
commit, tests and docs.

## License

Gausswerk is licensed under the [MIT License](LICENSE). Unless you state otherwise,
any contribution you submit for inclusion is licensed under the same terms.

Dependencies must stay MIT-compatible: `cargo deny check licenses` enforces the allowlist in
[deny.toml](deny.toml). The dependencies' notices are shown in the app (Help → Licenses);
`scripts/sync.sh` remakes them when dependencies change.
