# Design note: sandboxed plugins (WebAssembly components)

Status: in place (`gw-plugin-wasm`, guest SDK `plugins/sdk`, example guests
`plugins/wasm-example`, `plugins/wasm-minimal` and `plugins/wasm-go` (Go), app feature `wasm-plugins`, on in every
release build). Plugins add menu items, panels, splat and mesh formats, background jobs,
splat edits and viewport tools, and the user allows each its rights. They run on wasmtime
on the desktop and on wcmp on the web, and are installed from a file. How to write one is
in `docs/plugins.md`. What's still open is under [Next phases](#next-phases) and
[Open on the web](#open-on-the-web); what stops the built-in plugins from being written
as sandboxed ones is surveyed in `sandboxed-plugin-gaps.md`.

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
   change with every build; the WIT file is the stable, versioned surface.
2. **Capabilities: a plugin can do nothing it isn't handed.** A component can only call
   its imports, and the WASI ones language runtimes import grant nothing but stderr, the
   time and random numbers (the filesystem has no folders). Adding a
   right means adding an import, which shows up in the WIT file, and the rights the user
   is asked about are read from a component's imports.
3. **Data is copied across the boundary, so calls are coarse.** A plugin reads splats a
   chunk at a time (`document.positions(start, count)`), not one call each. Data too big
   to copy stays in the host behind a handle (a WIT `resource`).
4. **Borrowed handles mirror Rust borrows.** A call takes `borrow<document>`, a handle
   valid only during that call, which the component model checks. The host lends a
   `Snapshot` for exactly that call (`host::DOCUMENT`, a scoped thread-local, since a
   `Store` must own its data).
5. **Plugins return edits as data; the host applies them.** A guest returns actions
   (select these splats, select by a GPU filter, set splat colors) and asks for edits. The
   host turns them into the same commands a compiled-in plugin makes, so undo, validation
   and GPU work stay in the host.
6. **Failures are contained.** Each call has a time limit (wasmtime's epoch interruption)
   and each plugin a memory limit. A trap (time out, out of memory, a guest panic) returns
   an error instead of taking down the app, and the plugin is switched off for the
   session, since its state may be half-updated.
7. **Adapters keep the rest of the app unaware.** A loaded component becomes a
   `WasmPlugin: gw_plugin_api::Plugin` whose menu items, panels, formats and tools
   forward to it. The rest of the app sees an ordinary plugin.
8. **UI is data when code can't cross the boundary.** A guest can't hold an
   `&mut egui::Ui`, so it describes widgets (`view`) and gets events back (`update`):
   the Elm architecture, as in React Native, Figma's plugin UI and VS Code's webviews.
   The guest owns every value; the host only remembers one while the user is changing it.
9. **Additions don't break old plugins.** Each area is an exported interface the host
   looks up on its own, treating a missing one as "this plugin has none"; a new area is
   a new interface. A type can't grow, nor an exported interface gain a function, so
   what a guest says that's new comes in a new type passed to a new function, or as a
   call into the host (see 12). See [Versions](#versions).
10. **Never trust what comes back.** The host checks a view before drawing it (groups
    closed, numbers finite and in range, ids unique, sizes within limits) and shows the
    reason instead of a broken panel. Indices, labels and shaders in actions are checked
    as a compiled-in plugin's are.
11. **A store belongs to one thread; work elsewhere gets an instance of its own.** A
    plugin's store lives on its own thread, but files are read and jobs run on worker
    threads. What can cross is the compiled, linked component (`InstancePre`), so each
    file or job gets a fresh instance (cheap: the code was compiled once). The price: that
    call sees none of the plugin's state, as a Web Worker sees none of its page's.
12. **Asking for work is a call back into the host, not a new return type.** A variant
    can't gain a case without breaking older guests, so `start-job`, the `editing`
    functions and a tool's picks, hit previews and gizmo are imported functions the host
    records during a call and acts on once it returns. Cancelling a job needs no
    cooperation: the clock that enforces time limits checks its cancel flag too.
13. **A plugin's commands work out what they touch when applied.** A call's edits and
    selections are made after it returns, so each command finds its splats on first
    apply, after those before it: a `select` after a delete leaves out the deleted
    splats. This also lets an answer made on an older revision of the document be applied
    to the current one.
14. **A tool hears events, not frames.** A sandboxed tool is called only when the pointer
    moves or presses, or one of its keys goes down or up, and the host keeps drawing its
    marks until it answers again, or until the document or the plugin changes, when a
    plugin that exports `tool-marks` is asked for them. An idle tool costs no calls.

## Versions

A plugin built for 0.2.x of the WIT file loads in any app whose contract is that version
or a later 0.2; one built for 0.1 is refused with a message saying so. Contract 0.1 grew
additively over 14 versions, until its copies (`panels2`) and splits (`tool-keys`,
`tool-picks`, ...) were worth one break, 0.2, with one interface per area.

How the contract changes from here:

- An additive change (a new function in an imported interface, a new method on a
  resource, a new type, a new exported interface in `full-plugin`) bumps the patch
  version in the WIT file's `package` line and `WIT_VERSION`. Anything else is a
  breaking change and bumps the minor version, which refuses every older guest: do it
  rarely, and gather what it fixes first.
- At a release whose WIT file changed: copy it to `wit-released/<version>.wit`, build
  the example (without `misbehave`) and `plugins/wasm-minimal` for `wasm32-wasip2`, and
  add them as `tests/fixtures/example-<version>.wasm` and `minimal-<version>.wasm`.
  The Go example (`plugins/wasm-go/build.sh`) is kept as `go-<version>.wasm` only when
  it starts using a newer contract: its build is several MB, and CI has no Go.
  `plugins/sdk`'s version follows the WIT file's.
- `tests/compat.rs` checks every released copy against the current file with
  wasmparser's type check and loads the guests built for each release.
  `the_version_goes_up_whenever_the_contract_changes` fails as soon as the contract
  changes without a bump, so the bump comes with the change rather than at the release.

## Calls off the UI thread

No call into a plugin is waited for. The host sends a request, and the answer comes back
through a channel a frame or more later (`answer.rs`); each plugin's store runs on a
thread of its own natively (`calls.rs`). So a heavy call holds up only that plugin, and
the same model lets the web run a plugin on a worker that can be ended at its time limit.
Calls are sent at the end of the frame (`FrameHook::after_frame`), so the snapshot a
call holds isn't still held while the next frame's edits are made, which would then copy
what they change.

The rule this sets for the contract: what the host must know within the frame (which keys
a tool takes, say) the plugin declares up front as data; only what can wait is asked.

## The web's engine: wcmp

No browser runs components natively. Of the ways to run them, wcmp was chosen
(2026-11-12): a component-model polyfill in Rust whose API mirrors wasmtime's, so one host
serves both (`engine.rs`), and whose guests run at the browser's own speed.

- **wasmtime with Pulley** (its interpreter, built for wasm32) would have been the same
  host with real time limits, but a guest looping over every splat ran about 70× slower,
  and it adds more to the bundle.
- **jco** (components transpiled to core modules and JS) was rejected: its JS glue runs
  with the page's rights, outside the sandbox, so the app would have to transpile in the
  page, and it would be a second host to keep in step.

What wcmp lacks, the host makes up for: memory limits written into the component's bytes
(`memory.rs`), WASI stand-ins (`wasi.rs`), and, since a call can't be stopped, each call
timed and marked in storage while it runs (`CallMarks`), so a plugin that ran over is
switched off when it returns and one that hung the page is switched off at the next start
(`?safe` in the address starts without plugins). Formats and jobs run in a second
instance of the plugin (`side.rs`): on the page's thread in the single-threaded build,
and in the threaded build on a worker apart, an instance of the app's module on a memory
of its own (`lane.rs`), which can be ended at a format's time limit or a job's cancel
without leaving anything of the app's locked or leaked.

wcmp comes from a fork through `[patch.crates-io]` until upstream finds exports under a
compatible version, and is MPL-2.0, with an exception for its crates alone in `deny.toml`.

## Finding and keeping plugins

A plugin is named by the id in its `gausswerk:manifest` section (or its file name
without one), read without running it, and what the user allowed is kept by that id with
the SHA-256 of the file: only the very file allowed loads without a question. Installed
plugins live in the plugins folder on the desktop and in the site's origin private file
system on the web.

Planned ways to get a plugin, besides installing from a file:

- plugins deployed next to the web app, listed in a `plugins.json`;
- a URL (`?plugin=https://…`), always through the rights dialog, only from hosts that
  send CORS headers;
- a catalog, after Blender's extensions (4.2 and later): a *repository* is the URL of an
  index (JSON: id, version, contract version, download URL, sha256, size, rights,
  description); there's a default one and users can add others, the same on both
  platforms. The sandbox and the rights dialog are what let the index be lightly curated:
  the index's hash checks the download and HTTPS the index, and an index's hashes could
  spare the question each update asks now. Open: whether an id belongs to (repository,
  id) or the first one installed wins, and who keeps the default repository. On the web
  every download host must send CORS headers (GitHub Pages and raw.githubusercontent.com
  do; release assets need checking).

## Costs

- `wasmtime` with Cranelift is a large dependency (75 more crates in the lock file,
  a slower first build). It's behind a feature, and the web build never has it.
- Components are compiled with Cranelift when first loaded, then kept in the cache: about
  3 times their `.wasm` size on disk, in the user's local (not roaming) cache folder.
- Natively, a call that reads every splat of a large cloud holds up that plugin's later
  calls (up to its time limit), not the UI. On the web, menus, panels and tools still run
  on the page, which waits for them; so do formats and jobs in the single-threaded build.
- An edit made while a call or job holds its snapshot copies the part of the document it
  changes, the whole cloud for one changed splat. Calls are short and edits wait while a
  job runs, so it should be rare; an `Arc` per array or per block of splats would make the
  copy smaller.
- An edit holds its values twice while it's checked and kept (the plugin's list, the
  host's copy), and `set-splats` keeps each touched splat's old data, all of it, for undo.
- An active tool is called on each pointer move, key event, answered pick and gizmo move,
  and for its marks (`tool-marks`) after each change to the document or the plugin.
  While an answer is to come only the latest move is kept, so a slow hover lags behind
  the pointer rather than queueing.
- A slider being dragged calls `update` and `view` once a frame, so a plugin doing real
  work per event should wait for `done`.
- A view's images cross the boundary with every view, even when the GPU's copy is kept;
  a plot is drawn every frame.
- A plugin not allowed is still compiled (or read from the cache) and linked at
  start-up, to read its imports, and kept until the app closes so allowing it doesn't
  compile it again.
- A mesh being read is held twice at its peak (the builder's pieces, then the
  `Primitive`s made from them), and a fetched file twice (read by the host, copied into
  the plugin).
- On the web's threaded build, each call to a worker apart copies its data twice each way
  (encoded, then into the other memory), and each plugin with formats or jobs has a
  worker holding the app's whole module.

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
- **More for tools:** what each of its keys does, for the status bar and the Controls
  window, as the app's tools say in `Tool::keys` (`keys` is names only, so a
  `tool-info2`). Escape for a tool that needs it: the tool would have to
  say whether it used the key (as `Tool::cancel` does), so that the app can leave the
  tool otherwise; that's a new function, not a name in `keys`. A pick's normal and the
  splat or mesh it found, which the app's pick API doesn't read back yet. More from the
  gizmo: snapping (the app's axes editor snaps to 15° with Ctrl), which handle is
  dragged, several targets, and the shared Global / Local setting (which needs
  `uses-orientation` in a `tool-info2`).
- **Answers made on an older document adjusted**, not only re-applied: an answer would
  carry the revision it was made against, so a tool's stroke made before an edit lands
  where it was meant to.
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
- **Finer rights:** "only selects" against "deletes and moves" would need `editing`
  split into interfaces; rights by file format (which formats a plugin adds) could come
  from its exports.
- **Dropping a plugin at once:** taking a right back takes effect at the next start;
  doing it at once needs `Registry` to remove a plugin's tools, panels, menu items and
  formats (and the app to drop its tabs and settings).
- **The component model's async** (WASI 0.3) could later carry calls on the same
  request-and-answer model.

## Open on the web

- Menus, panels and tools run on the page, where a call can't be stopped, only marked.
  A worker per plugin would stop them too, but needs the host in the worker, which the
  single-threaded build doesn't have.
- The worker apart's calls aren't marked: its time limit and cancel stand in for that.
- The engine adds to the bundle of every visitor. A second bundle fetched with the first
  plugin would spare that, at the price of a JS bridge between the two and a more
  involved trunk build.
- `engine.rs`'s `without_jspi` hides `WebAssembly.Suspending` from wcmp so that a trap
  fails a call at once instead of being lost in a rejected promise; an option in wcmp's
  backend would be cleaner.
- Checked in Chromium and Firefox, not yet Safari.
