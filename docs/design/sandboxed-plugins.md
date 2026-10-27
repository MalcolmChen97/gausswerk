# Design note: sandboxed plugins (WebAssembly components)

Status: phase 1 is implemented (`gw-plugin-wasm`, example guest `plugins/wasm-example`,
app feature `wasm-plugins`). Desktop only.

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
   (`package gausswerk:plugin@0.1.0`). Changes are additive; breaking ones bump the
   version.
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
   traps once it passes the store's deadline) and each plugin with a memory limit
   (`StoreLimits`). A trap (time out, out of memory, a guest panic) returns an error
   instead of taking down the app; the plugin is switched off for the session (its items
   grey out with the reason), since its state may be half-updated.
7. **Adapters keep the rest of the app unaware.** A loaded component becomes a
   `WasmPlugin: gw_plugin_api::Plugin` whose menu items forward to it. The menus, the
   Plugins window and settings code see an ordinary plugin.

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

## Costs

- `wasmtime` with Cranelift is a large dependency (75 more crates in the lock file,
  a slower first build). It's behind a feature, and the web build never has it.
- Components are compiled at start-up (Cranelift); fast for small plugins. Wasmtime's
  compile cache could keep them between runs.
- Calls run on the UI thread: a menu item that reads every splat of a large cloud
  freezes the UI while it runs (its 5 s time limit applies).

## Next phases

- **Panels: UI as data (the Elm architecture).** A guest can't hold `&mut egui::Ui`. It
  would export `view(state) -> list<widget>` (labels, sliders, buttons, checkboxes with
  ids) and `update(event)`; the host draws the tree with egui each frame and sends
  clicks and value changes back. Panel overlays could return scene geometry
  (`SceneGeometry` is already plain data).
- **Tools:** input events in (pointer, keys, viewport pixels), selection shapes, overlay
  shapes and edits out.
- **Jobs:** long work on a worker thread, with its own store (a store isn't shared
  between threads).
- **File formats:** bytes in, a splat cloud out (`SplatFormat`), a natural fit.
- **Manifest and permissions:** a plugin declares what it imports (e.g. "writes
  selections", later "reads files it's given"), and the app asks the user on first load.
- **Web:** browsers run WebAssembly but not components yet; `jco` transpiles a component
  to a core module plus JS glue, which the web build could load.
