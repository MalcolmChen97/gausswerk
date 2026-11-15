# Primitives, Fill Holes and Decimate

- Primitives (Primitives panel, `gw_plugin_primitives::PrimitivesPanel`; generator in `gw_core::primitive`):
  Plane / Disc / Box / Sphere / Cylinder made of flat splats, for patching holes. `Shape::surfels`
  samples the surface (grid, Vogel spiral, Fibonacci sphere; jitter breaks the pattern),
  `surfels_to_cloud` makes splats (in-surface σ = 0.7 × spacing closes the surface, SH DC only).
  Colors: solid, the selection's average, or "Texture" = random opacity-weighted selected splats
  (`SelectionSample`). With a selection it's placed in its principal frame (planes at the
  median height, sized to its 2–98 % percentile bounds (`SelectionSample::bounds_in`), spacing from its median splat size), else at the camera
  target (`EditorContext::camera`). Selected mesh faces count as selection too:
  `SelectionSample` then also takes points spread evenly over them (triangles by area,
  uniform inside; half the sample each with splats too; colors as shown, textures left out;
  without splats the spacing aims at ~20k splats over their area), and the frame is the
  transform target's (`Document::target_stats`, face corners included); the face selection is
  cleared with the splats'. It becomes a new layer whose transform holds the
  placement, and the selection is cleared so W/E/R move the layer in its own axes.
  Make → Mesh makes the same shapes as triangles instead (`Shape::triangles`,
  `primitive/mesh.rs`), as a mesh layer: one primitive with smooth normals on curved parts,
  sharp box edges, UV set 0, `MeshDetail` (Subdivisions per plane/box face edge, Segments
  around round shapes; discs in rings of `segments / 8`), winding fixed per triangle from the
  vertex normals. One color (Solid or Average; sRGB → linear `base_color`), roughness 0.8,
  planes and discs double-sided. For stand-ins such as Outer Shell blockers.
- Fill Holes (panel `gw_plugin_fill::FillPanel`, algorithm `gw_plugin_fill::fill::fill_holes`): treats the
  selection as a height field over its principal frame (Y = normal) and inpaints on a grid.
  Footprints (widened ½ cell, opacity compensated) give per-cell coverage, height and colour;
  heights are found coarse to fine with a shrinking band around the surface so floaters drop out.
  Holes = coverage < threshold (enclosed only by default: flood fill from the grid edge). Heights
  and base colours are interpolated by push-pull (coarse confidence = *average* weight, else faint
  floater coverage adds up), plus a random nearby covered cell's detail (colour − 5×5 mean). Holes
  and a 2-cell ring get one splat per cell (`surfels_to_cloud`) turned to the surface, with
  α = 1 − (1 − target)/(1 − coverage) to top up. New layer with the frame as its transform; the
  selection stays so undo + refill with other settings is quick. ~1.1 s per 1M selected (release),
  as a background job: `FillSource::gather` on the UI thread, `FillSource::fill` in the job.
- Decimate (panel `gw_plugin_decimate::DecimatePanel`, algorithm `gw_op_decimate`): merges the selection
  or all visible unlocked splats down to a budget (`Budget::Share` / `Count`), within each layer.
  Rounds: k-d tree (`gw_core::kdtree`, 8 nearest) → each group's cheapest partner by Runnalls'
  cost (mass × log-det growth of the moment-matched covariance, regularized for flat splats, +
  `color_detail` × the same for color variance; mass = α × surface area) → cheapest pairs merge
  greedily, ≤ 25 % of groups per round. Then each group's splat is refit to its *coverage*
  (`fit_to_coverage`: members composited `1 − ∏(1 − αG)` on a 13² grid in the merged plane;
  moments of that, widened where α would pass 0.99): plain moment matching left a pockmarked
  surface (a Gaussian is peaked where a tiled patch is flat). That alone still made polka dots
  on bakes (overlapping merged splats composite, so a wall of 10:1 merges dipped to 0.85
  coverage between centers, 0.93 mean), so `decimate/fit.rs::refine` then fits them *together*:
  per merged splat, the originals of it and its 24 nearest kept splats that `stands_in` (same
  layer, display color within 0.1, center within 0.1 × grid half size of its plane; without
  that gate the statue's reeds became bright smears, −4 dB) are composited on its grid (13²
  over ±5σ, weighted by a 3σ window) as the target, the neighbours as they are now as the
  model, and its offset, in-plane log-σ/angle and opacity solved by Levenberg–Marquardt
  (analytic Jacobian, 6 steps, pull 0.05 per parameter back to the start, σ ≥ ½ sample, 2.5σ
  stays on the grid: unbounded growth spilled over surface edges). 2 rounds of passes over a
  greedy coloring of the neighbour graph (all at once = Jacobi oscillated: neighbours all grew
  into a gap, then all shrank). Wall: 0.96 min / 0.98 mean (`a_decimated_wall_stays_solid`).
  It keeps per-point coverage, not the total (a lone merge may be 5–10 % off).
  `DecimateSplats` overwrites one
  splat per group and flags the rest DELETED; SH rest is averaged in `apply` (the job copies no
  SH). Nymphs statue (600k, SH 3): 10 % in ~1.8 s (0.65 s before `refine`), 36.6–38.5 dB PSNR
  full view / 32.6–34.0 dB close up (before `refine`: 36.3–37.9 / 32.8–34.4)
  (`real_splats_decimate`, ignored; `GAUSSWERK_TEST_SHARE`, `_COLOR`, `_ZOOM`); 2 % still
  recognizable, ~31 dB. `gw-io` example `decimate` (in out share|count).
