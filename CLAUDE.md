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
- **egui / eframe 0.36** for UI. Planned: `egui_dock` for panels, `transform-gizmo-egui` for gizmos.
- Planned crates: `glam` + `bytemuck` (math/GPU data), `gltf` + `tobj` (mesh import), `rfd` (file dialogs, works on web).
- Web build via **trunk** (`crates/gausswerk/index.html`, canvas id `gausswerk_canvas`).
- Bevy and Tauri were considered and rejected: Bevy because of API churn and its complex
  custom-render APIs; Tauri because it would mean two UI stacks.

### egui/eframe 0.36 API notes (differs from most online examples)

- `eframe::App` requires `fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame)`; there is no `update`.
  Optional `fn logic(&mut self, ctx: &egui::Context, frame)` for non-UI per-frame work.
- `TopBottomPanel` / `SidePanel` are replaced by `egui::Panel::top(id)` / `Panel::left(id)`; panels
  and `CentralPanel` take `.show(ui, ..)`, not `ctx`.
- Close menus with `ui.close()`.

When unsure about an API, read the source in `~/.cargo/registry/src/*/<crate>-<version>/`.

## Workspace layout

| Crate | Responsibility |
|---|---|
| `gw-core` | Data model: `SplatCloud` (structure-of-arrays), selection, commands/undo. **No GPU/UI deps.** |
| `gw-io` | Import/export: PLY (custom parser), `.splat`, `.ksplat`, `.spz`, glTF Gaussian splatting extension; glTF/OBJ meshes. |
| `gw-render` | wgpu renderer: splat pipeline, GPU radix depth sort, mesh pipeline. |
| `gw-plugin-api` | `Plugin` trait + `Registry`. Every feature registers here. |
| `gw-tools` | Built-in tools, registered via `gw_tools::register_all`. |
| `gausswerk` | App shell: native `main` + wasm entry (`#[cfg(target_arch = "wasm32")]`). |

## Architecture rules

- Tools operate on `gw-core` data; the renderer only mirrors that data to the GPU.
- Splats are stored as a structure of arrays (SoA). Values are stored as in 3DGS PLY files
  (log-scales, pre-sigmoid opacity, SH DC + rest).
- Use per-splat state flags (selected / hidden / locked / deleted), as SuperSplat does.
  Deletion becomes physical only at export, which keeps undo cheap.
- Every edit goes through the command/undo system so all plugins get undo for free.
- Heavy per-splat work (selection by brush/box/sphere, filters) should be done in GPU compute shaders.
- Plugins: compile-time crates now, toggled by Cargo features. A WASM component-model plugin
  host (wasmtime + WIT) is a possible later step for third-party plugins, desktop first.
- Web constraints: chunk large GPU buffers to fit per-device buffer size limits; wasm32 memory
  is capped at 4 GB; keep multithreading optional.

## References

- Brush (github.com/ArthurBrussee/brush): Rust + wgpu splat trainer/renderer with a GPU radix
  sort. Check its license before reusing code.
- SuperSplat (PlayCanvas): the benchmark for cleanup-editor features and UX.
- bevy_gaussian_splatting: another Rust splat renderer to compare against.

## Commands

```sh
cargo run                         # native app
cargo build -j 4                  # limit parallel jobs if Windows runs out of virtual memory (os error 1455)
cargo clippy --workspace
cargo fmt --all
cd crates/gausswerk && trunk serve --open   # web app
```

## Environment

Windows 11, VS Code. Rust stable (rustup), MSVC from VS 2022 Community, `wasm32-unknown-unknown`
target installed, trunk 0.21.14 installed as a prebuilt binary in `~/.cargo/bin`. Heavy
parallel builds can run out of virtual memory ("paging file too small"); use fewer `-j` jobs.

## Status / next milestone

3DGS PLY files load (File → Open, drag and drop, or `cargo run -- file.ply`) and render
natively and on the web. The pipeline: `gw_io::read_splat_ply` → `SplatCloud` → `Document`
(adds per-splat `SplatState` flags and the cloud's `transform: Trs`) →
`gw_render::SplatRenderer::upload` (centers + opacity, 3D covariance, SH as packed f16; packed in
parallel) → an egui-wgpu paint callback.

- Rendering: GPU radix depth sort (`depth_keys.wgsl` + `radix_sort.rs`, portable, no subgroups),
  SH up to degree 3, optional Mip-Splatting 2D filter (`filter_3D` in the PLY is applied at
  upload). `project.wgsl` (projection + `Placement`: model matrix and a preview matrix for
  selected splats) is prepended to `splat.wgsl`, `select.wgsl` and `depth_keys.wgsl`.
- Camera: left drag orbits, middle pans, wheel zooms, F frames; right button held = fly mode
  (WASD, Q/E). Up axis is a setting (`UpAxis`: ±Y, ±Z).
- Editing: `gw_core::{Command, History}`; `History` bumps `Document::revision` (cache key for
  derived data like the selection center). Selection: `SelectionChange` (XOR deltas),
  `DeleteSelected`. Transforms (`gw_core::transform`): with nothing selected,
  `SetCloudTransform` only changes `Document::transform` (instant, exact undo); with a
  selection, `TransformSplats` bakes an affine into the data (covariance re-decomposed by
  Jacobi eigen, SH rotated via `sh::ShRotation`, inverse applied on undo).
  `transform_command(doc, world_delta, name)` picks the right one.
- Plugin API: `Tool` (viewport, gets `ToolContext` = `EditorContext` + viewport, via Deref) and
  `Panel` (dock tab, gets `EditorContext`). Tools/panels emit `ToolAction`s: commands,
  GPU selection steps, `PreviewTransform` / `CommitTransform` (world-space deltas).
- Built-in tools (`gw-tools`): Box Select (Q), Brush Select (B), Move/Rotate/Scale (W/E/R,
  `transform-gizmo-egui`), and the Transform panel (numeric input: edits the cloud transform
  directly, or a relative transform of the selection previewed live + Apply).
- UI: `egui_dock` tabs (Viewport, Tools, Scene, History, plugin panels) in `app/dock.rs`;
  Window menu toggles tabs, resets the layout and picks a theme (`theme.rs`: Graphite, Dark,
  Midnight, Ember, Light). Layout, theme, view settings, up axis and fly speed persist via
  eframe storage. Per frame, tabs only collect actions; `finish_frame` applies them and fills
  the viewport's reserved shape slot, so overlays draw on top and previews have no lag.
- Web: `.cargo/config.toml` sets `getrandom_backend="wasm_js"` (needed since transform-gizmo
  pulls in ahash's runtime RNG).

Testing:
- GPU tests create their own device (dev-dependency `wgpu` with default backends) and skip
  when no adapter exists. `GW_TEST_FALLBACK_ADAPTER=1` runs them on WARP; `WGPU_BACKEND=dx12`
  etc. picks a backend.
- `gausswerk/src/app/tests.rs`: end-to-end UI tests with `egui_kittest` (real app, wgpu,
  simulated input; selection, fly, gizmo move/scale, themes). `GAUSSWERK_TEST_SHOTS=<dir>`
  saves rendered frames. `GAUSSWERK_TEST_PLY=<file> cargo test --release -p gausswerk --
  --ignored --nocapture` times selection and transforms on a real scene.
- Don't drive the native app with OS-level input (SendInput/PostMessage): it can hit other
  windows, and posted messages don't work anyway (winit sees the real cursor leave).
- `cargo run -p gw-io --example synth_ply -- out.ply` writes a test scene with SH data.

glam 0.34 removed `Mat4::look_at_*`/`perspective_*`; use `glam::camera::rh::{view, proj::directx}`.

**Next:** export (PLY) that bakes the cloud transform and drops deleted splats. DX12 pipeline
creation takes ~5 s with wgpu's default FXC compiler (Vulkan is instant); switch DX12 to DXC.
Incremental GPU updates after selection transforms (now a full re-upload, ~0.5 s at 20M).
Chunked buffers beyond the per-binding limit. Hide/lock, sphere/lasso selection, snapping and
local/global orientation toggle for the gizmo, browser test.
