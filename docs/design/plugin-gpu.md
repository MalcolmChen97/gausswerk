# GPU work for plugins

Plugins can run per-splat WGSL (filters, values, colors) and draw lines, markers and meshes
in the scene, but a few built-in features still need GPU code in the app and the renderer
written for them alone. This is the plan for the seams that let those features live in
their plugins, and for what stays in the renderer and why.

## What was built in

Before step 1 (below), four features had GPU code of their own:

| Feature (plugin) | What it does on the GPU | What is the feature's own |
|---|---|---|
| Environment capture (lighting) | Draws the splats from the six faces of a cube with the normal sort and projection, reads the colors back (`gw-render/src/probe.rs`) | Where it's seen from, the faces, resampling them into a panorama over the environment loaded before (CPU) |
| View depth (capture, splats-to-mesh) | Draws the splats from a capture's views, blending depth instead of color, reads it back (`gw-render/src/view_depth.rs`) | Which views, how big, their cameras from COLMAP poses, cutting each map down to its surface, adding priors (CPU) |
| Mesh bake (mesh-to-splats) | Shades sample points with the mesh pass's own lighting (sun shadow maps, sky occlusion, the environment) from many directions and fits SH (`gw-render/src/scene/bake.rs`, `bake.wgsl`) | Spacing, roughness floor, the splats' style |
| Lattice preview (lattice) | Bends the selected splats inside the projection shader while a point is dragged (`project.wgsl`, also in `pick.wgsl`) | The lattice and its maths |

The app had a `ToolAction` for each (`CaptureEnvironment`, `RunViewJob` with a
`ViewDepthRequest`, `BakeMesh`, `PreviewLattice`), and its own code to drive them over
frames (`app/capture.rs`, `app/jobs.rs`).

## Why not hand plugins wgpu

The obvious seam is a callback with the device, the queue and the splat buffers, in which
a plugin records passes of its own. It isn't the one to add:

- **It doesn't move these features out.** Each needs the renderer's own passes, not an
  empty device: the depth sort and the projection (capture, view depth), the scene's lights
  and shadow maps (bake), the projection shader (lattice). They would stay in the renderer
  behind another name.
- **It ties every plugin to wgpu's version.** wgpu breaks its API about every three months,
  and egui-wgpu pins one; each upgrade would break every plugin that uses the device.
- **Sandboxed plugins can't use it**, and the web makes it harder: the device lives on the
  UI thread, buffers have per-device limits, and a plugin's mistake (an unvalidated shader,
  a too-large buffer) panics wgpu or loses the device for the whole app.

What works already is the other style: the plugin says what it wants (WGSL against a set of
helpers, a request with plain data), the renderer runs it and hands back plain data. The
seams below keep to it. They make no promise about wgpu, check what plugins hand them, and
can be offered to sandboxed plugins through the WIT contract.

## Seam 1: views of the splats

The renderer draws the splats from cameras a plugin gives and hands back each view as an
image, color or depth. The plugin owns everything around it: which cameras, what the
images mean, what to do with them.

```rust
// Cameras in the renderer's convention: right-handed, looking along −z, y up,
// Direct3D's 0..1 depth range (glam::camera::rh).
let faces: Vec<ViewCamera> = CUBE.iter()
    .map(|&(dir, up)| ViewCamera::look_to(center, dir, up, FRAC_PI_2, 256, 256))
    .collect();
let request = ViewRequest {
    layers: Some(captured),                 // these layers, shown or not
    ..ViewRequest::new(faces, ViewOutput::Color)
};
ctx.run_view_job(
    "Capture Environment",
    request,
    // On the UI thread, as each view comes back: keep it cheap.
    |_face, image| image.into_color().expect("asked for color"),
    // In the background once all are in, like a job's work.
    move |faces, progress| {
        let image = panorama(&faces, base, progress)?;
        Ok(JobOutput { message: "Captured.".into(), ..Default::default() }
            .then(move |ctx| ctx.set_environment(Some(Arc::new(image)))))
    },
);
```

- `ViewCamera { view, proj, width, height }`, with a `look_to` constructor for a
  perspective camera. Plugins with cameras of their own (COLMAP views) build the matrices.
- `ViewOutput::Color`: each pixel's linear color premultiplied by coverage, and the
  coverage, as `[f32; 4]` (`ColorView`). `ViewOutput::Depth`: depth along the camera's
  view direction blended like color, as `weighted` (depth × coverage, summed) and `alpha`
  (`gw_core::capture::depth::ViewDepth`, which divides them).
- `ViewRequest`, built from `ViewRequest::new(cameras, output)` with `..`: which layers
  (`None`: as the viewport shows them), only the selected splats, the Mip filter, the SH
  degree, and the share of the job's progress the rendering counts for.
- The splats are drawn as captured: placed and cropped as in the viewport, without the
  scene's relighting, exposure, contact shadows, tints or previews.
- It's a job like `run_job`: it shows in the status bar, can be cancelled, keeps the
  document from being edited while it runs, and fails at once if another job runs.
- The per-view closure turns each image into what the plugin keeps (a depth map cut down to
  its surface), so a job of hundreds of views doesn't hold every full image at once. The
  results reach the work in the cameras' order. They are erased behind a small trait
  (`ViewSink`) inside the API crate, so `ToolAction` stays free of generics.
- Each view must be 1 to the device's largest texture side (at least 8192) pixels wide and
  high; a request with a view outside that fails with a message. The renderer draws a few
  views per frame, each submitted on its own, reads them back without waiting, and decodes
  them (texture formats, 16- or 32-bit float targets) before the plugin sees them.

This is the renderer's existing machinery made general: `probe.rs` and `view_depth.rs`
become one module (`gw-render/src/views.rs`, `ViewRenders`) that knows nothing about cube
faces or captures. The data types are in `gw_core::views`, which the renderer and the API
share. What moves out:

- Environment capture moves into the lighting plugin: the cube faces, the panorama and the
  base environment under it. The plugin keeps the environment that was loaded before its
  capture, as the app does now. `ctx.environment` becomes an `Option<&Arc<HdrImage>>` so it
  can, and the default sky moves to `gw_core::environment` (the renderer and the plugin
  both use it). `ToolAction::CaptureEnvironment` and the app's `capture.rs` go.
- The capture-specific part of view depth moves next to the rest of the capture processing
  in `gw_io::capture` (`CaptureViews`): picking views (`ViewPick`), sizing the maps
  (`MapSize`), their cameras (`RenderCamera::view_camera`, in gw-core, was the renderer's
  `camera_matrices`), cutting each map down to its surface, then adding priors. The capture and splats-to-mesh plugins use it on the
  generic request. `ViewDepthRequest` leaves the API.

Other features it opens: rendering a capture's views to compare with its photos (PSNR),
thumbnails, turntables, depth from a plugin's own camera (measuring, placing).

For sandboxed plugins it maps onto the WIT contract later, as a job kind with cameras in and
images out (`list<f32>`). Not in this change: no sandboxed plugin needs it yet.

## Seam 2: a deform snippet

`ctx.preview_lattice(lattice)` becomes `ctx.preview_deform(ShaderDeform { source, params })`:
WGSL defining `fn deform(i: u32, p: vec3<f32>) -> vec3<f32>`, a selected splat's new world
position, with the filter helpers and `param(k)`. The renderer applies it in the projection
pass and works out the Jacobian that turns each splat's shape by finite differences (three
more calls), so a plugin writes positions only. The lattice plugin carries its Bernstein
maths as WGSL, and `project.wgsl` loses its lattice code.

It's less urgent than seam 1, and costs more than it looks. `place_splat` (in
`project.wgsl`, where the lattice is) runs in three pipeline families: the splat pass's
projection, the pick (`pick.wgsl`) and the brush and box selections (`select.wgsl`); the
filter and attribute shaders include it with previews off. A snippet means a variant of each
of the three compiled per deform source, each validated with naga and checked through FXC,
a cache and an error path like the filters' (a deform that doesn't compile previews
nothing), and the previewed positions must still match what the lattice's command does to
the document (a test compares them). What it buys is the lattice's WGSL (about 100 lines)
and `gw_core::lattice` moving into the lattice plugin, which is the only plugin that
previews a deformation.

Another way, with no shader of the plugin's: the plugin hands over a displacement field (a
grid of offsets over a box, worked out on the CPU from its own function), which the renderer
samples, and whose differences give the Jacobian. It needs no variants and works for any
deformation, but the preview is only as fine as the grid, so it can differ a little from
the command's result, and a 3D texture is one more binding in the passes above.

Decided (2026-11-15): the lattice stays as it is, with `ctx.preview_lattice` and its WGSL
in the renderer. Either seam waits until a second feature previews a deformation (a bend,
twist or warp tool), which would also show which of the two fits.

## What stays in the renderer: the bake

Shading points with the scene's lights is what the renderer is for, the same way `pick`
asks it for a surface. A seam that let a plugin do it ("shade these points from these
directions") would hand back a value per point per direction: about 100 MB per batch of
65k samples at the bake's 288 directions, since the SH fit has to happen on the GPU next
to the shading. Until a second feature needs the scene's lighting at points, `bake_mesh`
stays a request the renderer answers. Its sample placement (`gw_core::bake`) stays in
gw-core, which both the renderer and the plugin use.

## General compute kernels: later

A plugin-defined compute pass (its own input and output buffers, its own dispatch size)
would cover what per-splat snippets can't: neighbour searches, iterative solvers, image
processing. It's the right next seam when a feature asks for it, built the same way:
buffers the app allocates within the device's limits, WGSL against helpers, checked with
naga before the GPU sees it, results read back as plain data.

## Steps

1. **Views** (seam 1). Done. `gw-render/src/views.rs` replaces `probe.rs` and `view_depth.rs`;
   `run_view_job` takes a `ViewRequest` and two closures; the lighting plugin captures
   environments on it; `gw_io::capture::CaptureViews` serves the capture and
   splats-to-mesh plugins. `ToolAction::CaptureEnvironment`, `ViewDepthRequest` and the
   app's capture driver go. Tests: the renderer's (color and depth of a wall, through both
   target formats), the panorama's (CPU), and the app's existing capture and meshing ones.
2. **Deform** (seam 2), with a test that the preview matches the command. Not done: it waits
   for a second feature that needs it (above).
3. **Docs** with each step: `docs/plugins.md` ("Drawing the splats from a camera" came with
   step 1), "Not a seam yet", the CHANGELOG's Plugin API section.
