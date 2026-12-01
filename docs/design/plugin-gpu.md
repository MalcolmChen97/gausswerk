# GPU work for plugins

Plugins run per-splat WGSL (filters, values, colors), draw lines, markers and meshes in
the scene, and draw the splats from cameras of their own (`run_view_job`). This note is
about the seams still open, and what stays in the renderer and why.

## Why not hand plugins wgpu

A callback with the device, queue and splat buffers isn't the seam to add:

- **It doesn't move features out:** they need the renderer's own passes (the sort and
  projection, the scene's lights and shadow maps), not an empty device.
- **It ties every plugin to wgpu's version,** which breaks its API about every three
  months.
- **Sandboxed plugins can't use it,** and a plugin's mistake (an unvalidated shader, a
  too-large buffer) panics wgpu or loses the device for the whole app.

So a plugin says what it wants (WGSL against helpers, a request of plain data), and the
renderer runs it, checks it and hands back plain data. Such seams can be offered to
sandboxed plugins through the WIT contract.

## Seam 1: views of the splats (done)

`ctx.run_view_job` (`gw-render/src/views.rs`, data types in `gw_core::views`; see
`docs/plugins.md`, "Drawing the splats from a camera"). The lighting plugin's environment
capture and `gw_io::capture::CaptureViews` (capture, splats-to-mesh) run on it. Other uses
it opens: comparing a capture's views with its photos, thumbnails, turntables.

Open: for sandboxed plugins, a job kind with cameras in and images (`list<f32>`) out.

## Seam 2: a deform snippet (waiting)

Two ways to move the lattice preview (`ctx.preview_lattice`, its WGSL in `project.wgsl`)
into the lattice plugin:

- **A snippet:** WGSL `fn deform(i: u32, p: vec3<f32>) -> vec3<f32>`, with the renderer
  working out the Jacobian by finite differences. `place_splat` runs in three pipeline
  families (projection, `pick.wgsl`, `select.wgsl`), so each deform source means three
  variants, validated with naga and FXC, cached, with an error path, and a test that the
  preview matches the command.
- **A displacement field:** a grid of offsets the plugin works out on the CPU, sampled by
  the renderer. No variants, any deformation, but only as fine as the grid, and one more
  binding in those passes.

Decided: the lattice stays as it is until a second feature previews a
deformation (a bend, twist or warp tool), which would also show which way fits.

## What stays in the renderer: the bake

Shading points with the scene's lights is the renderer's job, as `pick` is. A seam
handing back a value per point per direction would be about 100 MB per batch of 65k
samples at the bake's 288 directions, since the SH fit must run next to the shading. Until
a second feature needs the scene's lighting at points, `bake_mesh` stays a request the
renderer answers; its sample placement (`gw_core::bake`) stays shared.

## Later: general compute kernels

A plugin-defined compute pass (its own buffers and dispatch size) for what per-splat
snippets can't do: neighbour searches, iterative solvers, image processing. Built the same
way when a feature asks for it: buffers the app allocates within the device's limits, WGSL
against helpers, checked with naga, results read back as plain data.
