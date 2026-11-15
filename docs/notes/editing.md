# Editing, selection and edit tools

- The document's fields are private (`gw-core/src/document.rs`): reads go through slices
  (`splats()`, `states()`, `layer_of()`, `layers()`, `layer_order()`, ...), which are
  `Snapshot`'s methods (below; `Document` derefs to its own), changes through
  the editing methods, so the parallel arrays keep one length, `layer_order` always lists
  every layer once (`from_parts` completes a saved one), and every change bumps `revision`
  (not `History`; `set_active_layer` doesn't, as picking a layer isn't an edit) and marks the
  renderer's `Dirty` (taken with `take_dirty`). `edit_splats(touch)` / `edit_states(touch)`
  mark what `touch` names (`Touch`: indices, range, `DirtyChunks`, `All`) and hand out the
  arrays as slices (`SplatsMut`, `SplatCloud::slices_mut`), which can't change length;
  `SplatsEdit` also lends the layers, states and layer ids, read-only, since a method call
  borrows the whole document. Structural changes: `add_layer` (returns an `AddedLayer`
  receipt for `undo_add_layer`, which restores the SH layout and filter), `move_to_layer`,
  `set_sh_rest_count`, `set_layer_order`.
- Snapshots: `Document { contents: Snapshot, dirty }`, and `Snapshot` holds everything
  else, each part behind an `Arc` (splats, states, layer ids, layers, layer order, faces,
  plugin data; the small values as they are). `doc.snapshot()` clones the `Arc`s, so it
  copies nothing and can go to another thread (`Send + Sync`) to be read while the document
  changes on. The editing methods get what they change through `Arc::make_mut`, which
  copies that part first if a snapshot still shares it, so a snapshot keeps what it saw.
  The copy is the whole part: one changed splat copies the whole `SplatCloud` (about 250
  bytes a splat with SH 3), one changed state all states, so snapshots are kept only while
  their work runs. `Document` derefs to its snapshot (`impl Deref`), so `doc.splats()` and
  the other reading methods (`faces.rs`'s too) are `Snapshot`'s, and read-only code can
  take `&Snapshot` and be handed `&doc` (deref coercion): `SelectionChange::from_fn` does.
  Used by wasm jobs (`gw-plugin-wasm/src/job.rs`), which used to copy the arrays.
- Undo checks: `gw_core::assert_undoes(doc, command)` (`gw-core/src/undo_check.rs`) applies,
  undoes and redoes twice against copies of the document (splats within 1e-4 relative,
  rotations up to sign, the rest exactly; not `dirty`/`revision`/`id`), and checks each step
  marked the splats it changed (`DirtyChunks::contains`): a command can't forget to mark,
  but it can name other splats than it changes. Its tests run the core commands (selection,
  flags, transforms, layers, units, plugin data) and three broken ones through it;
  `gw-plugin-wasm`'s `edits_undo_cleanly` runs the sandbox host's edits.
- Passes over all splats run in parallel (rayon, `document::par_ranges`: 64k-splat ranges,
  results combined in order so float sums don't vary): `state_counts`, `layer_counts`,
  `selection_stats`/`target_stats` (`StatsSum::merge` re-bases each range's sums to one
  origin), `selection_bounds_in`, `SelectionChange::from_fn` (2048 mask words a task; its
  closure must be `Sync`) and its mask flips, `FlagSelected`/`ClearFlag`, and
  `count_where`/`indices_where` for plugins; in gw-render, `write_state`'s packing and its
  state hashes (an FNV chain, which one core can't speed up). On the web without threads
  they run inline as before. `tests/edit_timing.rs` (ignored, CPU only, `GW_TIMING_SPLATS`,
  default 20M, ~1.2 GB) times a selection edit and what follows it: on 16 cores ~120 ms
  became ~23 ms (from_hits 65 → 11 ms, state counts 24 → 4, target stats 15–24 → 3–5, layer
  counts 9 → 2); with all 20M selected, target stats still take ~14 ms (reading the
  positions). On the house scene (19.8M, `large_scene_selection_timing`, ~56 ms test frames):
  box select of the whole view 594 → 345 ms (10 frames + readback), brush stroke 608 → 354,
  undo of that selection 123 → 66, hide 262 → 127, hide of ~1M 221 → 117. Left after a
  whole-scene selection: applying it ~22 ms, `sync_gpu` ~17 (counts, 80 MB of state to the
  GPU), target stats ~14.
- Editing: `Command`/`History` undo; selection (GPU, Box / Brush / Lasso all on Q, Set/Add/
  Subtract/Intersect); transforms (W/E/R gizmo + Transform panel; no selection = active layer's
  transform, selection = baked per layer); Cut/Copy/Paste/Duplicate (Ctrl+X/C/V/D) make new
  layers (`gw_plugin_clipboard`). Copy puts a marker text on the system clipboard because
  egui only sends `Paste` events for clipboard text; paste uses the internal clipboard only while
  that marker is there.
  Delete (Del), Hide (H, Shift+H = unselected, Alt+H = unhide all) and Lock (L, Alt+L = unlock
  all) are state flags (`FlagSelected`, `ClearFlag`). Hidden splats aren't drawn; locked ones are
  drawn grayed and tinted blue (View setting "Tint locked splats"). Hidden and
  locked ones aren't selectable (so no edit touches them). Saving leaves hidden splats out
  ("visible layers"), like hidden layers.
- Mesh faces (`gw_core::faces`): Box, Brush and Lasso select triangles of shown mesh layers'
  visible nodes too, with the same modes, in the same undo step as the splats (a `Batch` of
  `SelectionChange` and `FaceSelectionChange`). Meshes are shared and immutable, so the
  selection is `Document::faces`: a bitset (`FaceBits`, with an `Id` per content for caches)
  per `PlacedPrimitive` (layer, node, primitive id: a mesh placed by two nodes is selected in
  each on its own). Geometry edits make new primitives, which start unselected; old entries
  stay, so undo brings the selection back (`Document::selected_faces` skips stale ones).
  `FaceStroke` (CPU, made when a `StrokeUse::Select` stroke begins, from the camera then; not
  for attribute filters, which leave faces alone): a face is hit if its centroid's pixel is in
  the shape, or with Whole Gaussian if the shape touches its projected triangle (box: separating
  axes; brush: segment–triangle distance; lasso: a corner or a mask pixel center inside it;
  faces reaching behind the camera fall back to the centroid) (Range: and its centroid's view
  depth in range); Surface: if the shape covers a pixel center
  where it's the nearest face (`render_faces`: a z-buffer of face indices at viewport size, row
  bands in parallel, sub-pixel faces drawn at their centroid, faces reaching behind a
  perspective camera left out; made on first need); a click (box under 1 px²) takes the face
  seen under it. Lassos use `selection::rasterize_polygon` (moved from gw-render). The app
  steps it with the GPU steps and combines on readback (`receive_selection`); meanwhile
  `FaceStroke::preview` (the mode applied) is highlighted. Highlight: `SceneFrame::highlights`
  (`FaceHighlight`: a draw index, the selected triangles' indices from `faces::marked_indices`,
  cached by `FaceBits::id` in `App::meshes.highlights`; previews get a new key per step) are drawn
  after the meshes with the mesh vertex shader, `GreaterEqual` and no depth writes (the same
  vertices land at the same depth), culled like their draw, in `fs_highlight`'s amber at 60 %.
  Not on layers being previewed (`preview_layer`). Select All / None / Invert and Delete (Del:
  `delete_selected_faces`, a `SetLayer` per layer with `Primitive::subset` of the rest) cover
  faces; Edit → Split Off Selected Faces moves them to "<name> part" layers (same transform).
  Hide (H, Shift+H, Alt+H) and Lock (L, Alt+L) cover faces too: `Document::faces` is
  `FaceStates` (a `FaceSet` per `FaceFlag`: selected, hidden, locked; same keys), changed by one
  command type, `FaceChange` (swaps per-key bits; `from_fn` for any flag; selection changes go
  through `select`, which keeps hidden/locked faces' bits, and `FaceStroke` never hits them).
  Hiding/locking deselects (`flag_faces`, a `Batch` of two `FaceChange`s). Geometry edits that
  make new primitives carry flags over (`carry_flags` with `Replaced { old, new, kept }`; delete
  and split keep hidden + locked, which can't be selected so always stay in the rest). Drawing:
  `Document::drawn_faces` = the shown triangles' indices per placed primitive with hidden faces,
  keyed by the hidden bits' id; the app keeps them (`App::meshes.drawn_faces`, on each edit), passes
  them to `SceneRenderer::sync_meshes` as `FaceSubset`s (an index buffer sharing the
  primitive's vertex buffer: `wgpu::Buffer` clones are handles) and makes the draw name the
  subset (all hidden: no draw), so every pass (shadows, sky maps, contact shadows, picks)
  skips them. `render_faces` (Surface/click) leaves them out. Exports use
  `Document::scene_as_shown` (subsets without them); the mesh-to-splat bake still sees them.
  Locked faces are drawn over (with "Tint locked splats") by `fs_locked`: the surface shaded
  again, grayed and tinted like locked splats. Not saved in projects yet (nor is the
  selection). Cut/copy are splats only. Status line and Scene tab show the face count.
  Transforms move selected faces too (with the selected splats, one undo step):
  `transform_command` adds `faces::transform_selected_faces`, a `SetLayer` per mesh layer with
  new primitives (`move_faces`, the delta conjugated into each placed primitive's space) and
  `carry_flags` of all three flags (kept: all), so the faces stay selected for the next move.
  Every vertex at the position of a moved one moves too (positions compared by bits), so split
  vertices (box edges, UV seams) stay welded and neighbouring faces stretch; stretched faces'
  vertices get area-weighted normals from their faces, rigidly moved ones turn theirs (and
  tangents) by the normal matrix, and mirroring swaps moved triangles' winding.
  `TransformTarget` has `faces` beside `selected` (splats; tools that only handle splats keep
  using it) and `is_selection()`; pivot and axes come from `Document::target_stats` (splat
  centers and the selected faces' corners). While a gizmo drags, the app shows
  `faces::preview_transformed_faces` (the moved layers, hidden faces left out) as preview
  scenes, made again only when the delta or revision changes (`App::face_preview`; every
  change re-uploads the affected primitives, so dragging faces of a huge scan is slow).
  Tests: `faces::tests`, `outer_shell_selects_the_inside`, `mesh_faces_hide_and_lock`,
  `gizmo_moves_selected_faces`.
  Heavy meshes (`face_selection_timing`, ignored: a 2M-triangle grid, release): a stroke's
  projections and each step run in parallel (`par_map`; steps in chunks of 32k triangles,
  whole words of hits), so a box step is ~1 ms (Whole Gaussian ~3 ms, lasso ~5 ms; were 4 / 13
  / 25), `render_faces` bins triangles by row band first (Surface image 131 → 36 ms). The app
  keeps the last stroke (`App::selecting.last_face_stroke`) and reuses it while `FaceStroke::reusable`
  (camera, viewport, whole, placed primitives with their transforms and hidden/locked set ids
  unchanged), so repeated strokes from one view skip the setup and the Surface image.
  Highlights mark faces by bitset where the device has `Features::PRIMITIVE_INDEX` (requested
  by the app; `SceneRenderer::masks_faces`): `HighlightFaces::Bits` draws the whole primitive
  (`FaceHighlight::primitive`, the original, not a hidden-faces subset, so triangle numbers
  match) with `highlight_mask.wgsl` (behind `enable primitive_index;`, group 3 = the bitset)
  discarding unmarked faces, so a preview uploads N/32 words per step instead of building and
  uploading an index list (~4.6 ms + 12 MB per step for 1M marked faces). Else
  `HighlightFaces::Indices` as before (`highlights_by_index_list_and_by_bitset_match` checks
  both draw the same, plain and locked). The mask shaders don't take `@builtin(position)`:
  naga's HLSL puts `SV_PrimitiveID` before `SV_Position` in the pixel shader's input, off
  the vertex shader's layout, and D3D12 refused the pipeline (E_INVALIDARG, though both
  stages compile with FXC). `fs_locked_mask` takes the varyings alone (`MaskIn`) and
  rebuilds a `VsOut` with a zero position (shading never reads it);
  `fxc_tests::no_fragment_shader_takes_primitive_index_with_position` keeps it so.
  The Surface/click image is drawn on the GPU where it can be: before a step that
  `FaceStroke::needs_seen`, the app calls `edit::render_face_ids` →
  `SceneRenderer::render_face_ids` (`scene/face_ids.rs`, `face_ids.wgsl`) and hands the result
  over with `FaceStroke::set_seen`; on the web (it waits for the GPU) or if a primitive isn't
  synced or its buffers exceed `max_storage_buffer_binding_size`, the stroke draws
  `render_faces` itself. Vertices are pulled from storage buffers (the cache's index buffers,
  now `INDEX | STORAGE`, and packed positions made on first use, kept while the cache keeps the
  primitive; the cache's interleaved vertex buffers would hit the binding limit at ~1.6M
  vertices), so a face's number (`first` + vertex index / 3) needs no `primitive_index`; hidden
  faces go off screen in the vertex shader. A second draw (point list, one vertex per face)
  puts faces that cover no pixel center (tested exactly when their box is within 4 px, else
  by area < 1 px²) at their centroid, depth-tested after the faces like the CPU's points.
  R32Uint + Depth32Float at viewport size, read back with padded rows. 2M triangles at
  1600 × 1000 (`face_image_timing`, ignored): ~3–5 ms against ~37–51 ms on the CPU;
  coverage matches pixel for pixel, the face differs only where many sub-pixel faces compete
  for a pixel at nearly the same depth (`faces_seen_drawn_on_the_gpu_match_the_cpu`: under
  1 % on a sphere and box; `face_ids_show_the_nearest_face_and_tiny_ones_as_points`).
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
  Meshes too: `SceneFrame::depth_range` → `Frame::range` (`frame.wgsl`), and `ranged` in
  `mesh.wgsl` grays each fragment by its view depth (opaque, blended and locked faces; the
  grays in linear RGB). Per fragment, so a face straddling a limit shows split, though faces
  are hit by their centroid's depth (`meshes_outside_a_depth_range_are_grayed`).
  A click (Box or Lasso: released within `CLICK_SLOP`, 4 points, of the press; Brush still
  dabs) is `SelectionShape::Click { at, behind }`: `select.wgsl`'s `main` lists the splats
  drawn at that pixel (`add_candidate`: depth, opacity there, index; ≤ `MAX_CANDIDATES`
  4096; Range applies, Surface and Whole Gaussian don't, and no surface image is drawn), then
  `choose` (one workgroup, same pass) gives each its log share of the pixel as blended front
  to back (its opacity × what the ones in front let through; equal depths in index order, as
  the sort draws them), ranks them by it (O(n²), fine for a pixel's worth) and marks the one
  ranked `behind % n`. In the rings view every candidate counts as opaque (0.99) out to its
  ring, so the ranking is nearest first. `Clicks` in `selection_tools.rs` counts `behind` up
  while clicks land within 4 points of the last with the same camera. Faces: a click takes
  the face seen there only with `behind` 0; a click on a mesh still also takes the splat
  seen at that pixel, even one hidden behind the mesh (the selection pass doesn't see the
  meshes' depth). Tests: `a_click_selects_the_splat_seen_or_the_one_behind`,
  `clicking_selects_the_splat_seen_then_the_ones_behind`.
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
  keyed stroke begins and the last edit is the selection made with that key (`selecting.amendable`: key,
  doc id, revision), the app undoes it first, so re-running with new settings replaces its undo
  step and starts from the selection it started from (exact previews in every mode).
  `SelectionStep::label` names the undo step. A tool switch drops a stroke that never finished
  (`PendingSelection::finished`). Select by Attributes dialog (`gw_plugin_attributes::AttributePanel`, Edit
  category, `is_dialog`; Edit → Select by Attributes… or Splats): own mode, presets (Sky, Large, Faint, Needles,
  Far away, Shiny; quantiles from the histograms), rules with a histogram each (log bar heights,
  selected share in amber, passing bins brighter, color strip for color attributes; drag = new
  range from the press origin, near an end = that end, past an edge = open, double-click =
  reset), range fields, references (color picker / selection's average; orbit point for
  Distance). Changes select live with the panel's key (previewed while dragging, applied on
  release); "Select again" makes a new key. Select Similar (K, `gw_plugin_similar::SimilarSelect`): a
  click samples the splat centers within `sample_radius` points (any depth, or the depth limit)
  via a `StrokeUse::Tool` stroke; `Sample::seen` composites them front to back from the click's
  view (the Surface limit only looks at the clicked pixel, often a gap); `Similarity` (color
  tolerance, ignore brightness, optional size factor / opacity ± / radius) builds the filter;
  tweaking the options bar amends the selection. `widgets::selection_mode`, no `whole_gaussian` in its `Tool::shared_options`.
- Shader filters, plugins' GPU seam (`gw_core::ShaderFilter`: WGSL `source` defining
  `fn keep(i: u32) -> bool` + ≤ 16 `vec4` `params`; `SelectionShape::Shader`; GPU
  `gw_render::filter` + `filter.wgsl`): the filter's source, then `project.wgsl`, then the prelude
  (helpers `splat_position`/`splat_local_position`/`splat_color`/`splat_opacity`/
  `splat_covariance`/`splat_selected`/`splat_layer(_index)`/`splat_count`/`param`, the bindings
  as `gw_*`, `gw_asked` = selectable and shown), then the entry point's file: `filter_keep.wgsl`
  (`gw_cs_keep` sets the hit bits of the asked splats `keep` keeps) or `filter_value.wgsl` (below).
  Source first so naga's line numbers are the plugin's (WGSL allows any declaration order). One
  explicit bind-group layout for every shader, binding 6 the output (automatic layouts drop unused
  bindings). Compiled once per kind and distinct source (≤ 64 cached, failures too); checked with
  naga before wgpu (`filter::check_kind`: the signature on source + prelude without the entry
  point, so a wrong one says so rather than failing where the entry calls it; then the whole
  shader, validated with `SHADER_FLOAT16_IN_FLOAT32` for `unpack2x16float`), the pipeline made in
  an error scope polled once with a no-op waker (native: answered at once). A failing filter hits
  nothing; `SplatRenderer::take_filter_error` → status bar (first line; all of it in the log).
  Plugins call `ctx.select_by_filter(filter, mode, label)` (a normal one-step selection: undo,
  modes) or `ctx.run_filter(filter)` → `HitsHandle` (`StrokeUse::Handle`: the hits go to the
  handle, nothing else changes). Splats only, like attribute filters. Same hits as the attribute
  filter for the same rule (`filter::tests`). The example's Height Filter dialog selects / counts
  splats above a height.
- Shader values (`gw_core::ShaderValues`: the same, defining `fn value(i: u32) -> f32`): an `f32`
  per splat, NaN for those not asked (`gw_cs_value`; WGSL folds constant NaN expressions, so it's
  `bitcast<f32>(0x7fc00000u)`). `ctx.compute_values(shader)` → `ValuesHandle` with
  `Result<Vec<f32>, String>` (the compile error instead of values). The app keeps one request
  waiting (`Readbacks::values`, `app/readbacks.rs`; a newer one replaces it, the replaced handle gets an error) and one
  out (`Readbacks::values_waiting`), sent in `FrameExtras::values` to `SplatRenderer::values` after
  `prepare`; `gw_render::values::SplatValues` holds the output and readback buffers (4 bytes per
  splat each) only while a request is out, on `GpuSplats::values`. `receive_values` polls each
  frame; if the splats it went to are gone (re-uploaded, or none), the handle gets an error.
  Separate params uniforms for filters and values (both may run in one frame). The example's
  Height Filter panel measures the lowest, median and highest height.
- Axes (Global / Local, `TransformSettings::orientation`, shown for tools whose
  `shared_options` have `orientation` and in the Transform panel): Local = a layer's rotation (layers always
  scale locally), or a selection's axes (`bounds::principal_frame` of
  `Document::selection_stats`: X along the longest extent, Y = scene up made square to X;
  clearly flat selections (mid > 2 × thin spread) get Y = their normal instead). Users can
  turn the axes: Edit toggle or hold D runs the app's `AxesEditor` (`app/axes_editor.rs`; rotate gizmo, Ctrl snaps
  15°) instead of the active tool, emitting `ToolAction::SetLocalAxes` (`None` = Auto).
  The app remembers frames per selection (`frames`, matched by `SelectionStats::same_as`,
  last 64) and carries them through committed transforms (`target.hint`), so they survive
  undo/redo and unrelated edits. The lattice cage is fitted in that frame
  (`Lattice::rotation`, `selection_bounds_in`).
- Level Scene (Transform panel, with a selection; `gw_core::scene_setup`, design in
  `docs/design/scene-setup.md`): `flat_normal` of the selection's covariance (same flatness
  test as the axes: mid > 2 × thin spread; refuses blobs and sticks), `SceneMove::level` = the
  shortest rotation taking it (flipped to agree) to the scene's up (`CameraFocus::up_frame`)
  about the selection's mean, plus, with "Floor at height 0", a slide along up. Applied to
  every layer's `Trs` (removed ones too, so undoing a removal still fits) by
  `SetLayerTransforms`, which stores only old/new `Trs` instead of cloning layers (mesh
  scenes) like `SetLayer`. The move is a `SceneMove` (rotation, uniform scale,
  translation), so it composes exactly on the `Trs`, not via a matrix. Captures are in
  layer space and follow.
- Clicking surface points (`gw_plugin_kit::SurfacePicker`, used by Measure,
  Level and Align): clicks pick world points (`EditorContext::pick`, see app.md), handed back with the
  keys held; Alt + click is the camera's. Hover picks draw a ring where a click lands, one at
  a time (each asked once the last answered: asking per move had picks replaced in the app's
  queue and no answers until the cursor stopped, 1–2 s on the house), re-asked only when the
  cursor or the view moves, and not while a click's pick is out.
- Planes from clicks (`gw_plugin_kit::PlanePicker`, on `gw_plugin_kit::plane`): a `SurfacePicker`
  whose clicks also fit the plane of the surface around them (`fit_surface`), within the
  "Fit area" radius (points on screen, 25 by default, turned into world units at the
  clicked depth along the camera's right; the hover ring shows it). If faces of a shown
  mesh layer lie within 5 % of the radius of the point, those decide: the area-weighted
  normals of the (unhidden) faces within the radius give the plane if they agree to 95 %
  (about 18°), else the nearest face's own normal does (a too-large fit area reaching past
  an edge used to give "not flat": a face's normal is exact, so one is enough). Otherwise the drawn splats within the radius (rayon over all splats: distance
  first, then `is_drawn`), weighted by opacity: `flat_normal` of their covariance, at
  least 12, then up to three refits without the splats farther off than 3 × 1.4826 × the
  median distance (a robust 3σ; a plain 2.5σ cut kept a 15 % clump of floaters, which
  inflate σ). The clicked point moves onto the fitted plane (`SurfacePoint::point`): a pick
  on fuzzy splats lands a little in front of or behind the surface. `plane_of` makes one
  plane from clicks: the first click's fit while there are fewer than three, else
  `Plane::through` them all.
- Level tool (`gw_plugin_level::LevelTool`, no key): one click on the floor fits its plane (above);
  three or more fit `scene_setup::plane_through` the clicked points (least squares; refuses
  lines: middle spread < 5 % of the longest), shows the tilt; Level (or Enter, unless a text
  field has focus) applies
  `SceneMove::level` like Level Scene, then clears the points so undo undoes the levelling
  (while there are points, the tool's undo takes back the last one).
  Its Wall mode (the Floor / Wall box first in the options bar; switching clears the points) aligns the
  heading instead: `wall_facing` gives the wall's point and facing normal, turned toward the
  camera at the clicks (`SurfacePoint::eye`): one click's surface fit, two points' line
  (`up × along`, refused when more than 60° from level), or `Plane::through` three or more;
  a facing within 30° of up is refused ("Not a wall"). `SceneMove::heading` turns about up
  only (signed angle between the horizontal parts, so a 180° turn can't tip the scene) to
  the "Faces" choice: the nearest of `scene_setup::horizontal_axes(up)` (≤ 45°), or one of
  them (a choice no longer square to up, after the up axis changed, falls back to the
  nearest). The viewport draws the wall's heading and the target axis (dashed, in the
  axis's color) from the wall's point, and "Off by"; applied as "Align Heading".
- Align tool (`gw_plugin_align::AlignTool`, Transform group, no key; fit in `gw_core::align`): the
  subject is the transform target (the selection, else the active layer), the reference is
  whatever else is clicked. Clicks alternate: a point on the subject, then the same spot on
  the reference (`Pair`, only the last can lack its reference point). `fit_pairs` (Umeyama):
  both point sets centered and scaled to unit RMS radius, rotation from the SVD of
  H = Σ bᵢ aᵢᵀ worked out from the eigen-decomposition of HᵀH (`decompose_covariance`), with
  u₃ = u₁ × u₂ so it never mirrors (three pairs, always coplanar, are enough); least-squares
  uniform scale (off: "Scale" in More options), translation from the centroids. Refuses
  fewer than three complete pairs or either side along a line (`plane_through`'s 5 % test).
  The result is a `SceneMove`, committed with `commit_transform` (so a layer gets its `Trs`
  changed, a selection is baked, as with the gizmo) and the pairs are cleared, so undo
  undoes the alignment; before that the tool's undo takes back the last point. Viewport:
  numbered orange (subject) / cyan (reference) dots, a dashed line per pair, each pair's
  residual by its reference point and a ring where the fit takes the subject point. Drag a
  dot to move it (it follows the hover pick and lands once the pick after release is in,
  `SurfacePicker::settled`); Ctrl+click or Backspace over a dot removes its pair (Delete is
  the app's delete-selected, consumed before tools run), as do the pair buttons at the end
  of the options bar (hovering one rings its dots). Preview draws the subject moved
  (`preview_transform`) and pauses clicks, which would land on the moved subject. Isolate
  (layer subjects only) hides, through `PreviewLayer`s, the other layers while a subject
  point is being placed or dragged and the subject layer while a reference point is: picks
  only see what's drawn, so overlapping scans can be paired. `ToolAction::PreviewLayer` can
  now be sent for several layers per frame.
- Crop (C, `gw_plugin_crop::CropTool`, data in `gw_core::crop`): a per-layer `Crop` (`Layer::crop`:
  `volumes` + `enabled`). Each `CropVolume` is a Box or Sphere (an ellipsoid when scaled
  unevenly), `volume` = unit volume → layer space as a `Trs`, so it moves with the layer, and
  Keep or `cut`. A splat is kept if it's inside some keeping volume (or there are none) and in
  no cutting one, so several boxes trim what no single box fits (a door and steps cut out of a
  facade), and the Layers panel toggle shows the layer whole again. Cropped splats
  count as hidden everywhere: `Document::is_kept` / `is_drawn` on the CPU (selection and
  counts, export `flatten`, meshing, collision, framing, walk scale guess) and `layer_shows` in
  every shader (draw, pick, select, attributes, sky maps, relighting). Changing it is a
  `SetLayer`; the layer table is rewritten every frame, so no GPU resync. The tool edits one
  volume at a time (`CropTool::active`): the first Add box / sphere keeps
  (`crop::fit_box`: 2nd–98th percentile box of the layer's splats, `even_range`); later ones
  cut, fitted to the selection if there is one, else half the size of the edited volume in
  its middle. Six face dots per volume dragged along their axis in screen space (`resized`:
  the opposite face stays; pressing another volume's dot edits that volume), a translate +
  rotate gizmo for the edited volume (world ↔ layer space through the layer's `Trs`; exact
  for uniformly scaled layers), previews via `PreviewLayer`, one edit on release. Keeping
  volumes are drawn orange, cutting ones red, the others dimmer. Options (icons, so Apply
  crop stays in view in a 900 px window): Add box / sphere, the edited volume (a list once
  there are several), shape, Keep / Cut, On, Apply crop (`ApplyCrop`: the cut splats become
  `DELETED`, the crop is removed; one undo step; Enter too, unless a text field has the
  keyboard); More options: Fit to selection, Remove
  volume, Remove crop. The Layers panel shows a
  crop toggle on cropped layers. Not done: drawing the cut part ghosted while the tool is
  active (it's just hidden), crops on mesh layers.
- Measure (U, `gw_plugin_measure::MeasureTool`), two modes (a combo box in the options bar).
  Distance: two clicked points make a segment, a further plain click starts over,
  Shift+click chains. The bar's end shows the last segment's ΔX/ΔY/ΔZ (world axes); "Axis
  legs" (in ⋯) draws each segment as X, Y, Z legs in the axis colors. From plane: the first
  click fits a plane (`PlanePicker`, above), Shift+click adds points to it (three or more:
  the plane through them), and later clicks are targets, each labeled with its signed
  distance square to the plane and the angle between the plane and the target's own fitted
  surface ("off parallel": two floors 2° apart give a distance that depends on where you
  click). The normal is turned to the scene's up for a floor or ceiling (|n·up| > 0.7), else
  towards where the camera was at the first click, so heights above a floor are positive.
  A plain click while the plane can't be made starts it again; New plane (or Esc) clears.
  Ctrl+Z (`Tool::undo`) takes back the last point or click placed since Set length last
  edited the document (`steps`), then undoes the document as usual: undo keeps the order
  things happened in.
  The hover preview's distance is unfitted. When looking along the normal, a target's
  perpendicular is too short to see and its label goes above the point. Lengths are painted
  labels, in m/cm once `Document::units_per_meter` is known. Set length
  (`scene_setup::set_length`): the chain's total is "Real length" meters, so every layer is
  scaled by real / measured about the points' centroid (`SceneMove::scale_about`) and
  `units_per_meter` becomes 1, one `Batch` (From plane sets the last target's distance,
  scaled about the middle of its perpendicular; the plane and targets move with the scene,
  `SurfacePoint::moved`); "Units only" records measured / real instead and
  moves nothing. `units_per_meter` is saved in `.gwproj` (manifest field) and walk uses it
  over its guess (`Walk::scaled` keys on it, so setting it while walking resizes the player).
  The tool's `options_ui` can't edit (no context), so Set length is done in the next `update`;
  the readout at the bar's end is worked out in `update` too, so it shows a frame late. The
  options bar is one row that scrolls when narrow: readings go last so they can't push
  Set length out of view.
- Soft selection (`gw_core::soft`; Soft toggle and Radius in the Move/Rotate/Scale options
  bar, `TransformSettings::soft`/`soft_radius`, `[` / `]` scale the radius by 1.25): a
  transform of the selection also moves the splats and mesh vertices near it, by weight
  `w = 1 − smoothstep(u)`. `u` is 0 at the selection and 1 at the radius, read trilinearly
  from a `SoftField`: a grid of cells radius/8 wide over the selection's bounds plus the
  radius (at most `MAX_CELLS` 8M cells and `MAX_AXIS` 2048 per axis, WebGPU's 3D texture
  limit; bigger selections get coarser cells), from an exact Euclidean distance transform
  (Felzenszwalb–Huttenlocher, three separable passes) of the cells holding selected splat
  centers and points on selected faces (sampled a cell apart). Interpolation blunts the
  distance at the selection, so `u` is 0 within `CORE` √3 cells: the eight cell centers
  around any point of a selected cell all read 0, and what lies at the selection moves all
  the way with it (without the core, coincident unselected splats moved ~96%). A point
  moves to `p + w (D p − p)` with Jacobian `I + w (A − I) + (D p − p) ⊗ ∇w`; the last term
  tilts splats in the falloff along the slope (shapes through `transform::deform_splats_by`,
  the loop shared with the lattice: `J Σ Jᵀ`, SH by the polar rotation, rounded and cached).
  `transform_command_soft` batches the faces (`move_faces` takes per-vertex soft moves:
  welded copies share a position and so a weight; vertices of hidden/locked faces stay;
  every face touching a soft vertex gets area-weighted normals, tangents follow the
  Jacobian; primitives without selected faces are moved if their bounds meet the field's),
  the rigid move of the selected splats, and `DeformBand` (unselected selectable splats
  with weight > 0, `SoftField::band`; undo restores their old subset). It applies only while
  a tool with `soft_selection` in its `shared_options` is active (the transform tools; not Align), with
  anything selected, so the Transform panel's selection fields are soft too then. The app
  keeps the field (`App::soft_field`, keyed by document id, revision and radius), made on
  the first preview frame of a drag. Preview: `cs_project` reads the field as an R16Float
  3D texture (`splat/soft.rs`, group 3 of `splat.wgsl`; a 1×1×1 stand-in reads as none)
  through `project.wgsl`'s `soft_deform`, the same maths, for splats not selected, hidden
  or locked (`place_splat` takes the state flags for that); the other splat shaders
  (picks, selection, shadow and sky maps) have stub `soft_size`/`soft_level` and don't show
  it. Faces preview on the CPU as before (`preview_transformed_faces(.., soft)`, keyed by
  the field too); with soft on, the splat preview runs with only faces selected as well.
  Tests: `soft::tests`, `soft_moves_bend_the_faces_around_the_selection`,
  `soft_move_carries_the_splats_near_the_selection` (app, GPU).
- Lattice tool (T, `gw_plugin_lattice::LatticeTool`, math in `gw_core::lattice`): a cage (world or Local axes)
  of 2–6 points per axis fitted around the selection; Smooth (Bernstein/Bézier FFD) or Linear
  (trilinear per cell). Splats move through `F` and their covariance by its Jacobian
  (`J Σ Jᵀ`), SH rotated by the Jacobian's polar rotation (cached, rounded to ~0.5°). Points:
  click / Shift / Ctrl, box-pick on empty space, view-plane drag, or a gizmo on the picked
  points. Preview runs in the shaders (`Placement` lattice header + a 256-point uniform array
  read via each shader's `lattice_point`); Enter or switching tools applies a `DeformSplats`
  command (stores the old subset for exact undo), Esc resets (Esc during a drag only puts that drag's points back),
  Ctrl+Z/Y step inside the
  pending edit (`Tool::undo/redo/cancel/take_pending`). Apply costs ~0.7 s per 1M SH-3 splats.
- Paint (P, `gw_plugin_paint::PaintTool`, maths + `PaintSplats` command in `gw_core::paint`): a brush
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
  shared depth limit with `depth_limit` in `Tool::shared_options`.
  Mesh faces get painted too (`gw_core::paint::paint_faces`, `paint/faces.rs`): strokes ask for
  face hits (`StrokeUse::Tool { faces: true }`: the app makes a `FaceStroke` with whole-face
  hits for them, hidden/locked faces never hit) and `Tool::receive_hits` gets them as
  `FaceHits`. A touched face's weight is the falloff at its projected triangle's distance from
  the stroke (`faces::triangle_distance`, 0 where the stroke crosses it), so faces bigger than
  the brush (stand-ins) paint whole; each corner takes the most of its touched faces. Paint is
  vertex colors on a new primitive (same triangles, `carry_flags` of all flags): the first
  paint bakes the material's base color into the vertex colors and gives the primitive a white
  copy of the material (textures still multiply). Colors are display colors through the
  layer's `ColorAdjust` and the node's tint (inverted when writing), as for splats. Masked
  strokes and Paint Selection give `FacePaint::only` (the selected faces): their vertices
  shared with other faces are split off first (`split_off`), so paint stops at the selection's
  edge. Ctrl + click averages splats and face corners by weight. Color only (no opacity), and
  no live preview: faces change when the stroke ends. Test: `paint_brush_paints_mesh_faces`.
