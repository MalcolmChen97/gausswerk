# Gausswerk

A desktop and web toolbox for viewing, cleaning up and editing Gaussian splats, with ordinary
meshes alongside. The goal is hundreds of features by many people, so **modularity comes first**.

Rust (edition 2024), wgpu with WGSL shaders, egui/eframe 0.36. The web build is wasm with threads.
Bevy (API churn, custom rendering) and Tauri (a second UI stack) were considered and ruled out.

This file holds what every task needs. For the rest, read what the task calls for:

| About | Read |
|---|---|
| The crates, and what an edit goes through | `docs/architecture.md` |
| Where a change goes, and what to read first | `CONTRIBUTING.md` |
| Any change to the interface | `docs/ux-grammar.md` |
| Plugins of both kinds | `docs/plugins.md`, and its pages in `docs/plugins/` |
| Tests, real scenes, driving the web app | `docs/notes/testing.md` |
| Open work | `docs/notes/roadmap.md`, `docs/design/`; what others can act on is an issue on GitHub |
| Releasing | the top of `.github/workflows/release.yml` |

## Commands

```sh
cargo run                        # the app
cargo run -p gw-cli -- --help    # gwcli, the command line
cargo test -p <crate>            # plain `cargo test` leaves out gw-cli
cargo xtask check quick          # before each commit: formatting, clippy, Gausswerk's own lints
cargo xtask check                # before a push: all of CI's checks and the GPU tests, some minutes
cargo xtask fmt                  # cargo fmt, and imports grouped
cargo xtask sync                 # remakes the generated files
cargo xtask web serve --open     # the web app; `cargo xtask web cargo clippy -p gausswerk` checks it
```

- Commit with a subject like `Area: what changed`. Don't push unless asked.
- Once per clone: `git config core.hooksPath .githooks`.
- For `gw-plugin-wasm`, also run clippy with `--all-targets --features wcmp` (the web's engine).

## Architecture rules

Tests (`crates/gausswerk/src/app/conventions/`) and lints (`lints/src/`) check many of these, and
say what to do instead.

**Data and edits**

- Every change to the document is a `gw_core::Edit`, so it can be undone.
- Tools work on `gw-core` data. The renderer only mirrors it, and names no feature.
- Splats are a structure of arrays, with values as in 3DGS PLY files: log scales, opacity before the
  sigmoid, SH coefficients. Deleting sets a flag; export leaves those splats out.
- Heavy per-splat work belongs in compute shaders.

**Where code goes**

- A feature is a plugin crate in `crates/plugins/`, on `gw-plugin-api` and `gw-plugin-kit` (and
  `gw-io` or `ops/*`), never on another plugin or the app. The app doesn't name it.
- Its algorithm is a module without egui. One that several crates run is a crate in `crates/ops/`; a
  feature's own GPU work is one in `crates/gpu/`.
- `gw-core` and `gw-plugin-kit` hold what several users share. `gw-plugin-api` holds only what a
  plugin can't do without the app: if a helper needs more, add the seam there and the helper to the kit.
- Panels are data (`gw_plugin_kit::form`), not egui code, which is for drawing in the viewport.
- New fields of `GausswerkApp` and `SceneRenderer` go in the group they belong to.

**Public contracts**

- The plugin API must be able to grow: `docs/plugins/compiled-in.md`, "Across releases". Structs get a
  constructor, enums the app hands out are `#[non_exhaustive]`. A breaking change needs a
  `**Breaking: ..**` line in `CHANGELOG.md`.
- Sandboxed plugins are the main way for others to extend the app, so what the API gains, they
  should too. `crates/gw-plugin-wasm/wit/gausswerk.wit` only grows within a minor version: its header
  has the rules, `tests/compat.rs` the steps. A tested guest has to call what you add.

**Upkeep**

- Generated files are remade by `cargo xtask sync`, never by hand. If a change would leave a step to
  remember, automate it there.
- A broken convention that a check could have caught gets the check along with the fix.
- An exception to a lint is an `#[expect(.., reason = "..")]` on the spot.

## Gotchas

- **egui 0.36 differs from most examples online.** `eframe::App` has `fn ui(&mut self, ui, frame)`
  instead of `update`, and `logic` for other work per frame. Panels are `egui::Panel::left(id)` and
  take `.show(ui, ..)`. Menus close with `ui.close()`.
- **glam 0.34** has `glam::camera::rh::{view, proj::directx}` instead of `Mat4::look_at_*` and
  `perspective_*`. For any API you're unsure of, read its source in `~/.cargo/registry/src`.
- **The web's UI thread can't wait for a lock.** Share no `Mutex` or `OnceLock` with a job, nor lock
  one in a parallel loop the UI runs: hand results back by channel or `JobOutput::then`. Use rayon,
  never `std::thread`, and don't block in a rayon task on another.
- **The web's limits:** 4 GB of memory, 8 storage buffers per shader stage (`cs_project` uses them
  all), and buffers small enough to need splitting.
- **DX12's shader compiler (FXC)** can't write to a dynamically indexed array in a struct (`X3500`).
  Add new shader modules to their crate's `fxc_tests`.
- **GPU tests share one device** (`gw_gpu::testing::device()`, `shared_gpu()` in the app's tests).
  Making another can deadlock. CI has no GPU, so run them locally.
- **egui_kittest:** a menu's first frame only measures it, so step twice after opening one.
- **Never drive the native app with OS-level input** (SendInput, PostMessage).
- **"Not found" for an item just added to another crate** is stale metadata: `touch` its file.

## Docs

- Comments and docs say what is and why, never what was: history goes in commit messages. The rules
  are in `.claude/skills/code-comments/SKILL.md`.
- A reason sits next to the code it explains, above all for an alternative that doesn't work.
- Update what your change affects: `CHANGELOG.md` (for users), the plugin guide (short, a guide and
  not a reference), `docs/ux-grammar.md` when a rule changes, and the roadmap.
- `docs/features.md` is made from the plugins' `about()`: change it there.

## License

MIT. New dependencies must be permissive (`cargo deny check licenses`). Never copy code from GPL
projects, or from the Inria 3DGS repositories and their forks (Mip-Splatting too), which are for
non-commercial research only: their maths and file layouts are fine. Code from a permissive project,
such as [Brush](https://github.com/ArthurBrussee/brush), keeps its copyright notice.
