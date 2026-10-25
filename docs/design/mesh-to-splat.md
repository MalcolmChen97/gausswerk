# Design note: baking lit meshes into splats

Status: a first version works end to end (Mesh to Splats panel). Mesh import, mesh layers,
PBR display, placement, the GPU bake and validation tests are done; see [Plan](#plan).

## Goal

Import a glTF/glb model (e.g. a planned patio or house extension), place it in a trained splat
scene, and convert it into splats that look like part of that scene: lit by the scene's light,
shadowed by the house, and exportable to PLY/SPZ/.splat so others can view it in standard splat
viewers.

Placing the mesh itself is enough while iterating on a design. Converting to splats is the final
step, done so the result can be shared as a splat scene.

Out of scope for now: full ray-traced visibility, path-traced global illumination, and refining
the result with a training loop (differentiable rendering). The design leaves room for them.

## Core idea: each splat is a radiance probe

At a fixed surface point, outgoing radiance L_o(ω) depends only on the direction ω. A 3DGS splat's
SH color is also a function of direction only: the view direction from the camera to the splat
center. So a splat can hold the PBR shading of its surface point directly, as with precomputed
radiance transfer (Sloan et al. 2002; Ramamoorthi & Hanrahan 2001 for irradiance). No synthetic
training images are needed.

Bake per splat:

1. **Place** splats on the mesh, as mesh2splat does: flat Gaussians in the tangent plane, sized
   from triangle size and texel density. Sample textures at the mip level that matches the
   splat's footprint. Splat orientation uses the geometric normal. Normal maps affect only the
   shading.
2. **Shade** the point for K outgoing directions with the full glTF PBR model: base color,
   metallic/roughness, normal map, `occlusionTexture`, emissive, lights (see below).
3. **Fit** 16 SH coefficients per channel to those samples (degree 3, the format's maximum).

### Fitting

- **Quadrature, not a pseudo-inverse.** The directions are a product rule in the splat's disc
  frame: 12 Gauss-Legendre nodes in cos θ times 24 uniform steps in φ, exact for polynomials
  up to degree 23 on the sphere. Rotating such a rule keeps it exact (rotation maps
  polynomials of a degree to polynomials of that degree), so the SH basis stays orthonormal
  under it in *any* frame. Projecting the samples onto the basis evaluated at the *world*
  directions is therefore the exact least-squares fit for band-limited colors. No
  pseudo-inverse and no per-splat SH rotation are needed. (Tested: the rule's Gram matrix
  under an arbitrary rotation is the identity to 1e-5.)
- **Mirror the back hemisphere.** A splat is a two-sided disc, but the back of a closed mesh is
  never seen. Only the 144 front directions are shaded; each back direction gets the value of
  its mirror image (z → -z in the disc frame). That halves the shading, and the fitted
  function has no jump at the horizon to ring on. This replaces the weighted, regularized fit
  first planned. Thin double-sided geometry (leaves, cards) gets the front's look on its back
  too; shading the back with the flipped normal is a later refinement.
- **Fit display-referred values.** Shading gives linear HDR radiance; trained splats hold
  display-referred colors. Apply exposure, white balance and tonemapping, then sRGB-encode
  *each sample* before fitting. Since the fit is per sample, a nonlinear tonemap costs nothing.
  These are bake parameters with a live preview: the baked layer renders next to the scene, so
  matching by eye beats automatic estimation. The mesh preview already applies exposure and
  tone mapping in `post.wgsl`; the bake uses the same code, so the baked splats match the mesh
  as it was shown.

### Limits

- **Bandwidth:** SH degree 3 resolves roughly 60° features. Measured against the mesh render
  (a textured wall, sky plus a sun highlight, metallic 0.3): 29 / 35 / 38 / 40 dB PSNR at GGX
  roughness 0.5 / 0.6 / 0.7 / 0.8, and ~42 dB for purely diffuse shading. So roughness ≳ 0.6
  comes out well, which covers most building materials: wood, stone, concrete, render,
  tiles. Smoother materials are lit as if they had at least `min_roughness` (default 0.5):
  the highlight is blurred but keeps its energy, rather than ringing. Trained splats share
  this limit.
- **Lighting is baked.** The result can't be relit. The mesh layer and bake settings are kept so
  it can be re-baked.
- **`.splat` has no SH:** exports in that format keep only the DC (diffuse) color. PLY and SPZ
  keep everything.

## Lighting

Outdoors the sun dominates, and a trained scene can't supply it: its sky is low dynamic range
(the sun is a clipped blob) and is often incomplete or full of floaters. So lighting has two
parts:

- **Sun:** a directional light with direction, intensity and color, set by the user while
  comparing against the scene's own shadows. Exists (Lighting panel), including "Match
  environment".
- **Environment:** image-based lighting, as real-time glTF viewers do: SH9 irradiance for
  diffuse, split-sum prefiltered specular with Karis's analytic environment BRDF. Exists, fed by
  an HDRI or the procedural sky. The bake uses whatever the mesh preview uses.
- **Environment from the scene (later):** render an equirect map of the splat scene at the
  object's position with the existing renderer and feed it through the same prefilter. This
  gives the scene's own sky fill and color tint, and becomes one more environment source.

### Sun shadows

A shadow map from the sun's direction (not ray tracing):

- Including the **mesh** gives self-shadowing (e.g. pergola slats on the patio floor). Exists:
  a 2048² map fitted to the meshes' bounds.
- Including the **scene splats** gives the house's shadow on the new object. Splat depth from the
  sun's view is a variation of the depth compositing in `pick.wgsl` / `pick::seen_depth`.

Shadows only darken the diffuse and specular contribution of the sun. They are mostly
view-independent and end up in the DC term.

The bake's sun has a disc (`BakeSettings::sun_size`, degrees across, 0.53 by default as the real
sun): 16 shadow maps (2048², Depth16) from points spread over it (a Vogel spiral), averaged
(`soft_sun_visibility` in `bake.wgsl`). Edges soften with the distance from the caster, as real
penumbrae do. At the real sun's size that's mostly antialiasing of the map's texels, which a
bake would otherwise keep for good; hazy light wants a few degrees.

### Sky occlusion

The environment light is blocked by the meshes around (`BakeSettings::sky_occlusion`, on by
default): the viewport's contact-shadow maths (`sky_visibility` in `pbr.wgsl`) on the bake's own
maps, 128 orthographic depth maps (1024², Depth16) of the casting meshes over the upper
hemisphere, fitted to the casters and the samples. An orthographic map along a direction
answers "is anything in the way along it?" for every point at once, interiors included. Each
point gets the visible share of its cosine-weighted sky light and a bent normal (the
cosine-weighted mean of the open directions: the hemisphere's mean `n` less what blocked
directions take away). Diffuse environment light is `irradiance(bent) × visible`; reflections
are darkened by Lagarde's specular occlusion. Light from below the horizon counts as open: with
no bounce light, blocking the environment's lower half (which stands in for light off the
ground) would make undersides too dark. Tested against a CPU ray cast (`baked_splats_lose_the_sky_where_meshes_block_it`):
within 0.04 of the exact visible share next to a wall, within 0.01 away from it. The viewport's
contact shadows on meshes use the same function (64 directions), bent normals included.

Bounce light (interreflections) isn't baked: a single map per direction holds only the
outermost surface, so its radiance would leak through roofs into interiors. That needs depth
peeling or a BVH (see Later).

Memory while baking: 256 MB of sky maps and 128 MB of sun maps, freed when the bake ends.

## Supporting features

### Scene calibration

A glb is in meters with Y up; a trained scene has the scale and orientation COLMAP chose.
Calibration, stored in the `Document`:

- **Ground plane:** fit a plane to selected ground splats. `bounds::principal_frame` already
  detects flat selections and gives their normal.
- **Scale:** pick two points (the double-click pick) and enter their real distance.

Imported meshes then land at the right size, upright, on the ground. Calibration also enables
measuring, so it is useful on its own.

### Carving the scene

An extension replaces a wall and a patio covers lawn, so scene splats poke through the new
geometry. A **"select splats inside / below mesh"** selection mode (GPU, next to Box and Brush)
followed by the existing Delete/Hide flags handles this, with undo.

### Glass

Windows and glass doors don't fit a surface radiance model. Approximation: low-opacity splats
whose SH holds only the (blurred) sky reflection, so alpha blending shows the scene behind them.
Fresnel can't be fully reproduced because opacity is one scalar per splat and can't vary with
the view angle.

### Density

Aim for roughly the scene's splat size around the object, so it looks neither sharper nor
blurrier than its surroundings. Large flat areas can use large splats; texture detail drives
density. A splat budget slider keeps exported files reasonable.

## Workflow

1. Import the glb as a **mesh layer**. Place it with the same transform/gizmo/layer machinery as
   splat layers, and iterate on the design.
2. **Convert to splats** bakes the mesh at its current transform and lighting into a new splat
   layer via `AddLayer` (undo for free). The mesh layer is kept, hidden, along with the bake
   settings, so a design change can be re-baked.
3. Carve the scene where the object replaces it.
4. Export as usual.

## Code placement

- glTF parsing: `gw-io` (already planned).
- Calibration data: `gw-core` (`Document`).
- Placement: `gw_core::bake` (CPU, pure data, unit-tested).
- Shading: the PBR code is shared between the mesh fragment shader and the bake.
  `material.wgsl` holds the material bindings, `pbr.wgsl` the lighting of a `Surface` (position,
  normals, material values) for a view direction. The fragment shader builds a `Surface` from
  its interpolated attributes; the bake builds one per splat from the placement and lights it
  from many directions.
- Bake (shading, fitting): a compute pass in `gw-render` that reuses the scene renderer's
  environment, shadow map and material bind groups. The UI (a panel behind a Cargo feature)
  emits an `AddLayer` command; the renderer only mirrors the result.
- "Inside mesh" selection: alongside the existing GPU selection modes.

## Plan

Done:

- Mesh import (glTF/GLB, OBJ, PLY meshes) and placement as a mesh layer.
- PBR display with IBL, sun and a mesh shadow map; exposure and tone mapping.
- **Shared shading code**: `material.wgsl` (material bindings, sampling helpers), `pbr.wgsl`
  (`Surface`, with the view-independent sun visibility found once per point, and
  `light(s, v)`) and `tonemap.wgsl` (`display_color`), used by the mesh pass, the composite
  pass and the bake.
- **Placement** (`gw_core::bake::place`): splats on the visible mesh nodes at the layer's
  transform. Each triangle is sampled on a square lattice of the target spacing in its plane.
  The lattice depends only on the plane: its axes come from the normal and its offset from a
  hash of the rounded plane. So coplanar triangles (split quads, floors) share it and their
  seams don't show, while different planes don't line up. (A fixed offset would give every
  face of a mesh centered on the origin the same count; a sphere came out 30 % too sparse.)
  A point on a shared edge goes to one triangle (top-left rule). A triangle smaller than a
  lattice cell still gets a point with the probability its area implies, so dense meshes are
  covered evenly. The disc follows the face normal; each sample keeps the interpolated normal,
  tangent (vertex tangents, else from the triangle's UVs), UVs, vertex color and UV
  footprints across one spacing (for `textureSampleGrad`, which compute shaders can use).
- **Bake pass** (`SceneRenderer::bake`, `bake.wgsl`): per splat, sample the material over its
  footprint, shade the 144 front directions, map them through `display_color`, project onto
  SH 3 (see [Fitting](#fitting)). Batches of 64k samples; the sun's shadow maps (soft sun) and
  the sky maps (sky occlusion) are rendered from the shown meshes first.
- **Convert to splats** (Mesh to Splats panel → `ToolAction::BakeMesh` → app): a splat budget,
  minimum roughness and splat style; one undoable `Batch` that hides the mesh layer and adds
  the splats as a new layer. Mesh layers aren't saved yet, so re-baking works within a session
  only.
- **Validation** (`gw-render` `scene::tests::baked_*`): mesh and baked splats rendered from the
  same camera; PSNR for diffuse shading, for a moving highlight (SH 3 vs DC only), and sun
  shadows cast by another mesh onto the bake.

Next:

1. Try real models (DamagedHelmet, an architectural glb): look, time, splat counts. Compare
   PSNR from several cameras, as above.
2. Bake without freezing the UI (it waits for the GPU now): poll the readback per frame.
3. Spacing from the scene's own splat size around the object (see [Density](#density)).
4. Two-sided shading for double-sided thin geometry.
5. Sun shadow map including the scene splats.
6. Environment captured from the splat scene.
7. Scene calibration (ground plane, scale) and "inside mesh" selection for carving. Both are
   small and useful without the rest.

### Later, if needed

- Bounce light: depth-peeled sky maps (the first k layers per direction, so a point finds the
  surface it really hits, e.g. a ceiling under a roof; fine for "outdoors with some cover"), or
  ray tracing against a BVH (wgpu ray queries are experimental; a software BVH in a compute
  shader is the realistic route) for true interiors and path-traced interreflections. Map
  clusters for large scenes (a garden: ~3 cm texels over 30 m at 1024²).
- A short training pass against reference renders of the mesh, starting from the bake. This
  corrects the blending between overlapping splats, which the per-splat fit ignores.
- Shadows from the object onto the scene ("shadow catcher": darken nearby scene splats' DC by a
  visibility ratio, as an undoable command).
