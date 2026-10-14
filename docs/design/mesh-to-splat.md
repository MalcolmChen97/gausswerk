# Design note: baking lit meshes into splats

Status: in progress. Mesh import, mesh layers and PBR display (the prerequisite) are done;
the bake itself is being built (see [Plan](#plan)).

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

- Fit in the splat's **local tangent frame** with a fixed direction set (64–128 Fibonacci points).
  The least-squares fit then becomes one precomputed 16×K pseudo-inverse matrix, i.e. one small
  matrix multiply per splat in a compute shader. Then rotate the SH to world space; SH rotation
  already exists for the lattice tool.
- **Weight the front hemisphere.** A splat is a two-sided disc, but the back of a closed mesh is
  never seen. Plain projection over the whole sphere spends bandwidth on hidden directions and
  rings. A weighted, slightly regularized least-squares fit spends the coefficients on visible
  directions. Thin single-sided geometry (leaves, cards) mirrors the front side or gets two
  splats.
- **Fit display-referred values.** Shading gives linear HDR radiance; trained splats hold
  display-referred colors. Apply exposure, white balance and tonemapping, then sRGB-encode
  *each sample* before fitting. Since the fit is per sample, a nonlinear tonemap costs nothing.
  These are bake parameters with a live preview: the baked layer renders next to the scene, so
  matching by eye beats automatic estimation. The mesh preview already applies exposure and
  tone mapping in `post.wgsl`; the bake uses the same code, so the baked splats match the mesh
  as it was shown.

### Limits

- **Bandwidth:** SH degree 3 resolves roughly 60° features. Rough materials (GGX roughness
  ≳ 0.4) come out well, which covers most building materials: wood, stone, concrete, render,
  tiles. For lower roughness, prefilter as if the material were rougher (blurred but
  energy-correct), never let the fit ring. Trained splats share this limit.
- **Lighting is baked.** The result can't be relit. The mesh layer and bake settings are kept so
  it can be re-baked.
- **`.splat` has no SH:** exports in that format keep only the DC (diffuse) color. PLY and SPZ
  keep everything.

## Lighting

Outdoors the sun dominates, and a trained scene can't supply it: its sky is low dynamic range
(the sun is a clipped blob) and is often incomplete or full of floaters. So lighting has two
parts:

- **Sun:** a directional light with direction, intensity and color, set by the user while
  comparing against the scene's own shadows. Exists (Lighting tab), including "Match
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

Next, in order:

1. **Shared shading code**: split `shade()` in `mesh.wgsl` into material sampling and the
   lighting of a `Surface` for a view direction, so a compute shader can call the lighting.
2. **Placement** (`gw_core::bake::place`): splats on the visible mesh nodes at the layer's
   transform. Each triangle is sampled on a square lattice of the target spacing in its plane.
   The lattice depends only on the plane, so coplanar triangles (split quads, floors) share it
   and their seams don't show. A triangle smaller than a lattice cell gets a point with the
   probability its area implies, so coverage stays even on dense meshes. The disc follows the
   face normal; each sample keeps the interpolated normal, tangent (vertex tangents, else from
   the triangle's UVs), UVs, vertex color and UV gradients across one spacing (for
   `textureSampleGrad`, which compute shaders can use). Spacing is set directly or derived
   from a splat budget.
3. **Bake pass**: per splat, sample the material, shade K Fibonacci directions in the tangent
   frame, apply exposure / tone mapping / sRGB, fit SH 3 with one precomputed weighted and
   regularized pseudo-inverse, rotate to world.
4. **Convert to splats**: an `AddLayer` with the result; the mesh layer is hidden. Mesh layers
   aren't saved yet, so re-baking works within a session only.
5. **Validation**: render the mesh and the baked splats from the same cameras and compare PSNR
   (a GPU test on a real model, e.g. DamagedHelmet).
6. Sun shadow map including the scene splats.
7. Environment captured from the splat scene.
8. Scene calibration (ground plane, scale) and "inside mesh" selection for carving. Both are
   small and useful without the rest.

### Later, if needed

- Ray-traced shadows/AO against a BVH (wgpu ray queries are experimental; a software BVH in a
  compute shader is the realistic route), then path-traced interreflections.
- A short training pass against reference renders of the mesh, starting from the bake. This
  corrects the blending between overlapping splats, which the per-splat fit ignores.
- Shadows from the object onto the scene ("shadow catcher": darken nearby scene splats' DC by a
  visibility ratio, as an undoable command).
