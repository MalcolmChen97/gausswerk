# Design note: sandboxed plugins (WebAssembly components)

Status: in place (`gw-plugin-wasm`, SDK `plugins/sdk`, guests `plugins/wasm-example`,
`plugins/wasm-minimal` and `plugins/wasm-go`, feature `wasm-plugins`, on in every release
build). How to write one is in `docs/plugins.md`; what the contract still leaves out is in
`sandboxed-plugin-gaps.md`; what's open on the web is [below](#open-on-the-web).

## Goal

Load plugins that weren't compiled into the app, from people the user doesn't have to
trust. Compiled-in plugins (`gw-plugin-api`) stay the fast path for built-in features.

Rejected: a native shared library (`libloading`), since Rust has no stable ABI and the
plugin would run with all of the app's rights; a scripting language (Rhai, Lua), since it
locks authors into one language, while a component can be written in any language with
WIT tooling.

## The ideas it's built on

1. **The contract is an interface definition**, `wit/gausswerk.wit`, from which both
   sides generate bindings: stable and versioned, unlike `gw-plugin-api`'s Rust traits.
2. **Capabilities:** a component can only call its imports, so a right is an import, and
   the rights the user is asked about are read from them. The WASI imports grant stderr,
   time and random numbers only.
3. **Data is copied, so calls are coarse:** splats are read a chunk at a time; what's too
   big to copy stays in the host behind a `resource`.
4. **Borrowed handles mirror Rust borrows:** a `borrow<document>` is valid for one call,
   backed by a `Snapshot` lent through a scoped thread-local (`host::DOCUMENT`).
5. **Edits come back as data** (`gw_core::Edit`) and become the same commands a
   compiled-in plugin makes, so undo, validation and GPU work stay in the host.
6. **Failures are contained:** a time limit per call, a memory limit per plugin; a trap
   is an error, and switches the plugin off for the session.
7. **Adapters:** a component becomes a `WasmPlugin: gw_plugin_api::Plugin`; the rest of
   the app sees an ordinary plugin.
8. **UI is data:** a guest describes widgets (`view`) and gets events back (`update`),
   the Elm architecture. The guest owns every value.
9. **Additions don't break old plugins:** each area is an exported interface, a missing
   one meaning "none"; types and exported interfaces never grow, so what's new comes as a
   new type and function, or a call into the host (see [Versions](#versions)).
10. **Never trust what comes back:** views, indices, labels and shaders are checked as a
    compiled-in plugin's are; a bad view shows the reason instead of a panel.
11. **A store belongs to one thread:** formats and jobs get a fresh instance from the
    shared `InstancePre`, and see none of the plugin's state, as a Web Worker.
12. **Asking for work is a call into the host** (`start-job`, `editing`, `requests`,
    a tool's picks and gizmo), recorded during the call and acted on once it returns,
    since a variant can't gain a case.
13. **Commands find what they touch when applied**, in order, so a `select` after a
    delete leaves the deleted splats out, and an answer made on an older revision still
    applies.
14. **A tool hears events, not frames:** it's called on pointer and key events, and asked
    for its marks (`tool-marks`) after the document or the plugin changes. An idle tool
    costs nothing.

## Versions

A plugin built for 0.2.x loads in any app on that or a later 0.2; one built for 0.1 is
refused with a message saying so.

- An additive change (a function in an imported interface, a method on a resource, a new
  type, a new exported interface in `full-plugin`) bumps the patch version in the WIT
  file's `package` line and `WIT_VERSION`. Anything else bumps the minor version and
  refuses every older guest: do it rarely, gathering what it fixes first.
- At a release whose WIT file changed: copy it to `wit-released/<version>.wit`, build the
  example (without `misbehave`) and `plugins/wasm-minimal` for `wasm32-wasip2`, and add
  them as `tests/fixtures/example-<version>.wasm` and `minimal-<version>.wasm`. The Go
  example (`plugins/wasm-go/build.sh`) is kept as `go-<version>.wasm` only when it starts
  using a newer contract (its build is several MB, and CI has no Go). `plugins/sdk`'s
  version follows the WIT file's.
- `tests/compat.rs` type-checks every released copy against the current file and loads
  each release's guests; `the_version_goes_up_whenever_the_contract_changes` makes the
  bump come with the change.

## Calls off the UI thread

No call into a plugin is waited for: the host sends a request and the answer comes back
through a channel a frame or more later (`answer.rs`), each plugin's store on a thread of
its own natively (`calls.rs`). Calls are sent in `FrameHook::after_frame`, so the
snapshot a call holds isn't still held while the next frame's edits are made.

The rule this sets for the contract: what the host must know within the frame (which keys
a tool takes) the plugin declares up front; only what can wait is asked.

## The web's engine: wcmp

wcmp is a component-model polyfill in Rust whose API mirrors
wasmtime's, so one host serves both (`engine.rs`), and guests run at the browser's speed.
Rejected: wasmtime with Pulley (about 70× slower on per-splat loops, a bigger bundle) and
jco (its JS glue runs with the page's rights, and would be a second host).

What wcmp lacks, the host makes up for: memory limits written into the component
(`memory.rs`), WASI stand-ins (`wasi.rs`), and, since a call can't be stopped, calls
marked in storage while they run (`CallMarks`), so one that ran over is switched off when
it returns and one that hung the page at the next start (`?safe` starts without plugins).
Formats and jobs run in a second instance (`side.rs`): on the page in the single-threaded
build, on a worker apart with a memory of its own in the threaded one (`lane.rs`), which
can be ended at a time limit or a cancel.

wcmp comes from a fork through `[patch.crates-io]` (see the roadmap) and is MPL-2.0, with
an exception for its crates alone in `deny.toml`.

## Finding and keeping plugins

A plugin is named by the id in its `gausswerk:manifest` section (or its file name), read
without running it. What the user allowed is kept by id with the file's SHA-256, so only
that very file loads without a question. Installed plugins live in the plugins folder on
the desktop and in the origin private file system on the web.

Planned, besides installing from a file: a `plugins.json` next to the web app; a URL
(`?plugin=https://…`, always through the rights dialog, CORS hosts only); and
repositories after Blender's extensions: an index URL (JSON: id, version, contract
version, download URL, sha256, size, rights), a default one and others users add. Open:
whether an id belongs to (repository, id), and who keeps the default repository.

## Costs

- wasmtime with Cranelift adds 75 crates and a slower first build (behind a feature, never
  on the web). Compiled components are cached at about 3× their size, in the local cache.
- Natively a heavy call holds up only that plugin; on the web, menus, panels and tools
  run on the page, which waits for them (formats and jobs too, single-threaded).
- An edit made while a call or job holds its snapshot copies what it changes (the whole
  cloud for one changed splat); an `Arc` per block of splats would make that smaller.
- Edits are held twice while checked, and `set-splats` keeps every touched splat's old
  data for undo. A mesh being read, and a fetched file, are held twice at their peak.
- A dragged slider calls `update` and `view` every frame, and a view's images cross the
  boundary with every view. An active tool is called on every pointer move, keeping only
  the latest while an answer is to come, so a slow hover lags rather than queues.
- A plugin not allowed is still compiled and linked at start-up, to read its imports.
- On the threaded web build, a call to a worker apart copies its data twice each way, and
  each plugin with formats or jobs has a worker holding the app's whole module.

## Open on the web

- Menus, panels and tools run on the page, where a call can only be marked, not stopped:
  a worker per plugin needs the host in the worker, which the single-threaded build lacks.
- The worker apart's calls aren't marked: its time limit and cancel stand in for that.
- The engine adds to every visitor's bundle; a second bundle fetched with the first plugin
  would spare that, at the price of a JS bridge and a more involved trunk build.
- `engine.rs`'s `without_jspi` hides `WebAssembly.Suspending` so a trap fails a call at
  once; an option in wcmp's backend would be cleaner.
- Checked in Chromium and Firefox, not yet Safari.
