# Command line (`gwcli`)

- Crate `gw-cli`, binary `gwcli`: `gw-core`, `gw-io` and the headless algorithms in `crates/ops/` only (no egui/wgpu), so it builds fast
  and prints normally on Windows (release builds of the app are GUI programs with no console).
  It isn't a default member of the workspace (plain `cargo run` would otherwise have two
  binaries to pick from): `cargo run -p gw-cli -- info scan.ply`, or
  `cargo build -p gw-cli --release` → `target/release/gwcli.exe`.
- `gwcli info <files>` (`info.rs`): kind, size, drawn splats, highest SH band used
  (`sh_bands::layer_bands`), anti-aliasing, world bounds (exact) and bulk (2–98 % percentile
  box, `bounds::robust_bounds`), units per meter, and for projects each layer (splats, SH band,
  hidden, cropped). `--json` prints the same as an array, for scripts.
- `gwcli run <files> [steps] -o <out>` (alias `convert`; `run.rs`): reads, applies the steps,
  writes. Without steps it converts. Output format by extension (`.ply .spz .splat .sog`:
  `layer::flatten`, the visible splats with layer transforms and colors baked in, as File →
  Save As; `.gwproj`: layers kept, plus a project input's environment and app settings).
- Steps (`steps.rs`) run in command-line order and may repeat: `--decimate COUNT|SHARE%`
  (`1.5M`, `250k`, `50%`; `--color-detail` sets `DecimateSettings::color_detail`), `--sh BAND`
  (`ReduceShBands` on every splat layer), `--translate`, `--rotate X,Y,Z` (degrees, X first),
  `--scale`, `--up FROM:TO` (`UpAxis` rotations: `to⁻¹ · from`), `--center` (bulk center to
  the origin). Transforms are `SceneMove`s applied to every layer's transform
  (`SetLayerTransforms`, as Level Scene); export bakes them.
  - clap keeps each option's values in their own list; `StepArgs::ordered` sorts them by
    `ArgMatches::indices_of`. Counted flags (`ArgAction::Count`) record one index only, so
    `--center` is a value-less appending option instead.
  - Steps apply the app's `Command`s directly (`Command::apply`), with no `History`: there's
    no undo, and commands keep what they replaced for it, which costs memory on big scenes.
  - The selection is cleared on reading (`scene::read_for_edit`): decimate works on the
    selection when there is one, and a project's saved selection would otherwise limit it.
    Hidden, locked and cropped splats are left alone by decimate, as in the app.
- Batches: inputs with `* ? [` are expanded with `glob` (Windows shells don't). Several inputs
  need `{stem}` in `-o` (`-o "out/{stem}.sog"`), or `--merge`: the first input as is, then each
  later input's visible layers added as layers of their own (`AddLayer`, transforms and colors
  baked in, crops applied, captures dropped). Every output is checked before anything is read:
  two inputs with the same stem, or an existing output without `--force`, fail up front. A
  failed input doesn't stop the others; the exit code is 1 if any failed (2: bad arguments).
- Writes are atomic (`gw_io::atomic::write_file`); missing output folders are created.
  Anti-aliasing: splat files keep it in their own way (SPZ/SOG flags, `filter_3d`); projects
  get `view.mip_filter` in their settings (the app's `ViewSettings` fill in defaults).
- Progress (decimate) is shown on stderr from a scoped thread when it's a terminal; the log
  (one line per read, step and write, with times) also goes to stderr, `-q` silences it.
- Timings (release, 600k splats SH 3, `bathing_nymphs.spz`): read 0.2 s, decimate 50 % 1.9 s,
  SOG write 0.9 s.
