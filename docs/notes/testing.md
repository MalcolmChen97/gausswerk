# Testing

- GPU tests create their own device (dev-dependency `wgpu` with default backends) and skip
  when no adapter exists. `GW_TEST_FALLBACK_ADAPTER=1` runs them on WARP; `WGPU_BACKEND=dx12`
  etc. picks a backend. Each test binary shares one device (gw-render's test `device()`,
  `shared_gpu()` in the app tests, both a `OnceLock`): creating a Vulkan device while other test
  threads create or use theirs intermittently deadlocks on NVIDIA, even with creation behind a
  mutex. New GPU tests must use those helpers, never create their own device.
- CI (`.github/workflows/ci.yml`, on pushes to main that change more than docs, and on pull
  requests): fmt, `cargo deny` (advisories only warn), clippy with `-D warnings` (the
  workspace, the app with its optional features, the web build), the app without default
  features, and the workspace's tests with `gausswerk/wasm-plugins,example-plugin` in one
  build. Linux only, to save a private repo's minutes; Windows-only tests (`fxc_tests`) run
  locally. The runner has no GPU, and `WGPU_BACKEND=metal` makes sure no software rasterizer
  is found either, so every GPU test skips: they run locally. Most of a run is the cold
  build; later runs reuse main's cache (`Swatinem/rust-cache`).
- `gw-io/tests/malformed_files.rs`: every reader (PLY splats and meshes, SPZ, `.splat`, SOG
  and its entries, projects and their entries, GLB, OBJ and MTL, COLMAP text and binary)
  against ~2,000 broken copies of a small valid file each: cut short, bytes changed, huge
  counts in headers, numbers in text replaced. A reader may refuse them, never panic, and
  never ask for more than 256 MB at once (a capped global allocator, which names the case
  and prints a backtrace before the binary aborts). Fixed seed, ~2 s. What it found and
  how each was fixed is in `files.md`, "Broken files".
- `gausswerk/src/app/tests.rs` and `tests/*.rs` (a module per area: selection, shell,
  camera, transform, layers, meshes, lighting, tools, third-party plugins; the shared
  helpers in `tests.rs`): end-to-end UI tests with `egui_kittest` (real app, wgpu,
  simulated input; selection, fly, gizmos, themes, duplicate/paste/layers/merge, import,
  hide/lock with rendered-pixel checks, GPU capacity across undo/redo; with
  `--features wasm-plugins`, the example sandboxed plugin's panel, format, jobs and tools, built into
  `target/wasm-example-tests`). The app runs in a 1200 × 800 window in its default
  (Floating) theme: in a smaller one, tools and options scroll out of sight, and a
  click at a hidden button's rect lands on what covers it. `cargo test -p gw-plugin-wasm` needs no GPU: it draws
  sandboxed panels with egui_kittest alone, reads and writes files with their formats,
  runs their jobs on threads of their own, applies and undoes their edits, and drives
  their tools with simulated pointer input.
  `GAUSSWERK_TEST_SHOTS=<dir>` saves frames. `GAUSSWERK_TEST_PLY=<file> cargo test --release -p
  gausswerk -- --ignored --nocapture` times selection, transforms, duplicate/undo and hide on a
  real scene. On the 19.8M-splat house scene a small edit cost ~100–150 ms on top of a ~120 ms
  test frame, mostly CPU passes over all splats (counts, selection center, command building),
  before those passes ran in parallel (now ~10–60 ms; numbers in `editing.md`). The test
  peaks at ~9.6 GB (house scene, 19.8M splats; was ~11 GB, see `splats.md`).
  `cargo test --release -p gw-core --test edit_timing -- --ignored --nocapture` times those
  passes alone, with no GPU (see `editing.md`).
  `GAUSSWERK_TEST_MESH=<file> [GAUSSWERK_TEST_HDRI=<file>] GAUSSWERK_TEST_SHOTS=<dir> cargo
  test -p gausswerk -- --ignored real_mesh` renders a real mesh (Khronos DamagedHelmet works).
  `GAUSSWERK_TEST_PLY=<file> [GAUSSWERK_TEST_UP=+z] [GAUSSWERK_TEST_UNITS=0.035]
  GAUSSWERK_TEST_SHOTS=<dir> cargo test --release -p gausswerk -- --ignored --nocapture
  real_scene_walk` drops a walker above the scene's middle and walks (the house is +Z up).
  `GAUSSWERK_TEST_PROJECT=<file.gwproj> cargo test --release -p gausswerk -- --ignored --nocapture
  real_project_pick_latency` times the Measure tool's hover picks (house `splat.gwproj`, 1600×1000:
  ~21 ms frames, a pick answered in 2 frames; ~5 GB peak memory). `real_project_contact_shadows`
  (same variables plus `GAUSSWERK_TEST_SHOTS`) renders the project's saved view with and without
  contact shadows, and `contact_dark.png`: how much they darken each pixel (white = 50 %+);
  house debug project ~3 GB peak.
- Driving the web app (`automation.rs`, feature `automation`: `trunk serve --features
  automation`, also with `trunk-threads.sh`): `window.gausswerk` reads the UI through egui's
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
  can't be written (`X3500`; the lattice weights once hit it, which kept splats, picking,
  selection and sky light from building on DX12). gw-render's `fxc_tests` (Windows only, no
  GPU, ~12 s in debug) translates every entry point to HLSL with naga as wgpu does and
  compiles it with `d3dcompiler_47.dll`; a new shader module goes into its `modules()`.
- Don't drive the native app with OS-level input (SendInput/PostMessage): it can hit other
  windows, and posted messages don't work anyway (winit sees the real cursor leave).
- When editing files from the shell, avoid perl substitutions whose pattern contains `\|`
  (perl treats it as alternation and edits the wrong place); use the editor tool instead.
