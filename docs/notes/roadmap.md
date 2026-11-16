# Roadmap

Open work, roughly by area. Move items out as they land.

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

## Layers

- Groups and multi-select (deferred).

## Scene setup

**Done:** Level Scene, the pick API, Measure + Set length (with ΔX/ΔY/ΔZ and From plane), the
Level tool (one click or three points; its Wall mode aligns the heading), crop volumes and the Align tool (point pairs).

**Open:**

- Align: refine with ICP after the point pairs, or isolate a selection subject.
- Draw the cut part ghosted while cropping.
- Save measurements in projects (as annotations); snap Measure to mesh vertices.
- Crops on mesh layers.
- Reference planes kept in the document (named, shown, saved in `.gwproj`, in world or
  layer space), made with `PlanePicker` and shared by tools: a plane crop (a half-space),
  select by side, a section view, mirroring, aligning scans by matching planes, snapping,
  Measure from a saved plane. Worth designing once a second of those is wanted; until
  then a plane lives in the tool that made it.

## Walk

- A better scale guess (5.8× too big on a metric 15M-splat scan). By hand, Measure → Set
  length (units only) sets it.
- Build the walk source off the UI thread too (~0.3 s for 15M splats), on a
  `Document::snapshot`, with `CollisionSource::new` taking a `&Snapshot`.
  Selections bump the revision, so a selection made while walking costs one rebuild.
- Faster tiles (cluster removal is ~25 % of a tile).
- Smoother voxel-staircase walls.

## Plugin API

Docs: `docs/plugins.md`.

**In place (compile-time plugins):**

- Tools and panels, both with viewport overlays.
- Menu items, with clipboard commands, checkboxes and submenus.
- Camera moves and view settings.
- Splat and mesh formats; project formats (`.gwproj` is one).
- WGSL per-splat filters.
- Values and colors, settings between sessions, plugin data in documents.
- Depth-tested lines, markers and meshes drawn in the scene (`ScenePainter`).

**In place (sandboxed plugins):** WebAssembly components (`gw-plugin-wasm`, in every release
build: wasmtime on the desktop, wcmp on the web, where calls aren't stopped at their time
limit but for formats and jobs in the threaded build, on a worker apart of each plugin's
own) add menu items, panels (UI as data, with overlays in the scene and saved settings), splat and mesh
formats, background jobs, splat edits and viewport tools (with their own keys, saved settings,
surface picks, hit previews and gizmos). They fetch the files they name, and the user is asked
before a plugin gets rights it wasn't given.

**Open:**

- Sandboxed plugins, what's left (`docs/design/sandboxed-plugins.md`, "Plan: the web,
  finding plugins, calls off the UI thread"):
  - Finding plugins: from a URL (`?plugin=https://…`), a `plugins.json` next to the web
    app, repositories (a catalog, after Blender's extensions). Installing from a file
    works everywhere.
  - Web: menus, panels and tools run on the page, where a call can't be stopped (only
    marked, so a plugin that hung the page is switched off at the next start); the
    single-threaded build runs formats and jobs there too. The threaded build's worker
    apart (step 7) has its own open points: its calls aren't marked, data is copied
    twice each way, about 8 MB per plugin worker.
  - Web plugins are checked in Chromium and Firefox (the threaded build), not yet Safari.
  - Drop the wcmp fork once upstream relaxes its wasm-bindgen pin, and `engine.rs`'s
    `without_jspi` for an option in wcmp's backend.
- List the keys the active tool takes (status bar, Controls window). A tool's keys win over
  the app's while it's active (H doesn't hide while a tool that took H is picked), so a taken
  shortcut shouldn't be a surprise. Tools have a hand-written status-bar `hint()`, but
  `Tool::claim_keys` takes keys in code, so there's no list to show yet: tools would need to
  declare them.
- See-through geometry is drawn over all splats (there's no splat depth to test it against).

## Selection

### Attribute selection

- A "connected only" option for Select Similar: grow from the click through neighbours
  (needs a spatial index).
- An isolation / local density attribute for floaters (CPU job, grid neighbour counts).
- "Edit in panel": hand the Similar tool's filter to the panel.
- Saved user presets.
- Rules combined with Any as well as All.

### Depth limit

- Translucent surfaces have no opaque fragment, so nothing limits there.
- Meshes don't count as surface yet.
- A one-point stroke (a click of Brush Select or Paint, Paint's Ctrl+click pick-up, which
  always looks at the surface) takes the surface at its center pixel only
  (`select.wgsl`'s `in_ball`): there, a gap between splats or a hole in the scan means
  no hits, even with splats all around under the brush. Look for the surface within the
  brush's radius instead, e.g. the nearest depth found, once per step rather than per
  splat.

## Generate and process

### Decimate

Asked for after a 10M → 1M porch bake came out as polka dots. The refit is done.

- A merge cost from the coverage/color error of the fitted merge, instead of Runnalls.
  Runnalls grows with mass, so all groups end up the same size; flat areas should get big,
  stretched splats and detail small ones.
- Refit merged colors too.
- Bake dense → decimate to a final budget in one job (adaptive bake). ~2.5 GB for 10M SH-3
  splats, so maybe per part.

### Fill

- Multithreaded (~1.1 s per 1M selected splats).
- A coverage preview overlay.

## File formats

- glTF `KHR_gaussian_splatting` import/export.
- PlayCanvas compressed PLY (`chunk` element, currently refused in `ply.rs`).
- SOG: unbundled `meta.json` folders.
- SOG: smaller files. Needs a better lossless WebP encoder: ours are 10–20 % bigger than
  splat-transform's, and 2.5× on near-constant images.
- Projects: keep a texture's or HDRI's original bytes, so saving again doesn't re-encode it.

## Rendering and performance

### Splat frame time

The sort is now the biggest part (~4.8 ms for 14.5M keys, ~1/3 of memory bandwidth).

- Fewer key bits (24-bit log depth = 3 passes).
- Fused count/scatter (onesweep).
- Subgroups where available.
- The draw (~6.5 ms, input-limited) might move to a compute rasterizer like Brush's.

### Other

- DX12 with FXC: every shader builds now (`fxc_tests` keeps it so), but FXC is slow on the big
  ones: ~3 s each for `cs_project` and the splat vertex shader at start-up. wgpu's default
  `Dx12Compiler::Auto` already uses a `dxcompiler.dll` found next to the exe: ship it
  (v1.8.2502+, with its notice) in the Windows release zip, or use wgpu's `static-dxc`.
- Fewer full CPU passes per edit on huge scenes: they run in parallel now (~23 ms per
  selection on 20M splats, 16 cores), but the single-threaded web build still does ~120 ms.
  Next: counts kept up to date by the commands, and caches keyed by a content revision that
  selection changes don't bump (scene sphere, walk grid, layer counts).
- Lower memory peaks when big edits add splats. Duplicating 17.8M of the house scene's 19.8M
  splats (SH 0) peaks at ~9.6 GB (~3.3 GB before it), ~7.7 GB after. What's
  left is mostly GPU buffers, which Windows charges commit for: ~97 B per splat, sized for
  1.25× the splats, and `SplatRenderer::resize` keeps the old ones (~1.9 GB) alive next to
  the new (~4.6 GB) until its copy is done. Ideas:
  - The scratch buffers (projected records 28 B, sort keys/values 16 B per splat) aren't
    copied: drop the old ones before making the new.
  - Less headroom when the growth itself is big (the 25 % is for repeated pastes).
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
    (`CollisionSource::new` reads the document; a `Snapshot` can now go to a worker), applying and undoing big commands, `sync_gpu`.
  - Time the UI pool's gain on a big scene (not measured yet).
  - Sandboxed plugins on the web: in place, with what's left under Plugin API above.

## Editing tools

- Gizmo snapping, and orientations beyond Global and Local (view, surface normal).
- Trackpad gestures (two fingers orbit, Shift + two fingers pan, pinch zoom).
- A key-remapping UI: the default bindings in one table that the Controls window and the
  hints read from.
- Lattice: view-aligned cages, soft falloff into unselected neighbours (soft selection's
  field, `gw_core::soft`, as Move/Rotate/Scale use it), multithreaded apply.

## Meshes

### Import and rendering

- More glTF extensions: `KHR_materials_*` (transmission, clearcoat, sheen, specular, ior),
  `KHR_lights_punctual`, `KHR_mesh_quantization`, Draco/meshopt.
- Picking/selecting nodes in the viewport, and per-node transforms in the Outliner.
- Alpha-masked shadow casters.
- Soft shadows / cascades for large scenes.
- Remember the HDRI between sessions (projects already embed it).

### Mesh editing

Goal: simple stand-ins (like Outer Shell blockers) need no other app.

**Done:** mesh primitives (Primitives → Make Mesh), hide/lock for faces, transforms of
selected faces, painting faces.

**Open:**

- Save face flags (hidden, locked) and the face selection in projects.
- Cut, copy and paste of faces (splats only now).
- A cheaper drag preview for faces of big meshes (index subsets moved by the draw matrix).
- A live preview while painting faces.
- Leave hidden faces out of the bake.
- More mesh tools (extrude, merge vertices).

### Mesh-to-splat

- More than one GPU batch in flight, if the frame-paced bake is slow.
- Spacing from the scene's splat size.
- Two-sided shading for double-sided thin geometry (now mirrored).
- Scene splats in the sun's (and sky) maps.
- Bounce light: depth-peeled sky maps for "outdoors with cover", or a BVH for interiors.
- Sky map clusters for big scenes (a 30 m garden gets ~3 cm texels).
- A short training pass against renders of the mesh, starting from the bake: it would fix
  the blending between overlapping splats, which the per-splat fit ignores.
- Shadows from the object onto the scene: darken nearby scene splats by a visibility
  ratio, as an undoable command.

## Splats to mesh

**Done:** meshing with the capture (COLMAP cameras, LichtFeld MoGe-2 depth and normal
priors): view depth renders, free-space carving, a TSDF field, depth priors, sharpening with
normal priors.

**Open:**

- Depth-derived normals for captures without priors.
- Priors past a crop cut.
- Whole tiles missing at 4096 cells. Cause found, not fixed:
  - `fill_inside` seeds only from coarse *deep* samples. The coarse factor is ~11 there, so
    deep air starts ~33 cells above a surface, while a tile reaches only ~25 cells past its
    core. A tile with the lawn near its top gets no seed, fills solid and has no surface.
  - Fix options: seed from the tile border where the coarse flood found empty space, a finer
    coarse grid, or a bigger margin.
  - Open mode skips the fill, so it's unaffected.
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
- Optimal (solved) vertex placement when simplifying.
- A preview of the grid bounds.
