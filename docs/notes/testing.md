# Testing

- GPU tests create their own device (dev-dependency `wgpu` with default backends) and skip
  when no adapter exists. `GW_TEST_FALLBACK_ADAPTER=1` runs them on WARP; `WGPU_BACKEND=dx12`
  etc. picks a backend. Each test binary shares one device (gw-render's test `device()`,
  `shared_gpu()` in the app tests, both a `OnceLock`): creating a Vulkan device while other test
  threads create or use theirs intermittently deadlocks on NVIDIA, even with creation behind a
  mutex. New GPU tests must use those helpers, never create their own device.
- `gausswerk/src/app/tests.rs`: end-to-end UI tests with `egui_kittest` (real app, wgpu,
  simulated input; selection, fly, gizmos, themes, duplicate/paste/layers/merge, import,
  hide/lock with rendered-pixel checks, GPU capacity across undo/redo; with
  `--features wasm-plugins`, the example sandboxed plugin's panel, format, jobs and tools, built into
  `target/wasm-example-tests`). `cargo test -p gw-plugin-wasm` needs no GPU: it draws
  sandboxed panels with egui_kittest alone, reads and writes files with their formats,
  runs their jobs on threads of their own, applies and undoes their edits, and drives
  their tools with simulated pointer input.
  `GAUSSWERK_TEST_SHOTS=<dir>` saves frames. `GAUSSWERK_TEST_PLY=<file> cargo test --release -p
  gausswerk -- --ignored --nocapture` times selection, transforms, duplicate/undo and hide on a
  real scene. On the 19.8M-splat house scene a small edit costs ~100–150 ms on top of a ~120 ms
  test frame, mostly CPU passes over all splats (counts, selection center, command building).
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
- The splat pipeline doesn't build with DX12's FXC (`X3500` in `splat.wgsl`, pre-existing);
  the scene shaders do. Scene GPU tests can skip splats (`render(.., None, ..)`) for that.
- Don't drive the native app with OS-level input (SendInput/PostMessage): it can hit other
  windows, and posted messages don't work anyway (winit sees the real cursor leave).
- When editing files from the shell, avoid perl substitutions whose pattern contains `\|`
  (perl treats it as alternation and edits the wrong place); use the editor tool instead.
