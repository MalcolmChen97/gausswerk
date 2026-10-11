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
natively with an orbit camera (left drag orbits, right/middle/shift drag pans, scroll zooms,
F frames the scene). The pipeline: `gw_io::read_splat_ply` → `SplatCloud` →
`gw_render::SplatRenderer::upload` (centers + opacity, precomputed 3D covariance, SH as packed
f16) → an egui-wgpu paint callback (`gausswerk/src/viewport.rs`).

- Depth sort: `depth_keys.wgsl` writes keys, then `radix_sort.rs` (portable GPU LSD radix sort,
  no subgroups) sorts them. It reruns only when the view direction changes.
- View-dependent color: SH degrees up to 3 are evaluated in the vertex shader. View → SH degree
  limits it. If the SH buffer exceeds the device's binding limit, upload drops higher degrees.
- GPU tests create their own device (dev-dependency `wgpu` with default backends) and skip
  when no adapter exists.
- `cargo run -p gw-io --example synth_ply -- out.ply` writes a test scene with SH data.

glam 0.34 removed `Mat4::look_at_*`/`perspective_*`; use `glam::camera::rh::{view, proj::directx}`.

**Next:** test in the browser (WebGPU only; the app reports when storage buffers are missing,
as on WebGL), chunked buffers for scenes beyond the per-binding limit, sorting performance on
large scenes (fewer key bits, sorting only visible splats).
