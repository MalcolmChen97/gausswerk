# Lighting, relighting and contact shadows

- Lighting (settings `gw_plugin_api::LightingSettings`, in `EditorContext::lighting`; the
  Lighting panel `gw_plugin_lighting::LightingPanel`, category Setup; app side `gausswerk/src/lighting.rs`
  turns them into `gw_render::Lighting`/`Relight` with `to_render`/`relight`; persisted, and in
  projects): environment map (File →
  Environment map…, or dropped .hdr/.exr; default procedural sky), intensity, rotation, show
  as background (+ blur), sun azimuth/elevation (relative to the map; "Match environment" aims
  it at the map's brightest spot), intensity, colour, hard shadows, exposure, tone mapping.
  Exposure also applies to splats by default ("Exposure applies to splats too":
  `FrameParams::exposure`, `occlusion.y` in `splat.wgsl`, linear light, clipped at white); tone
  mapping is meshes only (PBR Neutral is identity below ~0.76, so it matches splats best).
  Lights meshes only. "Load HDRI…" is `ctx.open_dialog(OpenMode::Environment)`, "Default sky"
  `ctx.set_environment(None)`. "Capture from splats" (a view job,
  `ctx.run_view_job` with six `ViewOutput::Color` cameras from `capture::face_cameras`, the
  panel following it with `PanelJob`; cancellable): the captured splat layers (shown, not
  mesh, `contact_shadows.captured`: `ViewRequest::layers`) seen from the middle of the
  visible meshes (else the camera target) become the environment map: six 256² cube faces
  drawn by `gw_render::views` (the normal splat pipeline, contact shadows off, several a
  frame, each submitted at once and read back async; works on the web), decoded there to
  linear light (premultiplied; sRGB vs non-sRGB targets, BGRA swapped); then resampled into a
  1024 × 512 equirect in the job (`capture::panorama`, in the plugin), over the base (the
  environment the panel's last capture was made over if that capture is still in use, else
  the one in use, or `gw_core::environment::default_sky`; turned as it was) where coverage
  < 1. The job's `then` sets it. Stored with only the up axis as its
  rotation (the map rotation setting is reset to 0), saved in projects like a loaded HDRI.
  `HdrImage::sample` looks an equirect up by direction. Outliner panel (`gw_plugin_outliner::OutlinerPanel`): the active mesh layer's node
  tree with per-node visibility (a `SetLayer` with the changed scene).
- Relighting (Lighting tab "Relight splats", off by default; design + stages in
  `docs/design/relighting.md`; `gw_render::relight`): relit splat layers (`Layer::relit`, default
  on, off for baked mesh splats, Layers panel, saved in projects; `LayerGpu::params.w`) get their
  SH DC color × gain in linear light, gain = (environment SH9 × intensity + sun·N·L/π) / (CIE
  overcast reference SH9 × level); level makes up-facing irradiance match the environment map
  (before its intensity) × "Captured light". Normal = `thinnest_axis` (now in `project.wgsl`)
  turned to the viewer; round splats get the sphere average (DC, ¼ sun), blended by flatness.
  SH rest is kept. Relit splats are lit and shown like meshes: exact sRGB decode, gain, contact
  shadow and exposure in linear light, then `display_color` (`tonemap.wgsl`, prepended to
  `splat.wgsl`) with `Relight::tone_mapping` (`params.w`); unrelit splats keep gamma 2.2 + clip. `FrameParams::relight` (app:
  `LightingSettings::relight`, env SH cached in `IrradianceCache`). Caveats measured, not just
  stated: `gw_plugin_lighting::relight::layer_reports` (sampled, 2 passes) → share of opacity in splats with
  `view_dependence` > 0.15 (a matte statue's 95th percentile was 0.13), warned in the Lighting
  tab above 5 %. `render_bench` takes `RELIGHT=1`. Sun shadows (`scene/sun.rs`, `splat/sun.rs`;
  with Hard shadows and `Relight::region` = the app's cached `scene_sphere`, or without
  relighting `Lighting::splat_shadow_region` (the same sphere) while a shown splat layer casts
  and there is a mesh, so unrelit splats shade meshes): a 4096²
  Depth32 map of casting splat layers (occluder pipeline, `sky.z` = 3, redrawn
  only on splat/sun changes; both maps draw `GpuSplats::relight_list` indirectly: shown splats
  of casting or relit layers, listed by `sky_light.wgsl`'s `list` when `SplatKey` changes,
  `SceneRenderer::list_relight_splats`), copied and the casting meshes drawn on top when they change
  (version → `Relight.shadow.w`, so `cs_project` reruns). `cs_project` binds it as group 2
  (`sun_map`; stand-ins `no_sun`/`no_sun_project`), relit splats test their center
  (`sun_visibility`, 3 × 3 PCF). The mesh shader uses the same map then, so splats shadow
  meshes. Sky occlusion (`scene/sky_light.rs`, `splat/sky_light.rs`, `sky_light.wgsl`;
  Lighting tab, on by default, `Relight::sky_occlusion`): 64 hemisphere directions over
  `Relight::region`, 2 per frame (32 frames a run; viewport repaints while busy), 1024² maps of casting splats
  (`draw_casting_occluders`, one uniform slot per map) + meshes; per listed relit splat 16-bit sums →
  open share + octahedral bent normal in an R32Uint texture (4096 wide; group 2 binding 2,
  `sky_open`). Gain = (A·E_sky(bent) + sun) / (A·E_captured(bent)), A floored at 0.2: A cancels
  for the sky, so only the sun/sky balance changes. Restarts on splat changes but not on
  selecting or locking, like contact shadows (`SplatKey` in `scene/sun.rs`, shared by all three
  maps: `GpuSplats::placement`, bumped by splat writes, count changes and state writes that
  change more than the selected/locked flags (`StateHashes`: an FNV hash per 1024-splat dirty
  chunk; a write of part of a chunk counts as a change); the full `generation` only while a
  transform or lattice preview moves the selection). Timing (`render_bench RELIGHT=1`, house project, 23.5M splats on the GPU
  / 9.9M shown, RTX 4070 Ti SUPER, quiet GPU): per frame +0.2–0.4 ms of shading (lookups), draw
  unchanged; sun map 15.5 ms incl. listing (9.3 ms with only the shown splats uploaded); sky
  occlusion 32 frames × 12.4 ms (11.9 ms), 0.41 s per run (before the list and 2 directions per
  frame: sun map 21.8 ms, 16 frames × 52 ms). `real_scene_relit` (ignored, `GAUSSWERK_TEST_PLY`) shoots the scene
  captured / relit / with and without sky occlusion / sun-only.
- Contact shadows (Lighting tab, off by default; `Lighting::contact_shadows`, strength + reach
  in mesh sizes; `gw_render::scene::occlusion`, `splat/sky.rs`, `sky.wgsl`): sky occlusion between
  meshes and splats, for overcast captures. 64 directions over the upper hemisphere (scene up =
  `env_rotation`ᵀ·Y), 4 per frame (`update_contact_shadows`, before `prepare`; the viewport
  callback asks for repaints while busy). Per direction: orthographic depth maps (512², the opaque
  meshes' box grown by ½ its size per side, fitted per direction (`sky_views`; texel per
  direction in `dirs.w` / `texels`), depth range = reach) of the meshes alone (shadow pipeline) and
  the splats alone (`fs_occluder`: stochastic transparency, each fragment kept with probability
  = its alpha by a PCG hash of splat, texel and direction (`SkyView::seed`), so translucent
  layers block as their combined opacity does and the noise averages over directions (a fixed
  alpha threshold left captured walls of translucent layers patchy); alpha < 0.05 dropped;
  center depth). Only splats a map
  sees take part: at a run's start `sky.wgsl`'s `cull` lists them (world box of all maps, then
  each map with a 3σ margin; atomic append), `args` writes indirect draw/dispatch arguments, and
  the occluder passes bind the list in place of the depth order. Splats (compute, `main`,
  per listed splat): darkening = Σ w·past_splats·(1 − past_meshes) / (Σ w·past_splats +
  bounce), w = Lambert on the thinnest axis blended by flatness, so occlusion by splats (already
  in the capture) cancels and only meshes add any. bounce = `BOUNCE` (0.5) × Σ w (every
  direction) × (1 − c)/(1 + c), c = |axis·up| (round splats: 1): the light from below the horizon,
  which no direction stands for and meshes above don't block. Without it a wall under eaves,
  which saw little sky, went black where a mesh blocked that little (house porch: blotches under
  the eave, the wall behind the porch black at the top; `walls_under_eaves_keep_their_bounce_light`,
  `real_project_contact_shadows` renders a project's view with/without and the darkening).
  Evened out over neighbourhoods (`pool` in `sky.wgsl`, after the last batch's `main`): each
  splat adds blocked/Σw and light/Σw, weighted by opacity × seen/Σw (so splats the capture half
  hides hardly count), trilinearly into the 8 cells around it (cells `POOL_TEXELS` = 4 mean map
  texels wide, `pool_cell`; a 2²¹-slot open-addressing hash table of key + two u32 sums × 4096,
  24 MB, cleared each run; captured and added layers keyed apart), then reads them back the
  same way: darkening = Σ blocked / Σ light around it, its own if no cell has light (full
  table). Splats facing different ways, or half hidden, no longer differ from their neighbours
  (house: the brick pattern in the darkening went; 8 texels (23 cm) bled past edges); test
  `contact_shadows_even_out_over_neighbours` (cells must be wider than the splat spacing). Cost
  not measurable in `contact_shadow_timing`. u16+u16 sums and a u32 Σ w per listed splat (the
  second word holds the splat's own darkening after the last batch), a darkening byte per splat (`sky_shade`,
  binding 8; cleared, then atomically ORed after the last batch) applied in linear light.
  Splat layers never widen the maps: only mesh bounds do. `contact_shadow_timing` (ignored)
  times a run on a big synthetic scene against an empty submission: 4M ground splats around a
  porch-sized mesh, RTX 4070 Ti SUPER, release: 0.6 ms for the first batch (with the cull),
  0.4–0.5 ms per batch after, 7 ms per run. Real scenes cost more where many splats are near the
  meshes (within reach): those are drawn into all 64 maps. Meshes: the merged maps (min, Depth16 array, `sky_merge.wgsl`) are
  sampled 64× per fragment (`sky_visibility` in `pbr.wgsl`; below-horizon light counts as open):
  the visible share of the cosine-weighted sky light and a bent normal (hemisphere mean `n`
  less the blocked directions; `sky_occlusion` carries the bend over to normal-mapped normals),
  in `Surface::sky`: diffuse env = irradiance(bent) × visible, reflections × Lagarde's specular
  occlusion (`contact_shadows_light_meshes_from_the_open_sky`; the `Sky` uniform holds up to
  `MAX_DIRECTIONS` = 128 for the bake; viewport within 0.01 of a CPU ray cast). Results are double-buffered and swap in when complete; any
  change (`GpuSplats` id/placement, layers, previews, caster draws, up, reach) restarts;
  selecting or locking splats doesn't.
  ~70 MB GPU while on. Per layer (`Layer::contact_shadows`: `ContactShadowSettings` casts /
  receives / captured, Layers panel, saved in projects; `LayerParams` → `LayerGpu::params.z`
  bits `CONTACT_*`, `MeshDraw::casts/receives` → `Draw::params.y`): non-casting meshes aren't
  casters (nor in the bounds); the cull skips splat layers that neither cast nor receive; the
  occluder pass draws captured casting splats into the splat maps (`sky.z` = 1) and added
  (`captured` off) ones on top of the mesh maps (`sky.z` = 2, only if any); added splats are
  shaded like meshes (every direction counts, splat bias against the mesh maps).
