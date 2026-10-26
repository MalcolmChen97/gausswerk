# Roadmap

Open work, roughly by area. Move items out as they land.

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
Scene setup (`docs/design/scene-setup.md`): Level Scene, the pick API, Measure + Set length, the
Level tool, crop volumes and the Align tool (point pairs) done (the user tries them on real
captures); Align could later refine with ICP after the pairs, or isolate a selection subject;
later: the cut part drawn
ghosted while cropping, Align heading (two points along a wall), measurements saved in projects.
Walk: a better scale guess (5.8× too big on a metric 15M-splat scan) or a
two-point "set scale" measurement; making the source off the UI thread too (~0.3 s for 15M;
selections bump the revision, so a selection made while walking costs one); faster tiles
(cluster removal is ~25 % of a tile); smoother voxel-staircase walls.
Plugin API (`docs/plugins.md`): the seams in place are tools, panels (with viewport
overlays), menu items, splat formats, WGSL per-splat filters, settings between sessions and
plugin data in documents. Still missing: plugin render passes and GPU work returning more than a
bit per splat (per-splat values, e.g. for a custom histogram or a recolor), mesh/project formats,
inactive tools drawing overlays, and run-time loading (a WASM component host, desktop first). Copy
/ cut / paste and the view keys are still app code.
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
yet). Fill: multithreaded (~1.1 s per 1M selected splats), a coverage preview overlay. glTF `KHR_gaussian_splatting` import/export; PlayCanvas compressed PLY (`chunk` element,
refused in `ply.rs`); SOG: unbundled `meta.json` folders, smaller files (a better
lossless WebP encoder; ours is ~15% bigger than splat-transform's), SH palette quality vs
splat-transform's full k-means (unmeasured). DX12 pipeline creation is slow with FXC (~5 s); switch to DXC.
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
casting shadows, persisting the HDRI path. Mesh editing (so simple stand-ins, like Outer
Shell blockers, need no other app): mesh primitives (Primitives → Make Mesh), hide/lock
for faces, transforms of selected faces and painting faces done (the user tries them on
stand-ins); open: face flags (hidden, locked) saved in projects; a cheaper drag preview for
faces of big meshes (index subsets moved by the draw matrix); a live preview while painting
faces; the bake leaving hidden faces out; more mesh tools (extrude, merge vertices). Mesh-to-splat (see `docs/design/mesh-to-splat.md`):
try it on real models (DamagedHelmet, an architectural glb) and time it; more than one GPU
batch in flight if the frame-paced bake is slow; spacing from the scene's splat size; two-sided
shading for double-sided thin geometry (now mirrored); scene splats in the sun's (and sky)
maps; environment captured from the splat scene; bounce light (depth-peeled sky maps for
"outdoors with cover", or a BVH for interiors); sky map clusters for big scenes (a 30 m
garden gets ~3 cm texels). Splats to mesh: using the capture (COLMAP cameras, LichtFeld
MoGe-2 depth/normal priors, pinhole + OPENCV) for free-space carving, a TSDF field and normal
refinement, design + stages in `docs/design/capture-priors.md` (stages 1–4, the capture data, view depth renders, the views in the field and depth priors, done; stage 5, normal priors, done (house: reference → mesh median 2.38 → 2.05 cm); the user judges the edges by eye on the user's captures (MoGe normals blur edges?) and maybe depth-derived normals for captures without priors; the user checks priors on their own captures; priors past a crop cut; whole tiles missing at 4096 cells (cause found, not fixed: `fill_inside` seeds only from coarse *deep* samples; the coarse factor is ~11 there, so deep air starts ~33 cells above a surface while a tile reaches only ~25 cells past its core, so a tile with the lawn near its top gets no seed, fills solid and has no surface; fix by seeding from the tile border where the coarse flood found empty space, a finer coarse grid, or a bigger margin; Open mode skips the fill, so it's unaffected); harsh color transitions in some meshes to look into (simplifier color weight? surfaces between differently colored splat layers?)); textures baked from the splats instead of vertex colors, a sparse field (only bricks near splats) so empty tiles cost nothing, the flood fill and Surface Nets multithreaded, optimal (solved) vertex placement when simplifying, a preview of the grid bounds.
