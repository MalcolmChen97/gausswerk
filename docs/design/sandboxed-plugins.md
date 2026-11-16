# Design note: sandboxed plugins (WebAssembly components)

Status: phases 1 (menu items), 2 (panels, their overlays and settings), 3 (splat file
formats), 4 (background jobs), 5 (splat edits), 6 (tools), 7 (reading higher SH), 8
(tools' saved settings), 9 (compiled plugins kept between runs), 10 (tools' keys), 11
(jobs that end in GPU work), 12 (more widgets: numbers, text areas, images, plots), 13
(tools' surface picks and hit previews), 14 (mesh formats, and the files a file
refers to), 15 (a gizmo for tools), 16 (rights the user allows) and 17 (contract 0.2:
one interface per area, a guest SDK, compatibility checks) are implemented
(`gw-plugin-wasm`, guest SDK `plugins/sdk`, example guests `plugins/wasm-example` and
`plugins/wasm-minimal`, app feature `wasm-plugins`, on in every release build). The
web, finding plugins and calls off the UI thread came after, in
[their own section](#plan-the-web-finding-plugins-calls-off-the-ui-thread): plugins run
on the desktop and the web, calls run off the UI thread on the desktop (and formats and
jobs in the threaded web build), and plugins are installed from a file; finding them
(URLs, repositories) is still to come.

Phases 1 to 16 built contract 0.1, additively, and their sections below use its names
(`panels2`, `tool-keys`, `start-job-with`, ...). Phase 17 broke it once, on purpose, into
0.2: see [What's in phase 17](#whats-in-phase-17) for what each became.

## Goal

Load plugins that weren't compiled into the app, from people the user doesn't have to
trust. Compiled-in plugins (`gw-plugin-api` traits) stay the fast path for built-in
features; sandboxed ones are for third parties.

A native shared library (`libloading`) was rejected: Rust has no stable ABI, so a plugin
would have to be built with the same compiler and crate versions as the app, and it would
run with all of the app's rights. A scripting language (Rhai, Lua) was rejected too: it
locks plugin authors into one language, while a WebAssembly component can be written in
any language with WIT tooling (Rust, C, Go, JS/TS via ComponentizeJS).

## The ideas it's built on

These carry over to plugin systems in any language (a VS Code extension host, Figma's
plugin sandbox, a Web Worker per plugin):

1. **The contract is an interface definition, not host types.** `wit/gausswerk.wit`
   describes everything a plugin and the app say to each other; both sides generate
   their bindings from it (`wasmtime::component::bindgen!` on the host,
   `wit_bindgen::generate!` in a guest). The traits in `gw-plugin-api` are Rust-only and
   change with every build; the WIT file is the stable, versioned surface
   (`package gausswerk:plugin@0.1.x`). Changes are additive; breaking ones bump the
   version (see 9 for what counts as additive).
2. **Capabilities: a plugin can do nothing it isn't handed.** A component can only call
   its imports. It gets the `host` interface and the WASI interfaces Rust's std imports,
   with a `WasiCtx` that grants nothing but stderr (no files, network, environment or
   arguments). Adding a right means adding an import, which shows up in the WIT file.
3. **Data is copied across the boundary, so calls are coarse.** Reading a million splats
   one call each would be slow; `document.positions(start, count)` reads a chunk as one
   `list<f32>` (one copy). Data too big to copy stays in the host behind a handle (a WIT
   `resource`).
4. **Borrowed handles mirror Rust borrows.** `run-menu-item` takes
   `borrow<document>`: a handle valid only during that call, which the component
   model checks. The host lends its `&Document` for exactly that call
   (`host::DOCUMENT`, a scoped thread-local: a `Store` must own its data, so it can't
   hold a borrowed reference itself).
5. **Plugins return edits as data; the host applies them.** A guest returns
   `list<action>` (select these splats, select by a GPU filter, set splat colors, show a
   status). The host turns them into the same commands and `ToolAction`s a compiled-in
   plugin makes, so undo, validation and GPU work stay in the host.
6. **Failures are contained.** Each call runs with a time limit (wasmtime epoch
   interruption: a clock thread bumps the engine's epoch every 10 ms, and generated code
   traps once it passes the store's deadline, a tick more than the limit, since the
   next tick may come at once: a call is never stopped early, at most 10 ms late) and each plugin with a memory limit
   (`StoreLimits`). A trap (time out, out of memory, a guest panic) returns an error
   instead of taking down the app; the plugin is switched off for the session (its items
   grey out with the reason), since its state may be half-updated.
7. **Adapters keep the rest of the app unaware.** A loaded component becomes a
   `WasmPlugin: gw_plugin_api::Plugin` whose menu items and panels forward to it. The
   menus, the dock, the Plugins window and settings code see an ordinary plugin.
8. **UI is data when code can't cross the boundary.** A guest can't hold an
   `&mut egui::Ui`, so it describes widgets (`view`) and gets events back (`update`):
   the Elm architecture, and how React Native, Figma's plugin UI and VS Code's webviews
   talk across their boundaries too. The guest owns every value ("controlled"
   widgets); the host only remembers a value while the user is changing it.
9. **Additions don't break old plugins.** Each area is an exported interface the host
   looks up on its own, treating a missing one as "this plugin has none", the way VS
   Code treats contribution points an extension doesn't use; a new area is a new
   interface. The version goes up in the patch (0.2.0 → 0.2.1): the host links a 0.2.0
   component against 0.2.1 interfaces, since wasmtime counts 0.2.x as compatible, but
   refuses a 0.1 one (with a message saying so, before linking). A type can't grow, nor
   an exported interface gain a function, so what a guest says that's new comes in a
   new type passed to a new function, or as a call into the host (see 12). Contract 0.1
   grew this way for 14 versions, until its copies (`panels2`) and splits
   (`tool-keys`, `tool-picks`, ...) were worth one break (phase 17). The rules are
   checked: `tests/compat.rs` holds every released copy of the WIT file against the
   current one with wasmparser's own type check, and loads the guests built for each
   release (`tests/fixtures/`).
10. **Never trust what comes back.** The host checks a view before drawing it (groups
    closed, numbers finite and in range, ids unique, at most 1000 widgets, images as
    large as their pixels say) and shows
    the reason instead of a broken panel. Indices, labels and shaders in actions are
    checked the same way as a compiled-in plugin's.
11. **A store belongs to one thread; work elsewhere gets an instance of its own.** The
    app reads files on worker threads, but a plugin's instance (its `Store`, behind an
    `Rc<RefCell<..>>`) stays on the UI thread. What can cross is the compiled, linked
    component (`InstancePre`, `Send + Sync`), so each file is read in a fresh instance
    started from it on the worker (cheap: the code was compiled once). The price: that call
    sees none of the plugin's state, as a Web Worker sees none of its page's. A job gets
    the same, plus a copy of the document: the app's stays on the UI thread.
12. **Asking for work is a call back into the host, not a new return type.** A variant
    can't gain a case without breaking older guests, so `start-job` is an imported
    function the host records during a call and acts on once the call returns (the
    host refuses it at any other time). Cancelling needs no cooperation: the clock that
    enforces time limits checks a job's cancel flag at every tick instead
    (`epoch_deadline_callback`), and stops it where it is. Edits (`editing`) are asked
    for the same way, and so are a tool's surface picks, hit previews and gizmo
    (`tool-control`), which would otherwise have been new fields of records.
13. **A plugin's commands work out what they touch when applied.** The app applies
    commands after the frame, so a call's edits and selections are all made against
    the document as it was. Each of the plugin's commands but the first therefore finds
    its splats (and keeps their old values) on first apply, after those before it: a
    `select` after a delete leaves out the deleted splats, and two selections in one
    call combine as they would one after the other.
14. **A tool hears events, not frames.** A compiled-in tool is called every frame and
    draws as it goes; a sandboxed one is called only when the pointer moves or presses,
    or one of its keys goes down or up, and what it draws (marks) is kept and drawn by the host until it answers again. An
    idle tool costs no calls, and a moving one one call per move.

## What's in phase 1

- `crates/gw-plugin-wasm/wit/gausswerk.wit`: the contract. Exports: `name`,
  `menu-items`, `run-menu-item(id, borrow<document>) -> result<list<action>, string>`.
  Imports: the `document` resource (splat count, positions, opacities, colors as SH DC,
  which splats can be selected, selected count) and `log`.
- `crates/gw-plugin-wasm`: `PluginHost` (engine, linker, clock thread, limits; loads a
  file or a folder) and `WasmPlugin` (the adapter). `wasmtime` is built with only what
  running components needs (no WAT parser, GC, profiler or compile cache).
- `plugins/wasm-example`: a guest outside the workspace, built with
  `cargo build --release --target wasm32-wasip2` (about 60 kB). It selects faint splats
  (worked out in the guest from chunked reads), selects splats brighter than the
  average (the average in the guest, the comparison as a GPU filter), and toggles
  coloring by opacity (state kept in the guest between calls). Its `misbehave` feature
  adds items that loop forever, panic and grab 1.5 GB, for the host's tests.
- The app (feature `wasm-plugins`) loads every `.wasm` in `GAUSSWERK_PLUGIN_DIR`, or in
  `plugins/` next to the executable, after the compiled-in plugins.

## What's in phase 2

- The `panels` interface (WIT 0.1.1) and the world `plugin-with-panels`, plus
  `document.revision`. Widgets: heading, text, separator, button, checkbox, slider
  (optionally logarithmic), single-line text input, choice (a combo box), color (sRGB),
  and `row` / `collapsing` … `end` groups, each with an id, label, tooltip and enabled
  flag. Events: the widget's id, the value, and `done` (false mid-drag or mid-typing).
- `WasmPanel: Panel`: caches the checked view until an event or a document change (by
  revision), draws it, collects events while drawing and sends them afterwards (drawing
  borrows the widgets that an answer replaces), then asks for the view again in the
  same frame. `view` has its own time limit (50 ms, `Limits::view_time`), since it runs
  while a frame is drawn; `update` has the 5 s of a menu item.
- The example's Opacity Filter panel: an opacity slider whose preview recolors the
  splats as it moves (on the GPU), a count of the splats below it, and Select with a
  mode (one undoable edit). Counting takes about 9 ms per million splats, against
  about 5 µs for a cached view, so the example counts in `view` only up to 2 million
  splats, and in `update` otherwise (when the slider is let go, or with a Count
  button).
- WIT 0.1.2: the `overlays` interface (`overlay(panel, doc) -> list<shape>`, lines and
  markers in world space, with `document.world-positions` to put them there) and the
  `settings` interface (`save-settings` / `load-settings` strings, at most 64 kB), both
  optional, in the world `full-plugin`. An overlay is cached like a view, keyed by the
  document's revision and a count of the plugin's state-changing calls (menu items,
  events, loaded settings), and dropped whenever its panel's view is asked again (the
  view may change what it shows), with a repaint asked for since the viewport may have
  been drawn first that frame. The example draws a box around the splats below the
  threshold while previewing, and keeps its threshold, mode, preview and color.
- Tests draw panels with egui_kittest without a GPU: clicks become edits, views are
  cached, bad views are turned away, a slow view switches the plugin off, overlays are
  in world space, settings come back in a new instance, and a 0.1.0 component still
  loads. One app test (feature `wasm-plugins`, on the GPU) runs the example in the real
  app: the panel in the dock, its preview and box rendered, its selection undone.

## What's in phase 3

- WIT 0.1.3: the `formats` export (`formats`, `read(format, data, borrow<cloud-builder>)`,
  `write(format, borrow<cloud>, borrow<output>)`) and the imported `splat-io` interface
  (the `splats` record, as PLY files store them, and the three handles). Each format
  becomes a `WasmFormat: SplatFormat`, found by extension or by its first bytes (a
  prefix the plugin declares, so finding the format for a file needs no call).
- The cloud being read is built in the host a chunk at a time (`cloud-builder.add`), so
  the plugin only holds the file and one chunk; the host checks each chunk (lists agree,
  0, 9, 24 or 45 SH coefficients, the same in every chunk) and caps what it holds
  (`Limits::host_memory`, 4 GB: a store's memory limit covers only the plugin's own
  memory). The cloud being written is lent like the document; the file's bytes are
  gathered in the host and written once the call returns.
- Calls run in a fresh instance on the caller's thread (`Template`, shared in an `Arc`),
  with their own time limit (`Limits::file_time`, 60 s). A trap fails that file only.
- The example reads and writes point lists (`.xyz`); its `misbehave` format loops, sends
  lists that disagree, and grows a cloud without end, for the tests.

## What's in phase 4

- WIT 0.1.4: the imported `job-control` interface (`start-job(name, job, input)`, the
  `progress` resource with `report`) and the `jobs` export (`run-job(job, input,
  borrow<document>, borrow<progress>)`, returning actions).
- `start-job` is allowed only while `run-menu-item` or `update` runs, once per call, and
  dropped if the call fails. Afterwards the host copies what the `document` resource
  reads (centers, opacities, colors, states, layers: not scales, rotations or higher
  SH) and hands the app a `Job` (`EditorContext::run_job`), so it shows like the app's
  own jobs, with progress and Cancel.
- On the worker, the job runs in a fresh instance with the copy lent as the document.
  No time limit: the epoch callback interrupts it once cancelled, else extends the
  deadline by a tick. A trap fails the job, not the plugin. Its `select`s are worked
  out on the copy, each after the ones before, into one `Batch`; GPU actions fail it,
  since `JobOutput` carries only an edit and a message.
- The example's Isolated Splats panel (distance slider, Select Isolated) selects splats
  with no visible neighbour within the distance (a hash grid of cells that wide). Its
  `misbehave` items start a job that never ends and one that asks for GPU work.

## What's in phase 5

- WIT 0.1.5: the imported `editing` interface (`change-states`, `set-splats`,
  `add-layer`, each with an undo label and a `result`) and new `document` reads
  (`selected`, `scales`, `rotations`, `sh-rest-count`). An enum for state changes and
  separate functions, not new `action` cases, keep it additive.
- Edits are allowed while `run-menu-item`, `update` or `run-job` runs (`edit::allowing`),
  checked when asked for (list lengths, finite values, rotations normalized, the bytes
  held capped at `Limits::host_memory`), and dropped if the call fails. Once it returns,
  `Instance::finish` makes each a command (`edit::Commands`), then the actions, then the
  job. A job's edits and selections go into its one `Batch`.
- The commands (`ChangeStates`, `SetSplats`, a deferred `Select`, and gw-core's
  `AddLayer`) skip splats that can't be selected and keep what they overwrite for
  undo. A job's copy of the document now has scales and rotations too.
- The example's Delete Faint Splats, Grey Out Selection and Add Axis Splats menu items,
  and the Isolated Splats panel's Delete Isolated (a job). Its `misbehave` items make an
  edit that fails its checks and one that deletes before selecting.

## What's in phase 6

- WIT 0.1.6: the `tools` export (`tools`, `input`, `hits`, `deactivate`, `options`,
  `set-option`), with its own types: `pointer` (kind, viewport pixels, modifiers, the
  picked selection mode, the camera), `stroke` (a `screen-shape`, mode, begin, finish,
  purpose), `mark` and `response`. Options reuse `panels`' `widget` and `event`.
- `WasmTool` (`tool.rs`) is a `Tool`: it works out a pointer event from egui's input
  (a press only over the viewport, without Alt, while edits can be made; a drag or release
  followed anywhere until let go), calls `input`, checks the answer
  (`check_response`: finite numbers, at most 10000 marks and 10000 points), and makes
  the edits, actions and job (`Instance::finish`) and the stroke's `SelectionStep` (the
  shared whole-Gaussian and depth settings for a tool that `selects`). A rejected answer
  drops the edits and job it asked for (`Instance::discard`).
- A `tool` stroke's hits come back through `Tool::receive_hits`: the bit set becomes
  indices, `hits` runs with edits allowed (not jobs: there's no context to start one),
  and `edit::outcome` (shared with jobs) makes its edits and selections one command.
  Its status is shown at the next frame.
- Shortcuts are letters, given to a tool only if no earlier tool, unmodified menu
  shortcut or the app's held D has the key. Icons are looked up in Phosphor's table by
  name, else a puzzle piece.
- The example's Erase Brush (a capsule per move, hits deleted or hidden, size and Hide
  options, X) and Band Select (a box across the view, selected again at every move, in
  the mode the keys pick). Its `misbehave` Mark Test draws every kind of mark, answers
  with one that isn't a number, and fails a release.

## What's in phase 7

- WIT 0.1.7: `document.sh-rest(start, count)`, the higher SH coefficients, each splat's
  `sh-rest-count` together in PLY order (all red, then green, then blue), as
  `set-splats` and the `splats` record take them, so a plugin can read, change and set
  them back. It's a copy of `SplatCloud::sh_rest`'s range, which stores them that way.
- A job's copy of the document has them only if it asks: `start-job-with(name, job,
  input, job-options)` with `sh-rest: true`. `start-job` keeps the copy as it was (the
  count, which `set-splats` checks against, but no values), where `sh-rest` reads an
  empty list rather than trapping, so a plugin can say what's wrong. The options are a
  new record and a new function in `job-control`: `start-job`'s signature can't change.
- The example's Soften View-Dependent Color halves the selected splats' higher SH in a
  job that asks for them. Its `misbehave` items run the same in the menu item's call
  (Soften Here) and in a job started without them, which fails.

## What's in phase 8

- WIT 0.1.8: the `tool-settings` export (`save-tool-settings(tool)` /
  `load-tool-settings(tool, saved)`), as `settings` is for panels, in `full-plugin`. A
  new interface, since a function added to `settings` would hide it in every guest built
  before (the host looks up an interface's functions together), with names of its own so
  a guest can implement both on one type.
- `WasmTool` implements `Tool::save_settings` / `load_settings`, which the app already
  keeps under `tool/<name>` (`Registry::save_settings`), as compiled-in tools' are: no
  app change. The limits are a panel's: at most 64 kB kept (`panel::kept_settings`,
  shared), a trap logged and the plugin switched off. Loading counts as a change
  (`Instance::changed`), so options already shown are asked for again.
- The example's Erase Brush keeps its size and Hide option (a line of numbers, a version
  first). Its `misbehave` Mark Test saves more than is kept and panics on loading.

## What's in phase 9

- Compiled plugins are kept between runs (`cache.rs`). `PluginHost::with_cache(dir)` turns
  it on; the app passes `plugin-cache` in its local cache folder
  (`sandboxed::cache_dir`: `%LOCALAPPDATA%\Gausswerk\plugin-cache` on Windows,
  `~/Library/Caches/Gausswerk/plugin-cache` on macOS, `$XDG_CACHE_HOME` or `~/.cache`
  then `gausswerk/plugin-cache` elsewhere), not eframe's data folder, which is roaming on
  Windows (copied between machines with the profile). Without a cache (the tests' default) every
  load compiles. `WasmPlugin::cached` says which it was.
- A plugin's code is `<file stem>-<key>.cwasm`, the key a SHA-256 of the engine's
  settings (`Engine::precompile_compatibility_hash`: wasmtime's version, the CPU's
  features, the `Config`) and the `.wasm` bytes. A changed plugin, wasmtime or CPU gets
  a new file; a cryptographic hash, since the bytes are a third party's to choose.
  Loading a plugin removes the other files with its stem, so a rebuilt plugin doesn't
  leave its old code behind. Two plugins with the same file name in different folders
  would take turns replacing each other's.
- Loading cached code (`Component::deserialize`) is `unsafe`: wasmtime checks the
  header and that the file parses, but runs the machine code in it as it is. That's
  acceptable here because the folder is the user's own: anyone who can write there can
  already replace the plugins or the app, so trusting it gives nobody new rights. And a
  file is only used if its name is the key of the bytes being loaded, so a plugin can't
  be handed another's code. The code is followed by its SHA-256, checked before
  `deserialize`, so a file damaged on the disk that still has a good header and length
  isn't run (it guards against accidents only: whoever can write the file can write a
  matching checksum). Code and checksum are one file, written in one step, so they
  can't get out of step as a sidecar file could. The file is read into memory rather
  than mapped (`deserialize_file`), since Windows can't replace or remove a mapped file while the
  plugin is loaded (e.g. by a second copy of the app).
- The cache never fails a load: a missing file, one whose checksum doesn't match (or
  that is shorter than one), or one wasmtime turns away (another version, a broken
  file), means compiling as before (logged) and writing it again. It's
  written to a temporary file, flushed to the disk and renamed over the old one, so a
  crash mid-write can't leave half a file under the real name.
- The example (200 kB of `.wasm`, 570 kB compiled) loads in about 35 ms when compiled
  and 5 ms from the cache (test build, which optimizes wasmtime; the whole `load`, with
  a new host and the plugin's start-up calls).

## What's in phase 10

- WIT 0.1.9: the `tool-keys` export (`keys(tool)`, asked once at load, and
  `key(tool, key-event, doc)`, answered with `tools`' `response`), in `full-plugin`. A
  `key-event` has the key, down or up, whether it's a repeat, Shift and Alt, the
  selection mode they pick, the pointer's position (if over the viewport) and the camera.
- Keys are names (`"enter"`, `"arrow-up"`, `"x"`, `"]"`), not an enum: an enum can't
  gain a case without breaking the guests built before, while the host can start
  accepting a new name at any time. The host offers a fixed set (`tool::KEYS`: editing
  and arrow keys, letters, digits, a few punctuation keys) and leaves out, with a log
  line, a name it doesn't know or keeps: Escape (it leaves the tool, as for the app's
  own; `deactivate` tells the tool), Tab (egui moves the keyboard between widgets with
  it before the app sees it), D (held, it edits the selection's axes) and the F keys.
- A tool's keys are its own while it's active: the app doesn't act on them, so Delete
  can finish a polygon rather than delete the selection, or H do something else than
  hide it. With Ctrl (or Cmd) held they stay the app's, so Ctrl+Z and Ctrl+S always
  work. That needs the tool to see the keys before the app's shortcuts, which run before
  the viewport (and the tool's `update`) are drawn: a new `Tool::claim_keys(ctx)`,
  called first in `handle_shortcuts` for the active tool (unless a widget has the
  keyboard, the camera flies, or the axes editor has the tool's place). `WasmTool`
  takes its keys' events out of egui's input there and sends them at its `update`, each
  answer handled as `input`'s (`WasmTool::respond`, shared). Compiled-in tools can use
  the hook too; those that read keys in `update` are unchanged.
- A key counts as a change (`Instance::changed`), so the tool's options are asked for
  again: a key that changes an option shows at once.
- The example's Erase Brush: [ and ] shrink and grow it (by 1.25, as the app's brushes),
  its circle redrawn at once. Its `misbehave` Mark Test asks for Delete and H (both the
  app's), and for Escape, D and F5, which it doesn't get; Delete deletes splat 2.

## What's in phase 11

- WIT 0.1.10: no new types or functions. A job's actions (and a tool's `hits`') may now
  include `select-by-filter` and `set-splat-colors`, which failed the call before. The
  `action` variant had those cases already, so only the documented behaviour changes;
  the version goes up since the contract changed (on an older host such a job fails).
- A job runs on a worker thread, where there's no `EditorContext` to ask the GPU with.
  So `gw_plugin_api::JobOutput` gained `follow_up`: a closure the app runs on the UI
  thread with an editor context right after the job's command
  (`GausswerkApp::run_follow_up`, from `poll_job`), set with `JobOutput::then`. A closure
  rather than a list of GPU requests keeps the API small and lets compiled-in jobs ask
  for anything a menu item can, while what the GPU does stays in the host. Its type is
  higher-ranked (`for<'a> FnOnce(&mut EditorContext<'a>)`): the job can't know which
  borrow the context it's handed will hold. A new field breaks struct literals, so the
  app's and `gw-tools`' `JobOutput { command, message }` gained `..Default::default()`.
- The order is the job's command (edits and selections, one undo step), then the GPU
  actions in the order asked (a selection by filter is a step of its own, as from a menu
  item, after the edit: the filter runs on the document the edit left), then the status.
  The app makes no edits while a job runs, so the job's copy of the document was
  current. As for a menu item, a frame takes one selection step, so of two
  `select-by-filter`s the last wins.
- `edit::outcome` keeps the GPU actions (`Outcome::gpu`) instead of failing;
  `job::output` puts them in the follow-up, and `WasmTool` keeps a `hits` call's with its
  status, doing them at its next `update`, which has a context (the same frame, after
  the app made the edit). `lib.rs`'s `apply_gpu` is shared with menu items' `apply`.
- The example's Select Brightest 10% (Edit menu) starts a job that reads every splat's
  brightness and finds the tenth brightest (`select_nth_unstable`: work that would hold
  up the UI on a large cloud), then hands back a filter with the threshold halfway
  between the dimmest splat kept and the brightest left out, so the GPU's half-float
  colors don't move splats across. Its `misbehave` GPU Job deletes splat 3, then asks for
  colors and a selection; the Mark Test's `hits` asks for both too.

## What's in phase 12

- WIT 0.1.11: the `panels2` export (world `plugin-with-panels2`, and in `full-plugin`).
  Its `widget-kind` has every case of `panels`' and five more: `number` (a drag value:
  optional limits, a speed, decimals and a suffix), `text-area` (several lines),
  `image` (RGBA8 pixels, a width and height, shown at a size in points), `plot` (lines
  through points, each named and colored, with axis labels and a height) and `progress`
  (a bar, 0 to 1). The new widgets send the events the old ones did (`number` a
  slider's, `text-area` a text input's), so `value` and `event` are unchanged.
- `panels2` is a whole copy of `panels` (the same functions and type names, in their own
  module in the bindings), not an interface that `use`s `panels`' types or adds only
  `view2`. Either of those would make a guest export `panels` too, stubs and all; as a
  copy, a guest moves to it by changing `panels::` to `panels2::`, and exports one
  interface. The price is a second `category`, `panel-info`, `event` and `value` (the
  host converts the old ones in three small `From` impls). A guest that exports both
  (any built for `full-plugin`, which can't drop `panels`: `tools` uses its types) gets
  the panels of both, `panels2`'s first, rather than the host picking one interface:
  the example keeps its `misbehave` panels on `panels` that way, so the tests cover a
  guest built against it, and one that returns no panels from the interface it doesn't
  use costs nothing.
- The host works with one widget type, `panels2`'s: an old panel's widgets (and a tool's
  options, which are `panels`' widgets) are converted where they come in, and its
  events back where they go out (`widget.rs`), so `check` and `draw` have one widget
  type to handle. Each panel remembers which interface it came from.
- `check` turns away a number with limits the wrong way round or no speed, text areas
  without 1 to 100 rows, images with no pixels, more than 1024 a side, a pixel list that
  doesn't match the size or shown at more than 2048 points, more than 16 MB of images in
  a view, plots with numbers that aren't, and more than 100000 points of plots in a view.
- Images are cached on the GPU: a plugin sends them with every view (after each event,
  as a slider moves), and the host hashes each one's size and pixels when the view comes
  in (aHash, the fast hash egui uses), uploading a texture
  only for a new hash, then drops the pixels from the cached view. A hash rather than a
  `revision` field the guest bumps: nothing for the guest to get wrong, and an
  unchanged image still crosses the boundary (a copy), which a revision wouldn't have
  saved without a way to send no pixels. A cryptographic hash isn't needed: a plugin
  that makes two of its own images collide only shows itself the wrong one.
- Plots are drawn with egui's painter (a frame, the lowest and highest values, labels,
  a legend, and the nearest point of each series under the pointer), not with
  `egui_plot`: that crate is another dependency to keep in step with egui's version, for
  zooming and ticks that a panel's small curve doesn't need.
- No links: a plugin opening URLs is a right the user should grant (see "Manifest and
  permissions" below), not a widget.
- The example's Opacity Filter shows a histogram of opacities (24 bars over log10
  opacity, and the threshold) and a 48 by 48 map of where the splats below are, seen
  from above (worked out with the count, from at most 65536 of them, so it costs one
  read of their positions as the box did: the count took about 5% longer in the tests'
  debug host). Isolated Splats' distance is a `number`, whose speed is a hundredth of
  the distance. Its `misbehave` New Widgets panel has each new widget and says what it
  last heard; Bad Image and Bad Plot are turned away.

## What's in phase 13

- WIT 0.1.12: the imported `tool-control` interface (`pick-surface(at, tag)`,
  `preview-hits(paint)`, and the `hit-paint` record) and the `tool-picks` export
  (`picked(tool, surface-pick, doc)`, answered with `tools`' `response`), both in
  `full-plugin`. Neither is a new field: `pointer` and `stroke` are records, which can't
  grow, so a tool asks for both during its calls (design idea 12), as for a job.
- Picks go through the app's pick API (`EditorContext::pick`, a GPU readback of the
  splats' and the meshes' depth at a pixel, whichever is nearer), as the app's Measure
  and Level tools' do. Its answer comes a frame or more later, and the app works on one
  pick at a time: a newer request replaces one still waiting, whose handle then never
  answers. So a tool asks rather than being told the surface with every event, and the
  answer comes to an export of its own: a pick on every pointer event would cost the
  GPU work tools that don't measure don't need, and `input` can't wait for it. The
  guest tags each request (one tag for hovering, another for a click), since the
  answers come after the events that asked.
- `WasmTool` keeps one of its picks out at a time and the latest asked for since
  waiting (`pick`, `next_pick`), starting it once the first answers: what
  `SurfacePicker` does for the app's tools, so a tool can ask at every move and still
  hear about where the pointer is now, rather than getting no answers until it stops.
  It asks for a repaint while one is out (the answer is read at a later frame), and
  drops both when deactivated. `picked` is called like `input` (edits, jobs and more
  picks allowed), but isn't a change (`Instance::changed`), as moves aren't.
- A surface pick has the tag, the pixel asked about and the point in world space, or
  none when nothing solid is seen there. No normal, layer or splat index: the pick API
  reads back a depth only. Those would need another readback, and a new record (a
  `surface-pick2`) when it comes.
- Hit previews are the app's paint preview, as its Paint brush shows its strokes
  (`StrokeUse::Tool { preview }`, `splat.wgsl` drawing the hits painted at full weight):
  `hit-paint` is `gw_core::paint::Paint` in WIT (a color or none, Tint, strength,
  flatten, an opacity or none, only selected). `preview-hits` during the call whose
  stroke begins sets that step's preview; the app keeps the first step's for the
  stroke. Numbers that aren't are refused; others are clamped to 0 to 1.
- While dragged, not while hovering: the app's own tools preview their strokes, not
  what a stroke would hit before it starts. A hover preview would need a GPU selection
  at every move, and while a selection is out the app makes no edits
  (`can_edit()`), so it would hold edits back for as long as the pointer moves.
- The example's Erase Brush shows what it hits red until it's let go; its Tape Measure
  (a ruler, no shortcut: not "Measure", the app's own tool's name) picks at every move,
  shows the surface under the pointer, and measures between two clicks (dots, a line
  and its length in the scene, the distance in the status bar). Its `misbehave` Mark
  Test asks for a paint that isn't a number, and for a pick in `hits`; both are refused.

## What's in phase 14

- WIT 0.1.13: the `mesh-formats` export (`mesh-formats`, `read-mesh(format, data,
  borrow<mesh-builder>, borrow<resolver>)`, `write-mesh(format, borrow<mesh-scene>,
  borrow<output>)`, in `full-plugin`), and two imports: `mesh-io` (the app's mesh model
  as records, and the two handles) and `files` (the `resolver`). Each format becomes a
  `WasmMeshFormat: MeshFormat` (`mesh.rs`), found by extension or its first bytes, and
  run as splat formats are: on the loader's or saver's thread, in a fresh instance
  (`Template::mesh_call`, which shares `fresh_call` with `file_call`). Its own
  `mesh-format-info` (not `formats`' `format-info`: it has `writes-y-up`, and a record
  can't grow), and function names of its own, so one guest type implements both.
- `mesh-io` mirrors `gw_core::mesh`: nodes (a parent, a 4×4 transform, a mesh), meshes of
  primitives (vertices with optional normals, two UV sets and linear colors; triangles),
  glTF's metallic-roughness materials and RGBA8 textures, each named by its number in
  the order added. Tangents and texture transforms aren't carried (shaders derive a
  tangent frame; few files have transforms). A file read without nodes gets one per mesh.
- `mesh-builder` checks each piece when it's added and fails with the reason, adding
  nothing: a number must name something added before (an index a vertex of the
  primitive already there, a parent an earlier node, so the tree has no cycles), lists
  agree and keep the first chunk's set, numbers are numbers (colors and material factors
  clamped to 0 to 1, normals normalized), textures 1 to 8192 a side with as many bytes
  as pixels, and everything held counts against `Limits::host_memory` (each item 256
  bytes on top of its data, so millions of empty ones can't pile up either). Once the
  call returns, the pieces become `Primitive::new`s (normals worked out where none
  came) in `Arc`ed meshes and materials.
- Textures come decoded (RGBA8), not as PNG or JPEG bytes: the plugin decodes in its
  sandbox, so the host never runs an image decoder on bytes a plugin chose. The host
  already decodes untrusted images in files it reads itself, but a plugin's are one more
  way in, with the plugin able to craft them. The price: a plugin that reads PNGs links
  a decoder into its `.wasm`.
- The scene being written is numbered the way the builder numbers things (`Catalog`:
  each mesh, material and texture once, by `Id`, however many nodes and materials use
  them), copied into the store before the call (`Arc` clones, not the data), and read
  by range (`vertices`, `triangles`) or whole (`nodes`, `meshes`, `materials`,
  `world-transforms`, a texture at a time). No scoped thread-local was needed: unlike a
  `&SplatCloud`, everything is owned.
- The resolver (`files.rs`) is the sandbox's new right, so it's narrow: files in the
  folder of the file being read and the folders under it, nothing else. A path is
  checked by its text first (relative; `/` or `\`; no `..`, no `:` for drives and NTFS
  streams, no Windows device names, no NUL), then joined to the folder, followed to the
  real file (`canonicalize`: links and junctions resolved) and refused unless it's
  still inside the (canonicalized) folder, which stops a link inside the folder that
  leads out of it. Then: a file, not a folder; its size counted before it's read; at
  most 1000 files and `host_memory` bytes per read. Each refusal says why.
  Two limits of the rule: a file opened from high up (a drive's root, the home folder)
  lends everything under it, which the plugin can read but not send anywhere (it has
  no network or files of its own, only the mesh it returns); and a folder swapped for
  a link between the check and the read could lead out, which takes someone already
  able to write there while the file is read.
- So the host needs the folder, which the `MeshFormat` seam didn't give: its `resolve`
  closure is the app's, and looks further on purpose (an OBJ's `../textures`, an
  absolute path an exporter wrote, a file by its name alone), which is right for the
  app's formats and wrong for a plugin's. `MeshFormat` gained `read_from(path, data,
  resolve)`, which the loader calls with the file's path (natively; `None` on the web
  and in `read`), defaulting to `read`. A plugin's format reads the folder itself and
  never calls the app's closure (which, being borrowed, also couldn't be reached from
  the store, which must own its data). Without a path there's nothing to fetch.
- Splat formats get no resolver: `formats.read` can't change, and the compiled-in
  `SplatFormat::read` takes none either, so a `formats2` would need that seam first.
  Not worth it before a plugin's splat format needs sidecar files; see Next phases.
- Project formats aren't done: a `ProjectFormat` reads and writes a whole `Scene` (the
  document's splat and mesh layers with their transforms, color adjustments, states,
  the camera, view and lighting settings, an HDR environment). See Next phases for what
  it would take.
- A trap in a format's call fails that file only; the files fetched are read in that
  call, on its thread, so a slow disk counts against its 60 s.
- The example reads and writes ASCII STL (`.stl`, by extension: a binary STL can start
  with `solid` too, and fails with a message) and reads mesh lists (`.gwlist`, made up
  for it: `stl path x y z` lines placing STL files from the list's folder, `color r g b`
  and `texture image.ppm`, a PPM it decodes itself, mapped from above), the same file
  and look listed twice becoming one mesh in two nodes. Its `misbehave` mesh format
  resolves the path it's given (the tests try each escape), resolves until refused,
  and sends an index out of range, lists that disagree, a NaN, a texture short of
  bytes, a node whose parent comes later, and vertices without end.
- Tests (`gw-plugin-wasm`): STL written and read back on another thread through a
  two-node scene; a mesh list's files fetched, its colors, texture and reused mesh;
  each escape refused with its reason, and a junction leading out of the folder
  (a symlink where the rights allow it); bad meshes turned away. `gausswerk`'s loader
  test checks `read_from` gets the path, and an app test (`wasm-plugins`) opens a mesh
  list through the loader and has a list reaching `..` refused.

## What's in phase 15

- WIT 0.1.14: `show-gizmo(gizmo)` and `hide-gizmo()` in the imported `tool-control`
  (with the `gizmo` record: a `gizmo-transform` of translation, rotation as w, x, y, z,
  as `document.rotations` has it, and scale; `gizmo-modes` flags, translate, rotate and
  scale; and a `gizmo-orientation`, local or global), and the `tool-gizmo` export
  (`gizmo-moved(tool, transform, done, doc)`, answered with `tools`' `response`), in
  `full-plugin`. New functions and types in an imported interface are additive, so a
  guest built for 0.1.12 still links; as for picks (design idea 12), the tool asks
  during its calls rather than returning a gizmo in a new field of `response`.
- The host keeps the gizmo (`WasmTool::gizmo`, `gizmo.rs`): it's shown until the tool
  hides it, shows another or is deactivated, and drawn every frame as the app's Move,
  Rotate and Scale tools draw theirs (`gw_plugin_kit::gizmo`, size 90), last, over the
  tool's marks. That helper's `interact` was split into `update` and `draw` for this:
  the pointer must go to the gizmo before the tool hears it, but the gizmo is drawn
  after the marks the tool's answers bring. Showing the same gizmo again changes
  nothing, so a tool can show it at every call without it flickering.
- The gizmo follows a drag itself, from the transform shown (the gizmo crate works out
  each move from where the drag started and where it is now), and stays where it's let
  go: the tool needn't show it again at every move, and a plugin slow to answer doesn't
  make it lag. The tool hears where it is (`gizmo-moved`, `done` false) when a frame's
  drag moved it, and once more when it's let go (`done` true, always, even if it didn't
  move): one undoable edit then, as a slider's `done` gives. A scale dragged to (nearly)
  zero, or numbers that aren't, are left out: the gizmo stays at its last good place.
- The pointer: as the app's lattice tool does with its gizmo, the gizmo has it first.
  A press on a handle (the gizmo "focused", the test the gizmo itself makes) starts its
  drag, and the tool hears neither the press nor the moves (`input` isn't called) until
  it's let go; then the next move is a `hover`. A press elsewhere is the tool's, and the
  gizmo doesn't react to it. Hovers over the gizmo still reach the tool. Alt + left
  orbits, as everywhere.
- While dragged it can't be shown again or hidden (`show-gizmo` and `hide-gizmo` fail,
  in `gizmo-moved` before `done` and in a `picked` answered meanwhile): its drag works
  from the transform it started at, so a new one mid-drag would jump, and ending the
  drag from under the user's hand isn't what they asked. At `done` the tool can do
  either. Deactivating drops a drag under way without `done`, as other half-done work.
- A drag only begins while edits can be made (`can_edit`), as a tool's own press only
  reaches it then; one under way goes on, as a tool's own drag does.
- Checks: finite numbers, a rotation that isn't (nearly) zero (normalized), no scale
  within 1e-6 of zero (a flattened gizmo can't be dragged back out), at least one mode;
  each refusal says why. `show-gizmo` fails if the plugin doesn't export `tool-gizmo`,
  so a gizmo is never shown whose drags go nowhere.
- No gizmo keys or orientation of the app's: W, E and R pick the app's Move, Rotate and
  Scale tools (there's no shared mode for one gizmo to switch), so a tool switches its
  gizmo's modes from its options or its keys. The app's Global / Local row is about the
  selection's axes (with Edit and Auto buttons acting on the selection), and whether a
  tool shows it is `SharedOptions::orientation`, which a plugin's tool would have to say at
  load in a field `tool-info` can't grow; so the tool picks the orientation itself.
- The example's Box Select 3D (`box_select.rs`): a click asks for the surface under the
  pointer and puts a box there (a tenth of the distance from the camera across, drawn
  as scene lines), with a gizmo; the gizmo moves, turns or sizes it (Move, Rotate or
  Scale in its options, shown again at its next call); Enter selects the splats inside
  it with a GPU filter whose parameters are the box's inverse; Delete hides the gizmo
  and takes the box away. Its `misbehave` Mark Test shows a gizmo at a press, asks for
  bad ones at a hover, tries to show and hide one while it's dragged, and hides it when
  let go.
- Tests (`gw-plugin-wasm`, kittest, no GPU): the box placed by a pick with its gizmo
  drawn there (the frame's meshes), its X arrow dragged with no pick asked (the press
  didn't reach `input`), the box's lines following and `done`'s status where it was let
  go, the next press the tool's again, Enter's filter, Delete and deactivation dropping
  the gizmo; bad gizmos refused with their reasons; showing and hiding refused while
  dragged, and hiding at `done`.

## What's in phase 16

- No WIT change: a plugin's rights come from what the component imports, which it can't
  get around (an import the linker doesn't have by that name fails the link; wasmtime's
  linker goes by names alone), rather than from a manifest it writes about itself.
  `PluginHost::prepare` compiles (or takes from the cache) and links a component without
  starting it, and reads its imports (`Component::component_type`); `Prepared::start`
  starts it later, if the user allows it. None of a plugin's code runs before then, not
  even `name`, so the dialog names a new plugin by its file.
- Rights (`Right`, `rights.rs`), each with a sentence for the user:
  - `Scene`: read the splats of the open scene, select splats (undoable) and color them
    in the view. Every plugin has it: it's what `host`, `tool-control` and the actions a
    call returns allow, and every plugin imports `host`.
  - `Edit`: change splats (delete, hide, lock, move, recolor, add layers; undoable):
    any function of `editing`.
  - `Jobs`: run work in the background, without a time limit, on a copy of the splats:
    `job-control`'s `start-job` or `start-job-with` (`progress.report` alone, which a
    job only gets once started, doesn't count).
  - `Files`: read the files next to a file opened with its formats: `files`' `resolve`.
  - `splat-io` and `mesh-io` add none: a format only gets the file the user opens or
    saves with it, and returns what it read through the host's checks. Neither do
    `types` or WASI (the host's stubs grant nothing but stderr).
- By function, not interface: an interface is imported for its types alone when an
  export uses them, so every mesh format imports `files` (its `read-mesh` is lent a
  `resolver`), every job `job-control` (`progress`), every edit `splat-io` (`splats`).
  Each import is an instance type listing the functions the guest calls, since
  wit-component leaves out the ones it doesn't (the example's `host` lists 10 of
  `document`'s 13 methods); the types are listed too, but aren't functions. Where one
  function both reads and writes, or an interface's functions do much the same
  (`editing`), the right covers all of it: the right is as coarse as the imports.
- Rights are kept small and plain on purpose: four sentences a user can weigh, rather
  than one per function. A finer one (e.g. "only selects" against "deletes") would need
  `editing` split into interfaces, which existing guests don't import.
- The app (`app/sandboxed.rs`) keeps the user's answers with its UI state (eframe's
  storage), by plugin file name: the rights allowed, the rights refused (if refused),
  and the plugin's name from when it last ran. At start-up, before the registry is
  built from the plugins: a plugin whose rights were all allowed starts and registers
  without a question (an update asking for nothing new too); one refused with exactly
  these rights is left without asking; any other (a new plugin, an update asking for
  more) waits. Waiting ones raise a dialog listing each with its rights (those not
  allowed before marked new) and Allow / Don't allow; "Decide later" (or Escape) asks
  again at the next start. Help → Plugins lists every sandboxed plugin with its state
  and rights, to allow one waiting or refused, or take back one allowed.
- Allowing registers the plugin at once: `Registry::register` appends, so the indices
  the app keeps (the active tool, panels by title) stay valid, and menus and the tool
  strip read the registry every frame. What was read once at start-up is redone: the
  loader's formats, the new panels shown in the dock, and the plugin's saved settings
  handed to its items only (`Registry::load_last_plugin_settings`). Taking a right back
  takes effect at the next start: the registry can't drop a plugin, and its tools,
  panels and settings would have to go with it.
- Tests: the mapping, function by function (`rights.rs`); the example's four rights,
  read before it starts and from the cache, and the 0.1.0 fixture's one (`guest.rs`);
  in the app (`sandboxed.rs`, kittest without a GPU), the verdicts, a new plugin allowed
  in the dialog then loaded silently, an update's new rights marked and refused, a
  refusal kept, and allowing and revoking from the Plugins window.

## What's in phase 17

Contract 0.2.0: the same features as 0.1.14, with the duplication its additive growth
left behind taken out, while no outside plugins depended on 0.1.

- One exported interface per area: `about` (`name`, the only required export), `menus`
  (`menu-items`, `run-menu-item`, with `menu` and `menu-item`), `panels`, `tools`,
  `formats` and `jobs`. What they absorbed:
  - `panels` is 0.1's `panels2` (every widget kind) plus `overlays`' `overlay` and
    `settings`' `save-settings` / `load-settings`. Tools' options are these widgets
    too, so they can show numbers, images and plots (the host keeps a tool's images on
    the GPU as a panel's).
  - `tools` has `tool-keys`' `key`, `tool-picks`' `picked`, `tool-gizmo`'s
    `gizmo-moved` and `tool-settings`' two functions; `keys` became a field of
    `tool-info`. The host no longer checks whether a plugin exports picks or gizmos
    before `pick-surface` or `show-gizmo`: every tools plugin has them.
  - `formats` has the splat and mesh formats, `mesh-formats`' functions next to
    `formats`'.
  - `job-control.start-job` takes `job-options` (`start-job-with` is gone).
  - `types` has the aliases `point`, `pixel`, `rgb`, `rgba` (each was declared in up to
    three interfaces) and the `line` and `marker` records, which a panel's `shape` and a
    tool's `scene-line` / `scene-marker` marks now share (the marks were tuples).
- Kept as it was: `tool-control` stays an import (`pick-surface`, `preview-hits`,
  `show-gizmo`, `hide-gizmo`) rather than becoming fields of `response`. A record can't
  gain a field within 0.2, but an imported interface can gain functions, so asking the
  host for something stays the extensible way (idea 12); and a refused request (a gizmo
  shown while it's dragged) gets its reason back at once without failing the whole
  answer. The imports (`host`, `editing`, `job-control`, `tool-control`, `splat-io`,
  `mesh-io`, `files`) stay split as before: rights are read from them.
- Worlds: `plugin` (imports `host`, exports `about` and `menus`) and `full-plugin`
  (everything). A guest wanting another mix declares its own world.
- Host: one `bindgen!` of `full-plugin` instead of two with the `with:` remapping that
  made their types the same, and one `FullPlugin::add_to_linker` instead of one per
  imported interface; only the world's per-interface `GuestIndices` are used, so a
  component without an export still loads. The v1-to-v2 widget conversions, the
  `Panels` tag that remembered which interface a panel came from, `has_overlays`, the
  per-tool `keys` calls at load and the picks / gizmos flags are gone.
- Versions are checked before linking (`PluginHost::prepare`): an import or export of
  `gausswerk:plugin` at another minor version, or a later patch than the host's
  (`WIT_VERSION`), refuses the component with "built for version 0.1.0 of the plugin
  contract, but this app runs plugins built for 0.2 (up to 0.2.0)", rather than
  wasmtime's "no import named ..." for the first interface it misses.
- A guest SDK, `plugins/sdk` (crate `gausswerk-plugin`, outside the workspace, depends
  on wit-bindgen and the WIT file): the bindings generated once with
  `pub_export_macro`, a `Plugin` trait with a method per exported function, each with a
  default that adds nothing but `name`, and `export!(Type)`, which implements every
  interface's `Guest` trait by calling the type's `Plugin` methods and invokes
  wit-bindgen's export macro. A guest implements only what it uses, and still imports
  only what it calls (wit-component drops the rest), so its rights are unchanged by
  exporting everything; the cost is a call per load to each empty `panels`, `tools`,
  `formats` and `mesh-formats`. Helpers: `chunks` (document ranges), constructors on
  `MenuItem`, `PanelInfo`, `Widget` (`hint`, `enabled`, `end`) and `ToolInfo`, and
  `Default` for `Response`. The example moved onto it (`impl Plugin` in `lib.rs`
  passes each area on to its module).
- `plugins/wasm-minimal`: Select Faint Splats with wit-bindgen alone, on the `plugin`
  world, so the host's tests still cover a component that has only some exports (every
  SDK guest has them all) and the path a guest in another language takes.
- Compatibility checks (`tests/compat.rs`), from 0.2.0 on:
  - Each release's WIT file is kept in `wit-released/<version>.wit`. A test fails if
    the current file's contract (its text without comments) differs from the latest
    copy's while the version is the same, or if the version went down, or the host's
    `WIT_VERSION` isn't the file's.
  - For each released copy of the current minor version, and each of its worlds,
    `wit_component::semver_check` (a dummy component of the old world's shape, which
    wasmparser must accept where the new world is expected) checks the current world,
    asked only for the exports the old world has: new exported interfaces are fine,
    since the host looks them up one by one. Tried against hand-made changes, it fails
    a function added to an exported interface (`about`, `panels`), a case added to
    `action` or `widget-kind`, a field added to `tool-info`, a parameter's type changed
    and an imported function removed, and passes a function added to an imported
    interface, a method added to `document`, and new exported or imported interfaces.
  - The guests built for each release are kept in `tests/fixtures/`
    (`example-<version>.wasm`, `minimal-<version>.wasm`) and loaded: those of the
    current minor version must load and have what they export (the example's panels,
    menu items, tools, splat and mesh formats); others must be refused with the version
    message (`example-0.1.0.wasm`).
- Tests otherwise as before; the 0.1.0 fixture's tests became the minimal guest's
  (loads with only menus, one right) and the refusal's.

## Versions

How the contract changes from here:

- An additive change (a new function in an imported interface, a new method on a
  resource, a new type, a new exported interface in `full-plugin`) bumps the patch
  version in the WIT file's `package` line and `WIT_VERSION`. Anything else is a
  breaking change and bumps the minor version, which refuses every older guest: do it
  rarely, and gather what it fixes first.
- At a release whose WIT file changed: copy it to `wit-released/<version>.wit`, build
  the example (without `misbehave`) and `plugins/wasm-minimal` for `wasm32-wasip2`, and
  add them as `tests/fixtures/example-<version>.wasm` and `minimal-<version>.wasm`.
  `plugins/sdk`'s version follows the WIT file's.
- `the_version_goes_up_whenever_the_contract_changes` fails as soon as the file's
  contract changes without a bump, so the bump comes with the change rather than at
  the release.

## Costs

- `wasmtime` with Cranelift is a large dependency (75 more crates in the lock file,
  a slower first build). It's behind a feature, and the web build never has it.
- Components are compiled with Cranelift when first loaded (about 35 ms for the
  example), then kept in the cache: about 3 times their `.wasm` size on disk, in the
  user's local (not roaming) cache folder.
- Natively, calls run on the plugin's own thread ("Calls off the UI thread", step 3), so
  a menu item that reads every splat of a large cloud no longer freezes the UI; it holds
  up that plugin's later calls instead (its 5 s time limit applies), and its answer comes
  a frame or more after the call. On the web, menus, panels and tools still run on the
  page, which waits for them (and can't stop one at its limit); so do formats and jobs
  in the single-threaded build.
- A call or job reads a `Document::snapshot`, which copies nothing when taken (step 2).
  An edit made while one is held copies the part of the document it changes, the whole
  cloud for one changed splat; calls are short and edits wait while a job runs, so it
  should be rare.
- An edit holds its values twice while it's checked and kept (the plugin's list, the
  host's copy), and `set-splats` keeps each touched splat's old data, all of it, for undo.
- An active tool is called when the pointer moves, presses or releases, with the 5 s
  limit of other calls; while an answer is to come only the latest move is kept, so a
  slow hover lags behind the pointer rather than queueing. Each of its keys' events (a
  press, each repeat, a release) is a call too, and so is each answered pick, of which a
  tool that picks while hovering gets about one per GPU readback (a frame or a few), and
  each frame a gizmo is dragged and moves.
- A slider being dragged calls `update` and `view` once a frame; cheap for the example
  (a shader parameter changes), but a plugin doing real work per event should wait for
  `done`.
- A view's images cross the boundary with every view (up to 16 MB copied and hashed),
  even when the GPU's copy is kept; a plot is drawn every frame (up to 100000 points).
- A plugin not allowed is still compiled (or read from the cache) and linked at
  start-up, to read its imports, and kept until the app closes so allowing it doesn't
  compile it again.
- A mesh being read is held twice at its peak (the builder's pieces, then the
  `Primitive`s made from them, briefly), and a fetched file twice (read by the host,
  copied into the plugin). Writing copies each range the plugin asks for out of the
  scene; textures are copied whole.

## Next phases

- **More widgets** within 0.2 would need a second `panels` (`widget-kind` can't gain a
  case), as 0.1 needed `panels2`. Two ways to leave room, for the next minor version: a
  `custom(tuple<string, list<u8>>)` case (a kind's name and its encoded fields) that
  the host draws if it knows the name and shows a placeholder for if not, so new kinds
  become new names, as tools' keys are names rather than an enum (the price is a format
  to define and check by hand instead of WIT's); or views built by calls into the host
  (a `view-builder` resource lent to `view`, one method per widget kind), where a new
  kind is a new method, which is additive. The second also suits marks and shapes, but
  costs a call per widget.
- **More from images:** a guest-held image (a resource the guest updates) so an
  unchanged one doesn't cross the boundary with every view; clicks on an image or plot
  (the point under the pointer) as events.
- **More for tools:** Escape for a tool that needs it: the tool would have to
  say whether it used the key (as `Tool::cancel` does), so that the app can leave the
  tool otherwise; that's a new function, not a name in `keys`. A pick's normal and the
  splat or mesh it found, which the app's pick API doesn't read back yet. More from the
  gizmo: snapping (the app's axes editor snaps to 15° with Ctrl), which handle is
  dragged, several targets, and the shared Global / Local setting (which needs
  `uses-orientation` in a `tool-info2`).
- **Project formats:** a `project-formats` export whose read gets a document builder
  (layers: splats through a `cloud-builder` per layer, meshes through a `mesh-builder`
  per layer, each with a name, transform, visibility and color adjustment; the camera,
  view and lighting settings as records; an environment as linear RGB floats) and the
  resolver, and whose write gets the scene lent the same way (skipping deleted splats
  and removed layers for the plugin). `ViewSettings` and `LightingSettings` are large
  and change often, so they'd want versioned records of the fields worth keeping, or
  the JSON the app saves them as.
- **Splat formats with neighbours:** `read-with(format, data, out, files)`, once
  `SplatFormat::read` takes a resolver (or a path, as `MeshFormat::read_from` does),
  e.g. for a SOG folder's `meta.json` and images. Within 0.2 it would go in an exported
  interface of its own, since `formats` can't gain a function.
- **Encoded textures:** if decoding in the guest proves too costly, `add-encoded-texture`
  with PNG or JPEG bytes, decoded by the host under `image`'s limits.
- **Reasons for rights:** a plugin saying why it needs each right, shown when the user
  is asked. It must be read without running the plugin (a custom section of the
  component, or a file next to it), since nothing runs before it's allowed; an export
  would mean starting it first. The manifest section planned below
  ([Finding and keeping plugins](#finding-and-keeping-plugins)) would carry them.
- **Finer rights:** "only selects" against "deletes and moves" would need `editing`
  split into interfaces; rights by file format (which formats a plugin adds) could come
  from its exports.
- **Dropping a plugin at once:** taking a right back takes effect at the next start;
  doing it at once needs `Registry` to remove a plugin's tools, panels, menu items and
  formats (and the app to drop its tabs and settings).
- **Web, finding plugins, calls off the UI thread:** planned, see the next section.

## Plan: the web, finding plugins, calls off the UI thread

Status: calls off the UI thread done natively (steps 1 to 3, below), and plugins'
manifests read, rights kept by id and plugins installed from a file on the desktop
(see Finding and keeping plugins); on the web, plugins run on wcmp and are installed
into the browser's storage (see Order), with their memory limited and calls marked
(step 4), and their formats and jobs run in a second instance (step 6): on the page's
thread in the single-threaded build, and on a worker apart of the plugin's own (on a memory
of its own) in the threaded build (step 7), where a format's time limit and a job's cancel
end the worker. Worked out from two
spikes (2026-10-27, outside
the repo) and a later discussion (2026-11-11). Three pieces: an engine to run components
in the browser, a way to find, install and identify plugins (needed on the desktop too),
and plugin calls that don't block the UI thread (which the web needs for time limits,
and which fixes the desktop's freezes too).

### Running components in the browser

No browser runs components natively, and none has a date for it. Three ways to run them:

| | wasmtime + Pulley, built for wasm32 | wcmp (a polyfill in Rust) | jco (transpiles to core modules + JS) |
|---|---|---|---|
| Host | This one: the same `bindgen!` and adapters | Nearly this one: its `bindgen!` mirrors wasmtime's and compiled our world as is | A second one: the imports again as JS functions, the exports called through JS |
| 1M-splat loop in the guest | ~70× slower than V8 (Select Faint Splats: 244 ms) | V8's speed (6–7 ms) | V8's speed |
| Load of the example | 310–430 ms (Cranelift compiling to Pulley) | 66 ms | — |
| Time and memory limits | Yes: fuel (no epoch thread on the web) | None | None |
| Size | +2.6 MB gzip | +1.4 MB gzip | Small, plus the transpiler if it runs in the page |
| Open problems | WASI stubs by hand (`wasmtime-wasi` doesn't build for wasm32-unknown-unknown) | MPL-2.0, not in `deny.toml`'s allowlist; `wcmp-wasm-core-web` pins wasm-bindgen 0.2.126 (the app is on 0.2.129); no `define_unknown_imports_as_traps` | See below |

- **jco fits the trust model worst.** Its JS glue runs with the page's rights, outside
  the sandbox: glue shipped by a plugin's author is arbitrary JS, so the rights the user
  allows would mean nothing. The app would have to transpile in the page (shipping jco's
  transpiler and importing what it writes from a `blob:` URL), which makes code
  generated from an untrusted file part of the attack surface. And it's a second host,
  for a contract whose host is about 6300 lines today. wcmp and Pulley write no JS: the
  component is parsed in Rust, and its core modules run as WebAssembly (or interpreted).
- **Pulley's speed matters less than the numbers say.** Per-splat work belongs in GPU
  filters, which a plugin returns as actions, so a call that reads little (a menu item,
  a panel's update, a tool's hover setting up a filter) stays cheap; a guest looping over
  every splat suffers. It's the only option that behaves exactly as the desktop does.
- **wcmp's calls are `async fn`s.** A call that doesn't wait on anything finished on its
  first poll with a no-op waker, natively and in Node, which is how the spike called it
  synchronously; that isn't documented. Async there is only the API's shape: the guest
  runs to the end on whatever thread polls it, so it gives the UI no relief and no limit.
- **Needed whichever engine:**
  - Time limits for wcmp or jco: a Web Worker per plugin, terminated on a timeout, which
    needs calls that don't block (below). Without a worker, an endless loop hangs the
    tab until the browser offers to stop it, and starts again on reload; so mark each
    call in storage before it and clear the mark after, and switch off at start-up a
    plugin whose mark is still there. A `?safe` URL that starts without plugins is the
    other way out.
  - Memory limits: rewrite the maximum of each core module's memory before instantiating
    it (wasmparser and wasm-encoder are in the tree already).
  - Formats and jobs: natively they get a fresh instance from the `Send + Sync`
    `InstancePre`. wcmp's and jco's objects are JS handles, so each worker compiles the
    plugin itself, and the single-threaded build runs them inline.
  - No compile cache on the web: browsers compile WebAssembly fast enough.
  - The engine could be a second wasm bundle fetched when the first plugin is installed,
    so visitors who use none don't download it; the price is a JS bridge between the two
    (load, call, the imports' callbacks) and a more involved trunk build.

### Finding and keeping plugins

Not only the web's problem: the desktop finds plugins in a folder, and the web has none.

- **Getting the bytes in**, from least to most work: Load plugin… or dropping a `.wasm`
  on the window (`rfd` works on the web; done on the desktop as Install plugin…, which
  copies the file into the plugins folder: `app.md`, "Installing plugins"); plugins
  deployed next to `index.html`, listed
  in a `plugins.json` (the web's `plugins/` next to the executable); a URL
  (`?plugin=https://…`), which makes links shareable, always through the rights dialog
  and never allowed silently, and only from hosts that send CORS headers; a catalog.
- **Keeping them:** IndexedDB or OPFS. localStorage is too small, and eframe's storage
  uses it already.
- **Identity.** A plugin is its file name today: the rights the user allowed and the
  cache are kept by it, and `name` is an export, so the plugin must run to say it. The
  web has no lasting file names, and a catalog needs an id and a version anyway. So: a
  `gausswerk:manifest` custom section with an id (`author.plugin`), version, contract
  version, description, homepage and a reason for each right, read without running the
  plugin as its rights are read from its imports. The rights would then be kept by id,
  with a hash of the bytes so an update is noticed. A component without the section
  keeps its file name as its id. Done: the section and its checks (`manifest.rs`,
  `docs/plugins.md`, "Manifest"), with an SDK macro; the contract version comes from the
  imports, as before, rather than the manifest. The app shows it where it asks about
  rights. Done too: rights kept by id with the SHA-256 of the file allowed
  (2026-11-12). An id is the plugin's own claim, so only the very file allowed loads
  without a question: another (an update, or a file claiming an allowed plugin's id) is
  asked about again, saying what changed. The price is a question per update; a
  catalog's index, whose hashes the user trusts with the repository, could spare it.
  Of two files with one id, the first by name loads.
- **A catalog**, after Blender's extensions (4.2 and later): a *repository* is the URL of
  an index (JSON: id, version, contract version, download URL, sha256, size, rights,
  description); there's a default one and users can add others. The same on both
  platforms: the desktop downloads into its plugins folder, the web into its storage.
  The sandbox and the rights dialog are what let the index be lightly curated: no review
  of the code, the index's hash checks the download and HTTPS the index. Open: whether
  an id belongs to (repository, id) or the first one installed wins, and who keeps the
  default repository. On the web every download host must send CORS headers (GitHub
  Pages and raw.githubusercontent.com do; release assets need checking).

### Calls off the UI thread

Before this plan, every call into a plugin ran on the UI thread and returned before the
frame went on, so a heavy one froze the app (natively, step 3 below has ended that). If
instead the host sends a request and applies the answer when it comes, a plugin can run
on a thread of its own natively
and on a worker on the web (where terminating the worker is the time limit), the UI never
waits, and both platforms share one way of calling. Jobs and formats work this way
already; the component model's async (WASI 0.3) could later be used on the same model.

- **What it costs:**
  - Answers made against an older document: the user can edit while a plugin works.
    Idea 13 covers part of it; an answer would also carry the version of the document
    it was made against, for the host to apply, adjust or drop.
  - Pointer moves mustn't queue: while a tool is answering, the moves in between are
    dropped and only the latest sent.
  - What the host must know within the frame can't be asked: e.g. whether a tool used
    Escape (see [Next phases](#next-phases)). The rule: what the host needs at once, the
    plugin declares up front as data (as `keys` is); only what can wait is asked.
  - A frame or two of lag: a panel shows its last view until the new one comes, and a
    dragged slider trails by a frame.
  - Tests step until no call is waiting, instead of checking right after one.
  - The document, which is lent for one call (`host::DOCUMENT`, a scoped thread-local),
    can't be lent to another thread, and copying it (about 60 bytes per splat) for every
    pointer move is too much. Another thread needs a read-only snapshot it can share
    (e.g. the arrays behind an `Arc`, copied on write by an edit): a change to `gw-core`,
    which the walk source would use too (`roadmap.md`, Web).
- **Steps:**
  1. Calls become requests whose answers the app checks each frame (a channel's
     `try_recv`, not Rust futures: egui's frame loop already polls), while still running
     inline on the UI thread, so the answer is there in the same frame. Nothing changes
     for the user; the call sites then don't change again.
  2. The shareable read-only snapshot of the document in `gw-core`.
  3. Plugins run off the UI thread: natively first (a `Store` can live on another
     thread; the time limits stay as they are), then a worker per plugin on the web.
- **Step 1, done** (`answer.rs`; the app's side in `app.md`, "Sandboxed calls"). No
  call's answer is waited for where it's used; calls still run inline, so every
  answer is there in the same frame, and nothing changed for the user.
  - `gw-plugin-api` has a `FrameHook`, which the app calls every frame a document is
    loaded, after the tools, panels and menu items and before the frame's edits are
    made. Each sandboxed plugin registers one. Menu items, panels' events and tools'
    hits don't edit: their reply (what the call returned, with the edits and job it
    asked for, taken out of the store as soon as it returns) goes to a channel
    (`std::sync::mpsc`), and the hook does the replies there in order. They wait while
    edits can't be made (they'd be dropped), and after one that starts a job.
  - `receive_hits` returns no command: the hook makes the hits' edit, as one undo step
    as before. A tool's stroke asks the app for no selection of its own, so it's still
    the only step.
  - A view, an overlay and a tool's options are asked for again when their key moves
    (the document's revision, the plugin's changes), one call at a time, and the last
    answer is shown meanwhile.
  - A tool's answers queue and are done in order in its `update`, as before. When it's
    deactivated, those still to come go to the hook, which makes their edits only: the
    marks, stroke, picks and gizmo were for the active tool.
  - Settings, which the app asks for when it saves and can't wait for, are kept by the
    host: every panel's and tool's are asked for again after each change (by the hook,
    and by `save_settings`), so no change to the contract was needed. A stopped plugin
    saves none, as before. Loading settings, an option's change and deactivating a tool
    expect no answer: they're sent and not waited for.
  - For step 3: an answer sent from another thread must wake the UI
    (`egui::Context::request_repaint`, or a worker's message handler doing it), since
    nothing polls without input.
- **Step 2, done** (`gw-core`'s `Snapshot`; `editing.md`, "Snapshots"). A document keeps
  its parts behind `Arc`s, and `Document::snapshot` shares them: it copies nothing, can
  go to another thread, and keeps what it saw, since an edit copies the part it changes
  first while a snapshot shares it (`Arc::make_mut`). `Document` derefs to its own
  snapshot, so reading code is unchanged and can take `&Snapshot`. The host lends a
  `&Snapshot` (`host::DOCUMENT`), and jobs run on one instead of copying the arrays (a job
  that didn't ask for the higher SH still reads none, as the contract says).
  - The copy an edit makes is of a whole part: one splat changed while a snapshot is
    kept copies the whole cloud. Calls are short and edits wait while a job runs, so it
    should be rare; if not, the cloud's arrays could get an `Arc` each (positions,
    rotations, ... copied apart), a change to `SplatCloud`'s public fields.
- **Step 3, done natively** (`calls.rs`; `app.md`, "Sandboxed calls"). A started plugin's
  store moves to a thread of its own, which makes the calls the UI sends it in the order
  sent, each with a snapshot of the document, and wakes the UI after each (the frame hook
  hands it egui's context: `FrameHook::frame` gained the parameter). The UI never waits
  for a plugin; a call that runs until its time limit holds up only that plugin's later
  calls. What the store must do around a call (taking what it asked for, the gizmo's
  state, dropping a bad answer's requests) goes with the call, so only its thread
  touches it. Along with it:
  - Calls are sent at the end of the frame (`FrameHook::after_frame`, called after the
    frame's edits are made), not when asked: a snapshot taken when asked would still be
    held by a call running when the frame's edits are made, which would then copy the
    cloud (several GB for a big scene). So a call is made on the document as the frame
    that asked left it, and its answer comes in a later frame, never the same one.
  - An answer made on a document since closed is dropped; one made on an older revision
    is made against the document as it is (the commands work out their splats when first
    applied and skip those gone). Nothing is adjusted yet (idea 13's part): a tool's
    stroke still lands where the pointer was.
  - A tool's hovers and drags don't queue behind a busy plugin: while an answer is to
    come, only the latest is kept, and sent once the answers are in.
  - A panel asks its overlay again when it asks for its view, since calls are made in
    order: the overlay is made after the view it may depend on (it used to be asked
    again when the view's answer came, a frame or two later).
  - Settings the app saves are the last answered: a change in the last frame or two
    before saving may be missed.
  - Tests wait for the plugins' calls (`wait_for_calls`) and step a frame more where an
    answer is used.
  - A call still running when the next frame's edits are made (one slower than a frame,
    while the user edits) still makes them copy what they change: chunked storage (an
    `Arc` per block of splats) would make that copy the blocks changed only.
  - A tool deactivated while its answers are still to come leaves them to the frame
    hook, which makes their edits only (a test covers it).
  - Left: the web (a Web Worker per plugin, once it has an engine).

### Order

Two tracks that don't depend on each other: finding plugins (the manifest section,
rights kept by id, installing from a file or URL with storage, repositories), which
helps the desktop at once; and calls off the UI thread (steps 1 to 3). The web needs
both, plus its engine: Pulley (one host, slow, limits) or wcmp (fast, no limits, a
license exception and wasm-bindgen's pin to settle), with jco only if both stall.

**The web's engine: wcmp** (decided 2026-11-12): plugins run at the browser's speed,
and limits come from the worker around them, not the engine. Natively the host stays on
wasmtime, for its epoch and memory limits. Steps:

1. **The dependency** (done 2026-11-12). wcmp 0.1.2 and `wcmp-wasm-core-web` pin
   `wasm-bindgen = 0.2.126`; the app can't go down to it (wgpu 30 needs `js-sys`
   0.3.104, which needs 0.2.127), and Cargo builds one wasm-bindgen only, nor can it
   relax another crate's requirement. So they come from a fork,
   `Mistale/wasm-component-model-polyfill` (branch `relax-wasm-bindgen-pin`, one commit
   on v0.1.2: the pin relaxed to `0.2.126`, caret, which upstream keeps only for its own
   test tools, its `Cargo.lock` holding 0.2.126 for them; and the one file whose name
   has a colon renamed, as Windows can't check it out, nor Cargo as a git dependency),
   through `[patch.crates-io]` at a fixed `rev`, until a release relaxes the pin. They
   are gw-plugin-wasm's dependencies on wasm32 only, and build there against 0.2.129;
   they have yet to be run. MPL-2.0 has an exception for the five wcmp crates alone in
   `deny.toml` (file-level copyleft: their files stay MPL, the app stays MIT), which
   also allows the fork as a git source; `about.toml` accepts MPL-2.0 for the notices,
   whose header (`about.hbs`) says where wcmp's source is.
2. **One host on two engines** (done 2026-11-12: `engine.rs`, `wasi.rs`,
   `cfg(wcmp)` from `build.rs`; `cargo test -p gw-plugin-wasm --features wcmp` runs the
   guest tests on wcmp over its wasmtime backend, 38 pass and 18 needing limits, a call
   thread, formats, jobs or the cache are skipped; the crate builds for wasm32. With the
   browser backend instantiating doesn't finish on the first poll, so on wcmp
   `prepare_bytes_async` and `Prepared::start_async` await compiling and instantiating;
   the calls then do finish on the first poll. Run in Node from a scratch crate: the
   example compiles in 20 ms, starts in 10 ms and a panel's `view` reading 1000 splats
   answers in 4 ms; the 0.1 guest is refused with why. The same in Chromium 156, in a
   page served from the scratch crate's `--target web` build. Left for step 5: errors
   the host makes read "host error: …" there, which the app's messages should drop).
   The host code (`gw-plugin-wasm`) is written against
   wasmtime's component API, which wcmp's mirrors (its `bindgen!` compiled our world
   as is): an `engine` module picks wasmtime or wcmp by target, and what differs
   (`Resource`, `Linker`, the store) goes through it. wcmp's calls are `async fn`s that
   finish on the first poll when nothing waits; the host polls once and treats a call
   that doesn't finish as an error, so the undocumented behaviour is checked, not
   assumed.
3. **WASI on the web** (done with step 2: `wasi.rs`, generated from WASI 0.2's WIT),
   without `wasmtime-wasi` (which doesn't build there): stderr to the log, the clocks
   the browser's, insecure random numbers from a generator, no environment, stdin
   closed, and a trap for the rest (secure random numbers, exiting). wcmp has no
   `define_unknown_imports_as_traps`, so each function has a stand-in.
4. **Limits.** Memory: each core module's maximum rewritten before it's instantiated.
   Time: a call that runs too long in the single-threaded build can't be stopped, so
   each call is marked in storage before it and cleared after, a plugin whose mark is
   still there at start-up is switched off, and `?safe` starts without plugins. A
   worker per plugin (terminated at its limit) needs the host in the worker: the
   threaded build's workers (`gw-threads`) can run it; the single-threaded build would
   need a second bundle. Later, after the rest works.
   Done 2026-11-12 but for the worker:
   - Memory (`memory.rs`): before wcmp compiles a plugin, every memory its core
     modules define gets a maximum of at most the limit, rewritten in the component's
     bytes (a walk over its sections, the rewritten ones' sizes written again; no
     dependency). Growing past it fails and Rust's allocator aborts, a trap, as with
     wasmtime's store limits: the guest test asking for 1.5 GB is switched off on both
     engines. Each memory gets the whole limit; imported ones are another module's. One
     that needs more from the start is refused with why.
   - Time: `Running::call` measures each call on wcmp and switches the plugin off once
     one returns over its limit ("it ran for 73 ms, over its time limit of 50 ms"), as
     natively it would have been stopped. And the host marks each call while it runs
     (`CallMarks`, the app's `LocalMarks` in localStorage, a key per plugin: setting one
     doesn't wait, and it outlasts the page), and what a plugin is asked as it starts;
     not instantiating, which waits for the browser while other plugins start. At the
     next start the app takes the marks left, and a plugin with one has its rights taken
     back (refused, as if the user had: Help → Plugins can allow it again), with a
     notice saying why. Another tab of the app starting during a call would take its
     mark for one left; calls are short, so that's left.
   - `?safe` in the address starts without reading the plugins kept (installing still
     works); the marks are then left for the next start.
   - Traps in the browser: where it has JavaScript Promise Integration (Chromium), wcmp
     makes each call through `WebAssembly.promising`, and a trap only rejects the
     call's promise, read on a later microtask; polled once, every trap (a panic, an
     allocation past the limit) said "the call waited for something", and why was lost.
     The host's functions never wait, so the engine is made with `WebAssembly.Suspending`
     hidden for the moment the backend reads it (`engine.rs`, `without_jspi`): calls are
     then plain ones, as in browsers without JSPI, and a trap fails one at once. An
     option in wcmp's backend would be cleaner (a change for the fork, or upstream).
5. **Getting them in on the web** (done 2026-11-12: `sandboxed/web.rs`; `app.md`,
   "Sandboxed plugins on the web"): Install plugin… and dropping a file, kept in OPFS
   (a `plugins` folder of the site's origin private file system: a folder, as on the
   desktop, with promises where IndexedDB has request callbacks to wrap), approved by
   id and hash as on the
   desktop. The app's sandboxed code is one on both platforms but for what waits: the
   steps that don't (judging, deciding, where an install goes) are shared, and on the
   web reading storage, compiling and starting are futures whose results the app takes
   each frame. The feature stays off in the release builds, as on the desktop: the
   engine adds to the bundle of every visitor (a second bundle fetched with the first
   plugin, as above, would spare that). Errors made by the host read as on the desktop
   (`why`).
6. **Formats and jobs on the web** (done 2026-11-12: `side.rs`). Natively each file and
   job gets a fresh instance from the `InstancePre`, on a worker thread. On the web
   instantiating waits for the browser (wcmp's backend always instantiates through
   `WebAssembly.instantiate`, a promise; a synchronous `new WebAssembly.Instance` would
   need a change to it), and a format's `read` can't wait. So each plugin with formats or
   jobs gets a second instance, its side instance, made as it starts (`start_async` waits
   for it) and reused: every call gets its store's data afresh, but the guest's memory
   carries over. A trap, or a format's call over its file time limit (measured, as calls
   can't be stopped), ends only the side instance, as natively only that file's; another
   is made in the background (`spawn_local`), and calls meanwhile fail saying so. Side
   calls are marked as the plugin's others, so an endless one switches the plugin off at
   the next start. The browser's objects stay on their thread: side instances are kept in
   a thread-local map, and the `Send + Sync` `Template` holds a key. The single-threaded
   build runs formats and jobs on the UI thread, where the plugin started; a job then
   holds the page until it's done, and can't be cancelled. The threaded build runs them
   on workers, which have no side instance: there step 7 sends them to the plugin's own
   worker apart. Along with it, the host's
   memory for a plugin (`Limits::host_memory`) is 2 GB on the web: 4 GB, natively's, is 0
   in wasm32's `usize`, which turned away every file a format read. Checked in
   Chromium: an `.xyz` file read by the example's format, its isolated-splats job, and a
   format that traps twice, then a file read by a side instance made again.
7. **A worker apart per plugin for formats and jobs, threaded build** (2026-11-12:
   `lane.rs`, `call.rs`, `wire.rs`, gw-threads' `spawn_apart`). Every browser that has
   WebGPU has had Wasm threads for years (Chrome/Edge 92, Firefox 79, Safari 15.2; they
   need the page cross-origin isolated, which `isolation.js` sees to). The single-threaded
   build is the fallback where isolation can't be had, so the threaded build's formats
   and jobs needn't run on the page. They are already called from gw-threads workers (the
   loader's, `Background`'s), which, unlike the page, may wait: each call goes to the
   plugin's own worker and the caller waits for the answer. No API changes, no async
   variants, and no change to wcmp: the worker instantiates through wcmp's promise in its
   own event loop.
   - **On a memory of its own.** The spike's worker shared the app's memory, so ending it
     (`worker.terminate()`, which can't be refused) could leave a lock in that memory
     held (the allocator's spins, so the whole app would hang), and leaked what it held:
     its 2 MB stack, its thread-locals, its side instance, the call's data and what the
     call had made so far. Making termination safe in shared memory (only ending a worker
     outside the allocator, a handshake on two atomics, and a Web Lock to learn it had
     stopped) was weighed and turned down: it still leaked partial results, and held only
     while no host code took a shared lock, which nothing would check. Instead the
     plugin's worker is a worker apart: an instance of the app's module on a fresh memory
     (multi-memory doesn't help: Rust puts everything in memory 0). Nothing of the app's
     is ever its, so ending it leaves nothing locked or leaked, and the browser frees its
     memory with it; a bug in host code there can't harm the app's memory either.
   - gw-threads: `spawn_apart(entry, args, done) -> Apart` starts it (from the page):
     `worker.js` imports the glue and instantiates the module without a memory, so the
     glue makes one; wasm-bindgen runs `main` on a memory's first thread, so the app's
     `main` returns at once without a window. Then it calls the export `entry` (here
     `gw_plugin_wasm_apart`) with `args`: the app's `WebAssembly.Memory` (to reach the
     mailbox), the mailbox's index, the generation, and the plugin's seed (bytes, name,
     id, limits; encoded). `alone()` gives its rayon loops its own thread.
     `Apart::terminate` ends it.
   - Calls are values (`call.rs`: `Call` read, write, read-mesh, write-mesh, job;
     `Return` what each came to), run by `Call::run` on a side instance: on the page's
     thread in the single-threaded build (`side.rs`), on the worker apart in the
     threaded one. They cross as bytes (`wire.rs`, `cfg(wire)`: a `Wire` trait,
     little-endian numbers, lists of plain values copied whole with `bytemuck`; reading
     checks lengths and that lists agree, and never panics): splat clouds, mesh scenes
     (textures, materials and meshes each once, as shared; read back with new ids, as
     ids are per memory), a job's document, actions and edits. A job doesn't get the
     document but what it reads of it (`host::Copied`: its splats, each one's layer, the
     layers' matrices, and per splat whether it's selectable and selected, worked out on
     the caller's side), read through a `Doc` trait that `Snapshot` also implements. The
     higher SH coefficients go only to a job that asked for them. Natively (the tests on
     wcmp) every call goes through the encoding, so the guest tests cover it.
   - The mailbox (`lane.rs`): six `u32`s in the app's memory, the only thing both sides
     touch, with atomics alone (the worker reaches them through the browser's `Atomics`
     on the app's memory, and waits with `Atomics.wait`, which workers may). Its `state`
     is the worker's generation and a phase: idle, claimed, posted, taken, running,
     ready, room, answered, ended, dead. Every step is a compare-and-swap on the whole
     word, so a step of a worker already replaced fails. A caller claims the mailbox (one
     call at a time), puts in where its encoded call is, and waits; the worker copies the
     call into its memory (taken), runs it, says how long its answer is (ready); the
     caller makes room and says where (room); the worker copies the answer there
     (answered). The worker reads the caller's bytes only while taken, and writes only
     while room, both of which the caller waits out, so its buffers outlive any access.
     The caller may end a call only while running: over the file time limit (counted
     from when it starts running, not while it waits its turn) or once the job's progress
     is cancelled. It marks it ended and asks the page's keeper to replace the worker; the
     keeper terminates it, moves the mailbox to the next generation, idle, and starts the
     next. A job's progress comes back through the mailbox too. A worker whose memory
     grew past 256 MB (a big file: a memory never shrinks) says so with its answer, and
     the caller has it replaced. A host panic crashes the worker: the keeper marks the
     generation dead, waiting callers give up (or put a call not yet run in again), and
     the next call has the keeper start another. A trap ends only the side instance,
     made again on the same worker. The mailbox itself is leaked (24 bytes per plugin
     started): a worker ended may touch it a moment more.
   - Checked in Chromium (release build, 16 threads; the pane hidden, so the page's busy
     spans were measured with a `MessageChannel` ping instead of frames): a 1M-point
     `.xyz` (33 MB) read by the example's format in 657 ms, the page busy only adding the
     layer (70 ms); 1,001,000 points saved through its `.xyz` writer (24.6 MB, 1.4 s, the
     page never busy over 33 ms); Select Brightest 10% as a job (97,650 selected); the
     endless job cancelled in 77 to 92 ms, the next job on a new worker done in 292 ms;
     an endless `read` stopped at its limit ("it ran for 60027 ms, over its time limit of
     60000 ms"), the page never busy and answering menus meanwhile, the next read on the
     new worker in 105 ms; a 3M-point read (84 MB) after which the worker was replaced for
     its memory, and the next read on the new one. A new worker is ready in 12 to 13 ms
     (the browser keeps the compiled module).
   - The spike's shared variants of the format traits stay
     (`SplatFormat::read_shared(Arc<Vec<u8>>)`, `write_shared(Arc<SplatCloud>, ..)`,
     `MeshFormat::read_from` with an `Arc<Vec<u8>>`; default methods, so built-in formats
     are unchanged): a call holds the file rather than a copy until it's encoded.
   - Open:
     - Its calls aren't marked (`CallMarks`): the limit and cancel stand in for them.
     - Each call's data is copied twice each way (encoded, then into the other memory),
       and each plugin with formats or jobs has a worker with the app's whole module
       (its static data, ~8 MB of memory, besides what its calls use).
     - Checked in Chromium and Firefox (2026-11-12, by hand in Firefox: the example
       plugins install and work, the endless job is cancelled, the endless read stopped
       at its time limit with the page answering meanwhile and the next read working,
       and the page stays responsive through a big built-in job, splats to mesh on part
       of a real scene), not yet Safari.
     - The single-threaded build keeps step 6 (calls on the page, which they hold up).
