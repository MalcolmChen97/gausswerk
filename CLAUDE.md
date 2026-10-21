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
- Crates: `glam` + `bytemuck` (math/GPU data), `gltf` + `tobj` (mesh import), `image` (png/jpeg
  textures, hdr/exr environment maps), `rfd` (file dialogs, works on web).
- Web build via **trunk** (`crates/gausswerk/index.html`, canvas id `gausswerk_canvas`).
- Bevy and Tauri were considered and rejected: Bevy because of API churn and its complex
  custom-render APIs; Tauri because it would mean two UI stacks.

### egui/eframe 0.36 API notes (differs from most online examples)

- `eframe::App` requires `fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame)`; there is no `update`.
  Optional `fn logic(&mut self, ctx: &egui::Context, frame)` for non-UI per-frame work.
- `TopBottomPanel` / `SidePanel` are replaced by `egui::Panel::top(id)` / `Panel::left(id)`; panels
  and `CentralPanel` take `.show(ui, ..)`, not `ctx`.
- Close menus with `ui.close()`.
- Don't use `transform_gizmo_egui::GizmoExt::interact`: it puts a 1×1 widget under the cursor
  every frame, which steals middle/Alt/right drags from the viewport. Use `gw_tools::gizmo::interact`.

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

## License

MIT (`LICENSE`, `license = "MIT"` in the workspace manifest). New dependencies must be
permissive: `cargo deny check licenses` enforces the allowlist in `deny.toml` (keep
`about.toml`'s `accepted` in step). Their notices are embedded in the app (Help → Licenses,
`app/licenses.rs`, `include_str!` of `crates/gausswerk/THIRD_PARTY_LICENSES.txt`): regenerate
that file with `cargo about` when dependencies change. No GPL/LGPL/AGPL crates, and never copy code from the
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
cargo run                         # native app
cargo build -j 4                  # limit parallel jobs if Windows runs out of virtual memory (os error 1455)
cargo clippy --workspace
cargo fmt --all
cargo deny check                  # dependency licenses, advisories, sources
cargo about generate about.hbs -o crates/gausswerk/THIRD_PARTY_LICENSES.txt   # after dependency changes
cd crates/gausswerk && trunk serve --open   # web app
```

## Environment

Windows 11, VS Code. Rust stable (rustup), MSVC from VS 2022 Community, `wasm32-unknown-unknown`
target installed, trunk 0.21.14 installed as a prebuilt binary in `~/.cargo/bin`. Heavy
parallel builds can run out of virtual memory ("paging file too small"); use fewer `-j` jobs.

## Status / next milestone

Splat and mesh files open (File → Open / Import… as a layer / drag and drop / `cargo run --
file`); splats save (File → Save visible splat layers as PLY / SPZ / .splat), visible mesh layers as GLB (`gw_io::mesh::write_scene_glb` of `layer::export_meshes`: a root node per layer, turned to Y-up, node tree, materials, PNG textures; colour adjustments/tints baked by `gw_core::tint::TintBaker`) or PLY (`write_mesh` of a `FlatMesh` from `layer::flatten_meshes`: vertex colors only). The pipeline:
`gw_io::read_file` → `SplatCloud` or `MeshScene` → `Document` → `gw_render::SplatRenderer` /
`SceneRenderer` → an egui-wgpu paint callback (`viewport.rs`: scene passes, then splats).

- Projects (`.gwproj`, `gw_io::project`, app side `app/project.rs`; design in
  `docs/design/project-files.md`): File → Save Project (Ctrl+S, natively back to the file it was
  opened from / saved as, `project_path`) / Save Project As… (Ctrl+Shift+S); opened like any
  file (always replaces the scene). A zip (crate `zip`) of stored entries: `project.json`
  (layers with unbaked transform/adjust, active layer, the app's camera/view/lighting as opaque
  `settings` JSON), `splats/<n>.ply` (format version 2: one per splat layer, with only the SH
  bands its live splats use (`sh_bands::layer_bands`), extra float property `gw_state` =
  selected/hidden/locked; `ply::write_splat_ply_rows` with an SH count; read by parsing every
  header first (`ply::SplatPly`), then `read_into` one cloud in the widest layout; version 1's
  single padded `splats.ply` with `gw_layer` still reads),
  `meshes/<n>.glb` (`write_scene_glb`; node visibility/tint/opacity in `extras.gausswerk`, read
  back by `read_gltf`), `environment.hdr`. Stored entries are read straight from the bytes.
  Deleted splats, removed layers and undo history aren't saved (the session keeps them; they're
  skipped while writing). No copy: the app holds the document as `Arc<Document>`, a
  `ProjectSave` shares it with the worker, and edits take it with `Arc::get_mut`, so while a
  save runs (`is_saving`: strong count > 1) `can_edit` is false and job results / selection
  readbacks wait. House (13.3M splats, SH 0): save 0.5 s (1 GB), open 0.5 s. House project
  (23.5M splats, one SH-3 layer of 3.8M): 2.4 GB instead of 6.0 GB, save 1.3 s, open 2.6 s.
  Unsaved changes: `saved` = (doc id, revision) as opened or last saved as a project (exports
  don't count); "•" in the status bar and window title. Opening a file that replaces the scene,
  and (natively) quitting, ask Save / Don't save / Cancel first (`UnsavedPrompt`, an
  `egui::Modal`; Save runs the action once `JobResult::ProjectSaved` arrives; quitting during
  a save waits for it). The web can't ask before a tab closes.
- Formats (`gw-io`): PLY (read ASCII/binary, write binary LE, keeps `filter_3D`); SPZ read v2/v3
  (gzip, `flate2`) and v4 (header + per-stream zstd, `ruzstd`), write v3; `.splat` read/write.
  SPZ axes are read/written unchanged (real exporters store PLY axes, despite the spec's RUB).
  Meshes (`gw_io::mesh`; written as GLB by `write_scene_glb`, PLY flattened): glTF/GLB (`gltf` crate; external/data-URI buffers;
  `KHR_texture_transform`, `KHR_materials_emissive_strength`, `KHR_materials_unlit`; files
  *requiring* other extensions are refused), OBJ+MTL (`tobj`; Phong mapped to PBR, `Pr`/`Pm`/
  `map_Pr`/`norm` used, `map_Bump` only if it looks like a normal map), PLY meshes (same
  parser as splats: `is_splat_ply` decides; normals, colors, per-vertex or per-corner UVs,
  `comment TextureFile`). Referenced files come through a `Resolver` callback: natively next
  to the file, on the web from the files picked/dropped together. OBJ/PLY materials are
  double-sided. Environment maps: `read_environment` (hdr/exr linear, png/jpg linearized).
  `examples/inspect.rs` prints file statistics (meshes too); `examples/convert.rs` converts by extension; `examples/splat_to_mesh.rs` meshes a splat file.
- Meshes (`gw_core::mesh`): `MeshScene` = flat node list (parents first; `local` Mat4,
  visibility, tint/opacity) holding `Arc<Mesh>` → `Primitive`s (positions, normals computed
  if missing, 2 UV sets, linear vertex colors, tangents) → `Arc<Material>` (glTF
  metallic-roughness, linear colors) → `Arc<Texture>` (RGBA8). Everything has a unique `Id`, so
  cloning a scene into a command is cheap and the GPU caches by id. A mesh layer is a `Layer`
  with `content: LayerContent::Mesh(scene)` and no splats (`Document::with_layer` for
  mesh-only documents, `AddLayer::mesh`); imported meshes get a layer rotation that stands
  their Y-up upright in the scene's up axis. `MergeLayer` refuses mixed kinds; mesh merges
  append the nodes with the transform/colour difference in the moved roots (no vertex baking).
  Transform tools with no selection move mesh layers like splat layers. Mesh layers aren't kept in splat saves.
- Scene rendering (`gw_render::scene::SceneRenderer`): offscreen Rgba16Float 4× MSAA,
  reversed depth; background (environment or transparent for the solid colour), opaque
  meshes, then blended ones far to near (pipelines per blend/double-sided/mirrored, made
  lazily). PBR: split-sum IBL (equirect map prefiltered for GGX in `prefilter.wgsl`, 7 roughness
  mips; SH9 irradiance on the CPU; Karis's analytic env BRDF), optional sun with a 2048² shadow
  map fitted to the meshes' bounds, derivative tangent frames when a mesh has no tangents.
  The MSAA depth resolves to linear view depth; `splat.wgsl` discards splats behind it (flat
  `depth` varying; `FrameParams::mesh_occlusion`, group 1 `occluder`). The composite pass
  (`post.wgsl`: exposure, PBR Neutral/ACES tone mapping, sRGB) is painted under the splats.
  Nothing runs with no meshes and a solid background. Mesh GPU data (`scene/cache.rs`) syncs
  on document edits (`edit::sync_meshes`), textures get GPU mipmaps (`scene/mipmap.rs`).
  Focus picks read the mesh depth too and take the nearer of splats and meshes.
- Lighting (`gausswerk/src/lighting.rs`, Lighting tab, persisted): environment map (File →
  Environment map…, or dropped .hdr/.exr; default procedural sky), intensity, rotation, show
  as background (+ blur), sun azimuth/elevation (relative to the map; "Match environment" aims
  it at the map's brightest spot), intensity, colour, hard shadows, exposure, tone mapping.
  Exposure also applies to splats by default ("Exposure applies to splats too":
  `FrameParams::exposure`, `occlusion.y` in `splat.wgsl`, linear light, clipped at white); tone
  mapping is meshes only (PBR Neutral is identity below ~0.76, so it matches splats best).
  Lights meshes only. "Capture from splats" (`gw_render::probe::ProbeCapture`, app side
  `app/capture.rs`): the captured splat layers seen from the middle of the visible meshes
  (else the camera target) become the environment map: six 256² cube faces with the normal splat
  pipeline (`prepare` + `paint`, contact shadows off), one per frame, each submitted at once (so
  the face's uniforms aren't overwritten) and read back async (`Readback::copy_texture`; works on
  the web); then resampled into a 1024 × 512 equirect on the CPU, decoded to linear light
  (premultiplied; sRGB vs non-sRGB targets, BGRA swapped), over `environment_base` (the loaded
  HDRI or default sky, turned as it was) where coverage < 1. Stored with only the up axis as its
  rotation (the map rotation setting is reset to 0), saved in projects like a loaded HDRI.
  `HdrImage::sample` looks an equirect up by direction. Outliner panel (`gw_tools::OutlinerPanel`): the active mesh layer's node
  tree with per-node visibility (a `SetLayer` with the changed scene).
- Relighting (Lighting tab "Relight splats", off by default; design + stages in
  `docs/design/relighting.md`; `gw_render::relight`): relit splat layers (`Layer::relit`, default
  on, off for baked mesh splats, Layers panel, saved in projects; `LayerGpu::params.w`) get their
  SH DC color × gain in linear light, gain = (environment SH9 × intensity + sun·N·L/π) / (CIE
  overcast reference SH9 × level); level makes up-facing irradiance match the environment map
  (before its intensity) × "Captured light". Normal = `thinnest_axis` (now in `project.wgsl`)
  turned to the viewer; round splats get the sphere average (DC, ¼ sun), blended by flatness.
  SH rest is kept. Relit splats are lit and shown like meshes: exact sRGB decode, gain, contact
  shadow and exposure in linear light, then `display_color` (`tonemap.wgsl`, prepended to
  `splat.wgsl`) with `Relight::tone_mapping` (`params.w`); unrelit splats keep gamma 2.2 + clip. `FrameParams::relight` (app:
  `LightingSettings::relight`, env SH cached in `IrradianceCache`). Caveats measured, not just
  stated: `gw_core::relight::layer_reports` (sampled, 2 passes) → share of opacity in splats with
  `view_dependence` > 0.15 (a matte statue's 95th percentile was 0.13), warned in the Lighting
  tab above 5 %. `render_bench` takes `RELIGHT=1`. Sun shadows (`scene/sun.rs`, `splat/sun.rs`;
  with Hard shadows and `Relight::region` = the app's cached `scene_sphere`): a 4096²
  Depth32 map of casting splat layers (occluder pipeline, `sky.z` = 3, redrawn
  only on splat/sun changes; both maps draw `GpuSplats::relight_list` indirectly: shown splats
  of casting or relit layers, listed by `sky_light.wgsl`'s `list` when `SplatKey` changes,
  `SceneRenderer::list_relight_splats`), copied and the casting meshes drawn on top when they change
  (version → `Relight.shadow.w`, so `cs_project` reruns). `cs_project` binds it as group 2
  (`sun_map`; stand-ins `no_sun`/`no_sun_project`), relit splats test their center
  (`sun_visibility`, 3 × 3 PCF). The mesh shader uses the same map then, so splats shadow
  meshes. Sky occlusion (`scene/sky_light.rs`, `splat/sky_light.rs`, `sky_light.wgsl`;
  Lighting tab, on by default, `Relight::sky_occlusion`): 64 hemisphere directions over
  `Relight::region`, 2 per frame (32 frames a run; viewport repaints while busy), 1024² maps of casting splats
  (`draw_casting_occluders`, one uniform slot per map) + meshes; per listed relit splat 16-bit sums →
  open share + octahedral bent normal in an R32Uint texture (4096 wide; group 2 binding 2,
  `sky_open`). Gain = (A·E_sky(bent) + sun) / (A·E_captured(bent)), A floored at 0.2: A cancels
  for the sky, so only the sun/sky balance changes. Restarts on any splat change (generation),
  like contact shadows. Timing (`render_bench RELIGHT=1`, house project, 23.5M splats on the GPU
  / 9.9M shown, RTX 4070 Ti SUPER, quiet GPU): per frame +0.2–0.4 ms of shading (lookups), draw
  unchanged; sun map 15.5 ms incl. listing (9.3 ms with only the shown splats uploaded); sky
  occlusion 32 frames × 12.4 ms (11.9 ms), 0.41 s per run (before the list and 2 directions per
  frame: sun map 21.8 ms, 16 frames × 52 ms). `real_scene_relit` (ignored, `GAUSSWERK_TEST_PLY`) shoots the scene
  captured / relit / with and without sky occlusion / sun-only.
- Contact shadows (Lighting tab, off by default; `Lighting::contact_shadows`, strength + reach
  in mesh sizes; `gw_render::scene::occlusion`, `splat/sky.rs`, `sky.wgsl`): sky occlusion between
  meshes and splats, for overcast captures. 64 directions over the upper hemisphere (scene up =
  `env_rotation`ᵀ·Y), 4 per frame (`update_contact_shadows`, before `prepare`; the viewport
  callback asks for repaints while busy). Per direction: orthographic depth maps (512², the opaque
  meshes' box grown by ½ its size per side, fitted per direction (`sky_views`; texel per
  direction in `dirs.w` / `texels`), depth range = reach) of the meshes alone (shadow pipeline) and
  the splats alone (`fs_occluder`: stochastic transparency, each fragment kept with probability
  = its alpha by a PCG hash of splat, texel and direction (`SkyView::seed`), so translucent
  layers block as their combined opacity does and the noise averages over directions (a fixed
  alpha threshold left captured walls of translucent layers patchy); alpha < 0.05 dropped;
  center depth). Only splats a map
  sees take part: at a run's start `sky.wgsl`'s `cull` lists them (world box of all maps, then
  each map with a 3σ margin; atomic append), `args` writes indirect draw/dispatch arguments, and
  the occluder passes bind the list in place of the depth order. Splats (compute, `main`,
  per listed splat): Σ w·past_splats·past_meshes / Σ w·past_splats, w = Lambert on the
  thinnest axis blended by flatness, so occlusion by splats (already in the capture) cancels and
  only meshes add any; u16+u16 sums per listed splat, a darkening byte per splat (`sky_shade`,
  binding 8; cleared, then atomically ORed after the last batch) applied in linear light.
  Splat layers never widen the maps: only mesh bounds do. `contact_shadow_timing` (ignored)
  times a run on a big synthetic scene against an empty submission: 4M ground splats around a
  porch-sized mesh, RTX 4070 Ti SUPER, release: 0.6 ms for the first batch (with the cull),
  0.4–0.5 ms per batch after, 7 ms per run. Real scenes cost more where many splats are near the
  meshes (within reach): those are drawn into all 64 maps. Meshes: the merged maps (min, Depth16 array, `sky_merge.wgsl`) are
  sampled 64× per fragment (`sky_visibility` in `pbr.wgsl`; below-horizon light counts as open):
  the visible share of the cosine-weighted sky light and a bent normal (hemisphere mean `n`
  less the blocked directions; `sky_occlusion` carries the bend over to normal-mapped normals),
  in `Surface::sky`: diffuse env = irradiance(bent) × visible, reflections × Lagarde's specular
  occlusion (`contact_shadows_light_meshes_from_the_open_sky`; the `Sky` uniform holds up to
  `MAX_DIRECTIONS` = 128 for the bake; viewport within 0.01 of a CPU ray cast). Results are double-buffered and swap in when complete; any
  change (`GpuSplats` id/generation, layers, previews, caster draws, up, reach) restarts.
  ~70 MB GPU while on. Per layer (`Layer::contact_shadows`: `ContactShadowSettings` casts /
  receives / captured, Layers panel, saved in projects; `LayerParams` → `LayerGpu::params.z`
  bits `CONTACT_*`, `MeshDraw::casts/receives` → `Draw::params.y`): non-casting meshes aren't
  casters (nor in the bounds); the cull skips splat layers that neither cast nor receive; the
  occluder pass draws captured casting splats into the splat maps (`sky.z` = 1) and added
  (`captured` off) ones on top of the mesh maps (`sky.z` = 2, only if any); added splats are
  shaded like meshes (every direction counts, splat bias against the mesh maps).
- Mesh-to-splat bake (Mesh to Splats panel, `gw_tools::BakePanel`; plan in
  `docs/design/mesh-to-splat.md`): the panel sends `ToolAction::BakeMesh(BakeRequest, JobHandle)`;
  a background job (`app/jobs.rs::BakeTask`) places samples on a worker thread, then runs
  `SceneRenderer::start_bake` → `BakeJob::step` once a frame (one 64k batch sent / read back
  per step, no waiting, own maps; `SceneRenderer::bake` is the blocking wrapper for
  tests), and makes a `Batch` (hide the mesh layer + `AddLayer` of world-space SH-3 splats). Mesh shading is
  split into `material.wgsl` (bindings, UV helpers), `pbr.wgsl` (`Surface` incl. precomputed
  `sun_visibility`, `light(s, v)`) and `tonemap.wgsl` (`display_color`, shared with
  `post.wgsl`); `scene::lighting_source()` prepends them; frame/material bindings are visible
  to compute (`SHADING`). Placement (`gw_core::bake::place`): a square lattice per plane (axes
  from the normal, offset hashed from the rounded plane, so coplanar triangles share it and
  different planes don't correlate), top-left edge rule, discs on the face normal; samples
  carry interpolated normal/tangent/UVs/vertex colour and UV footprints per spacing for
  `textureSampleGrad`. `bake.wgsl`: 144 front directions of a Gauss-Legendre × uniform-φ
  rule (exact to degree 23, so rotation-invariant: projecting at world directions is the
  exact LS fit, no SH rotation), back hemisphere mirrored (no horizon ringing), samples go
  through `display_color` before the fit; batches of 64k samples. Quality vs the mesh render
  (`scene::tests::baked_*`): ~42 dB diffuse; with a sun highlight 29/35/38/40 dB at roughness
  0.5/0.6/0.7/0.8, hence `min_roughness` 0.5 by default. Lighting beyond the viewport's
  (`BakeSettings`, panel): sky occlusion (on: 128 hemisphere depth maps, 1024² Depth16, of the
  casting meshes over them and the samples, `bake_depth_maps` with a Depth16 `shadow_pipeline`,
  bound as the frame's `sky`, so `sky_visibility` and bent normals as in the viewport; within
  0.04 of a CPU ray cast, `baked_splats_lose_the_sky_where_meshes_block_it`) and a soft sun
  (`sun_size` degrees, 0.53: 16 shadow maps from a Vogel spiral over the disc,
  `soft_sun_visibility`; the frame's shadow map is off). 384 MB of maps during a bake. No
  bounce light (one map layer per direction would leak through roofs).
- Splats to mesh (Splats to Mesh panel, `gw_tools::MeshPanel`; `gw_core::meshing/`: `field`,
  `surface`, `color`, `decimate`, `parallel`): the selection or all visible splats (hidden ones
  never count, so hiding/selecting shrinks the bounds) → a lattice (`Cells::Count(n)` along the
  longest side, or `Cells::Size(s)` in scene units so parts meshed one by one match; the panel's
  "Last" button copies the last run's cell; clamped to 8..=16384 cells; bounds = 0.5–99.5 % box grown over dense
  coarse cells attached to it, `bulk_bounds`, so a selected house keeps its chimney), worked
  through in tiles (`TilePlan`, ≤ 320 samples per side with margins; `MeshSettings::tile` forces
  a size). Per tile: opacity field `1 − ∏(1 − αG)` (splats widened ½ cell, rows solved
  analytically, z-slabs on scoped threads; 1 thread on wasm) → fill inside: samples ≥ level are
  solid; a flood fill (through gaps > `close_gaps`, then grown back) seeded where a *coarse*
  whole-lattice pass (`empty_space`, factor ≥ 2, ≤ 16M samples, from the padding = Object or the
  camera eye = Room) found samples deep in empty space; unreached → 1 (Open skips carving) →
  blur → Surface Nets over the core + a margin (2 × relax + 2 cells, faces touching the padding
  dropped) → Taubin (boundary pinned) → optional fit (`fit_to_splats`, off by default: mean shift
  into the middle of the splat layer; users found it shrank things) → crop to the core → colors
  → simplify with seams locked. Vertices carry their lattice cube id (`cube_id`); seam vertices
  are the cropped mesh's boundary and are merged by id (`Stitched`), so tiles join watertight
  (`tiles_stitch_into_one_closed_surface`: identical to untiled). Each tile's colors + simplify
  run on a scoped worker while the next tile's field is made (≤ 2 in flight). Then: drop pieces
  under `min_piece` × the largest *area* → one more simplify pass for the seams.
  Splats get the Mip-Splatting 3D filter as rendered (`apply_filter_3d`, shared with
  gw-render: widened *and dimmed*). Colors (`color.rs`): per vertex, splats within 3 cells along
  the normal, each as its Gaussian projected onto the plane through the vertex, widened by a
  0.3-cell "pixel" and dimmed to keep its total (like the Mip 2D filter; without that, tiny
  dark mortar splats and bright grass blades filled whole cells: `tiny_splats_count_by_their_size`),
  composited front to back like the renderer, so splats under the surface hardly count
  (`hidden_splats_dont_color...`). The house PLY has no `filter_3D`: its "mip" is the 2D view filter.
  Simplify (`decimate.rs`): 6D quadric edge collapse (Garland–Heckbert 1998: xyz + color ×
  `color_detail` (default 3; at 1 the house's tile/brick texture merged away) × 4 cells), subset placement (either end or midpoint), link condition, flip
  check, locked vertices; error = RMS distance over the merged planes' area capped at 4 × 4
  cells (uncapped, big flat faces hid bevelled edges). `simplify` 0.3 cells: cube 52k → 494
  triangles at 0.1 % volume change. House (18M splats, 1024 → 1072 × 848 × 320, 20 tiles):
  6.4M → 2.9M triangles in ~38 s; statue (600k, 256) < 1 s. `real_splats_to_mesh` (ignored,
  `GAUSSWERK_TEST_SPLATS`, optional `_RES`, `_MODE`, `_FIT`, `_SIMPLIFY`, `_ZOOM`, `_PITCH`) shoots
  splats vs mesh; `gw-io` example `splat_to_mesh` (cells: a count or a size; env `SIMPLIFY`). Why the fit exists: one opaque splat
  makes its cell solid, so the surface wraps a layer's outermost splats + ~1 cell; raising the
  surface opacity and resolution is the users' preferred fix.
- Captures (stages 1–4 of `docs/design/capture-priors.md`; `gw_core::capture`, `gw_io::colmap`,
  `gw_io::capture`, app side `app/dataset.rs`): a splat layer can hold the COLMAP dataset it was
  trained from (`Layer::capture: Option<CaptureRef>`, an `Arc` compared by identity), in the
  layer's local space. Scene tab → Capture (Attach… / Replace… / Detach, Show cameras) or File →
  Attach Capture (COLMAP)… (desktop only: picks the dataset folder or its `sparse/0`), a
  background job ending in an undoable `SetLayer`. Projects save the folder (`capture` in the
  layer entry) and re-read it on opening (a missing one is dropped with a warning). `Lens`:
  SIMPLE_PINHOLE / PINHOLE / SIMPLE_RADIAL / RADIAL / OPENCV / FULL_OPENCV as one rational
  distortion model; `project` (closed form, refuses points past the radius where the
  polynomial folds) and `ray` (Newton); COLMAP pixel convention (pixel centers at +0.5),
  OpenCV camera axes. `colmap`: `.bin`/`.txt` cameras/images/points3D (keeps each image's
  observed points, point error and track length; fisheye models refused only if an image uses
  them), `write_model_txt` for tests. Priors (`depth|depths|depth_maps/<stem>.png`,
  `normals|…`, 16- or 8-bit PNG): `anchor::choose_reading` fits every reading (depth or
  disparity × z or ray distance) to 48 sampled views' reliable observed points (RANSAC +
  trimmed LS; > 10 % median error = no anchor) and keeps the best; LichtFeld's
  `depth/depth_anchors.json` is used if it fits our samples as well (≤ 1.5 × ours + 1 %),
  views it lacks are fitted. `normals::detect`: sRGB vs linear by unit length, frame (camera
  or world × 24 axis rotations) by mean cosine to normals from the anchored depth (else by
  facing the camera). `Capture::alignment`: share of reliable sparse points with a splat
  center within 1/200 of their robust radius, among the points in the region the splats cover
  (4× coarser grid; all points if < 5 % are there), so cropped layers aren't flagged (checked on
  attach and on opening a project;
  < 60 % warns). Frustums of the active layer's capture are drawn over the viewport (≤ 2000,
  amber, 1/30 of the camera spread ahead; `ViewSettings::capture_cameras`). House dataset
  (1246 PINHOLE views, 2M points, LichtFeld MoGe-2 priors): read in 1.2 s; depth reads as
  depth/z at 1.7 % median error, the file's anchors accepted, normals OpenCV camera space
  (mean cosine 0.89 to the depth's). `GAUSSWERK_TEST_CAPTURE=<dataset> cargo test --release
  -p gw-io -- --ignored --nocapture real_capture` prints what a dataset holds.
  View depth (stage 2; `gw_core::capture::depth`, `gw_render::view_depth`): each view is drawn
  as a pinhole `RenderCamera` (the lens scaled to the map size; distorted lenses get a pinhole
  holding every ray, ≤ 2× per side, then `ViewDepth::resample` through `Lens::ray`) with the
  normal sort and `fs_depth` (premultiplied (α·z, α): expected camera z in layer units, the
  layer's transform undone in the view matrix), several views a step, each submitted at once,
  read back async. `Rg32Float` if the device has `FLOAT32_BLENDABLE` (the app and the test
  device ask for it), else `Rgba16Float`. `ViewDepth::solid` = surface pixels (α ≥ 0.9, no
  neighbour step > 5 %). Capture → Compare depth (`app/dataset.rs`, `DepthCheck` stepped per
  frame like the environment capture, then a job: `gw_io::capture::prior_depth` (prior as
  camera z at the map's pixels) + `depth::compare`/`summarize`): 48 anchored views at 256 px,
  report shown under the capture. House (LichtFeld's `Model_80146.ply`, 10M): 5.2 ms per
  view, 90 % surface, priors within 5 % for 71 % of pixels, median 2.4 % (errors systematic per
  view: the affine anchor misses MoGe's depth distortion). `GAUSSWERK_TEST_SPLATS=<ply>
  GAUSSWERK_TEST_CAPTURE=<dataset> [GAUSSWERK_TEST_SHOTS=<dir>] cargo test --release -p
  gw-render -- --ignored --nocapture real_view_depth` prints per view and saves splat | prior |
  difference images. gw-render's test `device()` now asks for the adapter's full buffer limits.
  Meshing with the views (stage 3; `gw_core::meshing::views`): Splats to Mesh → "Use the
  capture's views" (shown when a shown splat layer has a capture: the active one, else the
  first) sends `ToolAction::RunViewJob` (`EditorContext::run_view_job`, `ViewDepthRequest`:
  layer, cell, only selected): the app (`app/jobs.rs`, `ViewTask`) renders every view at
  `depth::map_sizes` (2 pixels per cell at the view's typical depth, ≤ 128M pixels), 8
  readbacks in flight, cuts each map to its solid pixels as it arrives (`ViewMap`), then runs
  the work with `ViewMaps` on a worker (progress: rendering the first 25 %; the work gets a
  `Span`, as `MeshSource::mesh` now does). `FrameParams::only_selected` (`selection.w` bit 2)
  draws only selected splats when meshing a selection. The views are always drawn without the
  Mip filter: the field widens splats without dimming them, and dimmed views saw through
  sub-pixel bars (the porch railings at 1024 cells), so floaters and the TSDF carved them. In `mesh`: free space on the coarse
  lattice (4096 rays per view, Amanatides–Woo, to the truncation square to the surface
  before it; crossed ≥ 2 = flood seeds, opaque and crossed ≥ 3 with > 4 × the hits around =
  floaters, zeroed); per tile a TSDF (truncation 3 cells in front, 1 cell behind, square to
  the surface; rays carry the map's normal across ~a cell of pixels (2–8), weighted by |cos|
  to it, grazing < 0.2 dropped; each ray writes a tube of 3 × 3 samples per lattice plane
  along its main axis, each sample with its own distance to the ray's surface plane, z bands
  on threads) blended into the opacity field by weight (full at 4): ±1 cell ramp around the
  zero crossing at `level`, only raising opacity behind the surface. Synthetic guards
  (`meshing::tests`): a lawn seen nearly edge on (was 11–24 % holes) and a railing of thin
  bars (moved by up to a cell, grew). House layer vs
  the user's RealityScan mesh: reference → mesh median 5.0 → 2.0 cm at 1024 cells
  (12.0 → 3.6 cm at 512); meshing 31 → 44 s plus 7.6 s rendering.
  `GAUSSWERK_TEST_PROJECT=<gwproj> [GAUSSWERK_TEST_LAYER=house] GAUSSWERK_TEST_CAPTURE=<dataset>
  [GAUSSWERK_TEST_REFERENCE=<mesh>] [GAUSSWERK_TEST_CELLS=512] [GAUSSWERK_TEST_OUT=<dir>] cargo
  test --release -p gw-render -- --ignored --nocapture real_mesh_with_views` meshes with and
  without views and compares with a reference (turned by the best of the 24 axis rotations).
  `real_mesh_shots` (ignored; `GAUSSWERK_TEST_MESHES=<a.ply;b.ply>`, `_CAPTURE`, `_VIEW=<image>`,
  `_BACK` (camera pulled back, layer units), `_PROJECT` for the layer transform, `_OUT`) draws
  saved meshes on the CPU from a photo's camera, to compare a spot across runs.
  `real_mesh_diff` (ignored; `_MESHES=<a;b>`, `_CAPTURE`, `_PROJECT`, `_DIFF=0.15`) lists
  where mesh b has surface a lacks, in clusters, with the photo that sees each best.
  Depth priors (stage 4; `gw_core::capture::prior`, `gw_io::capture::add_priors`): Splats to
  Mesh → "Fill thin spots from depth priors" (`ViewDepthRequest::priors`). `ViewMap` depth is
  NaN where the splats are faint, +∞ where covered but at an edge; `add_prior` refits a view's
  anchored prior to its solid depth (robust affine, then a per-region ratio, ≤ 8 regions a
  side; > 5 % median error = dropped) and keeps `PriorPixel`s (index, depth, facing) only at
  NaN pixels, not at the prior's own edges or grazing. Meshing gates them near coarse mass
  (`MassGate`, ≥ 0.05 dilated one sample); prior rays seed free space (never floaters),
  coarse samples with priors of ≥ 2 views are solid for the flood, and the TSDF adds a prior
  TSDF where the splat views' weight is below full (distance mixed at 0.3, weight in full).
  House at 1024: refit 0.87 % median, 568 views, +7 % surface (tree crowns), 1.1 s.
  `real_mesh_renders` takes `GAUSSWERK_TEST_UP`/`_YAW`/`_PITCH`/`_ZOOM` (meshes from COLMAP
  splats keep the capture's axes, often −Y up).
- Layers (`gw_core::layer`): one `SplatCloud` for all layers (one GPU sort keeps blending
  correct); `Document::layer_of` maps splats to `layers` (stable indices: removed layers are
  flagged). A layer has a `Trs` transform, visibility and `ColorAdjust` (hue/saturation/
  brightness = a linear 3×3 colour matrix, plus opacity), all baked exactly into SH on merge,
  copy and export. Commands: `AddLayer` (paste/duplicate/import; shown right above the active
  layer), `SetLayer`, `RemoveLayer`, `MergeLayer` (any two layers of the same kind),
  `SetLayerOrder`, `Batch`. `extract_world` / `flatten` give world-space copies. Display order
  is separate from the indices: `Document::layer_order` (bottom to top; may be stale or
  incomplete, read it through `layers_in_order`, which puts unlisted layers on top); only for
  showing, saving (projects write layers in that order) and the fallback when the active layer
  is deleted. Layers panel (`gw_tools::LayersPanel`): rows in that order (visibility, name,
  count); drag a row to reorder, or onto the middle of a same-kind row to merge into it
  (`egui::DragAndDrop` payload, drop line / outline + hint drawn on a foreground layer);
  double-click renames in place; right-click (or the "Layer ⏷" menu for the active layer):
  Rename, Duplicate (splat layers copy their splats in layer space), Select contents, Merge into ▸,
  Delete. Panel actions are collected while drawing and run afterwards. Tests: a menu's
  first frame is a sizing pass (buttons disabled), so step twice after opening one.
- SH bands per layer (`gw_core::sh_bands`): all splats share one SH layout, so one SH-3 layer
  pads SH-0 ones with zeros (the house project: 6 GB, 1.5M of 23.5M splats really SH 3).
  `ShUsage` (app-owned, `EditorContext::sh_usage`) keeps each splat's highest non-zero band
  (1 byte) and per-chunk counts per layer; `sync_gpu` feeds it the dirty marks, `update` redoes
  ≤ 512 chunks of SH reads / 4096 chunks of recounts per frame (state-only changes just recount).
  House: full count 45 frames × ≤ 4 ms, select all 6 × ≤ 1.4 ms. Rows show "SH3 · count"
  (hover: share view-dependent). Layer menu → Reduce SH → Keep up to SH k: `ReduceShBands`
  clears the layer's bands above k (deleted splats too) and shrinks `sh_rest_count` to the
  highest band a live splat keeps; undo restores every changed row (90–240 ms per layer, undo
  36 ms on the house). `gw-io` example `sh_bands` times it on a file.
- Rendering: GPU radix depth sort, SH ≤ 3, optional Mip-Splatting 2D filter. Per-splat state
  word = flags | layer << 8; a per-frame layer table (`LayerParams` → `LayerGpu`: model, colour
  matrix, opacity, visibility) is bound in the render, selection, pick and sky shaders
  (`splat.wgsl` binds it as a uniform, so at most 256 layers; the others as storage).
  `project.wgsl` (projection, placement, layer table) is prepended to all of them.
  Per frame (`SplatRenderer::prepare`, `splat.wgsl`): `cs_project` shades each splat once
  (`shade`: placement, projection, culling, colour) into a per-splat record (view depth +
  24 bytes: NDC center, f16 axes and colour) and counts each workgroup's visible ones;
  `cs_offsets` (one workgroup) prefix-sums the counts and writes the sort length and draw
  arguments; `cs_compact` lists the visible splats' depth keys (true view depth) and indices
  in index order (no atomics, so equal depths always blend in the same order: atomics made
  coplanar splats flicker); the radix sort reads its length from the GPU (`SortBuffers::len`,
  indirect dispatches); `vs_projected` draws one non-instanced triangle around |local| = 2
  per sorted splat. All of it is skipped while nothing changed (`ProjectKey`: uniform bytes,
  layer table, generation; a selection this frame or a finished contact shadow run forces it).
  The surface and sky occluder passes still shade in `vs_main` (quads). `cs_project` binds 8
  storage buffers, WebGPU's guaranteed maximum. Timing (`gw-render/examples/render_bench.rs`,
  a `.gwproj`'s saved camera, GPU timestamps; house project, 20.2M splats, 14.6M shown, RTX
  4070 Ti SUPER, 2560×1440): orbiting 7.3 ms prepare (shading ~2.5, sort ~4.8) + 6.6 ms draw
  (was 8 + 12 with a vertex shader shading 4× per splat, every splat, hidden ones included);
  looking at part of the scene ~2 ms. The draw is limited by how fast the GPU takes in splats,
  not pixels (same at 640×360): instanced quads 7.7 ms, a 6-vertex list 8.5, triangles 6.4.
- GPU sync is incremental: commands mark changed splats in `Document::dirty`
  (`DirtyChunks`: one bit per 1024 splats, merged into ≤ 64 ranges), and the app writes only
  those (`app/edit.rs::sync`). `GpuSplats` has a capacity: `SplatRenderer::resize` lowers the
  count when splats are removed (undo of paste), grows by 25 % with a GPU-side copy when they
  don't fit, and uploads everything only if the SH layout changes. Layer settings need no
  dirty marks (the layer table is written every frame). Opening a file drops the GPU copy and uploads afresh.
- Editing: `Command`/`History` undo; selection (GPU, Box Q / Brush B / Lasso G, Set/Add/
  Subtract/Intersect); transforms (W/E/R gizmo + Transform panel; no selection = active layer's
  transform, selection = baked per layer); Cut/Copy/Paste/Duplicate (Ctrl+X/C/V/D) make new
  layers. Copy puts a marker text on the system clipboard because egui only sends `Paste` events
  for clipboard text; paste uses the internal clipboard only while that marker is there.
  Delete (Del), Hide (H, Shift+H = unselected, Alt+H = unhide all) and Lock (L, Alt+L = unlock
  all) are state flags (`FlagSelected`, `ClearFlag`). Hidden splats aren't drawn; locked ones are
  drawn grayed and tinted blue (View setting "Tint locked splats"). Hidden and
  locked ones aren't selectable (so no edit touches them). Saving leaves hidden splats out
  ("visible layers"), like hidden layers.
- Selection shapes and depth (`select.wgsl`, `selection.rs`): Rect, Capsule (brush steps) and
  `SelectionShape::Lasso(Arc<[[f32; 2]]>)` (filled on the CPU into an R8Uint mask, even-odd,
  by pixel centers; whole Gaussian = 8 points around the ellipse). `DepthLimit` (shared
  selection setting, captured per stroke): Off, Range {near, far} (view depth), Surface
  {tolerance}: `SplatRenderer::draw_surface` renders the nearest fragment with alpha ≥
  `SURFACE_ALPHA` per pixel (depth-tested, `fs_surface`) into an R32Float view-depth image,
  only when `SurfaceKey` (camera, placement, layers, `GpuSplats::generation`) changed; splats
  more than tolerance × depth behind it are skipped, and the brush becomes a 3D capsule (radius
  in world units at the surface) around the surface points under the stroke. While a
  selection tool is active in Range mode, `FrameParams::depth_range` shows it: splats in front
  of it are drawn cool gray, beyond it warm gray (under the selection tint, which stays).
  During a Subtract or Intersect stroke, splats selected now that the stroke would drop are
  drawn muted (gray with a little of the selection tint; `LOOK_DROPPED` in `splat.wgsl`), so
  intersecting shows where the old selection is; Set mode doesn't show what it replaces.
- Selecting by attributes (`gw_core::attributes`; GPU `gw_render::attributes` + `attributes.wgsl`,
  whose `splat_values` mirrors `Evaluator::values`; GPU vs CPU tests in `attributes.rs`). 14
  attributes as seen: display-color Hue/Saturation/Brightness/R/G/B, Color difference (Oklab,
  from `References::color`, lightness weight 0 = ignore shading), Opacity (× layer), Size (largest
  world σ), Area (σ1σ2), Elongation (σ1/σ2), Height (along `up`), Distance (from `center`),
  View-dependent color (RMS of the SH rest bands). Only the two largest eigenvalues
  (`top_eigenvalues`): the f32 covariance on the GPU can't resolve the thinnest axis, so no
  thickness/volume. `AttributeFilter` = rules (range, hue may wrap, invert; all must pass, ≤ 16;
  `OPEN` = 3e38 for "no limit", WGSL may assume no infinities) + references; it is a selection
  shape (`SelectionShape::Attributes`), so it goes through the normal stroke path (preview, hits
  readback, `SelectionChange`, modes): `cs_filter` ORs into the selection's hits
  (`SelectionBuffers::begin/end`). Histograms (`EditorContext::request_histograms` →
  `ToolAction::RequestHistograms` → viewport callback → `SplatRenderer::histograms` →
  `GpuSplats::poll_histograms` → `EditorContext::histograms`, matched by `tag`): `cs_bounds`
  (ordered-uint atomic min/max), `cs_histogram` (128 bins + below/above per attribute, all and
  selected; workgroup bins pack both in one u32); log10 axes for Size/Area/Elongation; domains
  fixed for 0..1 / hue, else the values' range, which the panel narrows to `bulk_domain`
  (0.5–99.5 %) up to 3 times and resets when > 5 % fall outside. 4M splats: 1.1 ms for both
  passes (`histogram_timing`, ignored). Amending: `SelectionStep::amend` (`SelectionKey`) — when a
  keyed stroke begins and the last edit is the selection made with that key (`amendable`: key,
  doc id, revision), the app undoes it first, so re-running with new settings replaces its undo
  step and starts from the selection it started from (exact previews in every mode).
  `SelectionStep::label` names the undo step. A tool switch drops a stroke that never finished
  (`PendingSelection::finished`). Select by Attributes panel (`gw_tools::AttributePanel`, Edit
  category, also Edit → Select by Attributes…): own mode, presets (Sky, Large, Faint, Needles,
  Far away, Shiny; quantiles from the histograms), rules with a histogram each (log bar heights,
  selected share in amber, passing bins brighter, color strip for color attributes; drag = new
  range from the press origin, near an end = that end, past an edge = open, double-click =
  reset), range fields, references (color picker / selection's average; orbit point for
  Distance). Changes select live with the panel's key (previewed while dragging, applied on
  release); "Select again" makes a new key. Select Similar (K, `gw_tools::SimilarSelect`): a
  click samples the splat centers within `sample_radius` points (any depth, or the depth limit)
  via a `StrokeUse::Tool` stroke; `Sample::seen` composites them front to back from the click's
  view (the Surface limit only looks at the clicked pixel, often a gap); `Similarity` (color
  tolerance, ignore brightness, optional size factor / opacity ± / radius) builds the filter;
  tweaking the options bar amends the selection. `widgets::selection_mode`, `Tool::uses_whole_gaussian`.
- Axes (Global / Local, `TransformSettings::orientation`, shown for tools with
  `uses_orientation` and in the Transform panel): Local = a layer's rotation (layers always
  scale locally), or a selection's axes (`bounds::principal_frame` of
  `Document::selection_stats`: X along the longest extent, Y = scene up made square to X;
  clearly flat selections (mid > 2 × thin spread) get Y = their normal instead). Users can
  turn the axes: Edit toggle or hold D runs `gw_tools::AxesEditor` (rotate gizmo, Ctrl snaps
  15°) instead of the active tool, emitting `ToolAction::SetLocalAxes` (`None` = Auto).
  The app remembers frames per selection (`frames`, matched by `SelectionStats::same_as`,
  last 64) and carries them through committed transforms (`frame_hint`), so they survive
  undo/redo and unrelated edits. The lattice cage is fitted in that frame
  (`Lattice::rotation`, `selection_bounds_in`).
- Lattice tool (T, `gw_tools::LatticeTool`, math in `gw_core::lattice`): a cage (world or Local axes)
  of 2–6 points per axis fitted around the selection; Smooth (Bernstein/Bézier FFD) or Linear
  (trilinear per cell). Splats move through `F` and their covariance by its Jacobian
  (`J Σ Jᵀ`), SH rotated by the Jacobian's polar rotation (cached, rounded to ~0.5°). Points:
  click / Shift / Ctrl, box-pick on empty space, view-plane drag, or a gizmo on the picked
  points. Preview runs in the shaders (`Placement` lattice header + a 256-point uniform array
  read via each shader's `lattice_point`); Enter or switching tools applies a `DeformSplats`
  command (stores the old subset for exact undo), Esc resets, Ctrl+Z/Y step inside the
  pending edit (`Tool::undo/redo/cancel/take_pending`). Apply costs ~0.7 s per 1M SH-3 splats.
- Primitives (Primitives panel, `gw_tools::PrimitivesPanel`; generator in `gw_core::primitive`):
  Plane / Disc / Box / Sphere / Cylinder made of flat splats, for patching holes. `Shape::surfels`
  samples the surface (grid, Vogel spiral, Fibonacci sphere; jitter breaks the pattern),
  `surfels_to_cloud` makes splats (in-surface σ = 0.7 × spacing closes the surface, SH DC only).
  Colors: solid, the selection's average, or "Texture" = random opacity-weighted selected splats
  (`SelectionSample`). With a selection it's placed in its principal frame (planes at the
  median height, sized to its 2–98 % percentile bounds (`SelectionSample::bounds_in`), spacing from its median splat size), else at the camera
  target (`EditorContext::camera`). It becomes a new layer whose transform holds the
  placement, and the selection is cleared so W/E/R move the layer in its own axes.
- Fill Holes (panel `gw_tools::FillPanel`, algorithm `gw_core::fill::fill_holes`): treats the
  selection as a height field over its principal frame (Y = normal) and inpaints on a grid.
  Footprints (widened ½ cell, opacity compensated) give per-cell coverage, height and colour;
  heights are found coarse to fine with a shrinking band around the surface so floaters drop out.
  Holes = coverage < threshold (enclosed only by default: flood fill from the grid edge). Heights
  and base colours are interpolated by push-pull (coarse confidence = *average* weight, else faint
  floater coverage adds up), plus a random nearby covered cell's detail (colour − 5×5 mean). Holes
  and a 2-cell ring get one splat per cell (`surfels_to_cloud`) turned to the surface, with
  α = 1 − (1 − target)/(1 − coverage) to top up. New layer with the frame as its transform; the
  selection stays so undo + refill with other settings is quick. ~1.1 s per 1M selected (release),
  as a background job: `FillSource::gather` on the UI thread, `FillSource::fill` in the job.
- Decimate (panel `gw_tools::DecimatePanel`, algorithm `gw_core::decimate`): merges the selection
  or all visible unlocked splats down to a budget (`Budget::Share` / `Count`), within each layer.
  Rounds: k-d tree (`decimate/kdtree.rs`, 8 nearest) → each group's cheapest partner by Runnalls'
  cost (mass × log-det growth of the moment-matched covariance, regularized for flat splats, +
  `color_detail` × the same for color variance; mass = α × surface area) → cheapest pairs merge
  greedily, ≤ 25 % of groups per round. Then each group's splat is refit to its *coverage*
  (`fit_to_coverage`: members composited `1 − ∏(1 − αG)` on a 13² grid in the merged plane;
  moments of that, widened where α would pass 0.99): plain moment matching left a pockmarked
  surface (a Gaussian is peaked where a tiled patch is flat). That alone still made polka dots
  on bakes (overlapping merged splats composite, so a wall of 10:1 merges dipped to 0.85
  coverage between centers, 0.93 mean), so `decimate/fit.rs::refine` then fits them *together*:
  per merged splat, the originals of it and its 24 nearest kept splats that `stands_in` (same
  layer, display color within 0.1, center within 0.1 × grid half size of its plane; without
  that gate the statue's reeds became bright smears, −4 dB) are composited on its grid (13²
  over ±5σ, weighted by a 3σ window) as the target, the neighbours as they are now as the
  model, and its offset, in-plane log-σ/angle and opacity solved by Levenberg–Marquardt
  (analytic Jacobian, 6 steps, pull 0.05 per parameter back to the start, σ ≥ ½ sample, 2.5σ
  stays on the grid: unbounded growth spilled over surface edges). 2 rounds of passes over a
  greedy coloring of the neighbour graph (all at once = Jacobi oscillated: neighbours all grew
  into a gap, then all shrank). Wall: 0.96 min / 0.98 mean (`a_decimated_wall_stays_solid`).
  It keeps per-point coverage, not the total (a lone merge may be 5–10 % off).
  `DecimateSplats` overwrites one
  splat per group and flags the rest DELETED; SH rest is averaged in `apply` (the job copies no
  SH). Nymphs statue (600k, SH 3): 10 % in ~1.8 s (0.65 s before `refine`), 36.6–38.5 dB PSNR
  full view / 32.6–34.0 dB close up (before `refine`: 36.3–37.9 / 32.8–34.4)
  (`real_splats_decimate`, ignored; `GAUSSWERK_TEST_SHARE`, `_COLOR`, `_ZOOM`); 2 % still
  recognizable, ~31 dB. `gw-io` example `decimate` (in out share|count).
- Paint (P, `gw_tools::PaintTool`, maths + `PaintSplats` command in `gw_core::paint`): a brush
  that recolors splats (Paint = toward the color, Tint = its hue/saturation at each splat's
  luma), strength, hardness (smoothstep falloff), optional fading of SH rest ("Remove
  view-dependent color", on by default: sky reflections live there), and/or opacity toward a
  target (as seen, through the layer's opacity; target 0 = soft eraser, splats painted below
  `MIN_OPACITY` 1/255 get the DELETED flag), only inside the selection
  if there is one, "Paint Selection" button, Ctrl + click picks up the opacity-weighted average
  color under the brush (Surface depth if the limit is Off). Colors are display colors through
  the layer's `ColorAdjust` (inverted when writing). It reuses the GPU brush selection: steps
  with `StrokeUse::Tool { preview }` send the hits to `Tool::receive_hits` instead of the
  selection; the falloff is computed there on the CPU (screen distance to the stroke).
  Meanwhile `splat.wgsl` draws the hit splats painted (`FrameParams::paint_preview`, at full
  weight), and the selection highlight is off (`Tool::shows_selection`). Tools opt into the
  shared depth limit with `Tool::uses_depth_limit`.
- Background jobs (`gw_plugin_api::Job`, app side `app/jobs.rs`): `EditorContext::run_job(name,
  work)` with a `Send + 'static` closure taking a `gw_core::progress::Progress` (fraction +
  cancel; `?` on `Cancelled` → `JobError::Cancelled`) and returning a `JobOutput` (command +
  message); it returns a `JobHandle` (progress, cancel, outcome; `gw_tools::job_ui::PanelJob`
  shows it in a panel). Natively a worker thread (`Background`), on the web run on the UI
  thread one frame later. One job at a time; `can_edit` is false while it runs (its command is
  built against the document it started from); opening a scene cancels it. The status bar
  shows progress and Cancel.
- Plugin API: `Tool` and `Panel` traits get an `EditorContext` and emit `ToolAction`s
  (commands, selection steps, transform/lattice/layer previews, active layer, jobs, view jobs: `RunViewJob` renders a capture's views first). Tools with a
  pending multi-step edit get Esc/undo/redo first and can hand back a command on switch. Panels in `gw-tools`:
  Transform, Layers, Outliner, Select by Attributes, Primitives, Fill Holes, Decimate, Mesh to
  Splats and Splats to Mesh.
  A tool gives the tool strip an `icon` (a Phosphor glyph from `gw_plugin_api::icons`, crate
  `egui-phosphor`, installed by `install_icons`) and a `ToolGroup`, the status bar a `hint`, and
  draws `options_ui` into the one-row options bar: compact widgets (`widgets::value_field`,
  `icon_toggle`/`icon_value`), rarely changed ones in `widgets::more_options` (a popup). A
  panel's `PanelCategory` (Scene / Edit / Generate / Process / Other) groups the Window menu,
  places it in the default layout, and Generate/Process panels are listed in the Splats menu.
- Focus (double-click in the viewport; Alt + double-click while a tool or axes editing is
  active): `FrameParams::pick` runs `pick.wgsl`, which lists every splat drawn at the cursor
  pixel with its depth and opacity there (≤ 16384); `pick::seen_depth` composites them front
  to back and takes the depth where the blend reaches half opacity (or half its total at
  sparse spots; nothing below 25 %). The app turns the camera to that point without moving
  the eye (`OrbitCamera::look_at_from_eye`, eased over 0.25 s); it becomes the orbit/zoom
  target. GPU readbacks share `readback::Readback`. Note: egui reports a double-click
  shortly after another click as a triple click, so both are accepted.
- Camera (`gw_render::OrbitCamera`): perspective or orthographic (`Projection`, key 5), FOV
  slider (perspective only), standard views (`StandardView`, Blender keys 1/3/7, Ctrl = opposite,
  relative to the up axis). The view matrix is built from yaw/pitch, so Top/Bottom are exact.
  Ortho height at the target = the perspective view's (`distance × tan(fov/2)`), so switching
  keeps the target's size and the wheel zooms. Shaders take the EWA Jacobian from `proj`
  (no focal length), skip the behind-eye cull in ortho and use a constant SH view direction;
  ortho focus pans instead of turning.
- Walk (`gausswerk/src/walk.rs`, collision in `gw_core::collision`): Tab while right-dragging
  toggles walk/fly (sticky across drags; `walk::intercept_tab` in `raw_input_hook` keeps egui
  from using Tab for focus). Walking: WASD, Shift runs, Ctrl crouches (eye at 0.6×, half
  speed; stands up only where the standing capsule `Walker::fits`), Space jumps, E takes off
  into flight, the wheel scales the player (`WalkSettings::units_per_meter`, per scene, not
  persisted: guessed as robust scene radius / 8 m, mesh-only = 1; off ~5× on the aerial house
  scene, which is ~0.035). Physics runs only while right-dragging.
  Mouse look (`viewport::Navigation`, both fly and walk): right-drag locks and hides the cursor
  (`CursorGrab::Confined` then `Locked`; the web ignores it) and turns by egui's raw
  `pointer.motion()` (unaccelerated counts; falls back to `delta()` × ppp), eased in over
  `look_smoothing` (default 30 ms); fly/walk velocities ease in and out (`viewport::approach`,
  ~0.1 s). `NavigationSettings` (persisted, Scene panel): look/orbit speed, smoothing, invert Y. `CollisionGrid::build`
  (in the up-axis frame, scoped threads natively): splats spread α·2π|a×b| (two longest axes)
  over cells (0.1 m), coverage ≥ 0.5 = solid, 26-connected clusters < 64 cells dropped,
  mesh triangles solid; 8³ bit bricks in a hash map, plus per cell the mean height of its
  content (u8), so ground reads the real surface, not cell tops. Built in tiles (`TILE` = 64²
  cell columns, full height) from a `CollisionSource`: a 28-byte copy per splat (center, two
  axes fixed-point, alpha) in 16² cell bins with their max reach (~420 MB for 15M splats, ~0.3 s),
  so tiles build on other threads while the document is edited. A tile builds with a one-brick
  margin (clusters reaching it are kept) and keeps only its own bricks. The old whole-scene
  build took 13 GB at 0.1 m and ~70 GB at 0.03 m on a 15M-splat scan (8 threads × 4 KB per
  touched brick) and froze the machine; memory is now independent of the cell size. Splats
  within ~a cell go to their center's cell, larger ones are sampled ~1σ apart (½–1 cell). `Walker`: capsule whose
  bottom sphere starts at step height (0.35 m); ground = highest surface under a footprint of
  ½ radius (bridges holes) within step range; walls push out horizontally, ceilings down;
  moves split to ½ cell; nothing below at all = hover ("No ground below"). App side
  (`walk.rs`, `Collision`): tiles within 16 cells of the walker must be built before it moves
  (built at once on scoped threads when walking starts, after a frame showing "Building
  collision…"), tiles within one tile are built ahead on background threads (≤ 4 at once,
  sent back over a channel, tagged with a generation), tiles beyond two are dropped. A new
  source is made when the document revision, up axis or scale (> 30 %) changes; walking goes
  on over the old grid until the new one has the tiles around the walker. Densest tile of
  the 15M-splat scan (2.5M splats reach it): ~0.4 s; app peak 3.7 GB walking it at 0.1 m.
  `gw-io/examples/collision.rs` builds the source and the tiles around a file's middle
  (`ALL=1`: every tile) and prints timing, memory and ground samples.
- UI: `egui_dock` tabs (`app/dock.rs`), themes (`theme.rs`), persisted UI state. App-side editing
  helpers (clipboard, import, save, GPU upload) live in `app/edit.rs`. The viewport tab holds
  (`app/toolbar.rs`) a tool strip on its left (Navigate, the tools by group; Frame,
  Orthographic and Controls at the bottom) and an options bar on top: the tool's name, the
  shared settings it uses (selection mode, Whole Gaussian, Depth, Axes), then its own options;
  camera options while navigating. The bar is one fixed-height row that scrolls sideways
  (wrapping changed its height per tool, which moved the viewport). The status bar's right
  end shows the active tool's hint. Help → Controls (F1) lists every control. Default layout:
  viewport | Layers + Outliner / Transform, Lighting, Scene, History / Generate + Process
  panels. `LAYOUT_VERSION` in `Persisted`: saved layouts older than it are replaced once by
  the default; `Tab::Tools` is kept only so old layouts deserialize. Tests find strip buttons by
  their accessible label ("Box Select (Q)"); options in a `more_options` popup need the bar
  scrolled to the button (`scroll_to_me` + steps, it animates) in the 900 × 600 test window.
- Windows: release builds use `windows_subsystem = "windows"` (no console window); startup
  errors and (in release) panics are shown in an `rfd` message box. Debug builds keep the console.
- Icon (`gausswerk/src/icon.rs`): a bell curve over an orange splat, drawn procedurally at any
  size (window icon rendered at startup). `cargo run -p gausswerk --example icon` writes
  `assets/icon.ico` (16–256 px; embedded in the exe by `build.rs` via `winresource`, and the
  web favicon) and `assets/icon.png`; rerun it after changing the drawing.
- Web: `.cargo/config.toml` sets `getrandom_backend="wasm_js"`; saving downloads via a Blob link.

Testing:
- GPU tests create their own device (dev-dependency `wgpu` with default backends) and skip
  when no adapter exists. `GW_TEST_FALLBACK_ADAPTER=1` runs them on WARP; `WGPU_BACKEND=dx12`
  etc. picks a backend. Device creation is serialized by a mutex (gw-render's test `device()`,
  `GPU_SETUP` in the app tests): creating Vulkan instances/devices from parallel test threads
  intermittently deadlocks on NVIDIA. New GPU test helpers must take that lock.
- `gausswerk/src/app/tests.rs`: end-to-end UI tests with `egui_kittest` (real app, wgpu,
  simulated input; selection, fly, gizmos, themes, duplicate/paste/layers/merge, import,
  hide/lock with rendered-pixel checks, GPU capacity across undo/redo).
  `GAUSSWERK_TEST_SHOTS=<dir>` saves frames. `GAUSSWERK_TEST_PLY=<file> cargo test --release -p
  gausswerk -- --ignored --nocapture` times selection, transforms, duplicate/undo and hide on a
  real scene. On the 19.8M-splat house scene a small edit costs ~100–150 ms on top of a ~120 ms
  test frame, mostly CPU passes over all splats (counts, selection center, command building).
  `GAUSSWERK_TEST_MESH=<file> [GAUSSWERK_TEST_HDRI=<file>] GAUSSWERK_TEST_SHOTS=<dir> cargo
  test -p gausswerk -- --ignored real_mesh` renders a real mesh (Khronos DamagedHelmet works).
  `GAUSSWERK_TEST_PLY=<file> [GAUSSWERK_TEST_UP=+z] [GAUSSWERK_TEST_UNITS=0.035]
  GAUSSWERK_TEST_SHOTS=<dir> cargo test --release -p gausswerk -- --ignored --nocapture
  real_scene_walk` drops a walker above the scene's middle and walks (the house is +Z up).
- The splat pipeline doesn't build with DX12's FXC (`X3500` in `splat.wgsl`, pre-existing);
  the scene shaders do. Scene GPU tests can skip splats (`render(.., None, ..)`) for that.
- Don't drive the native app with OS-level input (SendInput/PostMessage): it can hit other
  windows, and posted messages don't work anyway (winit sees the real cursor leave).
- When editing files from the shell, avoid perl substitutions whose pattern contains `\|`
  (perl treats it as alternation and edits the wrong place); use the editor tool instead.

glam 0.34 removed `Mat4::look_at_*`/`perspective_*`; use `glam::camera::rh::{view, proj::directx}`.

**Next:** Photoreal mesh-in-capture: the user tests contact shadows, the Layers panel, the
environment capture and splat exposure on the house scene (contact shadow timing on a quiet
GPU: done, see Contact shadows). Environment capture: a movable probe point, re-capturing automatically after edits,
captures blending several probes for big meshes. Contact shadows: map clusters for far-apart
meshes, a high-quality stills mode, fewer restarts on selection-only changes. Layers: groups and
multi-select (deferred).
Relighting (`docs/design/relighting.md`): the user tries it on their overcast captures (is the
"Captured light" calibration right? `MIN_OPEN_SKY` 0.2?); fewer
sky occlusion / sun map restarts on selection-only changes (key on placement, not `generation`);
detect sunny captures (luminance vs normal needs the normal's sign: try orienting by the scene
up / outward from local centroids); relit splats in "Capture from splats".
Walk: a better scale guess (5.8× too big on a metric 15M-splat scan) or a
two-point "set scale" measurement; making the source off the UI thread too (~0.3 s for 15M;
selections bump the revision, so a selection made while walking costs one); faster tiles
(cluster removal is ~25 % of a tile); smoother voxel-staircase walls.
Attribute selection: the user tries it on real scenes (sky, floaters); a "connected only" option
for Select Similar (grow from the click through neighbours, needs a spatial index); an isolation /
local density attribute for floaters (CPU job, grid neighbour counts); "Edit in panel" to hand the
Similar tool's filter to the panel; saved user presets; rules combined with Any as well as All.
Decimate (asked for after a 10M → 1M porch bake came out as polka dots): the user checks the
refit on the porch; then a merge cost from the coverage/color error of the fitted merge instead
of Runnalls (it grows with mass, so all groups end up the same size: flat areas should get big,
stretched splats, detail small ones), refitting merged colors too, and bake dense → decimate to
a final budget in one job (adaptive bake; ~2.5 GB for 10M SH-3 splats, so maybe per part).
Try the depth limit on real scenes (is `SURFACE_ALPHA` 0.35 right? translucent
surfaces have no opaque fragment, so nothing limits there; meshes don't count as surface
yet). Fill: multithreaded (~1.1 s per 1M selected splats), a coverage preview overlay. SOG (PlayCanvas: zipped WebP images + meta.json) and glTF `KHR_gaussian_splatting`
import/export. DX12 pipeline creation is slow with FXC (~5 s); switch to DXC.
Splat frame time (see Rendering): the sort is now the biggest part (~4.8 ms for 14.5M keys, ~1/3
of memory bandwidth): fewer key bits (24-bit log depth = 3 passes), fused count/scatter
(onesweep), subgroups where available; the draw (~6.5 ms, input-limited) might go to a compute
rasterizer like Brush's. Fewer full CPU
passes per edit on huge scenes (incremental counts, selection bounds). Chunked buffers beyond
the per-binding limit. Gizmo snapping and orientation. Lattice:
view-aligned cages, soft falloff into unselected
neighbours, multithreaded apply. Meshes: more glTF extensions (`KHR_materials_*`
transmission/clearcoat/sheen/specular/ior, `KHR_lights_punctual`, `KHR_mesh_quantization`,
Draco/meshopt), picking/selecting nodes in the viewport and per-node transforms in
the Outliner, alpha-masked shadow casters, soft shadows / cascades for large scenes, splats
casting shadows, persisting the HDRI path. Mesh-to-splat (see `docs/design/mesh-to-splat.md`):
try it on real models (DamagedHelmet, an architectural glb) and time it; more than one GPU
batch in flight if the frame-paced bake is slow; spacing from the scene's splat size; two-sided
shading for double-sided thin geometry (now mirrored); scene splats in the sun's (and sky)
maps; environment captured from the splat scene; bounce light (depth-peeled sky maps for
"outdoors with cover", or a BVH for interiors); sky map clusters for big scenes (a 30 m
garden gets ~3 cm texels). Splats to mesh: using the capture (COLMAP cameras, LichtFeld
MoGe-2 depth/normal priors, pinhole + OPENCV) for free-space carving, a TSDF field and normal
refinement, design + stages in `docs/design/capture-priors.md` (stages 1–4, the capture data, view depth renders, the views in the field and depth priors, done; next up: stage 5, normal priors (sample weights, then vertex refinement); the user checks priors on their own captures; priors past a crop cut; whole tiles missing at 4096 cells (cause found, not fixed: `fill_inside` seeds only from coarse *deep* samples; the coarse factor is ~11 there, so deep air starts ~33 cells above a surface while a tile reaches only ~25 cells past its core, so a tile with the lawn near its top gets no seed, fills solid and has no surface; fix by seeding from the tile border where the coarse flood found empty space, a finer coarse grid, or a bigger margin; Open mode skips the fill, so it's unaffected); harsh color transitions in some meshes to look into (simplifier color weight? surfaces between differently colored splat layers?)); textures baked from the splats instead of vertex colors, a sparse field (only bricks near splats) so empty tiles cost nothing, the flood fill and Surface Nets multithreaded, optimal (solved) vertex placement when simplifying, a preview of the grid bounds.
