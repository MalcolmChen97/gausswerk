# App shell: jobs, plugin API, camera, walk, UI, platform

- Layout of `GausswerkApp` (`app.rs` and `app/`): state that belongs together is one field
  of a struct of its own, in the module with the methods using it, so a feature touches
  its module rather than `app.rs`: `picking` (`app/picking.rs`: picks and focus),
  `selecting` (`app/selecting.rs`: the selection stroke, its hits, amending, face
  highlights), `readbacks` (`app/readbacks.rs`: histograms and per-splat values), `target`
  (`app/target.rs`: the transform target and local axes, committing transforms), `meshes`
  (`app/frame.rs`: the mesh caches), `project` (`app/project.rs`: file, saved state,
  quitting), `windows` (`app/about.rs`: the Help windows) and `environment`
  (`app/capture.rs`: the base map, captures, relighting caches). Each frame ends in
  `finish_frame` (`app/frame.rs`): `apply_actions` does this frame's `ToolAction`s, one
  call each (a new action is a method in the module it belongs to and an arm there), then
  `paint_viewport` queues the viewport's drawing. The menu bar is `app/menu_bar.rs`.
- UI state between sessions (`app/persisted.rs`): `Persisted`, one RON value in eframe's
  storage under `gausswerk_ui_v1` (natively `%APPDATA%/Gausswerk/data/app.ron`, on the web
  local storage). Every field is a `Lenient<T>`, read on its own from RON's raw text of it:
  a field that doesn't read (missing, or its type changed, e.g. egui_dock's layout after
  an update) is `None` and keeps the app's default, the others load. `restore` applies the
  fields that read, `persisted` builds what `save` writes; a new field goes in all three.
  Never rename a field (the old one's value would be dropped). Text that isn't RON at all
  loses everything, with a warning in the log (eframe's own `get_value` only logs at
  debug level).
- Background jobs (`gw_plugin_api::Job`, app side `app/jobs.rs`): `EditorContext::run_job(name,
  work)` with a `Send + 'static` closure taking a `gw_core::progress::Progress` (fraction +
  cancel; `?` on `Cancelled` → `JobError::Cancelled`) and returning a `JobOutput` (command +
  message, and a `follow_up`, set with `.then(|ctx| ..)`: a `FollowUp`, `Box<dyn for<'a>
  FnOnce(&mut EditorContext<'a>) + Send>`, for GPU work and other things only the UI
  thread can ask for); it returns a `JobHandle` (progress, cancel, outcome; `gw_plugin_kit::widgets::PanelJob`
  shows it in a panel). On a worker thread (`Background`, through `threads::spawn` over
  `gw_threads::spawn`: a Web Worker in the threaded web build), with its parallel loops on
  the background pool; in the single-threaded web build on the UI thread one frame later. One job at a time; `can_edit` is false while it runs (its command is
  built against the document it started from); opening a scene cancels it. The status bar
  shows progress and Cancel (after any files being saved, which come first in the accent
  color; see `files.md`), else "Loading…" while a file is read (`Loader::is_loading`). `poll_job` (start of the frame) executes the command, then
  `run_follow_up` calls the follow-up with an editor context on `frame_actions` (the
  transform target worked out again after the command), so its actions are done with the
  frame's, before the render that a selection step needs; the job's message is the status.
- Frame hooks (`gw_plugin_api::FrameHook`, `Registry::register_frame_hook`): `run_frame_hooks`
  calls each once a frame while a document is loaded, with an editor context like a menu
  item's on `frame_actions`, last in `ui` before `finish_frame` (`app/frame.rs`; after everything that runs
  tools, panels and menu items). `frame` also gets egui's context, for work on another
  thread to wake the app with. `after_frame(ui, doc)` is called for every hook after
  `finish_frame`, document or not, for handing work off with the document as the frame's
  edits left it. Each sandboxed plugin registers one (`answer.rs`).
- Sandboxed calls run on a thread per plugin and are never waited for (`gw-plugin-wasm`'s
  `calls.rs` and `answer.rs`; design note, "Calls off the UI thread"):
  - `Prepared::start` asks the plugin what it adds on the calling thread, then moves its
    store and exports (`Running`) to a thread of its own (`Calls::start`, named after the
    plugin's file), which runs the boxed closures (`Job`s) the UI's side (`Instance`) sends
    it, in order, until the instance is dropped. `Calls::call` makes a call there with a
    `Document::snapshot` lent (`host::DOCUMENT`), the time limit, and trap handling (in
    `Running::call`: `Shared::broken`, a `OnceLock` both sides read), and hands the answer to
    a `deliver` closure that sends it back through a channel. After each job the thread wakes
    the UI (`Shared::wake`, the egui context the frame hook sets on its first frame, which
    then asks for one more frame for answers sent before). Whatever the call needs from the
    store afterwards (the edits, job, picks and preview it asked for; `discard` for an answer
    that fails the checks; `gizmo_dragged` set before a tool's call) is done in the same
    job, so the store is only ever touched on its thread. Calls the app makes for no answer
    (`deactivate`, `set-option`, loading settings) are `Instance::tell`s.
  - Calls aren't sent when asked: `Instance::call` puts them in `Instance::outbox` (boxed
    closures, UI-side), and the frame hook's `after_frame` sends them in order
    (`Instance::send`), each that takes the document with one snapshot of it as the frame's
    edits left it (an error answer if none is open). So no snapshot is held while the
    frame's edits are made, which would make them copy the cloud (see `editing.md`,
    "Snapshots"), and an answer always comes in a later frame than the call. A call asked
    in the frame of an edit is made on the edited document, but keyed (a view's revision)
    as asked, so it's asked once more. `WasmPlugin`'s own calls send at once.
  - A menu item's, panel event's or tool's hits' reply (what it returned, with the edits and
    job it asked for) goes to `Instance::answers` (`std::sync::mpsc`; `Answers::deliver`); the
    frame hook does them in order with one `edit::Commands` a frame, waiting while
    `!can_edit` and after one that starts a job. Hits (`one_step`) become one command through
    `edit::outcome`; `receive_hits` returns `None`.
  - Every `Reply` records the document's id (`made_on`): one made on a document since closed
    is dropped (`Reply::is_for`). One made on an older revision is made: commands work out
    their splats against the document when first applied, and skip indices that are gone.
  - Views, overlays and tools' options are `Asking`s keyed as before (`(host::revision,
    changes)`, `changes`): asked again when the key moves, one call at a time, the last answer
    shown meanwhile. A panel asks its overlay again when it asks for its view (which may change
    what the overlay shows), so the overlay is made after it.
  - A tool's `input`, `key`, `picked` and `gizmo-moved` answers (`ask_tool`, checked on the
    plugin's thread, with the pick, preview and gizmo it asked for) queue in
    `WasmTool::answers` and are done in order in `update`; on `deactivate` those still to come
    go to the frame hook (`leave_answers`), which makes only their edits (not covered by a
    test: it needs a deactivation between a call and its answer). Hovers and drags don't
    queue: one made while an answer is to come waits in `WasmTool::held`, replaced by newer
    ones and dropped by a press, release or leave, and is sent once the answers are in.
  - Settings: `Instance::saved` keeps every panel's and tool's last `save-settings` answer,
    asked again (`refresh_settings`, all in one job) by the frame hook and by `save_settings`
    whenever `changes` moved; `save_settings` uses what has come, so a change made in the
    last frame or two before the app saves may be missed. None once the plugin has stopped,
    so the app keeps what it saved before.
  - `WasmPlugin::run_menu_item`, `view`, `overlay` and `update` wait for their answer
    (`Pending::wait`): for tests and tools that drive a plugin, not the app.
  - Tests: `gw_plugin_wasm::wait_for_calls()` waits until every call sent (by any plugin) has
    run and its answer been sent (`calls::IN_FLIGHT`, a count behind a `Mutex` with a
    `Condvar`, kept by a `Flight` guard in each job, dropped even if it panics). The guest
    tests' `frame_hooks` ends a frame as the app does (`frame`, then `send_calls`: every
    hook's `after_frame`, then the wait), last in `App`/`ToolApp::draw`, so an answer is
    there in the next frame (`step_answered` steps both); a call made outside a frame takes
    two (`run_in_app`, `ToolApp::hits`). The app's sandboxed tests step with
    `step_answered(harness, frames)`, which waits before each frame.
- Plugins: a `gw_plugin_api::Plugin` registers its tools and panels in `register`;
  `Registry::register(plugin)` records what each one added (Help → Plugins lists it).
  `app/plugins.rs::registry()` loads each plugin crate behind its Cargo feature of
  `gausswerk`: first the built-ins, a crate each in `crates/plugins/` (`gw-plugin-crop`,
  feature `plugin-crop`, ...; all on by default via `builtin-plugins`, so
  `--no-default-features` builds the app with none), then `example-plugin` →
  `crates/gw-plugin-example` (a Probe tool
  a Thin Out dialog, a Height Filter dialog and a Notes section of Properties, written only against `gw-plugin-api` and `gw-plugin-kit`). The API re-exports `gw_core`,
  `glam`, `egui` and `transform_gizmo_egui`, and has `StandardView::shortcut`,
  `ViewSettings::{MIP_FILTER_HELP, RINGS_HELP}`. `gw-plugin-kit` (on the API's public
  items only; the boundary test checks its dependencies) has the helpers the built-ins
  share: `overlay` (`to_screen`, `label`), `SurfacePicker`, `PlanePicker`,
  `widgets::PanelJob`, `gizmo` (`interact`, or its halves `update` and `draw`;
  `row_matrix`, `gizmo_transform`, `matrix`),
  `widgets::{format_length, splat_style_ui, variation_ui, orientation_row}`.
- Built-in plugins keep to a third party's seams: each depends on `gw-plugin-api` only
  (formats and capture also on `gw-io`), never on another plugin, and the app names them only
  in `registry()`; code two plugins (or a plugin and the app) share goes into
  `gw-plugin-api`. `app/plugins.rs`'s `builtin_plugins_keep_to_the_plugin_api` test checks
  both (the manifests, and the app's sources for `gw_plugin_*` paths). Registration order is
  the tool strip's order within a group, the Properties sections' and the menu items';
  Select by Attributes registers after the Edit Menu plugin to join its "select" group. The
  axes editor (D) is the app's, not a plugin's: the app owns that mode
  (`app/axes_editor.rs`). Tests reach plugins through the registry too (`tests.rs::gwproj`).
- Menu items (`gw_plugin_api::MenuItem`, `Registry::register_menu_item`): a name, a `Menu`
  (Edit / View / Splats), a group (listed together, groups apart, in first-registration order,
  after the app's own entries: `app/menus.rs::layout`), an optional `KeyboardShortcut`, hints,
  `enabled(ctx)` (default `ctx.can_edit()`) and `run(ctx)` with the same `EditorContext` as
  panels. The Edit menu's Select All/None/Invert, Select by Attributes… (`ctx.show_panel`),
  Delete, Split Off Selected Faces, Hide/Unhide and Lock/Unlock are `gw_plugin_edit_menu`
  items. Cut/Copy/Paste/Duplicate are `gw_plugin_clipboard` items sharing one
  `Rc<RefCell<Clipboard>>`; they answer the platform's copy/cut/paste through
  `MenuItem::clipboard` (`ClipboardCommand`: egui-winit turns Ctrl+C/X/V into `Event::Copy` /
  `Cut` / `Paste` and sends no key press, so a shortcut can't catch them), get the pasted text in
  `ctx.pasted` and put the marker text on the system clipboard with `ctx.copy_text`. The View
  menu's Frame Selection (F: `CameraMove::FrameSelection`, the scene when nothing is selected,
  `target.stats`), Frame Scene (Home, alt Shift+F), Orthographic (5), Mip-Splatting Filter (M), Splat Rings (O) and the
  Standard Views ▸ submenu (1/3/7, Ctrl = opposite; `view_menu::STANDARD_VIEWS`, also used by
  the Scene tab and the tool strip's Camera options) are `gw_plugin_view_menu` items: camera moves
  go through `ctx.move_camera(CameraMove)` and toggles flip `ctx.view_settings` (`ViewSettings`
  moved to the plugin API for it). `MenuItem::checked` draws an item as a checkbox (its keys in
  the label), `submenu` groups items in a submenu where its first item would be. Undo/redo, save,
  F1 and Esc stay in the app. Esc peels one layer per press: a drag held in the viewport
  (`viewport_press`; the tool gets `Tool::cancel_drag` instead of `update` until the frame the
  button goes up, `press_cancelled`), then the axes editor, then the tool's `cancel`. It never
  leaves the tool (there's no Navigate: the app starts on `rest_tool`, the strip's first
  selection tool, and only picking another tool leaves one) and never clears the selection (Select None: Ctrl+Shift+A or
  Alt+A, `MenuItem::alt_shortcuts`; Delete Selected also takes Backspace, a Mac's delete key;
  the Align tool claims Backspace while a point is under the cursor). Before any of them, `handle_shortcuts` calls the active
  tool's `Tool::claim_keys(ctx)` (with a document, not while flying or editing axes), so
  a tool can consume keys that must win over the app's (sandboxed tools' declared keys;
  `a_tools_claimed_keys_win_over_the_apps_shortcuts`). Shortcuts run in
  `menu_shortcuts` after the app's own (`handle_shortcuts`), matched by the key event's exact
  modifiers (`menus::consume_exact`, also used for tool keys: `consume_shortcut` alone takes
  Alt+T for T); letter and digit shortcuts don't fire while right-dragging (flying). The Controls
  window lists the items' shortcuts: the View menu's under Camera, the rest under Editing. `EditorContext` carries `counts` and `face_counts`,
  and answers `can_edit()` / `why_no_edit()` from a private `Busy` (selection out, job
  running, project saving: `GausswerkApp::busy`, which the app's own `can_edit` uses too).
  The app builds it with `Shared::context` (`app/shared.rs`): what the context lends lives
  in the `shared` field, so the method borrows only that field and a tool, panel or item
  can be borrowed from the registry meanwhile.
- Plugin state. Settings between sessions: `Tool` / `Panel` / `MenuItem::save_settings` →
  `Option<String>` (the API re-exports `serde` and `serde_json`; derive with
  `#[serde(crate = "gw_plugin_api::serde")]`) and `load_settings(&str)`;
  `Registry::save_settings` / `load_settings` key them `tool/<name>`, `panel/<title>`,
  `menu/<name>`, kept in `Persisted::plugin_settings`; settings of plugins missing from the
  build are carried over (`GausswerkApp::plugin_settings`). Brush Select keeps its radius, Paint
  its options (`paint_tool::Settings`). Document data: `gw_core::plugin_data` — strings by key
  (`"<plugin>/<field>"`) in `Layer::plugin_data` and `Document::plugin_data`, changed by the
  undoable `SetPluginData` (`DataOwner::Document` / `Layer(i)`), saved in projects. The
  example's Notes panel keeps a note per layer (`example/note`), committing the text on leaving
  the field so typing is one undo step.
- More of the context, added when Lighting and Capture moved into the built-in plugins:
  `EditorContext::lighting` (`&mut LightingSettings`, like the selection and transform
  settings) and `environment`; `open_dialog(OpenMode)`, `set_environment`,
  `capture_environment` (a `JobHandle`), `run_folder_job` (pick a folder, then a job on it),
  `set_status`; `Menu::File` items (listed after Open / Import / Environment map);
  `Panel::viewport_overlay(&OverlayContext)` draws over the viewport every frame for every panel,
  tab open or not, under tool overlays; `Tool::viewport_overlay` the same for every tool but
  the one running `update` (while the axes editor runs, the active tool counts as not running),
  over the panels' (both in `dock::plugin_overlays`); `overlay::label` takes a painter so both
  can use it; `ToolContext::scene` / `OverlayContext::scene` (`overlay::ScenePainter`, a
  `RefCell<SceneGeometry>` so `&OverlayContext` can draw) collect 3D lines, markers and meshes,
  made fresh each frame in `viewport_tab` and taken into `FrameExtras::geometry`; `PanelCategory::Setup` (Lighting, Capture) docks with
  the Edit panels. The old `Tab::Lighting` of saved layouts becomes the Lighting panel in place
  (`dock::with_panels`). The Scene tab keeps the scene info and view settings.
- Sandboxed plugins (`gw-plugin-wasm`, app feature `wasm-plugins`, on in every release
  build; this entry is the desktop's, the web's is "Sandboxed plugins on the web"; design in
  `docs/design/sandboxed-plugins.md`): `PluginHost` holds the wasmtime `Engine` (epoch
  interruption, a "plugin clock" thread ticking every 10 ms while the engine lives) and a
  `Linker<State>` with the WIT `host` interface and WASI p2 (sync). `load` compiles a component,
  gives it a `Store<State>` (`WasiCtx` with only stderr, `StoreLimits` memory cap), and asks for
  its name and menu items (`prepare` + `Prepared::start`, see "Plugin rights" below);
  `SandboxedPlugins::load_from_folder` (`app/sandboxed.rs`) loads `GAUSSWERK_PLUGIN_DIR` or
  `<exe dir>/plugins` after the compiled-in plugins. Compiled code is cached
  (`PluginHost::with_cache`, `cache.rs`) in `plugin-cache` in the local cache folder
  (`sandboxed::cache_dir`: `%LOCALAPPDATA%\Gausswerk`, `~/Library/Caches/Gausswerk`, or
  `$XDG_CACHE_HOME`/`~/.cache` + `gausswerk`; not eframe's roaming storage), as `<stem>-<SHA-256 of engine settings + bytes>.cwasm`: the
  code followed by its SHA-256, checked, then read back with `Component::deserialize`
  (unsafe; trusted as the user's own folder, see the design note's phase 9); a bad
  checksum, a bad or missing file means compiling and rewriting it (temp file +
  rename), and loading removes the plugin's older entries. Example: ~35 ms compiled, ~5 ms cached. Each `WasmMenuItem` shares an
  `Rc<Instance>` (`RefCell<Running>` store + bindings, `OnceCell` reason once broken). A call
  lends the `&Document` through the scoped thread-local `host::DOCUMENT` and passes a
  `Resource::new_borrow(0)` handle; host functions read the lent document, and trap without
  one. A trap sets `broken` (items grey out with it as the disabled hint). Returned actions map
  to `SelectionChange` (`selection_change`, by index), `select_by_filter`, `set_splat_colors`
  and `set_status`. The guest example (`plugins/wasm-example`, own workspace) is built by the
  host's tests into `CARGO_TARGET_TMPDIR` with its `misbehave` feature (and its panels).
  Panels (WIT 0.1.1, interface `panels`, world `plugin-with-panels`): a second `bindgen!`
  (`bindings::panels`, reusing `types`/`host` through `with`) generates only the optional
  export; `load` links with `instantiate_pre`, and `panels::GuestIndices::new(&pre)` failing
  means a component without panels (a 0.1.0 one: `tests/fixtures/example-0.1.0.wasm`).
  `Instance::call` wraps every call (deadline, lent document, trap → `broken`); `view` gets
  `Limits::view_time` (50 ms), `update` the 5 s. `WasmPanel` (`panel.rs`) caches the checked
  view (`check`: balanced `row`/`collapsing`…`end`, at most `MAX_WIDGETS`, finite numbers,
  unique ids for widgets with state) by `host::revision` (document id << 40 ^ revision, also
  the guest's `document.revision`), draws it recursively (`split_first_mut` splits a group's
  opener from its body; each widget under `push_id` of its id), collects `Event`s while
  drawing and sends them after, then views again at once. Slider events are done on release
  (`drag_stopped`); a color's when no pointer button is held (a temp flag in egui memory sends
  the release). The whole panel is disabled while `!can_edit`. Titles taken in the registry
  get " (plugin name)" (the dock keys tabs by title). The example's count takes ~9 ms per
  million splats in `view` (cached view: ~5 µs, measured on the host's release build), so it
  counts in `view` only up to 2M splats and else in `update` (release, Count button).
  WIT 0.1.2 adds the optional `overlays` and `settings` exports (world `full-plugin`; the
  second bindgen is `bindings::optional`, and `load` looks each export up with a small
  `optional!` macro) and `document.world-positions` (`layer_matrix` per run of one layer).
  `Instance::changes` counts menu items, events and loaded settings; `WasmPanel` keys its
  view and overlay by `(host::revision, changes)`, and a view refresh drops the overlay and
  requests a repaint. `viewport_overlay` draws `check_shapes`-checked lines and markers
  with `ctx.scene`; `save_settings` drops strings over 64 kB. `call` takes
  `Option<&Document>` (settings calls lend none). The app test
  `a_sandboxed_plugins_panel_previews_and_selects_in_the_app` builds the example into
  `target/wasm-example-tests`. WIT 0.1.3 adds the `formats` export and the imported
  `splat-io` interface (linked for every plugin with its own `add_to_linker`; its
  resources map to `format::{Building, Writing, Output}`). `load` keeps the linked
  component in an `Arc<Template>` (`InstancePre`, limits, `formats::GuestIndices`), which
  `WasmFormat` (`format.rs`) uses to start a fresh store and instance per file on the
  calling thread (`Template::file_call`, `Limits::file_time`). The store's `FileState`
  gathers the cloud read (`add` checks list lengths and SH count, and caps bytes at
  `Limits::host_memory`) or the bytes written; the cloud written is lent through the
  scoped thread-local `format::CLOUD`. Extensions are leaked to `&'static str` (the trait
  hands out `&[&str]`). WIT 0.1.4 adds jobs (`job.rs`): the imported `job-control`
  (`start_job` records a `JobRequest` in the store's `JobState` while `job::allowing`
  has it open: `run_menu_item` and `update`; its `progress` resource maps to
  `job::LentProgress`) and the `jobs` export. After a call, `Instance::finish` takes the
  request and `job::start` takes a `Document::snapshot` (copying nothing; `editing.md`)
  and calls `ctx.run_job`; `Template::run_job` runs it in a fresh store whose
  `epoch_deadline_callback` interrupts once the `Progress` is cancelled (deadline one tick
  ahead, moved on each tick), and `job::output` turns its edits and `select`s into one
  `Batch`. WIT 0.1.5 adds edits (`edit.rs`): the imported `editing`
  (`change_states`, `set_splats`, `add_layer`) checks each and keeps an `Edit` in the
  store's `EditState` while `edit::allowing` has it open (with `job::allowing`, through
  `lib.rs`'s `allowing`, and around `run-job`). `Instance::finish` takes a call's edits
  and job and makes commands through `edit::Commands`: the first `select` is worked out
  at once (`selection_change`, so one changing nothing makes no undo step), later ones
  and every edit on first apply (`ChangeStates`, `SetSplats`, `Select`; layers are
  `AddLayer`). A panel shares one `Commands` across a frame's events. `host::DOCUMENT`
  lends a `&Snapshot` (a `&Document` coerces to one), and the edit checks (`Commands`,
  `edit::outcome`) read one. WIT 0.1.6 adds
  tools (`tool.rs`): a `WasmTool` sends `input` only when the pointer moves, presses or
  leaves (`pointer_event`), checks the `Response` (`check_response`), applies it through
  `Instance::finish` plus `ctx.select` for its stroke, and draws its kept marks every
  frame (2D through `ctx.painter`, 3D through `ctx.scene`). A `tool` stroke's hits go to
  `hits` from `receive_hits`, made one command by `edit::outcome` (shared with
  `job::output`). Options are panel widgets (`panel::draw`), asked for again when
  `Instance::changes` moves. The host's tests use `limits()` (1 s views: a debug host
  under parallel tests overran 50 ms); `ToolApp` in `tests/guest.rs` puts a tool in a
  kittest viewport. WIT 0.1.7 adds `document.sh-rest` (a slice of `SplatCloud::sh_rest`,
  empty when its length doesn't match the count) and
  `start-job-with`, whose `JobOptions` (`JobRequest::sh_rest`) lets the job read
  `sh_rest` (without, `JobState::reads_sh_rest` makes `document.sh-rest` read none, as
  when jobs got a copy without them). WIT 0.1.8 adds the optional `tool-settings` export: `WasmTool`
  implements `Tool::save_settings` / `load_settings` (kept by `Registry` under
  `tool/<name>` like any tool's), capped at 64 kB by `panel::kept_settings` (shared with
  panels); `Instance::load_tool_settings` calls `changed`, so cached options are asked
  for again. WIT 0.1.9 adds the optional `tool-keys` export: `keys(tool)` is asked at
  load (`WasmPlugin::tools` keeps the names), mapped by `tool::tool_key` through the
  `tool::KEYS` table (unknown or kept names logged and dropped: Escape, Tab, D, F keys).
  `WasmTool::claim_keys` takes those keys' `Event::Key`s (press, repeat, release; not with
  Ctrl/Cmd) out of egui's input, and `update` sends each as `key` (dropped while
  `!can_edit`); the answer goes through `respond`, shared with `input`. `Instance::key`
  allows edits and jobs and calls `changed`. WIT 0.1.10 lets jobs and `hits` ask for GPU
  work: `edit::outcome` keeps `select-by-filter` and `set-splat-colors` in `Outcome::gpu`
  (in order) instead of failing; `job::output` hands them over as the `JobOutput`'s
  follow-up, and a tool's hits' answer goes to the frame hook (below), which makes the
  command, then shows the status and does the GPU work, both through `lib.rs`'s `apply_gpu`
  (shared with `apply`). WIT 0.1.11 adds the `panels2` export
  (world `plugin-with-panels2`, and in `full-plugin`): `panels`' functions and types again,
  with `number`, `text-area`, `image`, `plot` and `progress` widgets. The host works only
  with `panels2`'s types: `widget.rs` holds `check` and `draw` (moved from `panel.rs`) and
  the `From` conversions of an old `panels` widget, event and panel info; `Instance::view`
  / `update` take the `Panels` (`One` / `Two`) a panel came from (`WasmPlugin::panels`
  keeps it; `panels2`'s are listed first, a same id in `panels` is dropped with a log
  line), and tools' options go through the same conversions. `check` adds number ranges
  and speed, 1–100 text rows, images (1 to `MAX_IMAGE_SIDE` = 1024 a side, pixels =
  w·h·4, size up to 2048 points, `MAX_IMAGE_BYTES` = 16 MB per view) and plots (finite,
  height up to 1000, `MAX_PLOT_POINTS` = 100000 per view). `widget::Images` (one per
  `WasmPanel`) uploads a view's images when it comes in: keyed by widget id with an aHash
  (`epaint::util::hash`) of size and pixels, a texture is made (`load_texture`, named
  `<panel title>/<id>`) only when the hash changes, the pixels are then taken out of the
  cached widgets, and textures of ids no longer shown are dropped. Plots are drawn with
  the painter (`draw_plot`: frame, end values, labels, legend, the nearest point per
  series under the pointer), not `egui_plot`. The example's own panels moved to
  `panels2` (the Opacity Filter's histogram and map, the Isolated Splats' distance as a
  `number`); its `misbehave` Views, Slow View and Unclosed Row stay on `panels`, so the
  tests cover both. Tests see texture uploads through `ctx.tex_manager()` (the same
  `TextureId` while unchanged) and plots through `harness.output().shapes`. WIT 0.1.12
  adds the imported `tool-control` (`pick-surface`, `preview-hits`) and the optional
  `tool-picks` export (`picked`): `tool::allowing` (inside `lib.rs`'s `allowing_tool`,
  around `input`, `key` and `picked`) opens the store's `ToolState`, where the host
  functions record the call's last pick request and its paint (`paint_preview`:
  `HitPaint` to `PaintPreview`, finite, clamped); `respond` takes them
  (`Instance::take_asked`; `discard` drops them with the edits). The paint goes into
  that response's step (`StrokeUse::Tool { preview }`; the app keeps the beginning
  step's). A pick request becomes `WasmTool::next_pick`, started with `ctx.pick` once
  `pick` (the one out) has answered, in `poll_picks` after the pointer each `update`
  (and a repaint asked for while one is out); the answer goes to `Instance::picked`
  (not a `changed`) and through `respond`. `ToolState::picks` says whether the plugin
  exports `tool-picks` (set at load), so `pick-surface` can refuse without it. Tests
  answer picks through `ToolAction::Pick`'s handle (`ToolApp::picks`, stepping rather
  than `run`ning while one is out); the app test measures half a unit on the grid and
  counts red pixels during an Erase Brush stroke. WIT 0.1.13 adds the `mesh-formats`
  export and the `mesh-io` and `files` imports (each with its `add_to_linker`):
  `WasmMeshFormat` (`mesh.rs`) runs `read-mesh` / `write-mesh` through
  `Template::mesh_call` (sharing `fresh_call` with `file_call`); the store's `MeshState`
  collects the checked pieces (`Budget` against `host_memory`) and `finish`es them into a
  `MeshScene`, or holds the `Catalog` (the scene being written, numbered by `Id`). The
  resolver's `Files` (`files.rs`) has the canonicalized folder of the path the loader
  passes to `MeshFormat::read_from`; `parts` checks a path's text, `fetch` canonicalizes
  and checks the prefix, the size and the count (`MAX_FILES`). WIT 0.1.14 adds
  `show-gizmo` / `hide-gizmo` (and the `gizmo` record, `gizmo-modes` flags,
  `gizmo-orientation`) to `tool-control` and the optional `tool-gizmo` export
  (`gizmo-moved`). `gizmo.rs`: `check` turns a `gizmo` into a `Spec` (a `Trs`, rotation
  normalized; finite; scale at least 1e-6 a side; modes to the gizmo crate's
  `EnumSet<GizmoMode>`), recorded as `Asked::gizmo` (`Request::Show` / `Hide`) when
  `ToolState::gizmo_refused` lets it (`gizmos`: the export is there; `open`; not
  `gizmo_dragged`, which `WasmTool::before_call` sets before each of the tool's calls).
  `respond` makes or updates `WasmTool::gizmo` (`Shown`; an unchanged spec is left alone,
  so showing at every hover doesn't flicker). Each `update`: after the keys and before
  the pointer, `Shown::update` configures the gizmo (the app's view, size 90 as the
  Move tool's) and feeds it the pointer with `gw_plugin_kit::gizmo::update` (the
  helper's `interact` split into `update` + `draw`); a press while `is_focused` starts
  a drag (only while `can_edit`; one under way goes on, as a tool's own drag does), each
  changed target (`from_target`: finite, not flattened) is a `gizmo-moved` with `done`
  false, and the release one with `done` true, the spec taking the dragged transform.
  While dragged the pointer isn't sent to `input`. The gizmo is drawn last, over the
  marks (`Shown::draw`, updating without the pointer first if shown since). Deactivating
  drops it, without `done`. `Instance::gizmo_moved` counts `done` as a change. Tests
  drive the example's Box Select 3D with a perspective `ToolApp::view` (the gizmo found
  among the frame's `Shape::Mesh`es): placed by a pick, its X arrow dragged with no pick
  asked, the box's lines following and the status at `done`; Enter's filter, Delete
  hiding it, deactivation dropping it; the Mark Test's bad gizmos and its refusals
  while dragged, and hiding at `done`.
  WIT 0.2.0 (phase 17) supersedes the interface names above: exports `about`, `menus`,
  `panels` (0.1's `panels2` plus `overlay` and the settings), `tools` (with `key`,
  `picked`, `gizmo-moved`, the tool settings, and `keys` in `tool-info`), `formats`
  (splat and mesh) and `jobs`; one `start-job` with `job-options`; `line` / `marker` in
  `types`, shared by shapes and marks. The host has one `bindgen!` of `full-plugin`
  (`bindings`, no `optional` module or `with:` remapping of `types` / `host`), linked with
  `FullPlugin::add_to_linker`; `start` loads `about` (required) and `menus`, `panels`,
  `tools`, `formats` with `optional!`, and asks each with `ask!`. `Running` holds
  `menus` / `panels` / `tools`; `Panels`, the v1 conversions, `has_overlays` and
  `ToolState::{picks, gizmos}` are gone. `WasmTool` keeps an `Images` for its options.
  `prepare` refuses a component whose `gausswerk:plugin` imports or exports name another
  minor version or a later patch (`contract_version`, `compatible`, `WIT_VERSION`) before
  linking. Guests: `plugins/sdk` (`gausswerk-plugin`: bindings with `pub_export_macro`, the
  `Plugin` trait with defaults, `export!`), the example on it, and `plugins/wasm-minimal`
  (raw wit-bindgen, world `plugin`). `tests/compat.rs` checks `wit-released/*.wit` against
  the current file (`wit_component::semver_check`, dev-dependency) and loads
  `tests/fixtures/{example,minimal}-<version>.wasm`; see the design note's "Versions".
- Plugin rights (phase 16; `gw-plugin-wasm/src/rights.rs`, `app/sandboxed.rs`):
  `PluginHost::prepare` compiles (or takes from the cache) and links a component without
  instantiating it, and reads `Component::component_type().imports(&engine)`: each
  import of the `gausswerk:plugin/` package is a `ComponentItem::ComponentInstance` whose
  exports are the functions the guest calls (wit-component prunes the rest) plus types.
  `rights_of` maps `(interface, function)` pairs to `Right`s: `Scene` always, `Edit` for
  any `editing` function, `Jobs` for `start-job`/`start-job-with` (not `progress.report`),
  `Files` for `[method]resolver.resolve`; `splat-io`, `mesh-io`, `tool-control`, `types`
  and WASI add none. By function, since an interface used only for types is still
  imported (every mesh format imports `files`, every job `job-control`). The linker
  resolves imports by name only (not `implements`), so the names are the whole story.
  `Prepared` holds the `Template` (not yet in an `Arc`), path, `cached` and rights;
  `start` runs what `load` did (`load` = `prepare` + `start`, granting everything:
  the tests use it). App: `Persisted::plugin_approvals` (eframe storage, key
  `gausswerk_ui_v1`, also in builds without the feature) maps a plugin's id (its
  manifest's, else its file name) to an `Approval { name, allowed, refused, sha256,
  version }`, the rights as `Right::key`s ("scene", "edit", "jobs", "files"), `sha256`
  (`Prepared::sha256`, of the file's bytes) and `version` (its manifest's) those of the
  file allowed. `GausswerkApp::new` reads the stored state before building the registry;
  `SandboxedPlugins::load` prepares each file and judges it (`Approval::verdict`):
  `refused == Some(wanted)` → left, not asked (whatever the file); `wanted ⊆ allowed`
  and the same `sha256` → started and registered (its name noted); else waiting.
  Another file than allowed gets a line from `Approval::change` in the dialog ("Updated
  from a to b since you allowed it.", or "Its file changed …" for the same version or
  none); approvals kept before hashes (`sha256: None`) are asked about once more, with
  none. Of two files with one id (sorted by path, as `prepare_dir` gives them) the later
  is `State::Clash`: listed, not loaded, never asked about. Waiting ones raise a `Modal`
  (`prompt_ui`, "Plugins asking for rights"; rights not in a non-empty `allowed` marked
  "(new)"); Allow sets `allowed = wanted`, clears `refused` and starts it, Don't allow
  sets `refused = wanted` (keeping `allowed` and its hash, so a refused update undone
  loads again); Allow also keeps the file's hash and version;
  Decide later, Escape or a click beside it closes it for the session. Help → Plugins
  (`list_ui`) shows every sandboxed plugin's state and rights, with Allow for waiting,
  refused and revoked ones and Don't allow for waiting and loaded ones (revoking clears
  `allowed`, sets `refused`, and takes effect at the next start: the registry can't drop
  a plugin). Allowing registers at once (`register_late`): `Registry::register`
  appends, so tool, panel and menu indices stay valid; `load_last_plugin_settings`
  hands back saved settings to the new plugin's items only; the loader gets
  `Formats::of` again (`Loader::set_formats`); each new panel is shown with
  `dock::show_tab`. Menus and the tool strip read the registry every frame. Tests
  (`sandboxed::tests`, kittest without a GPU or the app): the verdicts; a new plugin
  waiting, allowed in the dialog, loaded silently next time, revoked in the list and left
  the time after; installing (below); an update with new rights marked, refused, not asked again, and
  allowed from the list; renamed (loads), changed by a custom section appended (asked,
  "Its file changed"), and beside a copy of itself (the second one clashes). `guest.rs` checks the example's rights (all four, before it
  starts and from the cache) and the 0.1.0 fixture's (`Scene`).
- Plugin manifests (`gw-plugin-wasm/src/manifest.rs`; `docs/plugins.md`, "Manifest"):
  `prepare` reads the file's bytes once (`cache::compile` takes them) and
  `manifest::read` walks them with `wasmparser::Parser::parse_all`, which goes into the
  core modules too: a Rust plugin's `#[link_section = "gausswerk:manifest"]` static ends
  up in its core module's custom sections (and, unused, in a data segment too, about as
  many bytes again). More than one section, JSON that doesn't parse (serde, unknown
  fields skipped) or a field that fails its check (`check_id`: `author.plugin`; lengths;
  no control characters; `http(s)` homepage; right keys) fails `prepare`. `Prepared` and
  `WasmPlugin` have `manifest()`. The SDK's `manifest!(path)` makes the static from
  `include_bytes!` (copied into an array of its length in a `const` block, as a static's
  type needs the length). The app shows it (`Sandboxed::title_ui`, `rights_ui`): the
  name a plugin that hasn't run yet is known by (its approval's name wins once it has),
  id and version, description, homepage (`ui.hyperlink`, the address itself shown), and
  "Why: …" under each right it gives a reason for. Approvals are kept by its id.
- Installing plugins (`SandboxedPlugins::install`): Help → Plugins' "Install plugin…"
  (`rfd::FileDialog`, shown with the plugins folder when the app has one) and `.wasm`
  files dropped on the window (`install_dropped_plugins`, before the loader's
  `handle_dropped_files`: `take_plugins` takes them out of `raw.dropped_files`, so the
  loader sees only the rest). `SandboxedPlugins` keeps the folder (`plugin_dir`, kept even
  when it doesn't exist yet: the first install makes it) and its `PluginHost` (made at
  start-up only if the folder exists, else at the first install, `new_host`). Install
  reads the file and checks it with `PluginHost::prepare_bytes` (compiled, linked and
  its manifest read, as if at its place in the folder, before anything is written), then
  by id (`id_of`): the same hash as a plugin listed → `Installed::Already`; another
  file → written over that plugin's file (prepared again under its name if it differs),
  `AtNextStart` if it's running (`Loaded` or `Revoked`: the registry can't drop one),
  else judged (`judge`, shared with `load`) and put in its place. A new id whose file
  name a listed plugin has is refused; otherwise it's written and judged: `Started`
  (allowed before as this very file; the app registers it with `register_late`),
  `Waiting` (raises the dialog), `Refused`, or an error if it fails to start. Tests: the
  install sequence in `sandboxed::tests` (not a plugin, broken, new, again, an update
  while running and while waiting, a name taken), `take_plugins`, and the real app with
  a dropped plugin (`a_plugin_dropped_on_the_window_is_installed_and_asked_about`).
- Removing plugins (`Decision::Remove`, Help → Plugins' "Remove…", which asks first:
  `Sandboxed::remove_ui`, the question kept in egui's temp data by the plugin's file):
  `removable` (not removed already), the file deleted (the desktop's `remove` at once,
  with `PluginHost::forget` taking its compiled code out of the cache; the web's
  `remove_plugin` in the background, OPFS `removeEntry`), then `removed`: its approval
  dropped (but for a `Clash`, which has none of its own), so installing it again asks
  as for a new plugin, and the state `Removed { running }`. One running (`Loaded`,
  `Revoked`) can't leave the registry, so it stays listed as loaded until the restart,
  and installing its id meanwhile is refused (a second copy would run beside it); the
  others aren't listed, and `target` passes over them. A web plugin removed while
  `Starting` is dropped when it has started. Test: `a_plugin_removed_is_deleted_and_forgotten`.
  The steps that wait on nothing are shared by both platforms: `add_found` (judging the
  plugins found at start-up), `judge`, `decided`, `target` (where an install goes) and
  `installed` (judging it once its file is kept) hand back the `Prepared` plugins to
  start, which are `Starting` until `started` notes how it went. The desktop starts them
  at once (`start`, `decide`, `install`).
- Sandboxed plugins on the web (`sandboxed/web.rs`, the same feature): the plugins folder
  is `plugins` in the origin private file system (`storage`: `read_all`, `keep`, through
  web-sys's `FileSystemDirectoryHandle`), and reading it, compiling
  (`prepare_bytes_async`) and starting (`start_async`) wait for the browser, so each is a
  `spawn_local` future sending an `Event` (`Found`, `Picked`, `Started` with its
  `Cause`, `Failed`) down a channel and waking egui; `receive_sandboxed`, first in the
  frame, acts on them with the shared steps. Every plugin registers late
  (`register_late`), as one allowed after start-up does on the desktop. A
  plugin picked or dropped while the kept ones are still being read waits for them
  (`Web::later`), so an update is known as one. An update keeps its older version's file
  name (`Prepared::renamed`, as recompiling it would mean another wait). The file is
  kept in the background while the plugin is judged: if keeping it fails, the user is
  told it's gone once the page closes. Errors read as on the desktop
  (`gw_plugin_wasm::why`, which drops wcmp's "host error: "). Approvals are kept as on
  the desktop, with the UI state (localStorage).
- Limits on the web: the host gives a plugin's memories the limit as their maximum
  (`gw-plugin-wasm`'s `memory.rs`) and switches it off after a call over its time limit.
  The app gives the host `LocalMarks` (`web.rs`, `CallMarks`): a localStorage key
  `gausswerk.plugin-call:<id>` while a call into that plugin runs. `load_from_storage`
  takes the keys left (`LocalMarks::left`, cleared), and `Found` refuses those plugins'
  rights before judging them (`allowed` cleared, `refused` set to what they want), with
  an error notice each. `?safe` (`safe()`, `UrlSearchParams`) skips reading storage,
  leaving the marks, with an info notice; the Plugins window says they're not loaded.
- Formats and jobs on the web: the app does nothing of its own. A plugin's formats join
  the loader's when it registers (`register_late`), and its jobs go through `run_job` as
  any; in the single-threaded build both run on the UI thread (`Background` runs a job
  one poll after it's asked for, the loader parses inline), which is where
  `gw-plugin-wasm` keeps the plugin's side instance. In the threaded build they're
  called from workers, which send them to the plugin's own worker apart (`lane.rs`,
  started with `gw_threads::spawn_apart`: an instance of the app's module on a memory of
  its own, so ending it at a time limit or cancel leaves nothing of the app's locked or
  leaked) and wait.
- Plugin API: `Tool` and `Panel` traits get an `EditorContext` and emit `ToolAction`s
  (commands, selection steps, transform/lattice/layer previews, active layer, jobs, view jobs: `RunViewJob` renders a capture's views first).
  `SetSplatColors` sets the app's `splat_colors` (one for all plugins, shown to them as
  `EditorContext::splat_colors`, not saved), sent with every frame as `FrameExtras::splat_colors`. Tools with a
  pending multi-step edit get Esc/undo/redo first and can hand back a command on switch. Built-in panels:
  Transform, Layers, Outliner, Select by Attributes, Primitives, Fill Holes, Decimate, Mesh to
  Splats and Splats to Mesh. Tab, section or dialog by what it's for (`docs/plugins.md`,
  Panels): Select by Attributes is a dialog (an operation, opened from Edit → Select by
  Attributes… or Splats), Capture a Properties section (the active layer's).
  `OverlayContext::open` tells a panel's `viewport_overlay` whether it's open (the app keeps
  the dock's tabs in `GausswerkApp::docked`, as the dock is taken out of `self` while drawn;
  closing a dialog repaints).
  A tool gives the tool strip an `icon` (a Phosphor glyph from `gw_plugin_api::icons`, crate
  `egui-phosphor`, installed by `install_icons`) and a `ToolGroup`, the status bar a `hint`, and
  draws `options_ui` into the one-row options bar: compact widgets (`widgets::value_field`,
  `icon_toggle`/`icon_value`), rarely changed ones in `widgets::more_options` (a popup). A
  panel's `PanelCategory` (Scene / Edit / Generate / Process / Other) groups the Window menu,
  places it in the default layout, and Generate/Process panels are listed in the Splats menu.
  Panels with `Panel::is_dialog` (the six built-in Generate/Process ones) never dock:
  `app/dialogs.rs` draws each open one as an `egui::Window` (`plugin_panel_tab` inside,
  first placed at the viewport's top, vscroll past 80 % of the screen height), opened by
  `GausswerkApp::show_tab` (Splats menu, palette, `ToolAction::ShowPanel`), which docks any
  other tab. `dock::with_panels` drops their tabs from layouts saved when they still docked.
  Panels with `Panel::in_properties` (Transform, and Layer: the active layer's color,
  contact shadows and relighting, split out of the Layers panel) are sections of the
  app's Properties tab instead (`app/properties.rs`, `PanelInfo::section`): each in a
  `CollapsingHeader`, under one for the active tool (its hint and Leave Tool; its options
  stay in the options bar). `show_tab` turns a request for a section into the Properties
  tab and `reveal_section`, which unfolds it next frame; the palette lists sections as
  "Properties › title". `with_panels` puts Properties where a layout's first section tab
  was (saved layouts had Transform) and drops section tabs.
- Camera mouse (`viewport::camera_drag`, design in `docs/design/input.md`): middle drag
  orbits whatever tool is active, Shift + middle pans, Ctrl + middle zooms (`ZOOM_PER_HEIGHT`);
  Alt + left stands in for the middle button, and so does the plain left button in a build
  with no tools at all. Tools leave Alt + left presses and clicks alone (the kit's pickers and
  gizmo check it). Invert Y turns the vertical orbit too (`NavigationSettings::orbit_angles`,
  also the view cube's). `NavigationSettings::zoom_to_cursor` (off by default, Scene panel):
  the wheel zooms about the point under the cursor, Ctrl + middle drag about the press
  origin, both at the target's depth (`OrbitCamera::point_at_target_depth`, exact: no
  far-plane unprojection) via `OrbitCamera::zoom_about`, which scales eye and target
  towards it, so the whole line of sight stays under the cursor; no GPU pick. On the web `pointer_lock::install` prevents a middle press's
  default, Chrome's autoscroll (eframe's `pointerdown` doesn't).
- Focus (a middle click in the viewport, or Alt + click, with any tool): `FrameParams::pick` runs `pick.wgsl`, which lists every splat drawn at the cursor
  pixel with its depth and opacity there (≤ 16384); `pick::seen_depth` composites them front
  to back and takes the depth where the blend reaches half opacity (or half its total at
  sparse spots; nothing below 25 %). The app turns the camera to that point without moving
  the eye (`OrbitCamera::look_at_from_eye`, eased over 0.25 s); it becomes the orbit/zoom
  target. GPU readbacks share `readback::Readback`. Double-click doesn't focus any more.
- Picks for tools (`EditorContext::pick(viewport_px)` → `ToolAction::Pick` → a `PickHandle`
  whose `result()` is `None` while pending, then the world point or `Some(None)`): the same
  GPU pick as focus. App side one `Pick` at a time (`picking.pending`, `app/picking.rs`, with its camera and a
  `PickUse`: `Focus` or `Tool(handle)`; `Pick::point_at` turns the view depth into a point);
  a tool's pick asked for while one is out waits in `picking.queued`, and a newer one replaces
  it (the replaced handle never answers). Focus doesn't queue: it's ignored while a pick is out.
- Camera (`gw_render::OrbitCamera`): perspective or orthographic (`Projection`, key 5), FOV
  slider (perspective only), standard views (`StandardView`, Blender keys 1/3/7, Ctrl = opposite,
  relative to the up axis; the keys are View menu items, see the plugin API above, mapped from
  the API's `StandardView` in `GausswerkApp::move_camera`). The view matrix is built from yaw/pitch, so Top/Bottom are exact.
  Ortho height at the target = the perspective view's (`distance × tan(fov/2)`), so switching
  keeps the target's size and the wheel zooms. Shaders take the EWA Jacobian from `proj`
  (no focal length), skip the behind-eye cull in ortho and use a constant SH view direction;
  ortho focus pans instead of turning.
- Orientation overlays (`ViewSettings::{grid, origin_axes, view_cube}`, toggled at the options
  bar's right end and in the View menu, on by default, off in the UI tests' harness). Grid (`gw_render::GridRenderer`,
  `grid.wgsl`): a fullscreen pass painted after the scene composite, between the splats
  beyond the ground and those in front (`SplitPart`, see `splats.md`; it tests the mesh linear depth like splats do, via the occluder bind
  group). Each pixel's ray (unprojected near/far points, so ortho works too) meets the plane
  through the origin across the up axis; line spacing steps by powers of ten from the pixel's
  footprint on the plane (`dpdx`/`dpdy`; finest lines ≥ 12 px apart, fading out over a
  decade), so it suits any scene scale without settings; it fades towards the horizon and,
  along the ground, away from the orbit target (`GridFrame::focus`: gone at 6 orbit
  distances, `GRID_REACH` in `viewport.rs`), so it has no hard edge. The
  two horizontal world axes are drawn on it in `grid::AXIS_COLORS`. Origin axes and the view
  cube are egui shapes (`app/orientation.rs`): the axes are 70 points long on screen; the
  cube (top-right, hidden in small viewports) shows the faces of `StandardView` (`direction()`
  in the canonical Y-up frame) plus the world axes along its edges. It's drawn in the
  theme's colors, faces inset (`FACE_INSET`) so the gaps read as bevels, at 60% opacity
  until hovered (`animate_bool`), with a faint disc behind it on hover. Faces nearly edge-on
  (`MIN_FACING`) are left out and fade in after it: their slanted slivers have corners of
  almost 180°, and egui joins a polygon outline's corners with an unlimited miter
  (`epaint` `add_line_loop`), which shot lines across the viewport. It's an `interact` widget
  registered after the viewport, so it takes clicks (set the standard view, no easing, as
  the 1/3/7 keys) and drags (orbit) from under the viewport and tools.
- Walk (`gausswerk/src/walk.rs`, collision in `gw_op_collision`): Tab while right-dragging
  toggles walk/fly (sticky across drags; `walk::intercept_tab` in `raw_input_hook` keeps egui
  from using Tab for focus). Walking: WASD, Shift runs, Ctrl crouches (eye at 0.6×, half
  speed; stands up only where the standing capsule `Walker::fits`), Space jumps, E takes off
  into flight, the wheel scales the player (`WalkSettings::units_per_meter`, per scene:
  `Document::units_per_meter` if set, else guessed as robust scene radius / 8 m, mesh-only = 1;
  off ~5× on the aerial house scene, which is ~0.035). The Scene panel's slider (on release) and
  the wheel (when the right-drag ends, `Walk::rescaled`) record it in the document with
  `SetUnits` (`GausswerkApp::commit_units_per_meter`), so it's undoable and saved in the project.
  Larger = more units per meter = a bigger player. Physics runs only while right-dragging.
  Mouse look (`viewport::Navigation`, both fly and walk): right-drag locks and hides the cursor
  (`CursorGrab::Confined` then `Locked`) and turns by egui's raw
  `pointer.motion()` (unaccelerated counts; falls back to `delta()` × ppp). eframe's web
  backend ignores cursor commands (it only logs them), so on the web `pointer_lock.rs` calls
  the Pointer Lock API itself (`unadjustedMovement` where Chrome has it, else a plain lock; a
  lock granted after the drag ended is released on `pointerlockchange`) and turns the
  document's `mousemove` `movementX/Y` (× devicePixelRatio unless unadjusted; only while a
  button is down or locked) into `Event::MouseMoved` in `raw_input_hook`. Eased in over
  `look_smoothing` (default 30 ms); fly/walk velocities ease in and out (`viewport::approach`,
  ~0.1 s). `NavigationSettings` (persisted, Scene panel): look/orbit speed, smoothing, invert Y. `CollisionGrid::build`
  (in the up-axis frame, in parallel with rayon): splats spread α·2π|a×b| (two longest axes)
  over cells (0.1 m), coverage ≥ 0.5 = solid, 26-connected clusters < 64 cells dropped,
  mesh triangles solid; 8³ bit bricks in a hash map, plus per cell the mean height of its
  content (u8), so ground reads the real surface, not cell tops. Built in tiles (`TILE` = 64²
  cell columns, full height) from a `CollisionSource`: a 28-byte copy per splat (center, two
  axes fixed-point, alpha) in 16² cell bins with their max reach (~420 MB for 15M splats, ~0.3 s),
  so tiles build on other threads while the document is edited. A tile builds with a one-brick
  margin (clusters reaching it are kept) and keeps only its own bricks. The old whole-scene
  build took 13 GB at 0.1 m and ~70 GB at 0.03 m on a 15M-splat scan (8 threads × 4 KB per
  touched brick) and froze the machine; memory is now independent of the cell size. Splats
  within ~a cell go to their center's cell, larger ones are sampled ~1σ apart (½–1 cell). `Walker`: capsule whose
  bottom sphere starts at step height (0.35 m); ground = highest surface under a footprint of
  ½ radius (bridges holes) within step range; walls push out horizontally, ceilings down;
  moves split to ½ cell; nothing below at all = hover ("No ground below"). App side
  (`walk.rs`, `Collision`): tiles within 16 cells of the walker must be built before it moves
  (built at once in parallel when walking starts, after a frame showing "Building
  collision…"; on the UI thread alone in the single-threaded web build, on workers in the
  threaded one while the note stays up), tiles within one tile are built ahead on background threads (≤ 4 at once,
  sent back over a channel, tagged with a generation), tiles beyond two are dropped. A new
  source is made when the document revision, up axis or scale (> 30 %) changes; walking goes
  on over the old grid until the new one has the tiles around the walker. Densest tile of
  the 15M-splat scan (2.5M splats reach it): ~0.4 s; app peak 3.7 GB walking it at 0.1 m.
  `ops/collision/examples/collision.rs` builds the source and the tiles around a file's middle
  (`ALL=1`: every tile) and prints timing, memory and ground samples.
- UI: `egui_dock` tabs (`app/dock.rs`), themes (`theme.rs`), persisted UI state. Every theme
  sets the same spacing (rows 5 points apart, buttons padded 6 × 3, 20 high: roomier than
  egui up and down, as dense sideways for the options bar), 4-point corners (menus 6,
  windows 8), and the dock's look (`Theme::dock_style`: tabs on a bar in `extreme_bg_color`,
  the active one in the panel's color, inactive ones weak; 8-point panel margins; 2-point
  gaps that light up in the accent when dragged). Tabs and palette entries show an icon:
  `Panel::icon` (by default its category's, `PanelCategory::icon`) or `Tab::icon`. The
  viewport's background is a dark vertical gradient tinted per theme
  (`Theme::viewport_background`): painted by egui behind the splats in `viewport_tab`, and by
  the scene renderer's composite (`Lighting::background_top`) when it draws meshes or an
  environment. Its top stays at most 40 in the dark themes, which `lit_pixels` in the tests
  takes as background. Other renders (bakes, captures) keep a flat `BACKGROUND_GRAY`.
  The Floating theme (`Theme::floating`) draws the viewport under the whole window, the
  panels being see-through cards over it (`floating_visuals`: panels 80% opaque, menus and
  windows 96%, brighter text; Manrope and JetBrains Mono, variable fonts in
  `assets/fonts` set to weights 500/450 with `FontTweak::coords`, their OFL notices
  appended in Help → Licenses; 7/10/14-point corners). `ui` reserves a `Backdrop` (two
  shape slots in the root painter, before any panel) that `viewport_tab` fills with the
  gradient and the scene. The viewport tab stays the viewport for the camera, tools,
  picking and framing: `viewport_shape` draws its view into the window with a widened,
  off-center projection (`widen_projection`: same focal length, so the tab's pixels are
  the same as drawn alone) and moves the pixel positions it hands the GPU (selection
  shapes, the pick) by the tab's offset. The shaders take the off-center projection as
  it is (`unproject` in `select.wgsl` uses `proj[2]`, post-processing the inverse). The
  dock (`floating_dock_style`) has 8-point see-through gaps and padding, each leaf a card
  (tab bar its top, the active tab a pill), and no tab bar over the viewport (hidden each
  frame while it's alone in its leaf, with `hidable_tab_bars`); the menu, status and
  options bars and the tool strip are cards too (`Theme::bar_frame`). Cards don't take
  the viewport's input: clicks on them, and in the gaps, stay the panels' and the dock's,
  except the gap under the options bar, which `viewport::allocate(ui, extend_up)` gives
  the viewport (its rect, so the camera's too, starts there). In this theme the running
  job shows in a tray card at the viewport's bottom-left (`jobs_tray`: name, progress,
  Cancel) instead of the status bar. Window → Hide Panels (Ctrl+Space, any theme;
  `panels_hidden`) skips the menu bar, status bar and dock and calls `viewport_tab` in a
  bare `CentralPanel` (a gap from the edges in Floating); the tool strip and options bar
  stay, a toast (not `notify`: the status bar would keep the message) says how to get
  the panels back and is dismissed when they come back, and the jobs tray shows the job. App-side editing
  helpers (import, save, GPU upload) live in `app/edit.rs`. The viewport tab holds
  (`app/toolbar.rs`) a tool strip on its left (the tools by group, scrolling when the
  window is too short; the Camera options popup, Frame and Controls at the bottom, laid out first;
  the popup holds FOV, the standard views as buttons, so it stays open, and Fly speed) and an options bar on top: the tool's name, the
  shared settings it uses (selection mode, Whole Gaussian, Depth, Axes), then its own options.
  The camera's aren't there: the bar's room is the tools' (Crop's didn't fit a narrow window). The bar is one fixed-height row that scrolls sideways
  (wrapping changed its height per tool, which moved the viewport). Its right end holds
  the view toggles (orthographic, grid, origin axes, view cube, Mip-Splatting filter, splat rings; the
  View menu has them too), laid out first in a right-to-left child `Ui`; the options' scroll area gets the
  rest, in a top-down child as before (`egui::Sides` centers its sides in a fixed height,
  which squeezed the scroll area so its floating bar covered the widgets). The status bar's right
  end shows the active tool's hint. A tool strip button's tooltip has the tool's name and
  key, its `description()` and its hint, one control per line. Help → Controls (F1) lists every control.
  The version (`CARGO_PKG_VERSION`, the workspace's) ends the window title ("file • —
  Gausswerk 0.2.0", `app/project.rs::update_title`, and `main.rs`'s first title) and is in
  Help → About Gausswerk (`app/about.rs`, with a Copy version button for bug reports): the
  web has no window title (eframe ignores `ViewportCommand::Title` there). The command palette
  (`app/palette.rs`; Ctrl+K or Ctrl+Shift+P, the one menus show on the web, where Chrome
  and Edge take Ctrl+K; Help → Find a Command…, or Search at the menu bar's right
  end) is an `egui::Modal` listing the tools, every closable tab, every
  plugin menu item (enabled, checked and with its `disabled_hint` as in its menu) and the
  app's own menu entries (`AppCommand`: open/import/save/export per format, undo/redo,
  view toggles, reset layout, themes, Help windows). `score` ranks each query word by
  its best match: name start (100), a word start in the name (70), initials ("bs" → Box
  Select, 60), a keyword (`Tool`/`Panel`/`MenuItem::keywords`, 50), name substring (40),
  place (20), hint (10), letters in order (5); a word that matches nothing drops the
  entry. Recent commands (`Persisted::palette_recent`, ids like `tool/Crop`,
  `menu/Select All`) get +15 and are listed first when nothing is typed; disabled ones
  get −30. It runs before the panels draw and takes ↑/↓/Enter first; while it's open
  the app's and menu items' shortcuts are off. `app/selection_ui.rs`: while anything is
  selected (and not while flying) a selection bar floats at the viewport's bottom centre
  (an `egui::Area`, `CENTER_BOTTOM` pivot, constrained to the viewport): the count, Frame
  Selection (`frame_selection`: the `target.stats` box, at least 1 % of the scene radius;
  also in the palette) and the Edit menu items in `BAR_ITEMS`, found by name and run with
  an `EditorContext` like the menu runs them (missing items are skipped). A right click in
  the viewport opens `viewport_menu` (`Popup::context_menu` with its own open command):
  the count and Frame Selection, Undo/Redo, the Edit menu's plugin items and Find a
  Command. Right drags fly, and with the cursor locked egui sees no movement, so
  `Navigation::flew` (more than `CLICK_COUNTS` mouse counts, any key down or a scroll
  since the press) keeps their release from opening it. Toasts (`app/toasts.rs`):
  `GausswerkApp::notify(Notice, message)` sets the status bar and pushes a toast, for
  what happens out of sight: saves (`Done`), failed loads/saves, GPU sync errors, plugin
  shader and start-up errors, capture failures (`Error`), and every finished job
  (`jobs::Finished::notice`: done, failed, or `Info` when cancelled). Routine messages
  (scene summary, tool hints, `ToolAction::Status`) stay in the status bar only. Up to
  four stack in an `Order::Foreground` area at the viewport's bottom-right; the same text
  again restarts its toast. They stay 4 s (errors 10 s), counted in `InputState::time`
  from their first frame, held while hovered, fade over the last 0.4 s, and can be
  dismissed; repaints are asked for only when the next fade starts. A finished job that
  made an edit offers Undo on its toast (`Toasts::offer_undo` with the document's
  revision after the edit): the button shows only while the revision is still that one,
  so it never undoes a later edit, and calls `undo_document` (not a tool's own undo). The area is placed by
  its corner from last frame's size, so a size change `request_discard`s the frame.
  A discarded pass's paint is dropped, and GPU work rides on the viewport's paint
  callback, so `finish_frame` returns early on `ctx.will_discard()`: the selection step
  goes to `selecting.unsent` (sent first next pass), and the pick, histogram and values
  requests stay in their fields. (Before, a job's GPU follow-up asked in the pass its
  toast appeared in was lost, and `selecting.pending` stayed set for good.)
  Tests don't open `args_os().nth(1)` (it's the test filter there). Default layout:
  viewport | Layers + Outliner / Properties, Lighting, Capture, Scene, History / Generate +
  Process panels. `LAYOUT_VERSION` in `Persisted`: saved layouts older than it are replaced
  once by the default; `Tab::Tools` is kept only so old layouts deserialize.
  Workspaces (`app/workspaces.rs`): named layouts as tabs at the menu bar's end, also in the
  palette and on Ctrl+PageUp/PageDown. Built in: Editing (the default layout), Scene Setup
  (`dock::setup_layout`: Setup panels over the rest, in a wider column), Viewing (the
  viewport alone); none named like a menu, which tests find by label. `GausswerkApp::dock`
  is the active one's layout, swapped in and out of `Workspaces::list` on a switch; each
  keeps its changes, and Window → Reset layout rebuilds a built-in one or restores the copy
  a user's one was made from ("+" or Window → New Workspace copies the current layout;
  right-click a tab to rename, reset or delete). Saved in `Persisted::workspaces`, with
  `Persisted::dock` still the active layout (state from before them restores into Editing;
  built-in ones added later are appended). Each saves `dock::known_tabs`, so `with_panels`
  adds only tabs added since and a closed tab stays closed (before, every missing tab came
  back at start-up). serde_json can't round-trip a `DockState` (infinite rects); eframe's
  RON can.
  Welcome screen (`app/welcome.rs`): the viewport without a document shows a column with
  Open a File (Ctrl+O, new), the readable extensions from the registry's formats, the recent
  files (natively: `Persisted::recent_files`, eight, added by `apply_loaded` for anything
  but imports and environment maps and by a project save; a missing one is dropped with an
  error toast), Search commands and Controls. File → Open Recent lists the same.
  Disabled controls say why in their tooltip: `widgets::add_unless`, or
  `on_disabled_hover_text` where the condition is plain. Reasons that depend on the app's
  state come from `GausswerkApp::why_no_edit` (no document, a job, a pending selection, a
  save) and, in panels, `EditorContext::why_no_edit`/`why_no_job`; menu items and the
  selection bar go through `menus::why_disabled` (that first, then the item's
  `disabled_hint`). Panels keep rarely changed settings in `widgets::advanced` sections,
  closed by default: Splats to Mesh (color detail, relax, surface opacity, gaps, pieces,
  faint splats), Bake (sun size, splat look), Fill (surface depth, splat look) and
  Primitives (splat look). Tests find strip buttons by
  their accessible label ("Box Select (Q)"); options in a `more_options` popup need the bar
  scrolled to the button (`scroll_to_me` + steps, it animates) in the 900 × 600 test window.
- Windows: release builds use `windows_subsystem = "windows"` (no console window); startup
  errors and (in release) panics are shown in an `rfd` message box. Debug builds keep the console.
- Release size: `release.yml` builds with the `dist` profile (root `Cargo.toml`): `release`
  plus fat LTO, one codegen unit, and the plugin engines (wasmtime, Cranelift,
  wasmparser, wcmp) at `opt-level = "s"`; the native job strips symbols
  (`CARGO_PROFILE_DIST_STRIP`; not in the profile, since stripping a wasm module removes
  its `target_features` section and wasm-opt then rejects the bulk-memory it uses); `log`'s `release_max_level_info` drops debug/trace
  logging from every crate without debug assertions. Measured 2026-11-13 (Windows exe with
  `wasm-plugins`, single-thread web wasm after `wasm-opt -Oz`, sizes raw / gzip -9):

  | build | exe | wasm |
  |---|---|---|
  | `release` (thin LTO) | 51.4 / 18.1 MB | 24.5 / 8.57 MB |
  | + fat LTO, 1 codegen unit | 45.9 / 17.0 | 22.3 / 7.65 |
  | + log cap | 44.4 / 16.4 | |
  | + engines at `s` (= `dist`) | ~40.4 / ~15.3 | 21.2 / 7.39 |

  gwcli on an 8.2M-splat PLY: fat LTO decimates ~5% faster, convert/SOG unchanged; a full
  build takes ~400 s instead of ~160 s. Not taken (measured on top of fat LTO):
  `opt-level = "s"` everywhere (exe 32.9 MB, wasm 15.4 / 6.01 MB; `"z"` 14.7 / 5.61) slows
  decimate ~20% and SOG writing ~50%; `"s"` for all dependencies but the workspace at 3
  (exe 38.7 MB, wasm 21.0 MB) costs gwcli nothing but puts egui and wgpu-core at `s`,
  untimed; `panic = "abort"` (exe 34.2 MB) would make a panicking save, format or job end
  the app instead of being caught (`catch_unwind` in `loader.rs` and `gw-threads`); leaving
  out wgpu's GL backend saves only 0.6 MB; `wasm-opt --converge` saves 0.08% in 12 minutes
  instead of one. Of the wasm's code (before wasm-opt) the plugin engine is ~22% (wcmp
  3.2 MB, wasmparser 1.2, wasmtime-environ and wasmprinter 0.4 each: wcmp needs
  wasmtime-environ's `compile`), ron (eframe's persistence) 1.1 MB. Of its data, fonts are
  ~2.6 MB: egui's defaults (other themes, emoji), Phosphor (whole, as sandboxed plugins
  name any icon), Manrope and JetBrains Mono. Without `wasm-plugins` the exe is 28.5 MB.
- Icon (`gausswerk/src/icon.rs`): a bell curve over an orange splat, drawn procedurally at any
  size (window icon rendered at startup). `cargo run -p gausswerk --example icon` writes
  `assets/icon.ico` (16–256 px; embedded in the exe by `build.rs` via `winresource`, and the
  web favicon) and `assets/icon.png`; rerun it after changing the drawing.
- Web loading screen: `index.html` (and `index-threads.html`) show a spinner and "Loading
  Gausswerk…" in `#gausswerk_loading` over the canvas while the wasm downloads; `main`
  removes it once `WebRunner::start` succeeds. Failures before that replace the text with
  the reason: the page's `error` (capturing, so a script that fails to load counts) and
  `unhandledrejection` listeners, and `main`'s `show_load_failure` (eframe couldn't
  start, e.g. no WebGPU) through `window.gausswerkLoadFailed`.
- Web: `.cargo/config.toml` sets `getrandom_backend="wasm_js"`; saving writes to memory,
  then downloads via a Blob link (`Loader::poll`, as only the UI thread can). With feature
  `automation`, `window.gausswerk` drives the app from JavaScript (`testing.md`).
- Web dependencies: on wasm32, `gausswerk` takes eframe without its `wgpu` feature
  (`wgpu_no_default_features`, plus wgpu's `webgpu` and `webgl` directly), because that
  feature turns on egui-wgpu's `fragile-send-sync-non-atomic-wasm`, whose callback
  resources must be `Send`, which wgpu's types aren't with atomics. An `egui::Context` isn't
  `Send` with atomics either (dropped-file handles), so the viewport callback (which must be)
  finds the context in `ViewportResources`.
- Threaded web build (`crates/gausswerk/trunk-threads.sh serve --open`, from Git Bash):
  - Nightly, std rebuilt with `+atomics,+bulk-memory` (`-Z build-std` through
    `CARGO_UNSTABLE_BUILD_STD`), the memory shared, imported and up to 4 GB (linker
    arguments in the script, which replace `.cargo/config.toml`'s flags for the target and so
    repeat the getrandom one), its own `target/web-threads`. Entry page
    `index-threads.html` (keep it in step with `index.html`).
  - `build.rs` (the app's and gw-threads') sets `cfg(threads)` natively and when `atomics` is
    on; code that needs another thread checks it, the single-threaded fallback does the work
    on the UI thread.
  - The `gw-threads` crate: `spawn(work, done)` runs `work` inside the background pool's
    `install` (a rayon pool, a thread per core, started by the first spawn) on a new thread
    and calls `done(Result<(), Crashed>)`: natively on that thread, after `catch_unwind`; on
    the web on the UI thread (`MaybeSend`: `done` needn't be `Send` there, so it can hold the
    `egui::Context`). The app's `threads::spawn(ctx, work, crashed)` adds the repaint.
  - On the web `worker.js` starts a module worker on its own URL, which imports the
    wasm-bindgen glue (its URL from an `import.meta.url` static in the glue), instantiates
    `wasm_bindgen::module()` on `wasm_bindgen::memory()` (wasm-bindgen runs `main` on the
    first thread only), runs the boxed closure through `gw_threads_run` and reports back.
    A job's worker that finished waits for the next job (up to one idle per core; others
    free their stack with `__wbindgen_thread_destroy` and close), which saves starting a
    worker and instantiating the module (some ms); one that failed is terminated. The pool's threads are workers too
    (rayon's `spawn_handler`), started from the UI thread (a worker's own would end with it).
  - The UI thread's parallel loops (per-edit passes, `write_state`'s packing, SH bands,
    face selection, the walk source, ...): `gw_threads::start()`, first thing in the web
    `main`, makes the UI thread thread 0 (`use_current_thread`) of a pool with a worker per
    other core (log: "the UI thread's parallel loops have N threads"). Not rayon's global
    pool: `build_global` waits for its threads to start, and workers start only once the
    UI thread is back in its event loop. Until they have, the UI thread runs whole loops
    itself (nothing steals its pieces). While it waits for a worker's piece, rayon's
    `web_spin_lock` (`wasm_sync`) spins instead of `memory.atomic.wait`. A `std` lock the
    UI thread finds taken still traps, so loops it runs must not lock a `Mutex` (none do:
    the only ones in parallel code, COLMAP capture's progress and Decimate's `OnceLock`,
    run in jobs). A worker that traps mid-loop leaves the UI thread spinning for good, as
    bad as the panic trapping the UI thread was before. Checked on 3M splats in the threaded
    build: box select, select all, hide, undo, then Decimate as a job.
    Without `start` (tests), `start_pool` makes rayon's global pool the UI thread alone.
  - Panics: natively rayon carries a panic back to `install` and `catch_unwind`. The web
    build aborts on panic (a trap): wasm-bindgen 0.2.129 can unwind (`-C panic=unwind`,
    `+exception-handling`) only if every closure it wraps is `UnwindSafe`, which wgpu's
    aren't. A pool worker that traps would leave the jobs waiting on it hanging, so
    `worker.js` ends every job worker running as crashed, and the next spawn starts a new
    pool (the old one's threads are leaked).
  - `spawn_apart(entry, args, done)` (web only) starts a worker apart: it instantiates
    the module on a memory of its own (the glue makes one when given none), which runs
    `main` there first (`main` returns at once without a window), then calls the export
    `entry` (a `#[wasm_bindgen]` function returning a promise) with `args` (things the
    browser posts: numbers, typed arrays, the app's `WebAssembly.Memory`).
    `Apart::terminate` ends it; nothing of the app's memory is its, so nothing stays
    locked or leaks, and the browser frees its memory. `alone()` gives its rayon loops
    its own thread. For the plugins' workers (`gw-plugin-wasm`'s `lane.rs`).
  - Used by `Background` (jobs, bake placement, view work), the loader's web reading and
    saving (`parse_in_background`, `save_with`) and walk tiles. Parallel loops (gw-core,
    gw-io, gw-render) use rayon: on the background pool in those, else on the global pool.
  - The UI thread may not wait (the browser traps `memory.atomic.wait` there): the allocator
    spins, which is fine, but a `Mutex` the UI locks must not be shared with a worker. Jobs
    hand results back through channels or `JobOutput::then` (the Shell and Capture panels do).
  - Cross-origin isolation (needed for shared memory): the root `Trunk.toml` sends
    COOP/COEP for `trunk serve`; elsewhere `web/isolation.js` registers
    `web/isolation-sw.js`, a service worker adding the headers, and reloads once. If that
    can't work (no service workers, plain http), it opens `single-thread/`, where the release
    zip puts the single-threaded build, or says what the page needs.

