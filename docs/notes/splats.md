# Layers, SH bands, splat rendering and GPU sync

- Layers (`gw_core::layer`): one `SplatCloud` for all layers (one GPU sort keeps blending
  correct); `Document::layer_of` maps splats to `layers` (stable indices: removed layers are
  flagged). A layer has a `Trs` transform, visibility and `ColorAdjust` (hue/saturation/
  brightness = a linear 3×3 colour matrix, plus opacity), all baked exactly into SH on merge,
  copy and export. Commands: `AddLayer` (paste/duplicate/import; shown right above the active
  layer; it hands its splats to the document on apply (`Document::add_layer`) and takes them
  back on revert (`undo_add_layer`, `SplatCloud::split_off`), so the history holds no second
  copy; a grown or shrunk SH layout marks every splat dirty), `SetLayer`, `RemoveLayer`, `MergeLayer` (any two layers of the same kind),
  `SetLayerOrder`, `Batch`. `extract_world` / `flatten` give world-space copies. Display order
  is separate from the indices: `Document::layer_order` (bottom to top, every layer once;
  `from_parts` drops stale entries of a saved one and puts unlisted layers on top); only for
  showing, saving (projects write layers in that order) and the fallback when the active layer
  is deleted. Layers panel (`gw_plugin_layers::LayersPanel`): rows in that order (visibility, name,
  count); drag a row to reorder, or onto the middle of a same-kind row to merge into it
  (`egui::DragAndDrop` payload, drop line / outline + hint drawn on a foreground layer);
  double-click renames in place; right-click (or the "Layer ⏷" menu for the active layer):
  Rename, Duplicate (splat layers copy their splats in layer space), Select contents, Merge into ▸,
  Delete. Select contents (`gw_core::select_layer`, splats or mesh faces, one undo step) replaces
  the whole selection, faces and splats of other layers included; Shift adds, Ctrl subtracts,
  both intersect (`gw_plugin_api::modifier_mode`, not the Selection panel's sticky mode, which
  would make a menu item act differently depending on how a brush was last used). Disabled for
  hidden layers. Panel actions are collected while drawing and run afterwards. Tests: a menu's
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
  word = flags | layer << 8; a per-frame layer table (`placement::layer_table`: `LayerGpu`, 256
  bytes: model, colour matrix, opacity, visibility, flags (contact shadows | `LAYER_RELIT` 8),
  `crops` = first entry + count of the layer's crop volumes) is bound in the render, selection,
  pick, attribute and sky shaders (`splat.wgsl` binds it as a uniform, so at most 256 entries:
  all 65 536 bytes; the others as storage). After the layers come the crop volumes of the
  layers whose crop is on, one entry each, using only `params.w` (shape: 1 box, 2 sphere,
  negative = cuts) and the layer-to-unit rows `crop_x/y/z`; a layer whose volumes don't fit
  isn't cropped on the GPU. Each shader reads entries through its own `layer_entry(i)` (like
  `lattice_point`). Every per-splat visibility test goes through `layer_shows(layer, local
  center)` (shown and `layer_keeps`: loops over the crop volumes, mirroring
  `gw_core::crop::Crop::keeps`). `placement.rs` has a CPU test that validates every shader
  reading the table with naga.
  `project.wgsl` (projection, placement, layer table) is prepended to all of them.
  Per frame (`SplatRenderer::prepare`, `splat.wgsl`): `cs_project` shades each splat once
  (`shade`: placement, projection, culling, colour) into a per-splat record (view depth +
  24 bytes: NDC center, f16 axes and colour) and counts each workgroup's visible ones;
  `cs_offsets` (one workgroup) prefix-sums the counts and writes the sort length and draw
  arguments; `cs_compact` lists the visible splats' depth keys (true view depth) and indices
  in index order (no atomics, so equal depths always blend in the same order: atomics made
  coplanar splats flicker); the radix sort reads its length from the GPU (`SortBuffers::len`,
  indirect dispatches); `vs_projected` draws one non-instanced triangle around |local| = 2
  per sorted splat. Split plane (`FrameParams::split_plane`, the ground grid's): `shade`
  marks splats whose center is on the camera's side, stored in the depth's lowest bit;
  `cs_project` counts them in the high 16 bits of its group count; `cs_compact` puts the side
  above a 31-bit depth key, so the far side sorts first; `cs_offsets` writes two more draw
  ranges (`draw_args` words 4..12) for `SplatRenderer::paint_part(SplitPart::{Beyond, Front})`.
  The grid is painted between them; per splat, not per pixel, so a big splat crossing the
  plane is wholly over or under it (per-pixel would need a second full draw). All of it is skipped while nothing changed (`ProjectKey`: uniform bytes,
  layer table, generation; a selection this frame or a finished contact shadow run forces it).
  Plugins' colors (`FrameParams::colors`, a `gw_core::ShaderColors`): a compute pass
  between `cs_project` and `cs_offsets` (`filter_color.wgsl` after the filter prelude, binding
  6 = `projected_out`, `GpuSplats::projected` keeps the buffer) unpacks each drawn record's
  colour (to sRGB if the target is), mixes in the plugin's `rgb` by its `a`, highlights
  selected splats again (`FrameParams::tint_selected`) and packs it back; part of
  `ProjectKey`, so it runs only when the splats are shaded again; a shader that doesn't
  compile is reported only the first time (`FilterPipelines::encode_colors`).
  The surface and sky occluder passes still shade in `vs_main` (quads). `cs_project` binds 8
  storage buffers, WebGPU's guaranteed maximum. Timing (`gw-render/examples/render_bench.rs`,
  a `.gwproj`'s saved camera, GPU timestamps; house project, 20.2M splats, 14.6M shown, RTX
  4070 Ti SUPER, 2560×1440): orbiting 7.3 ms prepare (shading ~2.5, sort ~4.8) + 6.6 ms draw
  (was 8 + 12 with a vertex shader shading 4× per splat, every splat, hidden ones included);
  looking at part of the scene ~2 ms. The draw is limited by how fast the GPU takes in splats,
  not pixels (same at 640×360): instanced quads 7.7 ms, a 6-vertex list 8.5, triangles 6.4.
- Rings view (View → Splat rings, O, `FrameParams::rings`, `ViewSettings::rings`, not
  saved): for finding faint splats, e.g. poking through a roof. `fs_main` draws a line
  `RING_PX` (2) pixels wide at `RING_ALPHA` (0.6), in the splat's color, inside its edge
  (|local| = 2, where it's cut off), over its usual Gaussian; the width in local units is
  `fwidth(|local|)`, taken in a branch on the uniform flag before any `discard` (derivatives
  need uniform control flow). `project_splat` normally culls splats below `MIN_OPACITY`
  (1/255); with rings its `min_opacity` is 0, in drawing and in selection (`SelectParams::
  projection` bit 1), so what shows only as a ring can still be selected: by its center, or
  with Whole Gaussian anywhere up to its ring (m² = 8). Pick (depth of what's seen) ignores it.
- GPU sync is incremental: the document's editing methods mark changed splats
  (`Document::edit_splats`/`edit_states` mark what the command names; `DirtyChunks`: one bit
  per 1024 splats, merged into ≤ 64 ranges), and the app takes them (`take_dirty`) and writes
  only those (`app/edit.rs::sync`). `GpuSplats` has a capacity: `SplatRenderer::resize` lowers the
  count when splats are removed (undo of paste), grows by 25 % with a GPU-side copy when they
  don't fit, and uploads everything only if the SH layout changes. Layer settings need no
  dirty marks (the layer table is written every frame). Opening a file drops the GPU copy and uploads afresh.
  `write_splats` (also the first upload) packs straight into wgpu's staging memory
  (`Queue::write_buffer_with`): rayon packs 65536 splats at a time into a reused window, copied
  into the staging views on the calling thread (wgpu 30's `WriteOnly<[u8]>` isn't `Send`).
  Packing it all into `Vec`s for `write_buffer` held the packed splats twice (gigabytes on a
  big scene). `SplatCloud::append` grows its `Vec`s by what's needed plus a sixteenth, not
  double (a small paste into a just-loaded big scene doubled its reservation). House scene
  (19.8M splats, SH 0), duplicating 17.8M: peak private memory 11.1 → 9.6 GB, ~8.6 → ~7.7 GB
  after, loading 4.9 → 4.3 GB; undo of the duplicate 85 → 190 ms (`split_off` copies 1 GB).
  Most of the rest is the GPU buffers (~97 B per splat at SH 0, with 25 % headroom): Windows
  charges commit for them (WDDM backs evictable video memory), hence private memory far above
  the working set, and growing them keeps old and new alive until the copy is done.
