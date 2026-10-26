# Files, formats and projects

Splat and mesh files open (File → Open / Import… as a layer / drag and drop / `cargo run --
file`); splats save (File → Save visible splat layers as PLY / SPZ / .splat / SOG), visible mesh layers as GLB (`gw_io::mesh::write_scene_glb` of `layer::export_meshes`: a root node per layer, turned to Y-up, node tree, materials, PNG textures; colour adjustments/tints baked by `gw_core::tint::TintBaker`) or PLY (`write_mesh` of a `FlatMesh` from `layer::flatten_meshes`: vertex colors only). The pipeline:
`gw_io::read_scene_file` (projects, meshes) or a splat format → `SplatCloud` or `MeshScene` →
`Document` → `gw_render::SplatRenderer` / `SceneRenderer` → an egui-wgpu paint callback
(`viewport.rs`: scene passes, then splats).

- Splat formats are plugins' (`gw_plugin_api::SplatFormat`: name, extensions, optional `sniff`
  by content, `read` → `SplatFile` and/or `write`; `Registry::register_format`, kept as
  `Arc<dyn SplatFormat>` so the loader's threads share them). PLY, SPZ, `.splat` and SOG are
  `gw_tools::formats` (adapters over `gw_io::read_format` / `write`); the example plugin adds
  XYZ point clouds (points become round splats half their spacing wide; written as
  `x y z r g b`). The loader (`Loader::new(formats)`) reads projects and meshes itself
  (`gw_io::read_scene_file`; a PLY mesh by content), environments too, and otherwise picks
  `format_for`: the first readable format sniffing the content, else by extension. Open dialog
  filters and dropped-file checks use the formats' extensions; File → "Save visible splat layers
  as" lists the writable ones, and the save dialog offers just the one chosen.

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
  back by `read_gltf`), `environment.hdr`. Layer records hold name, visibility, transform, colour, contact
  shadows, relit, capture folder and `crop` (shape `"box"`/`"sphere"`, volume, invert, enabled;
  an unknown shape or invalid volume reads as no crop), and `plugin_data` (plugins' strings by
  key, `Layer::plugin_data`; the scene's `Document::plugin_data` is a top-level `plugin_data`;
  both left out when empty). Stored entries are read straight from the bytes.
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
  SOG (`gw_io::sog`, PlayCanvas/SuperSplat: a zip of `meta.json` + lossless WebP, one pixel per
  splat): reads v2 (codebooks, SH palette) and the legacy v1 (min/max ranges), only the zipped
  `.sog` (not a loose `meta.json` folder: `SplatFormat::read` gets one file); `model:
  "antialiased"` sets the Mip-Splatting filter. Writes v2 like splat-transform: Morton order,
  log-transformed 16-bit positions, one 256-entry codebook each for scales and SH DC (1D k-means
  on a 16k-bin histogram, `sog/cluster.rs`), and an SH palette of up to 64Ki entries from a
  recursive k-means (√k coarse clusters, then each one's share of k, split again above 256;
  plain k-means with 64Ki centroids is far too slow on a CPU). Codebook bins weigh √count, so
  tails get entries (scale p99 error 0.6 → 0.15). WebP via `image-webp`, whose lossless encoder only codes
  runs of repeated pixels (no general LZ77, no colour cache), so files are bigger than splat-transform's (libwebp); the predictor transform is off (it
  made every image bigger). On a 20M-splat scene without higher-order SH (`house/splats/
  house.ply`): 283 MB in 2.7 s vs SuperSplat's 248 MB, with smaller errors than SuperSplat's
  file at the median and 99th percentile for every attribute; reading takes ~1.1 s. 3M splats
  with SH degree 1 (`office.spz`): 49 MB (PLY 298 MB) in 2.3 s, SH palette error median 0.028.
  Meshes (`gw_io::mesh`; written as GLB by `write_scene_glb`, PLY flattened): glTF/GLB (`gltf` crate; external/data-URI buffers;
  `KHR_texture_transform`, `KHR_materials_emissive_strength`, `KHR_materials_unlit`; files
  *requiring* other extensions are refused), OBJ+MTL (`tobj`; Phong mapped to PBR, `Pr`/`Pm`/
  `map_Pr`/`norm` used, `map_Bump` only if it looks like a normal map), PLY meshes (same
  parser as splats: `is_splat_ply` decides; normals, colors, per-vertex or per-corner UVs,
  `comment TextureFile`). Referenced files come through a `Resolver` callback: natively next
  to the file, on the web from the files picked/dropped together. OBJ/PLY materials are
  double-sided. Environment maps: `read_environment` (hdr/exr linear, png/jpg linearized).
  `examples/inspect.rs` prints file statistics (meshes too); `examples/convert.rs` converts by extension; `examples/splat_to_mesh.rs` meshes a splat file.
