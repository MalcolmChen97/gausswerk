# Testing

- GPU tests run on a test-only device (gw-gpu's feature `testing`, which turns on wgpu's
  default backends) and skip when no adapter exists. `GW_TEST_FALLBACK_ADAPTER=1` runs them
  on WARP; `WGPU_BACKEND=dx12` etc. picks a backend. Each test binary shares one device (`gw_gpu::testing::device()`,
  `shared_gpu()` in the app tests, both a `OnceLock`): creating a Vulkan device while other test
  threads create or use theirs intermittently deadlocks on NVIDIA, even with creation behind a
  mutex. New GPU tests must use those helpers and never create a device.
- CI (`.github/workflows/ci.yml`, on pushes to main that change more than docs, and on pull
  requests): fmt, `cargo deny` (advisories only warn), clippy with `-D warnings` (the
  workspace, the app with its optional features, the web build), Gausswerk's own lints
  (`scripts/lints.sh`, on the desktop's build and the web's) and their tests, the app without default
  features, and the workspace's tests with `gausswerk/wasm-plugins` in one
  build. Linux only, to save a private repo's minutes; Windows-only tests (`fxc_tests`) run
  locally. The runner has no GPU, and `WGPU_BACKEND=metal` makes sure no software rasterizer
  is found either, so every GPU test skips: they run locally. Most of a run is the cold
  build; later runs reuse main's cache (`Swatinem/rust-cache`).
- `gw-io/tests/malformed_files.rs`: every reader (PLY splats and meshes, SPZ, `.splat`, SOG
  and its entries, projects and their entries, GLB, OBJ and MTL, COLMAP text and binary)
  against ~2,000 broken copies of a small valid file each: cut short, bytes changed, huge
  counts in headers, numbers in text replaced. A reader may refuse them, never panic, and
  never ask for more than 256 MB at once (a capped global allocator, which names the case
  and prints a backtrace before the binary aborts). Fixed seed, ~2 s.
- `gausswerk/src/app/tests.rs` and `tests/*.rs` (a module per area: selection, shell,
  camera, transform, layers, meshes, lighting, output, tools, third-party plugins; the shared
  helpers in `tests.rs`): end-to-end UI tests with `egui_kittest` (real app, wgpu,
  simulated input; selection, fly, gizmos, themes, duplicate/paste/layers/merge, import,
  hide/lock with rendered-pixel checks, GPU capacity across undo/redo; with
  `--features wasm-plugins`, the example sandboxed plugin's panel, format, jobs and tools, built into
  `target/wasm-example-tests`). The app runs in a 1200 × 800 window in its default
  (Floating) theme: in a smaller one, tools and options scroll out of sight, and a
  click at a hidden button's rect lands on what covers it. `cargo test -p gw-plugin-wasm` needs no GPU: it draws
  sandboxed panels with egui_kittest alone, reads and writes files with their formats,
  runs their jobs on threads of their own, applies and undoes their edits, and drives
  their tools with simulated pointer input. It runs two
  guests: `plugins/wasm-example` for what plugins do, and `plugins/wasm-tests` for what the
  host has to stop, refuse or answer that no example would show. The panics `wasm-tests`
  prints are meant.
- Real-scene tests and timings are `#[ignore]`d; run one with `cargo test --release -p <crate>
  -- --ignored --nocapture <name>` and the variables it needs (its `ignore` reason names
  them; the optional ones are read at its top). `GAUSSWERK_TEST_SHOTS=<dir>` saves frames
  where a test draws any. Memory: the house scene (19.8M splats) peaks at ~9.6 GB in
  `large_scene_selection_timing`, its project at ~5 GB in `real_project_pick_latency` and
  ~3 GB in `real_project_contact_shadows`; check before running one beside other work.

  | Crate | Test | Variables |
  |---|---|---|
  | gausswerk | `large_scene_selection_timing` (selection, transforms, duplicate, hide) | `_PLY` |
  | gausswerk | `large_scene_paint_timing` (frame times of a brush selection, a Paint stroke and Blend strokes, and from release to the edit; `RAYON_NUM_THREADS=1` for one thread) | `_PLY` |
  | gausswerk | `real_scene_walk`, `real_scene_relit` | `_PLY`, `_UP` (+z for the house), `_UNITS` |
  | gausswerk | `real_project_pick_latency`, `real_project_contact_shadows` | `_PROJECT` |
  | gausswerk | `real_mesh_renders` (DamagedHelmet works) | `_MESH`, `_HDRI`, `_UP`, `_YAW`, `_PITCH`, `_ZOOM` |
  | gausswerk | `real_splats_to_mesh` | `_SPLATS`, `_RES`, `_MODE`, `_FIT`, `_SIMPLIFY`, `_ZOOM`, `_PITCH` |
  | gausswerk | `real_splats_decimate` (PSNR over the pixels showing splats) | `_SPLATS`, `_SHARE`, `_COLOR`, `_ZOOM`, `_TARGET`, `_PITCH`, `_YAWS`, `_REFINE` (`1`: through the panel, refining) |
  | gausswerk | `face_image_timing` | none |
  | gw-core | `selection_edit_timing` (`--test edit_timing`, CPU only) | `_TIMING_SPLATS` (20M, ~1.2 GB) |
  | gw-core | `face_selection_timing` | none |
  | gw-io | `real_capture`, `real_export` | `_CAPTURE`, `_EXPORT` (an empty folder) |
  | gw-io | `real_project_round_trip` | `_SPLATS`, `_SH3_LAYER` |
  | gw-render | `real_view_depth` | `_SPLATS`, `_CAPTURE`, `_SIZE`, `_VIEWS` |
  | gw-render | `real_mesh_with_views` | `_PROJECT` or `_SPLATS`, `_CAPTURE`, `_LAYER`, `_CELLS`, `_REFERENCE`, `_OUT` |
  | gw-render | `real_mesh_shots`, `real_mesh_diff` | `_MESHES` (`a.ply;b.ply`), `_CAPTURE`, `_VIEW`, `_BACK`, `_DIFF`, `_OUT` |
  | gw-render | `histogram_timing`, `contact_shadow_timing` | `_SPLATS_N` |
  | gw-gpu-train | `timing_a_step_at_a_million_splats` (Refine's kernels, stage by stage) | none |
  | gw-plugin-capture | `real_frame` | `_SPLATS`, `_CAPTURE` |
  | gw-plugin-mesh-to-splats | `refining_at_a_chosen_size` (a bake refined against its views, measured on 32 views from all around and 32 from closer that it never trains on, by how far behind the surface the splats are and by how much of the mesh the splats on its visible surface cover alone; 8–12 GB at the defaults on real meshes) | `_REFINE_MESH` (a mesh file instead of the box), `_REFINE_SPLATS`, `_REFINE_OVERSAMPLE`, `_REFINE_STEPS`, `_REFINE_VIEWS`, `_REFINE_CLOSE` (close-up views besides; both follow `_REFINE_STEPS` otherwise), `_REFINE_SIZE`, `_SHOTS` |
  | gw-plugin-fill | `large_fill_timing` | none |
  | gw-plugin-paint | `long_stroke_timing` (weighing a stroke's hits; `RAYON_NUM_THREADS=1` for one thread) | none |

  `_X` is short for `GAUSSWERK_TEST_X`. Benchmarks outside the tests:
  `gw-render/examples/render_bench.rs` (a `.gwproj`'s saved camera, GPU timestamps;
  `RELIGHT=1`, `UNCHUNKED=1`, `FILE_ORDER=1`), `gw-render/examples/edit_bench.rs` (edits, undo, what the history
  keeps and uploads, on a `.gwproj` or a scene of its own; `REPEATS`), `ops/collision/examples/collision.rs` (walk tiles around a file's middle;
  `ALL=1` for every tile), and `gw-io`'s examples (`inspect`, `convert`, `sh_bands`).
- Driving the web app (`automation.rs`, feature `automation`:
  `crates/gausswerk/web.sh serve --features automation`): `window.gausswerk` reads the UI through egui's
  AccessKit tree, queried with `kittest` as the egui_kittest tests do (an egui `Plugin` copies
  each frame's tree, which eframe's web runner otherwise drops, and adds queued input at the
  start of a frame). AccessKit is on from start-up in that build (~1 ms per 1000 widgets
  natively). Coordinates are in points (CSS pixels at zoom 1). From the console:
  - `gausswerk.nodes(filter?)`: the matching nodes as `{role, label, value, rect, disabled,
    focused, toggled, selected}`. A filter has any of `label` (exact), `contains`, `role`
    (AccessKit's, camelCase, as egui maps its widgets in `Response::fill_accesskit_node_from_widget_info`:
    `"button"` (menu entries and selectable labels too), `"checkBox"`, `"slider"`,
    `"spinButton"` (drag values), `"textInput"`, `"comboBox"`, `"window"`) and `value`.
  - `gausswerk.click(target, {button, modifiers}?)` and `drag([from, to], ..)`: a target is
    a label, a filter matching one node (else it throws, saying how many matched), or
    `[x, y]`. `button`: `"primary"`, `"secondary"`, `"middle"`; `modifiers`: any of
    `"alt"`, `"ctrl"`, `"shift"`, `"command"`. A drag moves in 10 frames.
  - `gausswerk.key("Enter", {modifiers}?)` (egui key names: `"A"`, `"Escape"`, `"F2"`, ..),
    `gausswerk.type("text")` (into the focused field: click it first), and
    `gausswerk.events([...])`: raw `egui::Event`s in serde's JSON, e.g.
    `{"MouseWheel": {"unit": "Line", "delta": {"x": 0, "y": -3}, "phase": "Move",
    "modifiers": {"alt": false, "ctrl": false, "shift": false, "mac_cmd": false,
    "command": false}}}`.
  - Actions queue input, a batch per frame, and return a promise that resolves two frames
    after the last (a menu's first frame only sizes it). `gausswerk.frames(n = 1)` waits for
    frames (egui passes): poll `nodes` with it to wait for a job, e.g. until no progress bar
    or spinner shows: `while (gausswerk.nodes({role: "progressIndicator"}).length) await
    gausswerk.frames(10)`.
- DX12 without `dxcompiler.dll` (the usual case) compiles shaders with FXC, which refuses
  some HLSL that DXC, Vulkan and WebGPU take: a dynamically indexed array inside a struct
  can't be written (`X3500`), and a shader that does doesn't build on DX12. `gw_gpu::testing::fxc`
  (Windows only, no GPU) translates every entry point to HLSL with naga as wgpu
  does and compiles it with `d3dcompiler_47.dll`; a new shader module goes into
  its crate's test of them (gw-render's `fxc_tests`).
- Don't drive the native app with OS-level input (SendInput/PostMessage): it can hit other
  windows, and posted messages don't work anyway (winit sees the real cursor leave).
