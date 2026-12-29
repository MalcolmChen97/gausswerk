# Gausswerk

A desktop + web toolbox for viewing, cleaning up and editing Gaussian splats, with ordinary
mesh import as a complement. The long-term goal is hundreds of features contributed by the
author and others, so **modularity is a primary design constraint**.

The author is learning Rust through this project: prefer idiomatic Rust, and briefly explain
non-obvious language features (lifetimes, trait objects, borrow-checker workarounds) when
introducing them.

## Stack (decided)

- Rust, Cargo workspace, edition 2024, resolver 3.
- **wgpu** for all rendering (WGSL shaders). Native: Vulkan/DX12/Metal. Web: WebGPU.
- **egui / eframe 0.36** for UI, `transform-gizmo-egui` for gizmos. The app lays out its own
  panels (a column beside the viewport, no docking).
- Crates: `glam` + `bytemuck` (math/GPU data), `gltf` + `tobj` (mesh import), `image` (png/jpeg
  textures, hdr/exr environment maps), `rfd` (file dialogs, works on web).
- Web build via **trunk** (`cargo xtask web` runs it on `index.html`, canvas id
  `gausswerk_canvas`), with threads: Web Workers that share the wasm memory.
- Bevy and Tauri were considered and rejected: Bevy because of API churn and its complex
  custom-render APIs; Tauri because it would mean two UI stacks.

### egui/eframe 0.36 API notes (differs from most online examples)

- `eframe::App` requires `fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame)`; there is no `update`.
  Optional `fn logic(&mut self, ctx: &egui::Context, frame)` for non-UI per-frame work.
- `TopBottomPanel` / `SidePanel` are replaced by `egui::Panel::top(id)` / `Panel::left(id)`; panels
  and `CentralPanel` take `.show(ui, ..)`, not `ctx`.
- Close menus with `ui.close()`.
- Don't use `transform_gizmo_egui::GizmoExt::interact`: it puts a 1×1 widget under the cursor
  every frame, which steals middle/Alt/right drags from the viewport. Use `gw_plugin_kit::gizmo::interact`.

When unsure about an API, read the source in `~/.cargo/registry/src/*/<crate>-<version>/`.

## Workspace layout

| Crate | Responsibility |
|---|---|
| `gw-core` | Data model: `SplatCloud` (structure-of-arrays), layers, selection, commands/undo, and what several crates share (bounds, transforms, k-d tree, parallel loops). No feature's algorithms. **No GPU/UI deps.** |
| `gw-maths` | The maths plugins of both kinds share, on glam alone: planes, a covariance's axes, Euler angles, lengths and counts as text. gw-core and the kit re-export it, and so does the sandboxed plugins' SDK, which builds it for wasm32-wasip2. |
| `gw-io` | Reading and writing files: PLY (custom parser, plain and compressed), `.splat`, `.spz`, SOG, `.ksplat` (read); glTF/OBJ meshes, glTF's splats; projects (`.gwproj`); COLMAP captures and their priors; pictures and MP4 video. Saves are atomic. |
| `gw-gpu` | What GPU work builds on, whatever it's for: readback, the radix sort, dispatches; feature `testing`: the tests' shared device and every shader through FXC. **On wgpu alone.** |
| `gw-render` | wgpu renderer: splat pipeline, depth sort, mesh pipeline. |
| `gpu/*` | Features' work on the GPU, a crate each on `gw-gpu` and, where it needs one, the renderer, whose shading, light maps and preview stage it can use (`scene::shading`, `scene::light_maps`, `splat::shading`, `splat::preview`): `gw-gpu-bake` (lit meshes into splats, relit splats' light into their colors), `gw-gpu-paint` (what a Blend or Stamp stroke makes, drawn while it goes on), `gw-gpu-train` (fits splats to views, for Refine). The app runs it for the plugins that ask, and hands it the device. |
| `gw-plugin-api` | The plugin contract: `Plugin` trait + `Registry`, contexts and requests. Every feature registers here. |
| `gw-plugin-headless` | The part of the contract that needs no window: file formats, and which reads or writes a file; commands with their parameters, and recipes of them. **No GPU/UI deps.** `gw-plugin-api` re-exports it, and a plugin that adds these alone (a `HeadlessPlugin`) is built on it, so `gwcli` can load it. |
| `gw-plugin-kit` | Helpers for plugins on the API's public items: widgets, surface pickers, gizmo and overlay helpers. |
| `plugins/*` | The built-in tools, panels, menu items and formats: a plugin crate each (`crates/plugins/crop` is `gw-plugin-crop`, feature `gw-plugin-crop`), on `gw-plugin-api` and `gw-plugin-kit` only (plus gw-io or `ops/*` crates). |
| `ops/*` | Headless algorithms that more than their plugin runs, a crate each on `gw-core` alone: `gw-op-meshing` (splats to mesh), `gw-op-decimate` (Decimate, Splats from Mesh), `gw-op-collision` (the app's walk mode). |
| `gw-plugin-example` | A small plugin written only against `gw-plugin-api` and `gw-plugin-kit`, which the app runs with in `cargo run -p gausswerk --example with_plugin`. |
| `gw-plugin-wasm` | Sandboxed plugins: WebAssembly components (WIT; wasmtime on the desktop, wcmp on the web), feature `wasm-plugins`. Guest SDK `gausswerk-plugin` in `plugins/sdk`, guests in `plugins/starter` (the least, to copy), `plugins/wasm-example` (on the SDK, everything), `plugins/wasm-tests` (what only the host's tests need: crashes, refusals), `plugins/wasm-minimal` (raw wit-bindgen), `plugins/wasm-go` (Go, componentize-go) and `plugins/wasm-js` (TypeScript, componentize-qjs; both tested from their builds in `tests/fixtures/`), all outside the workspace. Built-in sandboxed plugins (`plugins/measure`, feature `gw-plugin-measure`; `plugins/primitives`; `plugins/scene`; `plugins/view-menu`) are embedded from `crates/gausswerk/plugins/`, where `cargo xtask sync` builds them (with the list of sources a test checks) when their Cargo.toml says `built-in = true`. |
| `gw-session` | The editing session: the open document, its undo history, whether it's saved, what happened to it, and the rules for what's selected and active and the context plugins get. **No window or GPU deps** (gw-core and the plugin API alone); the app holds one `Session` and draws around it, and plugins' tests run their code on one (`Session::run`). |
| `gw-threads` | Background work (`spawn`) on threads or Web Workers, and the rayon pool it runs on. |
| `gausswerk` | App shell, a library whose `Gausswerk` builder runs it with more plugins (native and wasm entries in `lib.rs`), and its program (`main.rs`). |
| `gw-cli` | `gwcli`, the headless command line (info, convert, SH, transforms, commands and recipes, batches) on `gw-core`, `gw-io` and the headless plugins (the file formats, the Edit menu, Decimate, Select by Attributes). Not a default workspace member: add new crates to `members` and `default-members` in the root `Cargo.toml` (crates in `crates/plugins/`, `crates/ops/` and `crates/gpu/` are picked up by a glob). |
| `xtask` | The development commands, `cargo xtask <command>`: a module each, on the standard library alone; not shell scripts, which PowerShell doesn't run. A workspace of its own, so that a hook or an editor doesn't wait for a build that's running. |
| `lints` | Gausswerk's own lint rules, a module each, which dylint runs (`cargo xtask lints`). A workspace of its own, on the pinned nightly and the compiler's crates. |

## Architecture rules

- Tools operate on `gw-core` data; the renderer only mirrors that data to the GPU.
- A feature's algorithms live with its plugin, in a module of the plugin crate that
  doesn't use egui (`crates/plugins/fill/src/fill.rs`). When more than the plugin runs one
  (gwcli, the app, another crate's tests), it becomes a crate in `crates/ops/`, on
  `gw-core` alone, which they all depend on. `gw-core` keeps the data model and what
  several crates share: a module there that one plugin uses belongs in that plugin. What a feature
  does on the GPU by itself is a crate in `crates/gpu/`, never a module of `gw-render`,
  which names no feature (a test checks): one that changes how splats are drawn before the
  document changes gives the renderer passes to run (`gw_render::splat::preview`).
- `GausswerkApp` and `SceneRenderer` hold the app's and the renderer's state in groups
  (`Toasts`, `Selecting`, `PluginState`; `PostPasses`, `Shadows`): a field a feature
  adds goes in the group it belongs to, or a new one, not loose beside them.
- Splats are stored as a structure of arrays (SoA). Values are stored as in 3DGS PLY files
  (log-scales, pre-sigmoid opacity, SH DC + rest).
- Use per-splat state flags (selected / hidden / locked / deleted), as SuperSplat does.
  Deletion becomes physical only at export, which keeps undo cheap.
- Every edit goes through the command/undo system so all plugins get undo for free.
- Built-in features are plugins with a third party's seams: a crate in `crates/plugins/`
  depending on `gw-plugin-api` and `gw-plugin-kit` only (plus a library like `gw-io` if it
  needs one), never on another plugin or the app; the app names them only as optional
  dependencies, whose features its build script registers (`app/plugins.rs`). Tests in `app/conventions.rs` check this and its kin:
  the crates' dependencies, the libraries plugins link, the ops the app runs itself
  (`APP_OPS`), no plugin item named by the app,
  shared modules having two users, the plugin guide covering the API.
- When a convention turns out broken and a check could have caught it, add the check
  along with the fix: a lint of Gausswerk's own in `lints/` for a rule about code (its doc says
  what the rule asks and why, and an exception is an `#[expect(the_lint, reason = "..")]` where
  it's needed; a call nothing should make is a lint in `lints/src/calls.rs`), a test in
  `app/conventions.rs` for what compares crates, manifests or docs. Exceptions say why, each.
  Lint levels for every crate go in the root `Cargo.toml`'s
  `[workspace.lints]`, with why; each crate takes them with `[lints] workspace = true`
  (cargo warns of one that doesn't, which CI fails).
  A function over `clippy.toml`'s complexity thresholds says why in an `#[expect(.., reason = "..")]`:
  lower a threshold once the functions over it are split.
- Nothing made from other files is kept by hand. A list the code implies is worked out
  from it (a glob, a build script) rather than written beside it. A file a tool makes and
  the repo keeps (the contract's names, the built-in sandboxed plugins, the list of
  features, the license notices) is remade by `cargo xtask sync`, and the check that finds it
  stale remakes it and fails once (`feature_list.rs`'s `keep`), or says to run the script
  where a test can't. Kept by hand is only what takes judgment: CHANGELOG.md, the WIT snapshot taken at a
  release. A change that would add a step to remember adds it to `cargo xtask sync` or a build
  script instead.
- Built-in plugins write their panels and options as data (`gw_plugin_kit::form`), not with egui,
  which is for the viewport (drawing over it, handles, keys). A widget they need and `form` lacks is
  added to it. The lint `plugin_draws_own_controls` flags the rest: a file that has to draw its
  own controls says why in an `#![expect(plugin_draws_own_controls, reason = "..")]`. Nor do
  plugins keep globals or downcast (`plugin_global_state`).
- Keep `gw-plugin-api` small: it holds only what a plugin can't do without the app (traits,
  registry, contexts, requests). Code two plugins share, or a plugin and the app, goes into
  `gw-plugin-kit`, which builds on the API's public items alone (the same test checks its
  dependencies). If a helper can't be written that way, add the missing seam to the API
  on its own, then the helper to the kit.
- Keep the API growable (`docs/plugins/compiled-in.md`, "Across releases"): a struct plugins build
  gets a constructor, preset or `Default` its docs name, built-in plugins build it with
  `..` from that; an enum the app hands plugins that may grow is `#[non_exhaustive]`,
  with what plugins need per kind as methods in the API crate (where matches stay
  exhaustive); enums plugins hand the app stay unmarked, so the app's matches stay
  exhaustive. `cargo xtask semver` (in CI and `cargo xtask check`) compares the API, the kit and
  what the API re-exports (gw-core, gw-maths, egui's version, ...) with the last release: an
  item of gw-core that only gw-core uses is `pub(crate)`, and a change that breaks plugins needs a `**Breaking: ...**` line
  under CHANGELOG.md's Unreleased, Plugin API, saying what to change.
- Heavy per-splat work (selection by brush/box/sphere, filters) should be done in GPU compute shaders.
- Plugins: compile-time crates, toggled by Cargo features, plus sandboxed WebAssembly
  components loaded at start-up, which are how others extend the app without their users
  needing a build of their own: keep the contract as broad as the native API, and a gap
  between the two one to close or to give the sandbox as the reason for
  (`gw-plugin-wasm`, contract in its `wit/gausswerk.wit`;
  menu items, panels, commands, splat and mesh formats, jobs, splat edits and tools; on the web, kept in
  the browser's storage, with calls run on workers of the plugin's own that share the app's
  memory, one for menus, panels and tools and one for formats and jobs).
  Keep the WIT file additive within its minor version (never change a type or exported
  interface guests use: wasmtime matches them exactly; the header of the WIT file says
  what is additive), and bump its patch version (`package` line and `WIT_VERSION`) with
  the change: `tests/compat.rs` checks it against `wit-released/`; its
  module doc has the steps at a release. Have `plugins/wasm-example` call what you add (or
  `plugins/wasm-tests`, the tests' own plugin, for what no plugin author would want to see),
  with a test of what the host makes of it: `tests/guest/contract.rs` fails for a function no
  tested plugin calls. The names the sets named by strings take
  (menus, roles, icons, keys, ...) are listed in `wit/names.txt`, which `cargo xtask sync`
  makes from the host's tables (`src/names.rs`), and which only grows within the minor
  version and bumps the patch version as the WIT file does.
- Web constraints: chunk large GPU buffers to fit per-device buffer size limits; wasm32 memory
  is capped at 4 GB.

## License

MIT (`LICENSE`, `license = "MIT"` in the workspace manifest). New dependencies must be
permissive: `cargo deny check licenses` enforces the allowlist in `deny.toml` (keep
`about.toml`'s `accepted` in step). Their notices are embedded in the app (Help → Licenses,
`app/licenses.rs`, `include_str!` of `crates/gausswerk/THIRD_PARTY_LICENSES.txt`):
`cargo xtask sync` remakes that file (with cargo-about), and `cargo xtask check` and CI fail while it's stale. The one exception is wcmp (MPL-2.0, a file-level
copyleft, for the web's sandboxed plugins: per-crate exceptions in `deny.toml`). No GPL/LGPL/AGPL crates, and never copy code from the
original Inria 3DGS repos (graphdeco-inria/gaussian-splatting, diff-gaussian-rasterization)
or their forks (e.g. Mip-Splatting): their license is non-commercial research only. Using
their file layouts and published maths is fine. Code copied from permissive projects keeps
its copyright notice in a comment.

## References

- Brush (github.com/ArthurBrussee/brush): Rust + wgpu splat trainer/renderer with a GPU radix
  sort. Apache-2.0: reusable with its notice kept.
- SuperSplat (PlayCanvas): the benchmark for cleanup-editor features and UX.
- bevy_gaussian_splatting: another Rust splat renderer to compare against.

## Commands

```sh
cargo xtask check                 # all of CI's checks, some minutes; run before pushing, not for each commit
cargo xtask check quick           # for each commit, with the tests of the crates it touches: formatting, clippy and Gausswerk's own lints on the workspace only (for gw-plugin-wasm, also run its clippy with --all-targets --features wcmp); --no-gpu skips the GPU tests
cargo xtask health                # the health check's measurements (docs/notes/health-check.md)
git config core.hooksPath .githooks   # once per clone: formatting, and CHANGELOG.md for plugin/API commits ("Changelog: none (why)" if none)
cargo run                         # native app
cargo run -p gw-cli -- --help     # command line (gwcli)
cargo build -j 4                  # limit parallel jobs if Windows runs out of virtual memory (os error 1455)
cargo clippy --workspace          # its thresholds are in clippy.toml
cargo test --workspace            # plain `cargo test` leaves out gw-cli
cargo xtask lints                 # Gausswerk's own lints (`lints/`), with dylint; --web lints the web build, --test runs their tests
cargo xtask fmt                   # cargo fmt, plus imports grouped and merged (a pinned nightly rustfmt)
cargo deny check                  # dependency licenses, advisories, sources
cargo xtask sync                  # remakes the generated files: the contract's names, its copies and test guests while it's unreleased, built-in sandboxed plugins (the pre-commit hook does too), the built-in items' ids (adds new ones only), docs/features.md, license notices
cargo xtask web serve --open           # web app (on the nightly xtask/src/nightly.rs pins)
cargo xtask web serve --features automation           # web app with window.gausswerk, a JS API to drive it (docs/notes/testing.md)
cargo xtask web cargo clippy -p gausswerk           # cargo for the web
git push origin main, then git tag vX.Y.Z && git push origin vX.Y.Z    # release (X.Y.Z = Cargo.toml's new version), after bumping it and writing CHANGELOG.md's section; tag only once CI passed on that commit, as release.yml doesn't wait for it: release.yml checks the tag, builds the Windows, macOS, Linux and web packages, signs where they come from and attaches them to the release; pages.yml then puts the web one on GitHub Pages
```

## Environment

Windows 11, VS Code. Rust stable (rustup), MSVC from VS 2022 Community, the
`wasm32-wasip2` target installed, the nightly `xtask/src/nightly.rs` pins (installed on first
use, by the xtask commands `fmt`, `web` and `lints`), cargo-dylint and dylint-link, trunk 0.21.14 installed as a prebuilt binary in `~/.cargo/bin`. Heavy
parallel builds can run out of virtual memory ("paging file too small"); use fewer `-j` jobs.

## Testing

- GPU tests run on a test-only device (gw-gpu's feature `testing`, a dev-dependency) and skip
  when no adapter exists. `GW_TEST_FALLBACK_ADAPTER=1` runs them on WARP; `WGPU_BACKEND=dx12`
  etc. picks a backend. Each test binary creates that device once and shares it
  (`gw_gpu::testing::device()`, `shared_gpu()` in the app tests, both a `OnceLock`): creating a Vulkan device
  while other test threads create or use theirs intermittently deadlocks on NVIDIA, even with
  creation behind a mutex. New GPU tests must use those helpers and never create a device.
- CI (`.github/workflows/ci.yml`) runs fmt, `cargo deny`, clippy (`-D warnings`), Gausswerk's own lints, the docs'
  links, the web build and the tests on Linux, without a GPU: GPU tests skip there, so run them locally.
  `cargo xtask check` runs the same steps: a step added to one goes in the other.
  The author pushes: don't push unless asked.
- End-to-end UI tests live in `gausswerk/src/app/tests/` (`egui_kittest`, real app + wgpu), a
  module per area; helpers more than one area uses are in `app/tests.rs`.
  Real-scene tests are `#[ignore]`d and driven by `GAUSSWERK_TEST_*` variables; see
  `docs/notes/testing.md`, which lists them.

## Gotchas

- DX12 without `dxcompiler.dll` compiles shaders with FXC, which can't write a dynamically
  indexed array inside a struct (`X3500`): write a plain local array, then build the struct.
  `gw_gpu::testing::fxc` (Windows, no GPU) runs shaders through FXC: add new modules to the
  test of the crate they're in (gw-render's `fxc_tests`).
- `cs_project` binds 8 storage buffers, WebGPU's guaranteed maximum; `splat.wgsl` binds the
  layer table as a uniform: at most 256 entries (layers plus their crop volumes), and
  `LayerGpu` is 256 bytes, so the table fills 64 KiB with no room left per entry.
- egui_kittest: a menu's first frame is a sizing pass (buttons disabled), so step twice after
  opening one.
- Don't drive the native app with OS-level input (SendInput/PostMessage).
- Web: the UI thread can't wait for a lock (browsers trap it), so don't share a
  `Mutex` between a job or worker and the UI; hand results back through a channel or
  `JobOutput::then`. The UI thread's parallel loops run on workers too (`gw_threads::start`),
  so they must not lock a `Mutex` or wait on a `OnceLock` either.
  Write parallel loops with rayon, never `std::thread::spawn`/`scope` (no threads on the web).
  Don't block inside a rayon task waiting for another one (it may never be run).
- When editing files from the shell, avoid perl substitutions whose pattern contains `\|`
  (perl treats it as alternation); use the editor tool instead.
- A compile error saying an item just added to another crate isn't there, when it is: stale
  cargo metadata. `touch` the file it's in and build again.
- glam 0.34 removed `Mat4::look_at_*`/`perspective_*`; use `glam::camera::rh::{view, proj::directx}`.

## Docs

The code is the reference for how a feature works: module docs say what a module is for,
and comments say why where it isn't obvious. Put the reason for a choice next to the code
it explains, above all an alternative that doesn't work (so nobody tries it again), rather
than in a separate document. Comments describe the code as it is, for a reader who never
saw it otherwise: put a reason as a fact about the design or the alternative
("unprojecting the far plane loses `w` to rounding"), never as history (a value's previous
setting, "used to", "an earlier version", a regression test retelling its bug). History
goes in commit messages. Leave out measurements from particular runs and scenes ("on the
house scan", dated sizes, timings, dB) unless the code depends on them; a test or example
that measures them is better. The rules in full, what gets a comment and how it's worded,
are the `code-comments` skill's (`.claude/skills/code-comments/SKILL.md`).

| Doc | Covers |
|---|---|
| `docs/architecture.md` | The crates and how they fit together, on a page, for newcomers: its crate diagram and the README's are checked against the manifests (`app/conventions/diagrams.rs`) |
| `docs/features.md` | What each tool, command and panel is for, for users: made by `cargo xtask sync` from the plugins' `about()` (`help`, or `description`), so change it there |
| `docs/ux-grammar.md` | How the interface is structured and the rules it follows (tools, commands, sections, objects, zones, feedback): read before changing UI, in the shell or a plugin; guidelines, not a complete spec, so apply its principles where it's silent and update it when a rule changes. It names kinds of things, not particular tools or commands |
| `docs/plugins.md`, `docs/plugins/` | How to write a plugin (for plugin authors): a front page, and a page for each task, sandboxed plugins' first. Keep them in step when the API changes, and airy: a guide to read, not a reference, with short paragraphs, a heading per question, a table for what's looked up, and the full detail left to doc comments and the WIT file |
| `docs/notes/roadmap.md` | Open work by area: add what a change leaves undone, remove what it finishes |
| `docs/notes/testing.md` | Test setup, CI, the real-scene tests and their variables, driving the web app |
| `docs/notes/health-check.md` | What a pass over the whole codebase looks for (before a release, say), beyond what CI checks |
| `docs/design/` | Designs for work still open: one is deleted (its leftovers moved to the roadmap) once its work is done |
