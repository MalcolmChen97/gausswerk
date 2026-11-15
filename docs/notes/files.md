# Files, formats and projects

Splat and mesh files open (File → Open / Import… as a layer / drag and drop / `cargo run --
file`); splats save (File → Save visible splat layers as PLY / SPZ / .splat / SOG), visible mesh layers as GLB (`gw_io::mesh::write_scene_glb` of `layer::export_meshes`: a root node per layer, turned to Y-up, node tree, materials, PNG textures; colour adjustments/tints baked by `gw_core::tint::TintBaker`) or PLY (`write_mesh_ply` of the same scene flattened, in the scene's axes: vertex colors only). The pipeline:
a project, splat or mesh format → `Scene`, `SplatCloud` or `MeshScene` →
`Document` → `gw_render::SplatRenderer` / `SceneRenderer` → an egui-wgpu paint callback
(`viewport.rs`: scene passes, then splats).

- Splat formats are plugins' (`gw_plugin_api::SplatFormat`: name, extensions, optional `sniff`
  by content, `read` → `SplatFile` and/or `write`; `Registry::register_format`, kept as
  `Arc<dyn SplatFormat>` so the loader's threads share them). PLY, SPZ, `.splat` and SOG are
  `gw_plugin_formats` (adapters over `gw_io::read_format` / `write`); the example plugin adds
  XYZ point clouds (points become round splats half their spacing wide; written as
  `x y z r g b`).
- Mesh formats are plugins' too (`gw_plugin_api::MeshFormat`: the same, `read(data, resolve)` →
  `MeshScene` with a `Resolver` for the files it refers to, `write(&MeshScene)` of
  `layer::export_meshes`, `writes_y_up` (default) or the scene's axes;
  `Registry::register_mesh_format`). glTF (`.glb`/`.gltf`, sniffs GLB), PLY (by content only:
  not a splat PLY, has faces; written as one flattened mesh in the scene's axes) and OBJ (read
  only) are `gw_plugin_formats`; the example plugin adds OFF (polygons fanned into triangles),
  and the sandboxed example (`plugins/wasm-example`, feature `wasm-plugins`) ASCII STL (read
  and written) and `.gwlist` mesh lists (STL files from the list's folder, a color or PPM
  texture each). The loader calls `MeshFormat::read_from(path, data, resolve)` (default:
  `read`), passing the file's path natively; sandboxed formats use it to fetch referenced
  files from that folder and below only, never through the app's `Resolver`
  (`gw-plugin-wasm/src/files.rs`). The loader holds each file's bytes in an `Arc` and
  shares them (`read_from`, `SplatFormat::read_shared`; saves `write_shared` an
  `Arc<SplatCloud>`): in the threaded web build a sandboxed format reads on the plugin's
  worker, which may outlast the call (see `sandboxed-plugins.md`, step 7).
  A flattened export equals `layer::flatten_meshes` (`layer::tests`).
- Project formats too (`gw_plugin_api::ProjectFormat`: `read` → `Scene` = `Arc<Document>` plus
  optional camera (`SceneCamera`: the orbit camera's target, yaw, pitch, distance, fov,
  orthographic, `gw_core::UpAxis`, fly speed; `looking_from(eye, ..)` / `eye()` convert), view,
  lighting and environment; `write(&Scene, &mut dyn WriteSeek)`;
  `Registry::register_project_format`). `.gwproj` is `gw_plugin_formats::GwProject` (below); the example
  plugin adds `.xyzs` (layers of XYZ points and a camera line).
  The loader (`Loader::new(Formats::of(&registry))`, `Formats` = `gw_plugin_api::FileFormats`,
  the three lists shared as `Arc`s) reads environments itself, and otherwise picks
  `FileFormats::reader_for`: a project, mesh, then splat format sniffing the content, then a
  project, splat, then mesh format by extension (so a `.ply` nobody recognizes is read as
  splats, as before). Open dialog filters and dropped-file checks use the formats'
  extensions (`readable_extensions`); File → "Save visible splat layers as" and "Save visible
  mesh layers as" list the writable ones, "Export scene as" (only shown if there are any) the
  writable project formats but `.gwproj`, and the save dialog offers just the one chosen. `gw_io::read_file` / `read_scene_file` still read everything directly, for
  tools and tests.

- Projects (`.gwproj`, `gw_io::project`, the `ProjectFormat` `gw_plugin_formats::GwProject`, app side
  `app/project.rs`; design in `docs/design/project-files.md`): File → Save Project (Ctrl+S,
  natively back to the file it was opened from / saved as, `project.path`; the registered
  format whose extension is `gwproj`, `loader::is_native`) / Save Project As… (Ctrl+Shift+S);
  opened like any file (always replaces the scene; `project.path` is only set for `.gwproj`,
  so a plugin's scene format is never overwritten by Save Project). Exports (`export_scene`)
  share the document the same way but leave `project.saved` and `project.path` alone. A scene a format
  read must be the only holder of its document (`Arc::try_unwrap`), else it isn't opened. A zip
  (crate `zip`) of stored entries: `project.json` (layers with unbaked transform/adjust, active
  layer, the camera/view/lighting as `settings` JSON that `GwProject` maps to the `Scene`'s
  fields: `camera` {target, yaw, pitch, distance, fov_degrees, orthographic, up_axis index,
  fly_speed}, `view`, `lighting`; settings that don't parse are dropped), `splats/<n>.ply` (format version 2: one per splat layer, with only the SH
  bands its live splats use (`sh_bands::layer_bands`), extra float property `gw_state` =
  selected/hidden/locked; `ply::write_splat_ply_rows` with an SH count; read by parsing every
  header first (`ply::SplatPly`), then `read_into` one cloud in the widest layout; version 1's
  single padded `splats.ply` with `gw_layer` still reads),
  `meshes/<n>.glb` (`write_scene_glb`; node visibility/tint/opacity in `extras.gausswerk`, read
  back by `read_gltf`), `environment.hdr`. Layer records hold name, visibility, transform, colour, contact
  shadows, relit, capture folder and `crop` (its first volume's shape `"box"`/`"sphere"`,
  volume and invert (= cuts), then enabled, and the other volumes in `more` (same three
  fields), so a one-volume crop is written as before multi-volume crops and older versions
  read the first volume; volumes with an unknown shape or invalid transform are left out, a
  crop with none left reads as no crop), and `plugin_data` (plugins' strings by
  key, `Layer::plugin_data`; the scene's `Document::plugin_data` is a top-level `plugin_data`;
  both left out when empty). Stored entries are read straight from the bytes.
  Deleted splats, removed layers and undo history aren't saved (the session keeps them; they're
  skipped while writing). No copy: the app holds the document as `Arc<Document>`, the `Scene`
  being written shares it with the worker, and edits take it with `Arc::get_mut`, so while a
  save runs (`is_saving`: strong count > 1) `can_edit` is false and job results / selection
  readbacks wait. House (13.3M splats, SH 0): save 0.5 s (1 GB), open 0.5 s. House project
  (23.5M splats, one SH-3 layer of 3.8M): 2.4 GB instead of 6.0 GB, save 1.3 s, open 2.6 s.
  Unsaved changes: `saved` = (doc id, revision) as opened or last saved as a project (exports
  don't count); "•" in the status bar and window title. Opening a file that replaces the scene,
  and (natively) quitting, ask Save / Don't save / Cancel first (`UnsavedPrompt`, an
  `egui::Modal`; Save runs the action once `JobResult::ProjectSaved` arrives; Save before
  quitting waits like any other save, below). The web can't ask before a tab closes.
- Writing files (natively): every save (splat, mesh and project formats, sandboxed plugins'
  too, as they all write to the `WriteSeek` it gives them) goes through `Loader::write_to`,
  which writes on a worker thread with `gw_io::atomic::AtomicSave`: into
  `<name>.gausswerk-<pid>-<n>.tmp` next to the target (same folder, so the same volume;
  `File::create_new`, 64 KiB buffer), flushed and `sync_all`ed, then `fs::rename`d over the
  target (which replaces it, on Windows too). On an error, a cancel or a panicking format the
  temporary file is removed and the target is untouched; a killed process can leave a `.tmp`
  of that name. Every format writes one file (SOG is a zip; GLB embeds its textures), so
  nothing else needs it. The new file doesn't keep the old one's attributes (read-only targets
  fail, as before). Saves in progress are `Loader::saves` (`Saving`: file name, bytes written,
  removed when their result is polled): the status bar shows "Saving scene.spz… 120 MB" first,
  strong in the accent color, and the window title "… — Saving scene.spz… — Gausswerk".
  Closing the window while one runs (`check_close`) cancels the close and sets
  `project.close_after_saves`: a modal lists the saves, "Gausswerk will close when it's done", with
  Close anyway (`Loader::abandon_saves`: cancels them, so their next write fails, and removes
  the temporary files) and Don't close (or Escape). Once they're done the app closes, or asks
  about unsaved changes if there still are some (an export doesn't save them); a failed save
  (`save_failed`) stops the wait and shows its error. On the web a save is a download, made at
  once.
- Broken files (`gw-io/tests/malformed_files.rs`): readers refuse them, never panic or
  reserve memory a header asks for without checking it. PLY's header is checked against
  the body before any row is read (`parse_header`: each row takes at least its scalars,
  in ASCII two bytes a property): `element vertex 4294967295` in a 2 kB file asked for
  48 GB. Zip entries (SOG, projects) reserve at most what deflate makes of the archive's
  bytes, and 256 MB (`zip_entry_capacity`); a stored project entry's end is checked for
  overflow. Two dependency panics are worked around: gltf-json 1.4.1 validates a
  primitive's POSITION accessor before checking it exists (`gltf.rs`'s `parse` checks the
  primitives' accessors, then validates), and tobj 4.0.5 unwraps a color of fewer than
  three values (`obj.rs`'s `full_colors` writes `Kd 0.8` out as `Kd 0.8 0.8 0.8`, as MTL
  defines it). Images (textures, SOG, environments) are left to the `image` crate's
  limits.
- Formats (`gw-io`): PLY (read ASCII/binary, write binary LE, keeps `filter_3D`); SPZ read v2/v3
  (gzip, `flate2`) and v4 (header + per-stream zstd, `ruzstd`), write v3; `.splat` read/write.
  SPZ axes are read/written unchanged (real exporters store PLY axes, despite the spec's RUB).
  SOG (`gw_io::sog`, PlayCanvas/SuperSplat: a zip of `meta.json` + lossless WebP, one pixel per
  splat): reads v2 (codebooks, SH palette) and the legacy v1 (min/max ranges), only the zipped
  `.sog` (not a loose `meta.json` folder: `SplatFormat::read` gets one file); `model:
  "antialiased"` sets the Mip-Splatting filter. Writes v2 like splat-transform: Morton order,
  log-transformed 16-bit positions, one 256-entry codebook each for scales and SH DC (exact 1D
  k-means on a 16k-bin histogram: dynamic programming with divide-and-conquer rows,
  `sog/cluster.rs`; Lloyd iterations got stuck far from a colour 1% of a scene shared), and an
  SH palette of up to 64Ki entries from a recursive k-means (√k coarse clusters, then each one's
  share of k, split again above 256; plain k-means with 64Ki centroids is far too slow on a CPU)
  plus one Lloyd pass where points search their 4 nearest coarse clusters. Codebook bins weigh
  √count, so tails get entries. WebP via `image-webp`, whose lossless encoder only codes runs of
  repeated pixels (no general LZ77, no colour cache), so files are bigger than splat-transform's
  (libwebp); the predictor transform is off (it made every image bigger).
  Compared with splat-transform 3.10.3 (`-g cpu`) on the same PLYs, errors against the PLY:
  - `house/splats/house.ply` (20M, no higher-order SH; vs SuperSplat's `house.sog`): 275 MB in
    2.9 s vs 248 MB. Scale (log) median 0.030 vs 0.014 but p99 0.06 vs 0.21, p99.9 0.12 vs 1.8;
    colour and opacity lower at every percentile. Reading takes ~1.1 s.
  - `office.spz` as PLY (3M, SH degree 1): 51 MB in 4.0 s vs 42 MB in 35.6 min (their CPU
    k-means); SH RMS error 0.0165 vs 0.0161, p99 relative to the splat's SH 0.49 vs 0.48.
  - `house/splats/DefaultFilename.ply` (1.2M, SH degree 3 but all zero): 9.9 MB in 0.25 s vs
    3.9 MB; colour p99 0.005 vs 0.010.
  Meshes (`gw_io::mesh`; written as GLB by `write_scene_glb`, PLY flattened): glTF/GLB (`gltf` crate; external/data-URI buffers;
  `KHR_texture_transform`, `KHR_materials_emissive_strength`, `KHR_materials_unlit`,
  `KHR_materials_transmission` as alpha blending (15 % opaque for clear glass up to 60 % for fully
  rough, frosted glass; masked materials keep their cutout); other optional extensions are
  ignored with a log warning; files
  *requiring* other extensions are refused), OBJ+MTL (`tobj`; Phong mapped to PBR, `Pr`/`Pm`/
  `map_Pr`/`norm` used, `map_Bump` only if it looks like a normal map), PLY meshes (same
  parser as splats: `is_splat_ply` decides; normals, colors, per-vertex or per-corner UVs,
  `comment TextureFile`). Referenced files come through a `Resolver` callback: natively next
  to the file, on the web from the files picked/dropped together. OBJ/PLY materials are
  double-sided. Environment maps: `read_environment` (hdr/exr linear, png/jpg linearized).
  `examples/inspect.rs` prints file statistics (meshes too); `examples/convert.rs` converts by extension; `crates/ops/meshing/examples/splat_to_mesh.rs` meshes a splat file.
