# Working on the GPU

[← Plugin guide](../plugins.md) · Compiled-in plugins

Work over millions of splats belongs on the GPU. You don't need to know wgpu for it: write a small rule in
WGSL, and the app runs it for every splat.

## Running a rule on the GPU

A rule is a function that says whether to keep splat `i`:

```rust
const ABOVE: &str = "
fn keep(i: u32) -> bool {
    let up = param(0u);
    return dot(splat_position(i), up.xyz) > up.w;
}
";

let filter = ShaderFilter {
    source: Arc::clone(&self.source), // ABOVE, kept in an Arc
    params: vec![up.extend(height).to_array()],
};
ctx.select_by_filter(filter, SelectionMode::Set, "Select Above Height");
```

**Put what changes in `params`**, not in the source. Each distinct source is compiled once.

**If it doesn't compile**, it selects nothing, and a notice shows the error with its line number.

`height_panel.rs` selects, measures and colors splats this way.

### What a rule can read

| Helper | Gives |
|---|---|
| `param(k)` | Parameter `k`, up to 16 of them, each a `vec4<f32>` |
| `splat_count()` | How many splats there are |
| `splat_position(i)` | The center, in the world |
| `splat_local_position(i)` | The center, in its layer |
| `splat_color(i)` | The base color, 0–1, with the layer's color adjustment |
| `splat_opacity(i)` | The opacity, as seen |
| `splat_covariance(i)` | The shape in the world, a `mat3x3<f32>` |
| `splat_selected(i)` | Whether it's selected |
| `splat_layer_index(i)` | Its layer's index |
| `splat_transform(i)` | Its layer's space to the world's, a `mat4x4<f32>` |

They're in `crates/gw-render/src/filter.wgsl`. Two limits:

- **Ask `splat_color` only for the splat you're called for.** In very large scenes, others may come out
  black.
- **Names starting with `gw_` or `splat_` are the app's.** A rule that uses one that isn't above doesn't
  compile, nor does one that binds buffers. Don't redefine WGSL's own functions either, such as `mix`.

### A number per splat

A `ShaderValues` defines `fn value(i: u32) -> f32`. Ask for it with `ctx.ask(id, Request::Values(shader))`,
and [the answer](background.md#asking-and-hearing-back) has a number for each of the document's splats. Those
a rule isn't asked about are NaN.

The values come back to the CPU, so ask when the user does something, not every frame.

### A color per splat

A `ShaderColors` defines `fn color(i: u32) -> vec4<f32>`: a color, and how much it replaces the splat's own.
Set it with `ctx.set_splat_colors`.

It changes only how the scene is drawn, so there's nothing to undo.

- **A panel's colors go when it closes.** Set them again when it opens.
- **A tool's, menu item's or frame hook's** stay until they're set again.
- **All plugins share one set.** Before you set `None`, compare `ctx.splat_colors()` with yours.

## Drawing the splats from a camera

`ctx.run_view_job` draws the splats from cameras you give, then runs a job on the images:

```rust
let cameras = vec![ViewCamera::look_to(eye, dir, up, fov_y, 512, 512)];
let request = ViewRequest {
    layers: Some(vec![layer]), // None: as the viewport shows them
    ..ViewRequest::new(cameras, ViewOutput::Color)
};
let handle = ctx.run_view_job(
    "Measure Coverage",
    request,
    // On the UI thread, as each view comes back: keep what you need, cheaply.
    |_index, image| image.into_color().expect("drawn in color"),
    // In the background once all are in, like run_job's work.
    move |views, progress| {
        let covered = views[0].pixels.iter().filter(|p| p[3] > 0.5).count();
        progress.set(1.0)?;
        Ok(JobOutput { message: format!("{covered} pixels covered"), ..Default::default() })
    },
);
```

### What to draw

| `ViewOutput` | Draws |
|---|---|
| `Color`, `Depth` | The splats as captured: placed and cropped, without the scene's lighting, exposure or tints |
| `Shown { transparent }` | The scene as the viewport shows it, lit and with its meshes, but without the grid and handles. `transparent` leaves out the background |

`Shown` gives a `ShownView` of 8-bit sRGB pixels, from `into_shown()`. Render Image saves one.

For the cameras of a capture's photos, see `gw_io::capture::CaptureViews`, which Mesh from Splats uses.

### Many views

When they don't all fit in memory, as for a video, `ctx.run_view_stream` hands them over one at a time:

```rust
ctx.run_view_stream("Render Video", request, move |frames, progress| {
    let count = frames.len() as f32;
    for frame in frames {
        let (i, image) = frame?;
        // ... use the image, then let it go
        progress.set((i + 1) as f32 / count)?;
    }
    Ok(JobOutput::default())
});
```

The app draws only a few views ahead of your work. Read `crates/plugins/output/src/video.rs`.

<details>
<summary>Work that has to be on the UI thread</summary>

The browser's video encoder answers through the page's events, which a job never sees.
`ctx.run_view_job_on_ui(name, request, work)` is for that. Its `work` is a `ViewsOnUi`:

- `view` gets each view, in order, as it's drawn;
- `ready` holds drawing back while it's behind;
- `finish` is called once a frame after the last view, until it returns the job's output.

Keep each call short, as the interface waits for it. `gw_io::video::ON_UI_THREAD` says whether video
needs this.

</details>

<details>
<summary>How the app hands views over</summary>

Behind both is a `ViewSink`. `ViewSink::start` gives the app the work to start, and `ViewSink::ready` says
whether it has taken what it was handed. For one on the UI thread, `ViewSink::on_ui` says so, and the app
polls it with `ViewSink::poll_finish`. The calls above make it for you.

</details>

## Training splats to look like others

A job can return `JobOutput::refine(SplatRefine::new(parts, then))` instead of an edit. The app then trains
splats on the GPU until they look like their target.

1. **Each `RefinePart`** has the splats to train, the target splats, and a `RefineRequest::new(cameras)` with
   where to look from.
2. **The app trains them** against views of the target.
3. **`then`** runs in the background with the `Refined` splats: which are left, and PSNR before and after. It
   returns the job's output.

Decimate refines its merged splats against the originals this way
(`crates/plugins/decimate/src/refine.rs`). The kit's `views` places the cameras:

| | |
|---|---|
| `cameras_around` | All around a box |
| `cameras_closer` | Closer in, outside a `Surface` (`of_mesh` or `of_points`) |
| `close_distance` | How far from it those are |
