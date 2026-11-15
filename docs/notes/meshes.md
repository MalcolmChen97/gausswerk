# Meshes, scene rendering and mesh-to-splat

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
  See-through (blended) draws go in a pass of their own after that resolve: colors into a
  second MSAA target over a transparent clear (no depth writes, far to near), then their depth
  again (`fs_depth_only`, color masked) for a second linear depth, the nearest surface's. The
  occluder group has a near depth too (binding 1; splats at or in front of it are discarded,
  and the grid likewise), so the viewport paints the splats and grid with
  `SceneRenderer::behind_glass` (opaque depth, glass depth as near), then `paint_glass`
  (`fs_composite_glass`: tone-mapped, premultiplied over the viewport), then again with
  `occluder` (glass depth, no near). Exact with one see-through surface per pixel; splats
  between two count as behind both. The glass is blended in display space, not HDR.
  Plugin geometry (`SceneFrame::geometry`, `scene/geometry.rs` + `geometry.wgsl`; lines and
  markers expanded on screen in the vertex shader, markers as 16-gons so MSAA smooths them)
  is drawn after the meshes into Rgba8UnormSrgb 4× MSAA targets of its own that load the
  mesh depth: opaque items write depth, so they're in the resolved occluder and hide splats,
  and are composited (untone-mapped) right after the scene composite; see-through items
  (alpha < 255) go in a second pass and target, composited over the splats by
  `SceneRenderer::paint_over`. Picks resolve their pixel before the geometry pass (a
  1-pixel scissored resolve), so markers at the cursor don't pick themselves.
  `GeometryMesh`es are uploaded once by id and dropped when no longer drawn.
  Nothing runs with no meshes, no plugin geometry and a solid background. Mesh GPU data (`scene/cache.rs`) syncs
  on document edits (`edit::sync_meshes`), textures get GPU mipmaps (`scene/mipmap.rs`).
  Focus picks read the mesh depth too and take the nearer of splats and meshes.
- Mesh-to-splat bake (Mesh to Splats panel, `gw_plugin_mesh_to_splats::BakePanel`; plan in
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
- Outer Shell (Process panel, `gw_plugin_outer_shell::ShellPanel`; `gw_plugin_outer_shell::visibility`): splits off the faces
  of the active mesh layer that can't be seen from outside (a scan's interior, seen at most
  through windows or its open underside). Measure (a `run_job`; the result goes to the panel
  through an `Arc<Mutex<..>>`, keyed by document id, layer, and the scenes and transforms of it
  and its blockers). Blockers ("Other mesh layers block", on: the other shown mesh layers, such
  as stand-ins over windows) are appended after the measured triangles (`Triangles::measured`)
  and drawn in every view, but get no shares; the frame and ground fit the measured layer alone
  (orthographic views have no near/far planes, so blockers outside still block;
  `blockers_close_openings_without_being_measured`). `view_directions`
  spreads `directions` (256) evenly over the sphere (heights even along up, golden-angle
  turns). Each is an orthographic CPU raster of the world-space bounding sphere (edge
  functions, no culling; triangles covering no pixel center are drawn as their centroid, so
  sub-pixel faces aren't taken for hidden). Sky pass (directions above the horizon, 1 layer at
  `resolution`, 2048): the front fragment's side (by the face normal; not at grazing angles
  < 3°, where slivers of a wall's inside show at the outline's edges) counts the view; a
  512² ground map at the mesh's lowest point, 4 × the sphere's radius across, counts views
  where no mesh is in front of a texel (nearest depth over 3 × 3 pixels: at grazing angles a
  pixel row past a wall's foot spans a strip of ground behind it). Bounce pass (directions
  below the horizon: a viewer there is underground, so a face only counts if what's in front
  of it is outside): 4 nearest layers per pixel at half the resolution; the nearest layer sees
  the ground map where the pixel's ray meets the ground plane (open beyond the map), each next
  layer sees the previous one's side facing away from the viewer; fragments within a pixel's
  depth are one surface. "Outside" = (sky share − 2 %) / (25 % − 2 %), clamped (an outer wall
  sees ~50 % of the sky, open ground all); the ground map is eroded (min filter) by a bounce
  pixel + 1 texel, as rays slip out under walls' feet between pixels. A face's share = (sky
  views + Σ per view the best "outside" seen) / all directions: walls ~0.6, an eave's
  underside 0.5 (from the open ground or meshed patio under it), an open-bottomed house's
  inside 0. Workers (≤ 8) take every n-th direction: ~8 bytes per pixel and layer, 8–16 per
  triangle each. Hidden nodes count as seen. The panel's "Hidden under" (5 %) counts from the
  sorted shares live; the split (`FaceVisibility::split` → `Primitive::subset`, all attributes
  kept; untouched meshes stay shared) is redone when the slider is let go, and previewed with
  the hidden faces in unlit pure red (`preview_layer`; the app uploads meshes only previews
  have to the GPU cache, keyed by revision and primitive ids: `App::meshes.previews`). A
  measurement is kept while the layer's scene (meshes by identity) and transform stay the same,
  so selecting doesn't drop it. No threshold separates a pit open to the sky (a cellar stairway)
  from a room seen through a window, so the panel doesn't split by itself: "Select hidden faces"
  (`FaceVisibility::hidden_faces` → `FaceSelectionChange::from_hits`, in the panel's own mode;
  turns the preview off, which would hide the highlight) makes a face selection to fix up with
  the selection tools, then "Split off selected faces" (also in the Edit menu; the shell stays
  active) or Del. Tests: `outer_shell_selects_the_inside` (measure, preview, select, Ctrl+click
  a face away, split off, undo, delete); `visibility::tests` (house open underneath with a box
  inside and an eave slab, with and without a meshed patio).
