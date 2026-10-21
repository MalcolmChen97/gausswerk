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
  Nothing runs with no meshes and a solid background. Mesh GPU data (`scene/cache.rs`) syncs
  on document edits (`edit::sync_meshes`), textures get GPU mipmaps (`scene/mipmap.rs`).
  Focus picks read the mesh depth too and take the nearer of splats and meshes.
- Mesh-to-splat bake (Mesh to Splats panel, `gw_tools::BakePanel`; plan in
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
