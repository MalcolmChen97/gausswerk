# Splats to mesh and captures

- Splats to mesh (Splats to Mesh panel, `gw_plugin_splats_to_mesh::MeshPanel`; `crates/ops/meshing`, `gw_op_meshing`: `field`,
  `surface`, `color`, `decimate`, `parallel`): the selection or all visible splats (hidden ones
  never count, so hiding/selecting shrinks the bounds) → a lattice (`Cells::Count(n)` along the
  longest side, or `Cells::Size(s)` in scene units so parts meshed one by one match; the panel's
  "Last" button copies the last run's cell; clamped to 8..=16384 cells; bounds = 0.5–99.5 % box grown over dense
  coarse cells attached to it, `bulk_bounds`, so a selected house keeps its chimney), worked
  through in tiles (`TilePlan`, ≤ 320 samples per side with margins; `MeshSettings::tile` forces
  a size). Per tile: opacity field `1 − ∏(1 − αG)` (splats widened ½ cell, rows solved
  analytically, z-slabs in parallel) → fill inside: samples ≥ level are
  solid; a flood fill (through gaps > `close_gaps`, then grown back) seeded where a *coarse*
  whole-lattice pass (`empty_space`, factor ≥ 2, ≤ 16M samples, from the padding = Object or the
  camera eye = Room) found samples deep in empty space; unreached → 1 (Open skips carving) →
  blur → Surface Nets over the core + a margin (2 × relax + 2 cells, faces touching the padding
  dropped) → Taubin (boundary pinned) → optional fit (`fit_to_splats`, off by default: mean shift
  into the middle of the splat layer; users found it shrank things) → crop to the core → colors
  → simplify with seams locked. Vertices carry their lattice cube id (`cube_id`); seam vertices
  are the cropped mesh's boundary and are merged by id (`Stitched`), so tiles join watertight
  (`tiles_stitch_into_one_closed_surface`: identical to untiled). Each tile's colors + simplify
  run while the next tile's field is made (`rayon::join`, one tile in flight). Then: drop pieces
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
  `gw_io::capture`; UI in `gw_plugin_capture::CapturePanel`): a splat layer can hold the COLMAP dataset it
  was trained from (`Layer::capture: Option<CaptureRef>`, an `Arc` compared by identity), in the
  layer's local space. Capture section of Properties (category Setup, `in_properties`: Attach… / Replace… / Detach, Show cameras)
  or File → Attach Capture (COLMAP)… (a `Menu::File` item; desktop only: picks the dataset folder
  or its `sparse/0`): `ctx.run_folder_job` (`ToolAction::RunFolderJob`: the app asks for the
  folder with `GausswerkApp::pick_folder`, which tests replace, then runs the job), ending in an
  undoable `SetLayer`. Projects save the folder (`capture` in the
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
  amber, 1/30 of the camera spread ahead; the panel's `viewport_overlay`, its Show cameras
  saved with `save_settings`). Frame: splats turned after training (LichtFeld's Y-up/Z-up
  conversion turns them a quarter turn about X), recentred or rescaled don't sit where their
  capture does, so a capture has a `frame` (`capture::Similarity`, dataset space → layer space;
  saved as the layer entry's `capture_frame`, applied on reading). `Capture::moved` holds the
  views, points and depth anchors already moved (anchor scale and shift × s, ÷ s for
  disparity), so nothing downstream knows about frames; world-space normal priors decode with
  `dataset_camera_from_world`. `gw_plugin_capture::frame::find_frame` (the Capture plugin): 24 axis turns × (about the
  origin / centers matched / centers and sizes matched), scored on 2000 reliable points by
  the share with a splat center within 4 × 1/200 of the splats' robust radius (k-d tree
  `gw_core::kdtree`, searches bounded by `Nearest::within`), the best 6 refined by ICP
  (`align::fit_pairs`, scale only if the start rescaled) and checked on 20 000 points; a
  refined frame must beat its exact turn by 3 points, so quarter turns stay exact. Attach runs
  it when the capture lines up badly and keeps a frame that lines up well; the panel's
  Frame: Find / X, Y, Z 90° (about the layer origin) / Reset are undoable jobs. House:
  `Model_200000.ply` is a quarter turn about X from the dataset; found exactly in 3.6 s
  (share 44 % → 99 %; was 20 s before searches were bounded); `GAUSSWERK_TEST_SPLATS=<ply>
  GAUSSWERK_TEST_CAPTURE=<dataset> … real_frame` also undoes an extra quarter turn.
  Export aligned… (desktop only, needs a moved layer whose
  transform is a `capture::Similarity`: uniform scale, not mirrored) writes the dataset into
  an empty folder outside it, moved by the capture's frame and then the layer's transform,
  so splats trained from it need no layer
  transform (trainers like LichtFeld depend on the scene's scale): `gw_io::capture::export_moved`
  rewrites `sparse/0` with `colmap::transform_model` (only image poses and point positions
  change, bytes or tokens in place, so keypoints, tracks and ids survive) and hard-links
  `images*`, `mask*` and the prior folders (copies across drives). `depth_anchors.json` is
  left out: anchors scale with the scene, and LichtFeld refits them anyway when its
  fingerprint of the points and cameras changes. The house dataset exports in 1.1 s (3751
  links) and reads back with the same anchoring error; `GAUSSWERK_TEST_EXPORT=<empty dir>
  GAUSSWERK_TEST_CAPTURE=<dataset> … real_export` checks a real one. House dataset
  (1246 PINHOLE views, 2M points, LichtFeld MoGe-2 priors): read in 1.2 s; depth reads as
  depth/z at 1.7 % median error, the file's anchors accepted, normals OpenCV camera space
  (mean cosine 0.89 to the depth's). `GAUSSWERK_TEST_CAPTURE=<dataset> cargo test --release
  -p gw-io -- --ignored --nocapture real_capture` prints what a dataset holds.
  View depth (stage 2; `gw_core::capture::depth`, `gw_io::capture::CaptureViews`, drawn by
  `gw_render::views` for a view job, `ViewOutput::Depth`): each view is drawn
  as a pinhole `RenderCamera` (the lens scaled to the map size; distorted lenses get a pinhole
  holding every ray, ≤ 2× per side, then `ViewDepth::resample` through `Lens::ray`) with the
  normal sort and `fs_depth` (premultiplied (α·z, α): expected camera z in layer units, the
  layer's transform undone in the view matrix), several views a step, each submitted at once,
  read back async. `Rg32Float` if the device has `FLOAT32_BLENDABLE` (the app and the test
  device ask for it), else `Rgba16Float`. `ViewDepth::solid` = surface pixels (α ≥ 0.9, no
  neighbour step > 5 %). Capture → Compare depth (a view job: `CaptureViews` with
  `MapSize::Pixels(256)`, `ViewPick::Spread(48)` (`depth::spread_views`, anchored first),
  drawing only the capture's layer, shown or not (`ViewRequest::layers`); then `gw_io::capture::prior_depth` (prior as
  camera z at the map's pixels) + `depth::compare_map`/`summarize`, `ViewMaps::view(k)` naming
  each map's view): report shown under the capture and in the status bar. Drawn without the Mip
  filter, as all view jobs (before it moved to the panel it followed the viewport's setting). House (LichtFeld's `Model_80146.ply`, 10M): 5.2 ms per
  view, 90 % surface, priors within 5 % for 71 % of pixels, median 2.4 % (errors systematic per
  view: the affine anchor misses MoGe's depth distortion). `GAUSSWERK_TEST_SPLATS=<ply>
  GAUSSWERK_TEST_CAPTURE=<dataset> [GAUSSWERK_TEST_SHOTS=<dir>] cargo test --release -p
  gw-render -- --ignored --nocapture real_view_depth` prints per view and saves splat | prior |
  difference images. gw-render's test `device()` now asks for the adapter's full buffer limits.
  Meshing with the views (stage 3; `gw_op_meshing::views`): Splats to Mesh → "Use the
  capture's views" (shown when a shown splat layer has a capture: the active one, else the
  first) runs a view job (`EditorContext::run_view_job` with `CaptureViews`: the layer's capture,
  `MapSize::Cell(cell)`, `ViewPick::All`, only selected; the app's `app/jobs.rs` `ViewTask`
  draws, `CaptureViews::finish` keeps maps by view index so priors line up) rendering every view at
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
  Mesh → "Fill thin spots from depth priors" (`PriorKinds::depth`). `ViewMap` depth is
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
  Normal priors (stage 5; `ViewMap::add_normals`, `gw_io::capture::prior_normals`,
  `views::sharpen`): Splats to Mesh → "Sharpen with normal priors" (`PriorKinds::normals`,
  `MeshSettings::sharpen`). Normals packed per surface pixel (octahedral, 32 bits; view dropped
  if median |cos| to its depth normals < 0.7); splat rays weigh min(|cos| depth normal, prior
  normal), prior pixels take the prior normal. Sharpening: per vertex (after Taubin, before the
  core crop, boundary pinned) the least-squares meeting point of the planes of the samples
  within 1.5 cells (point from the depth, normal from the prior; same side only; weight = area
  × facing), held at 0.1 × weight, ≤ 1 cell: dual-contouring placement, so edges come back.
  Synthetic cube: error 0.38 → 0.04 cells (95th percentile; 0.06 with ~10° noise). House at
  1024: reference → mesh median 2.38 → 2.05 cm, 1228 views (18 dropped), meshing +9 s.
