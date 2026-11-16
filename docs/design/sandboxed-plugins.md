# Design note: sandboxed plugins (WebAssembly components)

Status: in place (`gw-plugin-wasm`, guest SDK `plugins/sdk`, example guests
`plugins/wasm-example` and `plugins/wasm-minimal`, app feature `wasm-plugins`, on in every
release build). Plugins add menu items, panels (with overlays and saved settings), splat and
mesh formats, background jobs, splat edits and viewport tools (keys, surface picks, hit
previews, a gizmo); the user allows each its rights. They run on the desktop (wasmtime) and
the web (wcmp), off the UI thread on the desktop, and are installed from a file. Contract
0.1 grew additively over 16 steps; 0.2 broke it once, on purpose, into one interface per
area (see [Versions](#versions)). What each step added is in git's history. Finding
plugins (URLs, repositories) and the web's open points are in
[the plan](#plan-the-web-finding-plugins-calls-off-the-ui-thread).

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
   (`tool-keys`, `tool-picks`, ...) were worth one break (contract 0.2). The rules are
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
- **Finer rights:** "only selects" against "deletes and moves" would need `editing`
  split into interfaces; rights by file format (which formats a plugin adds) could come
  from its exports.
- **Dropping a plugin at once:** taking a right back takes effect at the next start;
  doing it at once needs `Registry` to remove a plugin's tools, panels, menu items and
  formats (and the app to drop its tabs and settings).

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
  copies the file into the plugins folder: `SandboxedPlugins::install`); plugins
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
- **Step 1, done** (`answer.rs`). No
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
- **Step 2, done** (`gw-core`'s `Snapshot`). A document keeps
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
- **Step 3, done natively** (`calls.rs`). A started plugin's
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
5. **Getting them in on the web** (done 2026-11-12: `sandboxed/web.rs`): Install plugin… and dropping a file, kept in OPFS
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
