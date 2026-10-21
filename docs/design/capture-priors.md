# Meshing with the capture: cameras, depth and normal priors

Splats to Mesh works from the splats alone. Where training left a surface
under-constrained (seen by few photos, at glancing angles, textureless), the
splats there are thin and translucent: the opacity field drops below the level,
the flood fill leaks through, and the mesh gets holes. The capture that trained
the splats knows more than the splats do:

- **Cameras** (COLMAP poses + intrinsics): every pixel of every photo looked
  along a ray that passed through empty space until it hit something.
- **Depth and normal priors** (monocular estimates per photo, here MoGe-2 via
  LichtFeld): one view is enough for them to say "there's a wall here", so they
  fill exactly the spots where multi-view training was weak. Training used them
  only lightly (the house: depth weight 0.05, normal weight 0.01), so they still
  carry geometry the splats don't.
- **Sparse points**: anchor the priors' unknown scale.

It's optional: a splat layer may have a capture attached, and Splats to Mesh
then offers to use it. Nothing changes for splats without one.

What the capture can't do: a spot no photo saw stays unknown. Priors add
geometry per view, not views.

## The data (as LichtFeld writes it)

Inspected on the house dataset (1246 registered images, 1920×1280, ~2M sparse
points) and in LichtFeld-Studio's source (GPL-3: we reimplement the formats and
the maths, never copy code).

- **COLMAP model** `sparse/0/{cameras,images,points3D}.bin` (or `.txt`). Poses
  are world-to-camera, OpenCV axes (x right, y down, z forward). LichtFeld's PLY
  keeps the COLMAP frame (the user's RealityScan meshes line up in Gausswerk).
  1302 images on disk, 1246 registered: everything is keyed by image name.
- **Depth** `depth/<image stem>.png`: 16-bit gray, MoGe's depth min–max
  normalized *per image* to `0.02 + 0.98·(d − min)/(max − min)`, 0 = invalid
  (MoGe's mask; removes the sky). `d` is camera z for PINHOLE cameras and the
  distance along the ray for any other lens (`depth_loss.cu`: `PINHOLE ? z :
  |p|`), on the image's own (distorted) pixel grid.
- **Anchors** `depth/depth_anchors.json`: per image a robust fit (RANSAC +
  trimmed refit) of the prior to the sparse points it sees; `model` 1:
  `d = scale·(png/65535) + shift`, model 0: the same in disparity. The house's
  fits are depth-space with correlation ~0.99 (MoGe is metric up to scale and
  the normalization is affine, so this undoes it exactly).
- **Normals** `normals/<image stem>.png`: 16-bit RGB, `n·0.5 + 0.5` linear,
  camera space. LichtFeld doesn't trust the convention and resolves it from the
  data (`resolve_normal_prior_convention`: sRGB vs linear by unit-norm error,
  frame by "a visible surface faces its camera" over the 24 axis flips). We do
  the same, so other tools' normals (OpenGL axes, world space, sRGB) work too.

Other tools' priors (Depth Anything disparity, metric depth in mm, EXR) differ
in encoding but fit the same model: per image an affine map to depth or
disparity. So the anchors file is a shortcut, not a requirement: we fit our
own when it's missing, and check it when it's there.

## Cameras: pinhole and OPENCV from the start

Everything downstream works on **rays**: a pixel becomes a unit ray in camera
space and a distance along it. So a camera model is just two functions in
`gw_core::capture::Lens`:

- `project(p_cam) -> pixel`: forward distortion (closed form).
- `ray(pixel) -> unit ray`: inverse distortion by Newton iteration on the
  normalized coordinates (5–10 steps, converges for any lens that isn't
  folding over; checked by projecting back).

Models: SIMPLE_PINHOLE, PINHOLE, SIMPLE_RADIAL, RADIAL, OPENCV (k1 k2 p1 p2).
FULL_OPENCV and the fisheyes are later: same two functions, but a fisheye's
field of view can exceed what one pinhole render covers (see *Rendering view
depth*).

Prior depth becomes a ray distance: `z / ray.z` for PINHOLE, as stored
otherwise. We don't depend on the rule, though: the anchor fit (ours or
LichtFeld's, re-checked) tries both readings against the sparse points and
keeps the better correlation.

## Pipeline

```
per view:  render splat depth + alpha ─┐
           prior depth (aligned) ──────┼─► depth samples (ray, distance, weight, kind)
           prior normals (weights) ────┘
lattice:   coarse free-space carving (rays)   → empty-space seeds, replacing `empty_space`
tiles:     TSDF from the samples near the tile → field
           blended with the opacity field where views saw nothing
           → fill_inside → blur → Surface Nets → Taubin → [normal refinement] → colors → simplify
```

### Rendering view depth

For each capture view, `SplatRenderer` draws the splats from that camera into a
small target: expected depth and alpha (`(α·depth, α)` composited like colour,
depth = sum / α). Resolution follows the lattice, not the photo: about one
sample per cell at the view's median depth (house at 1024 cells: ~4 cm cells,
a pixel at 10 m is ~0.5 cm, so 1/8 resolution, 240×160). Distorted lenses
render a pinhole view wide enough to hold the lens's rays, then resample per
pixel through `Lens::ray`. ~5 ms per view for the house (sort-bound) → ~6 s
for 1246 views. Hidden, deleted and unselected (when meshing a selection)
splats aren't drawn, as now.

Expected depth mixes foreground and background at edges, so samples with
α < 0.9 or a large depth gradient (relative to depth) get no splat weight.
A median depth (where transmittance crosses ½, as in 2DGS/GOF) would be sharper;
it needs a per-pixel walk, later if edges are visibly soft.

### Depth samples

Per view pixel, one of:

- **splat**: rendered depth where α ≥ 0.9 (weight 1);
- **prior**: aligned prior depth where α is low (weight `prior_weight`,
  default ~0.3), only if it passes the gates below;
- nothing.

Both are weighted by `|n·ray|` from the prior normal (grazing views place
surfaces badly) and by `1/d²`-ish footprint. Samples are binned by tile.
Memory: 1246 views × 240×160 ≈ 48M samples × 12 bytes ≈ 0.6 GB for the house;
estimate before running (see the guard-heavy-experiments rule) and lower the
resolution if needed.

**Per-view alignment check.** Where the view has splat samples, the aligned
prior must agree with them (median relative error < a few %). Views that don't
are refit to the splat depth (affine, robust), and dropped if that fails too.
This also catches a wrong anchors file.

**Gates against edits.** The priors still contain whatever the user deleted:
floaters, background, a neighbour's car. A prior sample counts only if it lies
inside the meshing bounds and within a few cells of splat mass (the coarse
opacity field, dilated). Priors fill holes; they don't create geometry away from
the splats. Prior pixels at depth discontinuities (MoGe smooths edges into
"flying pixels" between foreground and background) are dropped by the same
relative-gradient test, and so are grazing ones (`|n·ray|` < 0.15).

### Free space

Each sample's ray, from the camera to `distance − truncation`, passes through
empty space. Walked (3D DDA) on the coarse carving lattice, those votes mark
**observed-empty** samples; samples with enough votes become the flood fill's
seeds, replacing `empty_space`'s guess from the padding or the eye
(`EmptySpace::Outside` / `Around`). Floaters inside observed-empty space are
carved too: an opaque sample there is set empty if several views saw through it
(a vote ratio, so one view's grazing ray doesn't erase a surface). Rays stop at
the meshing bounds, so deleted surroundings carve nothing they shouldn't.

### TSDF field

Per tile, every sample whose truncation band (± `truncation`, default 3 cells)
touches the tile updates the voxels along its ray within the band: signed
distance `distance − t` clamped to ±truncation, weighted running mean (scatter
fusion, as Voxblox does; cheaper than projecting every voxel into every view).
For Surface Nets it's turned into the opacity convention, `0.5 − sdf / (2 ·
truncation)` clamped to 0..1, so `level` 0.5 is the zero crossing and the rest
of the pipeline doesn't change.

Where a voxel's TSDF weight is low (no view saw it), the opacity field takes
over, blended by weight. Tiles stay independent: the samples are binned with
the band as margin, so a seam's voxels see the same samples from both sides.

The TSDF places the surface from the views' depth, not at the outermost splats +
~1 cell, so `fit_to_splats` shouldn't be needed with it.

Known TSDF weakness: thin structures seen from both sides (fences, leaves, a
railing) get the front and back bands cancelling. Small truncation and the
opacity-field fallback limit that; measure on the house's railings.

### Normal refinement

After Taubin, each vertex gets a prior normal: projected into the views that
see it (vertex depth within a band of that view's rendered depth, the 240×160
maps are kept, ~190 MB for the house), normals turned to world space, averaged
with `|n·ray|` weights. Then a few steps move vertices so face normals follow
those normals (Nehab et al. 2005, "Efficiently combining positions and normals
for precise 3D geometry"), with boundary/seam vertices pinned like Taubin's.
That sharpens the edges and bevels that smoothing rounds off. Optional, judged
on its own.

### Later: texturing from the photos

The photos themselves can texture the mesh: per face the best view
(angle, resolution, visibility against the view depth), seam levelling
(Waechter et al. 2014, "Let there be color!"), exposure equalized across
photos. Pairs with the planned splat-baked textures; its own design doc.

## Data model and UI

- `gw-io::colmap`: readers for `cameras/images/points3D` in `.bin` and `.txt`.
  `gw-io::priors`: depth/normal PNG decode (16 and 8 bit, via `image`), the
  anchors JSON, folder discovery (`depth/`, `depths/`, `normals/`; stems
  matched to image names).
- `gw_core::capture::Capture`: views (name, `Lens`, world-to-camera pose, size,
  prior paths, anchor), sparse points. No pixels in memory: maps are read by
  the meshing job, view by view.
- Attached to a splat layer (`Layer::capture: Option<Arc<Capture>>`), in the
  frame the layer's splats were trained in, so the layer's transform applies to
  it like to its splats. Projects store the dataset path, not the data
  (natively; the web would need a folder pick of thousands of files: later).
- File → Attach capture… (pick the dataset folder, choose the layer). Status:
  views, views with priors, anchored views, detected normal convention, and an
  **alignment check** (median reprojection of sparse points into a few views
  against the layer's rendered depth), shown as a warning if off.
- Viewport: camera frustums of the active layer's capture (View toggle);
  double-click a frustum to look through it.
- Splats to Mesh panel, *Capture* section (only with a capture): Use views (TSDF
  + free space), Use depth priors, prior weight, Normal refinement.

## Stages

1. **Capture data.** COLMAP + prior readers, `Lens` (project / ray, round-trip
   tests per model incl. OPENCV), anchor fit (depth/disparity × z/ray), normal
   convention detection, attach to a layer, frustums, alignment check. Test on
   the house: our anchor fit agrees with LichtFeld's sidecar.
   *Done.* On the house (1246 PINHOLE views, 2M points) it reads in 1.2 s:
   depth/z at 1.7 % median error (the anchors file agrees and is used),
   normals linear OpenCV camera space (mean cosine 0.89 to the depth's
   normals). A synthetic OPENCV dataset whose priors hold ray distances reads
   as depth/ray. Not done yet: looking through a camera (the orbit camera has
   no roll) and picking frustums; frustums are drawn over everything.
2. **View depth.** Depth + alpha render from a capture view (pinhole, then
   resampled for distorted lenses), readback; compare against prior depth.
   *Done.* `gw_core::capture::depth` (render cameras, resampling, `solid`
   pixels: α ≥ 0.9 and no step over 5 % to a neighbour, comparison),
   `gw_render::view_depth` (`fs_depth` into `Rg32Float` with
   `FLOAT32_BLENDABLE`, else `Rgba16Float`; within 0.13 % / 0.22 % of the
   true depth on a tilted wall), `gw_io::capture::prior_depth`, Scene tab →
   Capture → Compare depth. House (LichtFeld's 10M-splat `Model_80146.ply`,
   98 % aligned), 48 views at 256 px: 5.2 ms per view (so ~6.5 s for all
   1246); the splats show surface in 90 % of the pixels; where the priors
   have depth, 71 % of their pixels agree within 5 %, median error 2.4 %.
   The disagreement is mostly systematic per view (the prior nearer than the
   splats close up, further away in the distance): the per-image affine
   anchor fitted to sparse points doesn't capture MoGe's depth distortion,
   so stage 4's per-view refit to the splat depth matters. Views of foliage
   (a hedge close up) agree worst (median 13.7 %). Splats trained from
   another dataset are obvious: `house.ply` shows walls where the photo has
   lawn.
3. **Views → field.** Free-space seeds and the TSDF from splat depth only (no
   priors yet), as a field option. Compare to the opacity field on the house.
   *Done.* `gw_core::meshing::views`; Splats to Mesh → "Use the capture's
   views" (`ToolAction::RunViewJob`: the app renders the views' maps a few
   per frame, then runs the meshing job with them as `ViewMaps`: per view,
   the solid pixels' depth only, NaN elsewhere). Maps get 2 pixels per cell
   at each view's typical depth (≤ 128M pixels in all). What changed from
   the plan:
   - Free space: 4096 rays per view, walked exactly (Amanatides–Woo) on the
     coarse lattice to `max(truncation, 1.5 coarse cells)` before their
     surface; samples crossed twice seed the flood fill (with the padding or
     camera seed, so Room/Object still apply); opaque coarse samples crossed
     ≥ 3 times and > 4 × the hits in their 3³ neighbourhood are floaters and
     go (unless the TSDF saw a surface right there).
   - TSDF: rays weighted by |cos| to the surface normal (from the map's
     neighbouring pixels), grazing ones (< 0.2) dropped: along a grazing ray,
     samples beside the surface counted as behind it and kept the opacity
     field's puffed surface. Scatter at ½-cell steps, threads over bands of
     z planes; then sums and weights averaged over 3 × 3 × 3, since rays
     sample thin lines: samples they missed kept the opacity field, stayed
     solid, and walled in the thin empty layer the TSDF opened, which the
     inside fill then filled again. Blended into the opacity field by weight
     (full at 4) with the zero crossing at the surface `level`.
   - Alignment now counts only sparse points in the region the splats cover
     (on a 4× coarser grid), so a layer cropped to part of the capture
     isn't flagged; with hardly any points there (< 5 %), all count.
   - Views are drawn without the Mip filter, whatever the viewport uses:
     the field widens splats by ½ cell without dimming them, so the views
     must see them the same way. With the filter, railing bars thinner than
     a map pixel (~2.4 cm at the porch, 1024 cells) were dimmed to their
     coverage, the views saw through them, and floater carving plus the TSDF
     removed both porch railings (each alone took part of them).
   - Grazing views and thin bars (found after stage 4: at 600 cells the
     views left holes in the lawn, 217 m² missing against the opacity mesh,
     and moved parts of the back porch's railing). Synthetic cases
     reproduce both in a fraction of a second (`meshing::tests`: a lawn seen
     from 0.4 above its edge, a railing of 2-cell bars seen from all round)
     and guard the fixes:
     - Distances were taken along the ray. On a ray meeting the lawn at a
       slant, a step rounded onto a lawn sample counted as cells in front of
       it, so the lawn was carved (11 % of the synthetic one with exact
       depth). Each sample now gets its own distance to the surface's plane,
       so rays carry the normal; the free-space rays stop the truncation
       short of the surface square to it too (else rays skimming the lawn
       made its coarse samples floaters).
     - The 3³ average gave samples their neighbours' distances unchanged, a
       cell off: next to the cameras, where rays' front stretch passed over
       lawn no ray reached, the lawn's samples got "in front" and went. Rays
       now write a tube 3 samples wide (one lattice plane at a time along
       their main axis, 3 × 3 per plane, each with its own distance), which
       evens out the weight as the average did.
     - Normals from 1-pixel neighbours tilted wildly on noisy (grassy) depth
       near the cameras, where pixels are far smaller than a cell: they're
       now taken across about a cell (2–8 pixels each way).
     - Blending: the opacity ramps over ±1 cell around the zero crossing
       (not the whole truncation, which thinned a one-sided sheet until the
       blur took it), and behind the surface the TSDF only raises opacity:
       the views say it's solid there, not how much.
     - Rays reach 1 cell (square to the surface) behind it, no more: with the
       3-cell truncation behind as well, a front view's "solid" reached past
       the back of thin bars and outvoted the back views, so bars grew
       (radius 0.10 → 0.12 at a true 0.06 and 1-cell cells) and moved by up
       to a cell; now they come out at 0.07 and stay within ⅓ cell. Without
       views they're 0.10: the views now thin bars to their real size.
     The synthetic sphere comes out rounder too (radius spread 0.005, was
     < 0.02). Cost: the tube is ~2× the old scatter; the lawn at 256 cells
     meshes with views in 370 ms against 290 ms without (325 ms before).
     The house results below are from before these fixes; the user checked
     the house at 600 cells after them: no holes in the lawn.
   Results (house layer of the user's project, 9.9M splats cropped to the
   garden, against their RealityScan mesh of the same photos, turned to the
   capture's axes; distances from points on one mesh to the other's
   vertices): at 512 cells (9.5 cm), reference → mesh median 12.0 → 3.6 cm,
   beyond 10 cm 70 → 18 %; at 1024 cells (4.8 cm), 5.0 → 2.0 cm and 11 → 6 %.
   Mesh → reference (where the reference has something within 0.5 m)
   barely changes (8.8 → 8.4 cm at 1024): it's dominated by what the
   reference lacks or smooths (vegetation). Shapes are visibly crisper
   (bushes, branches, a thin pole). Cost at 1024: views rendered in 7.6 s
   (1246 views, 159 px median side, 107M pixels, 76M surface), meshing
   43.9 s instead of 31.4 s; ~6.4 GB peak for the whole test.
   (`real_mesh_with_views`, ignored, in `gw-render`.)
4. **Depth priors** filling low-alpha pixels, with alignment check and gates.
   *Done.* Splats to Mesh → "Fill thin spots from depth priors" (under the
   views option, shown when the capture has anchored priors;
   `ViewDepthRequest::priors`): after rendering, the app reads each view's
   prior at its map's pixels (`gw_io::capture::add_priors`, threads) and
   `ViewMap::add_prior` (`gw_core::capture::prior`) refits it to the map's
   solid depth: the anchor fit's robust affine (prior scaled to ~1), then a
   smooth correction, the median ratio left in each of ~8 × 5 image regions
   (regions with < 8 samples take their neighbours'; ±15 % at most),
   bilinear. Refit priors further than 5 % (median) from the splats are
   dropped. What changed from the plan:
   - Prior pixels are only the *faint* ones (rendered α < 0.9). Map pixels
     the splats cover but at an edge (a depth step) now hold +∞ instead of
     NaN: through the gaps of a railing or a gate's lattice MoGe blurs the
     slats and what's behind into a surface between them, and several
     views agreed on it (a fin out of the gate, a bulge by the porch
     railing). Prior pixels at their own edges (a neighbour > 5 % off, or
     missing) and grazing ones are dropped, as planned.
   - Gate: within one coarse sample of coarse opacity ≥ 0.05, inside the
     lattice (`MassGate`).
   - Free space: subsampled prior rays carve up to `max(truncation, 3 ×
     view error × distance)` before their surface, but only seed empty
     space. Floaters stay the splat views' call: counting prior hits as
     surface around floaters cut the house's carved floaters from 1499 to
     545.
   - Coarse samples below the level where priors of ≥ 2 views show a
     surface (with more prior hits than splat rays through them) are set
     solid before the flood fill, else empty space leaks through a thin
     patch into a closed object and leaves a shell.
   - TSDF: prior rays (weight |cos| from the prior's own neighbours) go
     into separate sums, merged where the splat views' weight is below
     full: the distance mixes them with the prior at 0.3, but the prior's
     weight counts in full towards replacing the opacity field. Weighing
     the prior down there too meant a spot only priors saw never reached
     the surface level.
   Test (`priors_fill_where_the_splats_are_thin_but_not_where_they_were_deleted`):
   a sphere with a cap of faint splats leaks into a shell (volume < ½); with
   priors it's whole (volume within 5 %, radius within 1 %); with the cap's
   splats deleted the priors leave the hole open. House layer, 1024 cells:
   priors refit to 0.87 % median error (2.0 % at the 90th percentile; the
   anchors alone were 2.4 %), 5.5M prior pixels from 568 views (3 dropped),
   1.1 s; meshing 45 s as before. The mesh gains 7 % surface (175k
   triangles), none of it more than 15 cm from the views-only mesh's in the
   other direction (`real_mesh_diff`): mostly tree crowns that were loose
   leaf blobs. Against the RealityScan reference nothing changes
   (reference → mesh median 2.0 cm), as it has no vegetation. Known: where
   a layer is cropped through an object (a transformer box at the garden's
   edge), priors add a slab about a coarse sample past the cut.
5. **Normal priors**: sample weights, then vertex refinement.
   *Done.*
   Splats to Mesh → "Sharpen with normal priors" (`ViewDepthRequest::normals`,
   `MeshSettings::sharpen`). `gw_io::capture::prior_normals` decodes a
   view's normals (the detected convention) at its map's pixels;
   `ViewMap::add_normals` keeps them, packed octahedrally in 32 bits, at
   pixels with a surface (the splats' or the depth prior's), and drops the
   view if their median |cos| to the normals of the splats' depth is
   under 0.7. What changed from the plan:
   - Weights: a splat ray's weight is the smaller of its |cos| to the
     depth's normal and to the prior's (rays the prior sees grazing go);
     its distances and reach behind stay on the depth's normal. Prior
     pixels take the normal prior's normal and facing instead of the
     differences of the (blurry) prior depth.
   - Refinement isn't a normal-only fit (Nehab, Sun et al.): a target
     normal per vertex can't sharpen a rounded edge, as pixels of both
     faces average to the bevel's normal. Instead each pixel is a point
     *and* a normal (Hermite data), and each vertex moves to the
     least-squares meeting point of the planes `n · (v − p) = 0` of the
     samples within 1.5 cells of it (as dual contouring places vertices),
     held where it was at 0.1 × their weight and moved ≤ 1 cell. Samples
     facing away from the vertex's normal (a thin wall's back) don't
     count; each view counts by surface area × facing, however fine its
     pixels. Per tile after Taubin, before the crop to the core;
     boundary vertices stay put. Samples are sorted by lattice cube
     (counting sort), so a vertex reads its 3³ cubes.
   Synthetic (`meshing::tests`, 64 cells, 24 views): a cube's vertices are
   0.21 / 0.38 / 0.57 cells from its true surface (mean / 95th percentile
   / max) after blur + Taubin; with exact normal priors 0.02 / 0.04 / 0.08,
   with ~10° of noise 0.03 / 0.06 / 0.13. A sphere stays round (radius
   1.0062 ± 0.0069 → 1.0010 ± 0.0026: vertices settle on the views'
   surface).
   House layer at 1024 cells (4.8 cm), against the RealityScan mesh of the
   same photos (`real_mesh_with_views`): 1228 views' normals used, 18
   dropped (2.1 s to read). Reference → mesh median 2.38 → 2.05 cm, mean
   3.59 → 3.26, 95th percentile 10.2 → 9.6, beyond 10 cm 5.2 → 4.6 %
   (views + depth priors → + normal priors); mesh → reference 7.87 →
   7.57 cm (vegetation the reference lacks dominates it). Meshing 49.5 →
   58.5 s, 3 % more triangles after simplifying, 6.0 GB peak for the whole
   test. Smaller than the cube's gain, probably as MoGe's normals blur
   edges (not measured).
6. **Photo texturing** (separate doc).

Stages 1–3 help every COLMAP-trained scene, priors or not.

## Testing

- Synthetic: splats on known surfaces (a box room, a slab with a window), views
  around them, priors made from the true depth with a random affine per view
  and MoGe-like edge smoothing; then thin out a patch of splats. The mesh must
  close the patch and stay within a cell of the true surface; with the patch's
  splats *deleted* (not just thinned) and priors off the gate keeps the hole
  open, so priors don't resurrect deleted content.
- OPENCV: the same scene with distorted views, rendered and resampled; the
  field must match the pinhole run.
- Real (ignored tests, `GAUSSWERK_TEST_SPLATS` + `GAUSSWERK_TEST_CAPTURE`): the
  house, compared against the user's RealityScan/Metashape mesh of the same
  photos, which already lines up: distance from mesh to reference (mean, 95th
  percentile) and the area of holes, opacity field vs views vs views + priors.
  Timing per stage; memory estimated before running.

## Open questions

- Is expected depth good enough at edges, or do we need median depth?
- The prior weight against splat depth: one number, or from the anchor fit's
  correlation per view?
- Does free-space carving remove things the user wants kept, such as thin
  translucent glass, net curtains? Possibly a per-layer opt-out.
- Fisheye lenses: render several pinhole faces (as LichtFeld estimates them)
  or a cube.
