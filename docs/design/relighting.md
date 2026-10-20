# Relighting splats

Splats carry their lighting baked in: a splat's colour is roughly albedo × the
light that reached it when the scene was captured. Meshes are lit by the
environment map and the sun (Lighting tab). Relighting makes the splats follow
the same lights, so the sun can be moved, an HDRI swapped, and meshes and
captured scene stay consistent.

## Why overcast captures make this tractable

The author captures mostly on overcast days, and that is close to the best case.
The light in the capture is then a soft, nearly uniform sky, dimmed wherever the
splat is occluded. There are no hard shadows or sun highlights to remove.

We never solve for albedo explicitly. Relighting is a **gain per splat**:

```
relit = captured × E_new(n) / E_captured(n)
```

- `E_captured(n)`: irradiance a surface facing `n` got from a reference overcast
  sky (CIE overcast luminance (1 + 2 cos θ) / 3 above the horizon, a ground of
  albedo 0.2 below), scaled to the scene's brightness (see *Calibration*).
- `E_new(n)`: irradiance from the current environment (its SH9 irradiance, the
  same one the meshes use, × intensity) plus the sun (`N·L` × colour × intensity).

Whatever occlusion is in the capture appears in both terms and cancels, which is
the same trick contact shadows use (`Σ w·past_splats·past_meshes / Σ w·past_splats`).
If the new light is the reference overcast sky, the gain is 1 and nothing changes.

The gain is applied in linear light to the splat's **diffuse (SH DC) colour**.
The view-dependent part (SH rest) is kept as it is (see *Caveats*).

### Normals

A splat's normal is its thinnest axis (`thinnest_axis` in `project.wgsl`, closed-form
smallest eigenvector of the placed covariance), together with a *flatness*
(0 = ball or needle, 1 = disc). Contact shadows already weight by Lambert on
this axis blended by flatness.

- The sign is unknown, so the normal is turned to face the viewer. We see the
  front of a surface, and for thin double-sided things both sides get the light
  of the side we look at.
- Round splats (flatness 0) have no direction. They get the irradiance averaged
  over the sphere: the SH DC term for the sky, ¼ of the sun's. Flatness blends
  between that and the directional value.

### Calibration

The capture's absolute brightness is unknown. The reference sky is scaled so a
surface facing up gets the same irradiance from it as from the current
environment map (before its intensity slider). So:

- loading any HDRI keeps roughly the capture's brightness for upward-facing
  surfaces, and changes only the light's direction and colour;
- environment intensity and the sun then brighten or darken the splats like the
  meshes;
- a **Captured light** multiplier (Lighting tab) corrects scenes captured in
  brighter or dimmer light than assumed.

Relit colours may go above white. They are clipped only after exposure, so
lowering the exposure brings a sunny relight back into range.

## Stages

1. **Sky + sun gain, no shadows.** Global toggle in the Lighting tab, a per-layer
   *Relit* setting (default on, saved in projects), the gain in `shade`
   (`splat.wgsl`), and the caveat reporting below. Every splat facing the sun is
   lit, so a strong sun looks flat; the default stays soft.
2. **Sun shadows from splats** (done). With *Hard shadows* on, a 4096² depth map
   along the sun covers the scene's sphere (`edit::scene_sphere`, cached per
   revision → `Relight::shadow_region`). Splats of casting layers (contact
   shadow *Casts*) are drawn into it with the sky occluder pipeline
   (stochastic alpha, `sky.z` = 3: every splat, no candidate list), only when
   the splats or the sun change. Meshes are drawn on a copy of it, when they
   move. Relit splats look their center up in `cs_project` (3 × 3 filtered
   compares, bias 2 × their extent along the sun + 2 texels) and lose the sun
   term in shadow. The mesh shader samples the same map in place of its own, so
   splats shadow meshes too. On the house scan (57 units across, 1.4 cm texels)
   the house, trees and fence cast clean shadows, and lit grass has no visible
   acne.
3. **Sky occlusion (AO / bent normal) per splat** from the contact-shadow
   machinery's 64 sky directions, so a directional sky (bright zenith, sunset
   side) darkens crevices and sides facing away. Under the overcast assumption
   this is a refinement: without it a uniform sky in gives the capture back.

## Caveats and how the UI surfaces them

Relighting assumes matte surfaces lit by an overcast sky. The UI tells users
where that doesn't hold, by measuring it rather than relying on a generic
disclaimer:

- **View-dependent splats** (reflections, shiny materials). Their SH rest holds
  highlights and sky reflections at fixed places, and relighting can't move
  them. The Lighting tab lists relit splat layers whose opacity is more than
  5 % in view-dependent splats (`gw_core::relight::layer_reports`: sampled; the
  measure of the *View-dependent color* attribute above 0.15, which a matte
  marble statue's 95th percentile stays under), e.g. "⚠ Car: 18 %
  view-dependent: relit as matte, highlights stay". It's measured only while
  relighting is on and the document changed, so other edits pay nothing. Select
  them with the *Shiny* preset of Select by Attributes.
- **Captures that weren't overcast.** Their baked sun shadows and shading stay and
  clash with the new sun. Not detected yet: a fit of luminance against normal
  direction would find a directional key light, but the normal's sign is
  ambiguous without the capture cameras. The tooltip says so.
- **Sky splats.** These are light sources, not lit surfaces. Turn *Relit* off
  for a sky layer, or select them (Sky preset) and split them into their own layer.
- **Foliage and translucent material.** Their normals are only approximate.

## Not planned yet

- Moving or removing captured highlights (would need a specular/diffuse split of
  the SH, which overcast captures barely have anyway).
- De-lighting non-overcast captures (shadow removal).
- Relighting the environment capture ("Capture from splats" always uses the
  splats as captured).
