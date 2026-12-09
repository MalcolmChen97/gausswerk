# Roadmap

Open work, roughly by area. Move items out as they land.

## Interface

What's left of moving the interface to `docs/ux-grammar.md`:

- The up axis on the Scene: it's the camera's today (in the View menu), which plugins can't set
  yet, so a seam in the API comes first (or a section the app draws).
- Walk mode in the View menu, and the cards' opacity in Preferences.
- A filter field over an object's sections once one has about ten, and sections that need a
  selection (`AppliesTo` has no way to say so).
- Create's commands named by what they make first ("Mesh from Splats", "Splats from Mesh"), and
  Bake Lighting as a Color command of its own (it's in the Scene's Relight section).
- Sandboxed panels as commands (dialogs) with a role of their own: they're pages today, so
  only a sandboxed tool picks its role (`roles`).
- Move, Rotate and Scale as one tool with a combined gizmo (`transform-gizmo-egui` takes several
  modes at once), which would save two buttons on the tools rail.
- Feedback as the grammar has it: a Warning kind of notice (`Notice` has Done, Info and Error),
  and Details under warnings and errors for what the headline leaves out (an error's code, the
  file's path).
- The outliner: a lock toggle on rows beside the eye, and while a layer is dragged, the rows it
  can't be dropped on dimmed (the target is highlighted already).
- The active object outlined in the viewport with its name when it has no handles: only a mesh
  node is today, not a layer.
- Several active objects at once (the grammar's sections showing "–" for values that differ):
  see Selection, several active layers.
- Ask a few people who have never used Gausswerk to go through the first-run flow
  (`docs/ux-grammar.md`, "Testing the grammar").

## Lighting

### Environment capture

- A movable probe point.
- Re-capture automatically after edits.
- Captures that blend several probes, for big meshes.

### Contact shadows

- Map clusters for far-apart meshes.
- A high-quality stills mode.

### Relighting

- Detect sunny captures. Luminance vs normal needs the normal's sign: try orienting by the
  scene up, or outward from local centroids.
- Relit splats in "Capture from splats".
- Bake Lighting: which side of a splat faces out where sky occlusion can't tell (a
  free-standing wall, a fence) costs a few percent where the sides are lit differently,
  and with SH 0 the two sides' average: the capture's cameras (`Layer::capture`) saw
  the outer side. Hidden layers aren't baked (their splats aren't in the maps).
- One Bake Scene that bakes the relit splats, then the meshes (Mesh to Splats), in one
  undo step: mesh layers baked first stop shading the captured splats around them
  (their splat layers count as captured).
- Cache the light bake's pipeline (`LightBakeJob` builds it for every bake).

## Layers

- Groups and multi-select (deferred).

## Scene setup

- Align: refine with ICP after the point pairs, or isolate a selection subject.
- Draw the cut part ghosted while cropping.
- Snap Measure to mesh vertices.
- Kept measurements: Set length from one (its section), fitting a kept plane again where its
  point is dragged (it keeps its normal), adding and removing a chain's points, and
  sandboxed plugins keeping them (`sandboxed-plugin-gaps.md`).
- Crops on mesh layers.
- Reference planes kept in the document (named, shown, saved in `.gwproj`, in world or
  layer space), made with `PlanePicker` and shared by tools: a plane crop (a half-space),
  select by side, a section view, mirroring, aligning scans by matching planes, snapping,
  Measure from a saved plane. Worth designing once a second of those is wanted; until
  then a plane lives in the tool that made it.

## Walk

- A better scale guess (it's often far off on metric scans). By hand, Measure → Set
  length (units only) sets it.
- Build the walk source off the UI thread too, on a
  `Document::snapshot`, with `CollisionSource::new` taking a `&Snapshot`.
  Selections bump the revision, so a selection made while walking costs one rebuild.
- Faster tiles (cluster removal is a big part of a tile).
- Smoother voxel-staircase walls.

## Plugin API

Docs: `docs/plugins.md`.

- Sandboxed plugins, what's left:
  - Finding plugins: from a URL (`?plugin=https://…`), a `plugins.json` next to the web
    app, repositories (a catalog, after Blender's extensions: an index URL listing id,
    version, contract version, download URL, SHA-256, size and rights; a default one and
    others users add). Open: whether an id belongs to (repository, id), and who keeps the
    default repository. Installing from a file works everywhere.
  - Web: menus, panels and tools run on the page, where a call can't be stopped (only
    marked, so a plugin that hung the page is switched off at the next start); the
    single-threaded build runs formats and jobs there too. The threaded build's worker
    apart has its own open points: its calls aren't marked, data is copied
    twice each way, and each plugin worker costs memory of its own.
  - Web plugins are checked in Chromium and Firefox (the threaded build), not yet Safari.
  - The engine adds to every visitor's bundle: a second bundle fetched with the first
    plugin would spare that, at the price of a JS bridge and a more involved trunk build.
  - Drop `engine.rs`'s `without_jspi` for an option in wcmp's backend, once it has one.
  - Plugins in JavaScript or TypeScript (jco): StarlingMonkey builds work (with
    `--disable all`, using the host's `log`, as `console` makes jco import an
    interface of its own) but carry a JavaScript engine of over 10 MB, slow to load
    on the web and far slower than Go at per-splat loops; QuickJS builds are small but
    can't give a lent handle back (their `drop` refuses a borrowed one), so every call
    that's lent the document traps. Look again as componentize-qjs matures, and add an
    example then.
  - Drop the wcmp fork once upstream finds a component's exports under a compatible
    version (dialog-db/wasm-component-model-polyfill#10; the fork's
    `fix/export-version-lookup` does it meanwhile): wcmp 0.1.3
    finds them by their exact versioned name, so on the web a plugin built for WIT 0.2.0
    doesn't load in a 0.2.1 host.
- Sandboxed tools' keys say nothing of what they do (`tool-info.keys` is names only), so
  they show in the Controls window but not the instruction line: descriptions would need a
  `tool-info2` (`docs/design/sandboxed-plugin-gaps.md`, "What to add").
- Events don't say what an edit changed (splats, states, layers, meshes): the app takes
  the document's dirty marks for the GPU, so it would keep a copy for plugins.
- Sandboxed plugins have no views job (`run_view_job`). A job
  asks the GPU through the plugin's own instance: its end, heard in `answered`, which
  can ask for hits and values.
- A step kept open across calls (`sandboxed-plugin-gaps.md`, `open-preview`): edits
  that can be replaced until committed, previewed by kind, in place of `PreviewTransform`, `PreviewLattice` and `PreviewLayer`,
  natively too.
- Edits merged into one undo step and one apply: a brush stroke's dabs, a row of changes
  to one layer property.
- Stable layer ids, if naming layers by index proves awkward for plugins. Splats are
  named by index either way, which `History::apply`'s check of an edit's base keeps sound
  across undos that shorten the document.
- See-through geometry is drawn over all splats (there's no splat depth to test it against).
- An edit made while a sandboxed call or job holds its snapshot copies the whole cloud for
  one changed splat: an `Arc` per block of splats would copy only the blocks it changes.
- The lattice preview (`ctx.preview_lattice`, its WGSL in `project.wgsl`) moves into the
  lattice plugin once a second feature previews a deformation (a bend, twist or warp
  tool), which shows which seam fits: a WGSL snippet `fn deform(i: u32, p: vec3<f32>) ->
  vec3<f32>`, with the Jacobian by finite differences (`place_splat` runs in three
  pipeline families, so each source is three variants, checked with naga and FXC, and
  cached), or a displacement field the plugin works out on the CPU (no variants, any
  deformation, but only as fine as its grid, and one more binding in those passes).
- Compute passes of a plugin's own (its buffers and dispatch size), for what per-splat
  snippets can't do (neighbour searches, iterative solvers, image processing), once a
  feature needs one: buffers the app allocates within the device's limits, WGSL against
  helpers, checked with naga, results read back as plain data.

## Selection

- The selection lies in the active layer (`ux-grammar.md`, the outliner). Left: Delete with a
  part selected (a crop volume, a node) removes it; several active layers (Ctrl+click rows) for
  cleanup across overlapping layers, if one at a time proves slow; each layer keeping its own
  selection while another is active (every reader of the flags would then need the active
  layer: counts, commands, the GPU's highlight and filters).

### Attribute selection

- An isolation / local density attribute for floaters (CPU job, grid neighbour counts).
- "Edit in panel": hand the Similar tool's filter to the panel.
- Saved user presets.
- Rules combined with Any as well as All.

### Linked selection

- Separate: weights from the strokes by default (a cue whose values differ much between
  the two sides' strokes, against how much they vary within each, counts more), with the
  sliders overriding.
- Separate: an object's own sharp edges are creases too, so a face without a stroke goes
  to the nearer stroke. Telling its convex edges from the concave crease it stands in
  needs outward normals (from the capture's cameras, where one is attached).
- Separate: a graph cut (links costing as now, and each splat's likeness to each side's
  strokes) where the shortest-path split leaks along a long weak edge.
- Separate: split the object off to a layer of its own, besides selecting it; show the
  split before it's made, so strokes don't each add an undo step.
- Attributes from the neighbour graph in Select by Attributes: island size (floaters are
  small islands) and distance from the selection through touching splats. The graph
  then moves from `gw-plugin-linked` to a crate in `crates/ops/`.
- Select Linked under the cursor: a click picks a splat's island, as Blender's L does.
- A floater closer to a surface than the surface's splats are wide touches it (their
  shadows on the line between their centers overlap). Stricter tests leave trained
  surfaces in pieces (see `graph.rs`); something between, or settings for it in a panel
  (`Touching` has only its opacity threshold, at its default).
- Linked, Grow and Shrink for mesh faces: they act on splats only.

### Depth limit

- Translucent surfaces have no opaque fragment, so nothing limits there.
- Meshes don't count as surface yet.

## Generate and process

### Decimate

- The merge cost leaves out view-dependent color (SH rest): highlights merge as readily
  as flat color.
- A splat's weight in the merge cost is a compromise between counting splats and
  counting area (`AREA_POWER`). Weighting by how large each shows in the views it's seen
  from (a capture's cameras, where there is one) would judge close-ups and far views each
  by their own.
- Refine: the trainer projects as plain 3DGS, without the Mip filter, so the views of
  the original are drawn without it too: a scene viewed with the filter on is fitted to
  a slightly different look than it shows.
- Refine: gwcli's `decimate` merges only (the training is on the GPU, in the app).
- Refine: the capture's cameras are drawn at their photo's size (up to View size), not
  at a size tied to the splats', and every one that sees enough of the splats is used,
  however many there are beside the steps.
- Refine: a decimation over several layers trains them one after another, each for the
  steps set: the steps could be shared out by their splats.

### Fill

- Multithreaded.
- A coverage preview overlay.

## Output

Pictures of the scene to show elsewhere (`crates/plugins/output`). Render Image saves stills,
saved views (View → Save View) keep cameras to go back to, camera paths (View → New
Camera Path) fly through the scene, and Render Video saves a path's flight; what's left:

- Render Image from a saved view, without going there, and a view's own picture size.
- Saved views' frames drawn at the shape they're rendered at rather than the viewport's.
- Render Video's encoding: rav1e is built without its assembly (which needs NASM to build),
  several times slower than with it. The frames are drawn at their own size, which
  reallocates the scene's multisampled targets for each and back for the viewport: a
  target of their own would save that.
- Render Image's views drawn in tiles past the GPU's largest texture, and with more samples
  (supersampled) for smoother edges.
- Sandboxed plugins can't render or save pictures (`docs/design/sandboxed-plugin-gaps.md`).

## File formats

- glTF `KHR_gaussian_splatting` import/export.
- PlayCanvas compressed PLY (`chunk` element, refused in `ply.rs`).
- `.ksplat` (GaussianSplats3D's format).
- SOG: unbundled `meta.json` folders.
- SOG: smaller files. Needs a better lossless WebP encoder: ours come out bigger than
  splat-transform's, by far on near-constant images.
- Projects: keep a texture's or HDRI's original bytes, so saving again doesn't re-encode it.

## Rendering and performance

### Splat frame time

The draw is the biggest part (`render_bench` prints its triangles and fragments;
`UNCHUNKED=1` draws without leaving out the pixels already opaque): at high resolutions
the blending of the fragments in front, at low ones taking in the triangles.

- Splats added to a layer that exists (none do yet: new splats come as a layer) would
  stay in the order they came in until the scene is opened again.
- The main draw's vertex output carries what only the other passes use (`screen`, `id`
  in `VsOut`), and interpolates the color and depth, which are the same over a triangle
  (`@interpolate(flat)`): a few percent of the draw in a trial.
- Fused count/scatter (onesweep) and subgroups where available, for the sort.
- The draw might move to a compute rasterizer like Brush's.

### Other

- DX12 with FXC: every shader builds (`fxc_tests` keeps it so), but FXC is slow on the big
  ones (`cs_project` and the splat vertex shader) at start-up. wgpu's default
  `Dx12Compiler::Auto` already uses a `dxcompiler.dll` found next to the exe: ship it
  (v1.8.2502+, with its notice) in the Windows release zip, or use wgpu's `static-dxc`.
  Low priority: wgpu picks Vulkan first, which every GPU driver installs, so only machines
  without one (VMs, the basic display driver) land on DX12. The DLL is 22 MB, and DXC's
  release zip holds a Microsoft licence (`LICENSE-MS.txt`) beside the NCSA one without saying
  which files it covers: check that before shipping.
- Fewer full CPU passes per edit on huge scenes: they run in parallel now, but the
  single-threaded web build still does them on one thread.
  Next: counts kept up to date by the commands, and caches keyed by a content revision that
  selection changes don't bump (scene sphere, walk grid, layer counts).
- Lower memory peaks when big edits add splats. Duplicating most of a big scene peaks at
  several times the memory it started with. What's left is mostly GPU buffers, which
  Windows charges commit for: they're sized for 1.25× the splats, and
  `SplatRenderer::resize` keeps the old data buffers alive next to the new until its copy is
  done (it frees the working buffers first). Ideas:
  - Less headroom when the growth itself is big (the 25 % is for repeated pastes).
  - Writing the added splats (`GpuSplats::write_splats`) stages them all before one
    submission: submitting every so many chunks would cap the staging memory.
- Buffers beyond the per-binding limit. SH reaches it first (96 B per splat at SH 3: ~22M
  splats on a 2 GiB binding, as on DX12 and much of WebGPU; past that the SH degree drops, and
  past ~76M the upload fails). `cs_project` already binds 8 storage buffers, WebGPU's
  guaranteed maximum, so SH can't take a second binding: several buffers under the limit, with
  a `cs_project` dispatch per chunk and a splat offset.

## Command line

- Cleanup steps: apply a project's crops, delete by attribute rules (opacity, scale, …),
  crop by box/sphere.
- Formats through the plugin registry (plugins' formats too), once it can be built without
  egui.
- Recipe files that replay a list of steps, and recording one from the app's history.
- Mesh inputs and mesh outputs (glTF/PLY) for projects with mesh layers.

## Web

- The threaded build (jobs, file reading and saving, walk tiles on Web Workers, their
  parallel loops on a rayon pool of workers, the UI thread's loops on a pool of it and
  workers) is in place. Open:
  - Work the UI thread still waits for, though on every core now: the walk source
    (`CollisionSource::new` reads the document; a `Snapshot` can go to a worker), applying and undoing big commands, `sync_gpu`.
  - Time the UI pool's gain on a big scene (not measured yet).
  - Sandboxed plugins on the web: in place, with what's left under Plugin API above.

## Editing tools

- Gizmo snapping, and orientations beyond Global and Local (view, surface normal).
- Trackpad gestures (two fingers orbit, Shift + two fingers pan, pinch zoom).
- A key-remapping UI: the default bindings in one table that the Controls window and the
  hints read from.
- Lattice: view-aligned cages, soft falloff into unselected neighbours (soft selection's
  field, `gw_core::soft`, as Move/Rotate/Scale use it), multithreaded apply.
- Placement section, with a selection: values previewed but not yet applied are easy to
  take for an edit made. Undo then takes back the step before (often the selection,
  which drops the values with it), as if it undid both. Ways out: apply each field's
  edit when it ends (as the layer's fields and the gizmo do), have Undo and Escape
  clear the values first, or make the values waiting for Apply stand out.

## Meshes

### Import and rendering

- More glTF extensions: `KHR_materials_*` (transmission, clearcoat, sheen, specular, ior),
  `KHR_lights_punctual`, `KHR_mesh_quantization`, Draco/meshopt.
- Nodes: more than one active at once, renaming and reparenting them in the Layers tree.
- Cascades for large scenes (one map now covers all the meshes, or the relit splats'
  region); shadows softer with the sun's size, as the bake's are.
- Remember the HDRI between sessions on the web too: there's no path to read again, and
  local storage is too small for most maps (IndexedDB would hold them).

### Mesh editing

Goal: simple stand-ins (like Outer Shell blockers) need no other app.

- More mesh tools (extrude, merge vertices).

### Mesh-to-splat

- More than one GPU batch in flight, if the frame-paced bake is slow.
- Spacing from the scene's splat size.
- Bounce light: depth-peeled sky maps for "outdoors with cover", or a BVH for interiors.
- Sky map clusters for big scenes (a texel is 1/512 of the region's radius).
- Refine (`gw-render/src/train`) faster: the backward pass's per-tile sums (36 threads
  summing 64 values while the rest wait) with subgroup operations where the device has
  them, `timing_a_step_at_a_million_splats` to measure. Less GPU memory (about 1 GB at a
  million splats, most of it Adam's moments): f16 moments, or SH rest in f16.
- Refine: close-ups at more than one distance (the kit's `views::CLOSER`), and from where the
  scene's camera has been. With a fresh view every step, steps past 1000 still gain,
  slowly for their time: faster steps (above) would buy more of them.
- Refine: densify where an edge map of the views is strong (edge-aware densification,
  arXiv 2508.12313), and prune; add a D-SSIM term to the L1 loss. Neither more views
  (now a fresh one a step) nor doubling the splats gains much on a statue, so where
  they go and what the loss asks of them is what's left to try.
- Large flat parts (a car's underbody) merge into splats wide enough to show past the
  outline from above, as a dark haze the refine thins to streaks but doesn't remove.
- Refine: say in the panel when View size caps the views below two pixels a splat, as
  splats smaller than a pixel train poorly.
- Seams between large planes' lattices (each plane has its own offset) can leave a row
  of thinner cover along non-coplanar edges; sample elimination across the seam, with the
  lattice points away from it kept, would close it.
- Weighting sample elimination by curvature or texture contrast, so more splats go where
  detail is without baking denser and merging.
- Shadows from the object onto the scene: darken nearby scene splats by a visibility
  ratio, as an undoable command.

## Splats to mesh

- Thin sheets seen from one side by noisy views (a lawn) lose their surface where they lie
  half a cell or more above a plane of samples: the sample under the surface is then the
  only solid one, and the blur takes it under the level (the lawn test shows it with its
  lawn on a plane, not at 0.1–0.3 cells above one). A deeper TSDF behind the surface
  (1.5 cells) didn't help and broke the railing and sharpening tests.
- Tiles on multiples of the tile size too, so parts meshed one by one (without blockers)
  also simplify alike, not only share their samples.

- Depth-derived normals for captures without priors.
- Priors past a crop cut.
- Harsh color transitions in some meshes (simplifier color weight? surfaces between
  differently colored splat layers?).
- Textures baked from the splats instead of vertex colors, or from the capture's photos
  (the best view per face, seam levelling as in Waechter et al. 2014, exposure evened out
  across photos).
- Fisheye captures: render several pinhole faces (as LichtFeld does) or a cube.
- Can free-space carving remove what users want kept (thin glass, net curtains)? Maybe a
  per-layer opt-out.
- The weight of priors against splat depth: one number now; from each view's anchor fit?
- A sparse field (only bricks near splats), so empty tiles cost nothing.
- Multithread the flood fill and Surface Nets.
- Color detail in scene units or per tolerance: it counts a color change as so many
  cells of distance, so with Simplify by size, finer cells let colors hold back less.
- A preview of the grid bounds.

## Packaging

- macOS: sign with a Developer ID and notarize (Apple's developer program, its
  certificate and an app password as the release workflow's secrets), so the app opens
  without Open Anyway. Intel Macs, as a universal binary (`lipo` of an `x86_64` build
  beside the `aarch64` one), if anyone asks for them. The macOS build isn't in CI, and
  the release workflow builds it only when run by hand, attached to a release after:
  once it has been tried on a Mac, build it on tags too.

## Code health

- `clippy.toml`'s complexity thresholds hold the code where it stands; lower one once the
  functions over it are split (clippy with `CLIPPY_CONF_DIR` set to a folder holding a
  copy of it, lowered, lists them).
- Big structs: `GausswerkApp` and `SceneRenderer` hold most of the app's and the
  renderer's state. Fields a feature adds go in a group with what they belong to (as
  `SceneRenderer`'s `PostPasses`, `Shadows` and `Relighting` and `Walk::settings` do),
  not beside it. `GausswerkApp` still has a dozen loose ones (`status`, `summary`,
  `sh_degree`, `counted_revision`, `soft_field`, ...).
- Names: "sky occlusion" names both the contact shadows (`scene/occlusion.rs`,
  `splat/sky.rs`, `SkyOcclusion`, `SplatSky`, `SceneRenderer::sky`) and relighting's open
  sky (`sky_light.rs`, `Relight::sky_occlusion`): the first should be called contact
  shadows in the code, as in the UI. The app shell keeps older words for what the UI calls
  commands (`dialogs.rs`, `Dialogs`; mind the persisted key), the rail ("strip",
  `STRIP_BUTTON`) and areas ("tab", `ViewportTab`, `properties_tab`); `app/edit.rs` holds
  import, saving and GPU mirroring, and `loader::JobResult` is a file's read or write. The
  meshing op's `decimate.rs` is the mesh's Simplify.
- Helpers copied where one would do. Between plugins, for the kit: a handle's grab
  distance (six names, 6 to 10 points), projecting to the screen beside
  `overlay::to_screen` (transform, capture, lattice), moving a point across the screen's
  plane (measure, output, lattice), deselecting splats and faces (six plugins), transform
  fields in Euler degrees (crop, transform), refine's view counts and defaults (decimate,
  mesh-to-splats), measure's own axis colors. For gw-core: the sRGB transfer (about nine
  copies), sigmoid, logit and `SH_C0`, a SplitMix64 RNG (three), a box's corners through a
  matrix (seven), the golden angle (four). In gw-render: readbacks' map state (`MAP_*` and
  four `map_async` callbacks), dispatch splitting (`dispatch_size`, `spread`), buffer limits
  (`max_buffer_bytes`, `largest_binding`), bind-group entries (five helpers), and shader
  sources assembled again by hand in `fxc_tests` and `placement`'s tests.
- Files whose parts stand alone: gw-render's `scene/mod.rs` (shadows, post passes, the
  frame uniform; tests are over half of it) and `splat.rs` (upload, layouts, queries; half
  tests), gw-plugin-api's `lib.rs` (tools, menus, panels, requests, bakes, contexts, the
  registry), gw-plugin-wasm's `lib.rs` (loading, the instance handle), its `edit.rs`
  (`wire_impls`) and `tests/guest.rs`, gw-core's `faces.rs` (geometry edits, strokes), the
  meshing op's tiles and sharpening, gw-io's project manifest, mesh PLY and capture priors,
  the app's `jobs.rs` (bake, views), `frame.rs` (mesh draws) and `viewport.rs` (navigation),
  the plugins' `output` crate's `paths.rs` (timeline), `attributes` (histogram) and `layers` (crop
  volumes, and one rename editor for four kinds of row), the app tests' `tools.rs` and
  `shell.rs`.
- gw-core keeps about 25 `#[cfg(test)]` command constructors beside `Edit`: their tests
  could go through `Edit` instead.
- The app's tests copy their helpers: skipping without a GPU (162 times), scrolling into
  view, double clicks, finding an area, real-scene setup, temporary paths.
- The example plugin shows neither a background job (`run_job`, `widgets::PanelJob`), which
  eight built-in commands run, nor `PerEdit`, which it hand-rolls (`height_panel.rs`).
- File-format dispatch (`format_for`, `Reader`, `FileFormats` in gw-plugin-api's
  `format.rs`) uses only the formats' public methods, and the app and the formats plugin
  share it: it belongs in the kit.
- The palette lists the app's menu entries a second time, by hand (`palette.rs`), and the
  two drift apart: one list of the app's commands would serve both.
