# Writing a plugin

Every feature in Gausswerk, built-in or not, is added through the plugin API
(`crates/gw-plugin-api`). The built-in tools, panels, menu items and formats are
plugins too, a crate each in `crates/plugins/` (Crop is `crates/plugins/crop`, the crate
`gw-plugin-crop`), and they use the same API you will, with the same limits: each depends
on `gw-plugin-api` and its helper crate `gw-plugin-kit` only (formats and capture also on
`gw-io`, and some on a headless algorithm crate in `crates/ops/`), never on another plugin
or the app, which reaches them only through the registry. A test in the app checks this (`builtin_plugins_keep_to_the_plugin_api`). So if
a built-in needs something, so will you, and it goes into the API for everyone.

The two crates split what a plugin gets:

- **`gw-plugin-api`** is the contract: what a plugin can't do without the app. The
  traits, the registry, the contexts a plugin is handed, and the requests it can make.
  It grows only when a plugin needs a new seam.
- **`gw-plugin-kit`** is conveniences written on that contract's public items: shared
  widgets, surface pickers, gizmo and overlay helpers (see "Helpers" below). Code two
  plugins share, or a plugin and the app, goes here (such as `widgets::format_length` or
  `widgets::splat_style_ui`), never into the API. The kit may depend on nothing of the
  app's but the API and `gw-core`, so a helper that seems to need more is a sign the API
  lacks a seam: add that seam to the API on its own, then the helper here.

This guide walks through it with `crates/gw-plugin-example`, a small plugin with one of
each thing you can register, plus GPU filters, settings and plugin data. Copy it to start
yours. For the parts it doesn't show (jobs, picks, overlays, gizmos, strokes handed to a
tool), the built-in plugins in `crates/plugins/` are the examples; this guide names one
for each.

## The shape of a plugin

A plugin is a crate that depends on `gw-plugin-api` (and `gw-plugin-kit`, for its
helpers) and nothing else:

```toml
# crates/plugins/my-plugin/Cargo.toml
[package]
name = "gw-my-plugin"
version.workspace = true
edition.workspace = true
license.workspace = true

[dependencies]
gw-plugin-api.workspace = true
gw-plugin-kit.workspace = true  # if you use its helpers
```

The API re-exports what a plugin needs at the versions the app uses: `gw_core` (the
document, commands, undo), `glam`, `egui`, `serde`, `serde_json` and
`transform_gizmo_egui`. Import them through it (`use gw_plugin_api::glam::Vec3;`)
rather than adding your own dependencies on them. If you need another crate, it must
have a permissive license (see "Rules" below).

Your feature's algorithm belongs in your crate, in a module of its own that doesn't use
egui, so it can be tested without the UI: Fill Holes keeps its in
`crates/plugins/fill/src/fill.rs`, and its panel in `lib.rs`. An algorithm that something
besides the plugin runs too, such as `gwcli`, goes in a crate of its own in `crates/ops/`
instead, on `gw-core` alone, which the plugin and the others depend on: decimating is in
`crates/ops/decimate` (`gw-op-decimate`). `gw-core` itself holds the data model and what
several crates share, not features.

The crate has one `Plugin`, which registers everything else:

```rust
use gw_plugin_api::{Plugin, Registry};

pub struct MyPlugin;

impl Plugin for MyPlugin {
    fn name(&self) -> &str {
        "My plugin"
    }

    fn register(&self, registry: &mut Registry) {
        registry.register_tool(MyTool::default());
        registry.register_panel(MyPanel::default());
        registry.register_menu_item(MyCommand);
        registry.register_format(MyFormat);
        registry.register_mesh_format(MyMeshFormat);
    }
}
```

To load it, add three lines to the app:

1. `Cargo.toml` (root), under `[workspace.dependencies]`:
   `gw-my-plugin = { path = "crates/plugins/my-plugin" }`. Every crate in
   `crates/plugins/` is already a workspace member (and a default one).
2. `crates/gausswerk/Cargo.toml`: an optional dependency and a feature:
   ```toml
   [features]
   my-plugin = ["dep:gw-my-plugin"]

   [dependencies]
   gw-my-plugin = { workspace = true, optional = true }
   ```
3. `crates/gausswerk/src/app/plugins.rs`, in `registry()`:
   ```rust
   #[cfg(feature = "my-plugin")]
   registry.register(gw_my_plugin::MyPlugin);
   ```

Then `cargo run --features my-plugin`. Help → Plugins lists what each loaded plugin
added.

### Across releases

A plugin crate is built into the app from the same source, so the Rust API makes no
promise between versions yet: while at 0.x, a minor release may change it (CHANGELOG.md
says how). Sandboxed plugins are the ones with a contract that holds across releases (see
"Versions" under "Sandboxed plugins"). Written this way, a plugin keeps building when the
API only grows:

- **Structs you build** start from a constructor, a preset or `Default`, with the struct
  update syntax for the rest, so that fields added later get their defaults:
  `SelectionStep { mode, finish, ..SelectionStep::new(shape) }`. Each struct's
  documentation names its starting point (`JobOutput::default()`,
  `SharedOptions::SELECTION`, `ViewRequest::new`, `BakeRequest::new`,
  `SplatFile::new`, `Scene::new`). Leave out the `..` only where you want a new field to
  stop your code building, as a format that saves every field does.
- **Enums the app hands you** that may grow are `#[non_exhaustive]` (`JobOutcome`,
  `Orientation`, `ViewImage`): a `match` on one needs a `_` arm, and their methods
  (`message`, `label`, `into_color`) cover every kind.
- **Enums you hand the app** (`ToolAction`, `Menu`, `PanelCategory`, `ToolGroup`,
  `OpenMode`, `CameraMove`, `StandardView`, `StrokeUse`, `ViewOutput`) may gain
  kinds in any release. They aren't marked, so that the app's own `match` on them stays
  exhaustive and a new kind can't go unhandled; build them, but don't `match` on them
  without a `_` arm.
- **Structs the app hands you** (the contexts, `TransformTarget`, `CameraFocus`, the
  settings) may gain fields: read them by name, and destructure them only with `..`.
- `gw_core` is re-exported whole, and it changes more often than the API itself.

## What you can register

| Trait | What it is | Example |
|---|---|---|
| `Tool` | An interactive viewport tool in the tool strip: it owns the left mouse button while active | `probe_tool.rs` |
| `Panel` | A dockable tab, listed in the Window menu | `thin_out_panel.rs`, `notes_panel.rs`, `height_panel.rs` |
| `MenuItem` | A one-shot command in the File, Edit, View or Splats menu, with an optional shortcut | `halve_menu_item.rs` |
| `SplatFormat` | A splat file format to open, import and save | `xyz_format.rs` |
| `MeshFormat` | A mesh file format to open, import and save | `off_format.rs` |
| `FrameHook` | Work done every frame, outside the plugin's tools, panels and menu items | — |

Every trait method that has a default is optional. The doc comments in
`gw-plugin-api/src/lib.rs` describe each one.

Every tool, panel and menu item is also listed in the command palette (Ctrl+K or Ctrl+Shift+P, or
Search at the right of the menu bar), which matches its name, where it lives and its
hint. Give it `keywords()` too: the words a user who doesn't know its name would type
("reduce" for Decimate, "trim" for Crop). A panel's `hint()` is its description there;
a tool's is its `description()`, the one sentence on what it does that its tool strip
tooltip also shows above its `hint()` (how to use it). A panel's `icon()` (one of
`icons`; by default its category's) shows on its tab and in the palette.
Sandboxed plugins can't give keywords yet (the WIT has no field for them); their
names and hints are searched.

### Tools

A tool is called once a frame while active (`Tool::update`). It gets a `ToolContext`:
the egui `ui`, the viewport's `response` (hover, clicks, drags), a `painter` clipped to
the viewport, a `scene` painter that draws in 3D (see [Drawing in the
scene](#drawing-in-the-scene)), the camera matrices (`view`), and the `EditorContext`
(below), which
`ToolContext` dereferences to. The tool strip shows its `icon` (one of
`gw_plugin_api::icons`, Phosphor glyphs) in its `group`. The status bar shows its
`hint`, and its `options_ui` goes in the bar above the viewport. Switching tools
calls `take_pending`, then `deactivate`.

The camera keeps the other buttons whatever tool is active: middle drag orbits (Shift
pans, Ctrl zooms), a middle click focuses, right drag flies, and Alt + left stands in
for the middle button. So a tool starts nothing on an Alt + left press or click; the
kit's `SurfacePicker` and `gizmo::interact` already leave them alone.

Escape peels off one layer per press; say "Esc: cancel" in the hint if your tool has
something to cancel:
1. While the left button is held down in the viewport, it cancels that drag: the app
   calls `cancel_drag(ctx)` instead of `update` until the frame the button goes up (so
   the release isn't a click). Drop the drag and put back what it moved; a tool that
   previews or draws something keeps doing so there, without reading the pointer (the
   lattice and crop tools call their own `update`, whose drags only start when the
   button goes down, after resetting their gizmo). The default calls `deactivate`.
2. Otherwise it calls `cancel`: drop a pending edit (the lattice's bend, the measure
   tool's points) and return `true` if there was one. Esc never leaves the tool: only
   picking another one does (the app starts on the first selection tool).

Keys: read them in `update` (`ctx.ui.input(|i| i.key_pressed(..))`), as the brushes'
[ and ] are. By then the app has run its own shortcuts (Delete, H, the tools' letters),
so a tool whose key must win over the app's takes it earlier, in `claim_keys(ctx)`:
called before the app's shortcuts while the tool is active (not while a text field has
the keyboard or the camera flies), it consumes the key (`ctx.input_mut(|i|
i.consume_key(..))`) and remembers it for `update`.

While another tool is active, `viewport_overlay(ctx)` lets a tool keep drawing what it
placed (the example Probe tool's pins). It gets an `OverlayContext`: the document, a
painter clipped to the viewport, the `scene` painter, its `rect` and the camera matrices.

Plain-letter `shortcut`s are shared by every tool and menu item, so check the Controls
window (F1) for free ones. Many plugins are better off without one. Tools may share a key
on purpose (Box, Brush and Lasso Select share Q): it brings back the one of them used last,
then each press moves on to the next in the strip, and Shift + the key goes back.

`shared_options` says which of the options all tools share apply while the tool is
active, and the options bar shows only those: a `SharedOptions` with a `bool` each for
`selection_mode`, `whole_gaussian`, `depth_limit`, `orientation` (Global / Local axes)
and `soft_selection` (the Soft toggle and radius, `TransformSettings::soft`: while the
tool is active, the transforms it or a panel commits with `commit_transform` also move
what's near the selection; the app works that out, so the tool only opts in). Start from
a preset, `SharedOptions::SELECTION` (the first three) or `SharedOptions::TRANSFORM` (the
last two), and change what differs:
`SharedOptions { whole_gaussian: false, ..SharedOptions::SELECTION }`. `shows_selection`
returning `false` stops drawing the selection highlighted, for tools that show colors,
like painting.

#### Strokes handed to the tool

By default a selection stroke (`ctx.select(step)`) changes the selection. A tool can
keep the hits instead: set the step's `purpose` to `StrokeUse::Tool { preview, faces }`
and the app calls `receive_hits(hits, faces, doc)` when the stroke ends. `hits` is a
bit set (bit `i % 32` of word `i / 32` is splat `i`), and the tool returns the edit to
make, if any. Meanwhile the hit splats are drawn with `preview` (a `PaintPreview`), and
with `faces: true` the mesh faces the stroke touches are handed over too. The paint
tool (`plugins/paint`) and Select Similar (`plugins/similar`) work this way.

A panel or menu item that wants hits without a tool uses `StrokeUse::Handle(handle)`
and reads them from the `HitsHandle`; `ctx.run_filter` is the shortcut for that.

#### Re-running a selection with other settings

`SelectionStep::amend` makes "adjust last operation" work: give an operation a
`SelectionKey::new()` and pass it each time the user changes a setting. If the last
edit is still that operation's selection, the app undoes it before the new one runs,
so the history keeps one step and the new selection starts from the old starting
point. The attribute panel and Select Similar use it.

#### Pending edits with steps of their own

A tool that builds an edit over several steps before applying it (the lattice's cage
moves, the Align tool's point pairs) can take over Ctrl+Z: `undo` / `redo` undo its own
last step and return `true`, or return `false` to let the app undo the document as
usual. `take_pending` hands the unfinished edit to the app when the user switches tools,
so it's applied rather than lost. `plugins/lattice` does both; `plugins/align` only
undoes its point pairs (they aren't an edit until Align is pressed).

### Panels

A panel draws itself in `Panel::ui(ui, ctx)` while its tab is shown. Its `category`
groups it in the Window menu and places it in the default layout: `Scene` (layers,
nodes), `Edit` (exact edits), `Setup` (lighting, captures), `Generate`, `Process` or
`Other`. Generate and Process panels are also listed in the Splats menu.

A panel for an operation that is set up and run now and then (Decimate, Fill Holes,
Select by Attributes, the example's Thin Out and Height Filter) returns `true` from
`is_dialog()`: it then opens as a floating window from the Splats menu (as
"Decimate…", under its category) or the command palette instead of taking a dock tab,
and stays open after running so its job's progress shows. Its `ui` is the same either
way. Choose by what the panel is for, not by how much it shows: a tab for what's
watched or changed all along (layers, lighting), a section of Properties (below) for
what belongs to the active layer or the selection, a dialog for something the user
does and then closes, even with live previews and histograms to set it up with.
Sandboxed panels are always tabs so far.

A panel about what's being worked on (the selection, the active layer) returns `true`
from `in_properties()`: it's then a section of the Properties tab, under a header with
its title that can be folded, instead of a tab of its own, so those settings are found
in one place. Transform, Layer, Capture and the example's Notes are such sections. Sections are listed in
registration order; asking for one (palette, `ToolAction::ShowPanel`) shows the
Properties tab with it unfolded.

`viewport_overlay` lets a panel draw over the viewport every frame, whether it's
open or not. The Capture section uses it to draw a capture's cameras. What only goes
with a dialog's settings should check `OverlayContext::open` (its dialog, tab or
Properties tab is open), as the Height Filter's plane does.

### Menu items

A `MenuItem` has a `name`, a `menu` and a `group` (items of a group are listed
together, groups apart), plus an optional `shortcut` and a `hint` (its tooltip).
`enabled(ctx)` decides when it's greyed out; the default is "while the document can be
edited". While greyed out it shows `disabled_hint`, which should say what it waits for
("Select some splats first"); while the document can't be edited, the app says why
instead (a job runs, a project is being saved). `run(ctx)`
runs it when clicked or when its shortcut is pressed. Shortcuts need their modifiers
exactly, so H doesn't fire on Shift+H. `alt_shortcuts` adds more keys for it, for
other platforms' or programs' habits (Delete Selected also takes Backspace, a Mac's
delete key; Select None also takes Alt+A, Blender's); menus show only `shortcut`, the
Controls window all of them. Letter and digit shortcuts don't fire while the
user flies with the right mouse button, where letters move the camera. The built-in Edit
and View commands are menu items too (the `plugins/edit-menu`, `clipboard` and
`view-menu` crates).

- **Clipboard.** Ctrl+C, Ctrl+X and Ctrl+V aren't key presses to egui but copy, cut and
  paste events, so they can't be a `shortcut`. An item that answers one returns it from
  `clipboard()` (`ClipboardCommand::Copy`, `Cut` or `Paste`), and the menu shows the keys.
  On a paste, `ctx.pasted` holds the pasted text; it may come from another program, so
  check it's yours. `ctx.copy_text(text)` puts text on the system clipboard. The built-in
  Cut, Copy, Paste and Duplicate (`plugins/clipboard`) share one clipboard between their
  four items with an `Rc<RefCell<..>>`.
- **On/off settings.** `checked(ctx)` returning `Some(on)` draws the item as a checkbox
  (its keys go in the label); `run` should flip the setting. See `view_menu.rs`.
- **Submenus.** `submenu()` lists an item in a submenu of its menu, such as View →
  Standard Views.

### Frame hooks

A `FrameHook` (`registry.register_frame_hook`) is called every frame while a document
is loaded (`frame(ui, ctx)`), with an editor context like a menu item's: after the
tools, panels and menu items have run, before the frame's edits are made, so what it
asks for is done in the same frame, after what they asked for. It's for finishing what
one of them started when the result comes after the call: a menu item has a context
only while `run` runs. `ui` is egui's context: work on another thread calls
`ui.request_repaint()` (it can be cloned and sent) once its result is ready, as the
app draws a frame only when something happens. `after_frame(ui, doc)` is called at the
very end of every frame, after its edits (with or without a document): the place to
hand work to another thread with `doc.snapshot()`, which then holds nothing the frame's
edits change. Sandboxed plugins' menu items, panel events and tools' hits have their
edits made by one (`gw-plugin-wasm`'s `answer.rs`), as their calls run on a thread of
the plugin's own, sent from its `after_frame`. A compiled-in plugin with work that comes back later usually runs it as a
job instead (`ctx.run_job`, under
[What else the context offers](#what-else-the-context-offers)), whose follow-up gets
a context.

### File formats

A `SplatFormat` has a `name`, `extensions` (it saves with the first) and `read` and/or
`write` (say which with `can_read` / `can_write`). If the format has a header,
implement `sniff(data)` so files with the wrong extension still open. Formats are
tried in registration order. Files are read and written on worker threads, so a
format must be `Send + Sync` (a plain struct is). The app calls `read_shared` and
`write_shared`, which share the file and the cloud (`Arc`s) rather than lend them, and by
default call `read` and `write`: override them only if the format reads or writes on
another thread of its own, which may outlast the call.

A `MeshFormat` is the same for meshes. `read(data, resolve)` returns a
`gw_core::mesh::MeshScene` (`MeshScene::single(Mesh::new(name, primitives))` for one
mesh; `Primitive::new` works out missing normals); `resolve(path)` fetches the files it
refers to, such as an OBJ's materials or a glTF's buffers. `write(scene, out)` gets the
visible mesh layers, a root node each, with their transforms, colors and hidden faces
baked in; `scene.flatten_into(..)` turns it into one list of triangles if that's all the
format holds. Written files are Y-up unless `writes_y_up` says otherwise. The app calls
`read_from(path, data, resolve)`, which also gets the file's path (natively; `None` on the
web), with the file shared (`Arc<Vec<u8>>`), and by default calls `read`; override it only
if the format needs the path itself.

A `ProjectFormat` reads and writes whole scenes: `read(data, resolve)` returns a
`Scene`, which is the `document` (all layers, as an `Arc<Document>`) and, optionally,
the `camera` (`SceneCamera`; `SceneCamera::looking_from(eye, target, up, fov)` makes
one from an eye position), `view` settings, `lighting` and `environment` map. Leave
out what your format doesn't have, and the app keeps its own. Opening one replaces the
scene, as a `.gwproj` does; the built-in `.gwproj` is a `ProjectFormat` too. Other
formats that can write are listed under File → "Export scene as", and `write(scene,
out)` gets the whole scene. Its document still holds deleted splats and removed layers
(for undo), so skip those (`states()[i].is_deleted()`, `layer.removed`). `out` can seek,
as zip writers need. Exporting doesn't count as saving: the scene stays unsaved, and
Save Project still writes a `.gwproj`. `xyz_scene_format.rs` reads and writes layers of
XYZ points with a camera.

Which format reads a file: a project, mesh or splat format that recognizes the content,
in that order, then a project, splat or mesh format by extension. So a mesh format
sharing an extension with splats (PLY) needs `sniff`, and a project format's `sniff`
must be sure (a zip is only yours if it holds your manifest). Environment maps aren't
formats; the app reads those itself.

## Editing the document

Tools and panels never change the document directly. They read `ctx.document` (a
`gw_core::Document`: `splats()` as a structure of arrays, `states()` (per-splat flags),
`layer_of()`, `layers()`, `layer_order()`, mesh `faces()`; all slices, as cheap to read
as fields) and ask the app for changes through the context. Every change is a
`gw_core::Command` run with `ctx.execute(command)`, so it goes in the undo history with
everyone else's.

Look for a command in `gw_core` before writing your own:

- selection: `SelectionChange::from_fn(name, doc, |i, selected| ...)`, `from_hits`,
  `select_all`, `invert`;
- hide, lock, delete: `FlagSelected::hide(doc)`, `ClearFlag::unhide_all(doc)`;
- layers: `SetLayer { old, new, .. }`, `AddLayer`, `RemoveLayer`;
- splat positions: `gw_core::transform_command`, or `ctx.commit_transform`;
- your plugin's own data: `plugin_data::SetPluginData` (below);
- several at once, as one undo step: `Batch::of(name, [boxed(a), boxed(b)])`.

A command of your own implements `name`, `apply` and `revert`, and changes the
document only through its editing methods, which keep it consistent and tell the
renderer what to upload again:

- `doc.edit_splats(&indices)` opens the splat data for changing in place and marks
  those splats: `edit.splats` has the arrays as slices (`positions`, `scales`,
  `sh_dc`, `sh_rest_of(i)`, ...), and `edit.layer(i)`, `edit.states` and
  `edit.layer_of` can be read alongside. Name the splats you change (a slice of
  indices, a range, or `Touch::All`); `assert_undoes` (below) catches a change to
  others.
- `doc.edit_states(&indices)` does the same for the state flags, and
  `doc.set_flags(&indices, SplatState::HIDDEN, true)` is the common case in one call.
  Flags are `StateFlags` (`SplatState::HIDDEN | SplatState::LOCKED`); a state answers
  `is_hidden()`, `has(flags)` and so on, and keeps its byte private (`bits()` /
  `from_bits` for files).
- `doc.layer_mut(i)` for a layer's settings, `doc.plugin_data_mut()`,
  `doc.set_layer_order(..)`, `doc.add_layer(..)` / `undo_add_layer(..)`,
  `doc.move_to_layer(..)`.

Copy one from `gw-core/src/selection.rs` or `crop.rs`. Deleting never removes splats: it sets their `DELETED` flag,
and the splats are dropped only when the file is saved, which keeps undo cheap.

Test each command of your own with `gw_core::assert_undoes(&mut doc, command)`: it
applies the command, undoes and redoes it twice, and panics with what differs if an
undo doesn't bring back the document, a redo doesn't give the same result as the
first apply (a common slip when `apply` caches what it found the first time), or a
step changes other splats than those it opened with `edit_splats`/`edit_states`. Splat data compares with a
small tolerance, so a transform undone by its inverse passes.

Edits only run while `ctx.can_edit()` is true. They're dropped while a selection is
being worked out on the GPU, a background job runs, or a project is being saved, and so
are selections: check it before starting one too. Grey out your buttons with it, and
use `why_no_edit()` (or `why_no_job()` before `run_job`) for their tooltip. The parts
behind it are private on purpose, so that every plugin gets the same answer.

### What else the context offers

| Call | What it does |
|---|---|
| `ctx.select(step)` | A selection step (screen shapes, attribute filters, clicks); tools send one per frame while dragging |
| `ctx.select_by_filter(filter, mode, label)` | Selects what a GPU filter keeps (below) |
| `ctx.run_filter(filter)` | Runs a GPU filter and hands back the hits (`HitsHandle`) without selecting |
| `ctx.compute_values(shader)` | Works out a number per splat on the GPU (`ValuesHandle`, below) |
| `ctx.set_splat_colors(colors)` | Draws the splats with a WGSL color per splat until set again (below); `None` draws them as they are |
| `ctx.pick(px)` | The surface point at a viewport pixel, a few frames later (`PickHandle`); `SurfacePicker` wraps it for click-to-pick tools |
| `ctx.run_job(name, work)` | Runs heavy CPU work in the background with progress and cancel; the work returns the command to run (below) |
| `ctx.run_view_job(name, request, each, work)` | The same, after the app draws the splats from cameras of yours, in color or as depth (below) |
| `ctx.run_folder_job(name, title, work)` | Asks for a folder, then runs a job on it (desktop only) |
| `ctx.preview_transform` / `preview_lattice` / `preview_layer` | Shows a change for one frame without making it |
| `ctx.commit_transform(delta, name)` | Moves the selection, or the active layer if nothing is selected |
| `ctx.set_local_axes(axes)` | Sets the selection's local axes (`None`: back to the ones worked out from its shape); not undoable |
| `ctx.set_active_layer(index)` | Makes a layer the active one; not undoable |
| `ctx.bake_mesh(request)` | Bakes a mesh layer into splats on the GPU, as a new layer (`JobHandle`) |
| `ctx.request_histograms(request)` | Counts attribute histograms on the GPU (`ctx.histograms`) |
| `ctx.open_dialog(mode)` | The file dialog: open, import or environment map |
| `ctx.set_environment(image)` | Changes the environment map |
| `ctx.show_panel(title)` | Opens a panel (anyone's) |
| `ctx.move_camera(move)` | Frames the scene, looks from a side (`CameraMove::Look(StandardView::Top)`) or switches the projection |
| `ctx.copy_text(text)` | Puts text on the system clipboard |
| `ctx.set_status(text)` | A message in the status bar |

The context also carries the editor's state: `selection` and `transform` (shared tool
options), `lighting`, `view_settings` (the View menu's render options, such as the Mip
filter), `environment`, `target` (what transforms act on), `camera` (including whether
the view is `orthographic`),
`counts` and `face_counts`. `tool_preview` is the
transform the active tool was previewing last frame (so a panel can show a gizmo drag
live), `histograms` the last ones counted (check their `tag`), `sh_usage` the SH
bands each layer uses, and `splat_colors` the colors the splats are drawn with (whoever
set them).

Results that come back later (picks, hits, jobs) arrive as handles you keep in your
struct and check each frame. `widgets::PanelJob` shows a job's progress, a Cancel
button and its outcome message.

A job's work returns a `JobOutput`: the command to run, the message to show, and,
optionally, what to do on the UI thread right after the command, with the editor's
context (`then`), for what the worker thread has no context to ask for, such as GPU work.
The document is then as the job saw it plus its command, since the app makes no edits
while a job runs:

```rust
ctx.run_job("Select Bright", move |progress| {
    let threshold = brightest_tenth(&colors, progress)?; // copied out before
    let output = JobOutput {
        message: format!("Above {threshold}"),
        ..Default::default()
    };
    Ok(output.then(move |ctx| {
        ctx.select_by_filter(above(threshold), SelectionMode::Set, "Select Bright")
    }))
});
```

Build a `JobOutput` with `..Default::default()` for the fields you leave out.

For a job that reads the document, move a `ctx.document.snapshot()` into it rather than
copying the arrays it reads: a `Snapshot` copies nothing, has all of the document's reading
methods (`splats()`, `states()`, `is_selected(i)`, ...), and stays as it was however the
document changes later. Functions that only read can take `&Snapshot` and be called with
either.

Hand a job's results to your panel or tool through `then` (or a channel), not through an
`Arc<Mutex<..>>` that your `ui` locks every frame: in the threaded web build the job runs
in a Web Worker, and a browser's UI thread traps if it has to wait for a lock a worker
holds. A `then` closure runs on the UI thread, so a lock it takes is never contended.

## Running a rule on the GPU

Work over millions of splats belongs on the GPU. A plugin can't add its own render
passes, but it can run per-splat WGSL: a rule (below), a number per splat, or a color
to draw each splat with. A rule:

```rust
const ABOVE: &str = "
fn keep(i: u32) -> bool {
    let up = param(0u);
    return dot(splat_position(i), up.xyz) > up.w;
}
";

let filter = ShaderFilter {
    source: Arc::clone(&self.source), // ABOVE, kept in an Arc
    params: vec![up.extend(height).to_array()],
};
ctx.select_by_filter(filter, SelectionMode::Set, "Select Above Height");
```

The source defines `fn keep(i: u32) -> bool` and may use these helpers, for splat `i`:

| Helper | Gives |
|---|---|
| `splat_count()` | the number of splats |
| `param(k)` | parameter `k` (`ShaderFilter::params`, up to 16 `vec4<f32>`) |
| `splat_position(i)` / `splat_local_position(i)` | the center, in the world / in its layer |
| `splat_color(i)` | the base color, 0–1, with the layer's color adjustment |
| `splat_opacity(i)` | the opacity as seen (after the sigmoid and the layer's opacity) |
| `splat_covariance(i)` | the shape in the world, a `mat3x3<f32>` |
| `splat_selected(i)` | whether it's selected |
| `splat_layer_index(i)` / `splat_layer(i)` | its layer: the index, or its GPU record (`model`, `color`, `params`) |

Only selectable splats are asked: not ones that are hidden, locked, deleted, cropped
away or in a hidden layer (colors, below, ask every drawn splat). Each distinct source
is compiled once, so put values that change in `params`, not in the source. Share one
`Arc<str>` source so it isn't copied each time.

A filter is checked before the GPU sees it. If it doesn't compile, it selects nothing
and the status bar shows the first line of the error, with the line number in your
source (the whole message goes to the log). The helpers are in
`crates/gw-render/src/filter.wgsl`, and `height_panel.rs` uses both `select_by_filter`
and `run_filter`.

### A number per splat

When a yes or no isn't enough (a custom histogram, statistics, a score to sort by),
a `ShaderValues` works out an `f32` per splat with the same helpers. Its source defines
`fn value(i: u32) -> f32`:

```rust
const HEIGHT: &str = "
fn value(i: u32) -> f32 {
    return dot(splat_position(i), param(0u).xyz);
}
";

// Ask, and keep the handle:
self.measuring = Some(ctx.compute_values(ShaderValues {
    source: Arc::clone(&self.heights), // HEIGHT, kept in an Arc
    params: vec![up.extend(0.0).to_array()],
}));

// A few frames later, in `ui`:
if let Some(answer) = self.measuring.as_ref().and_then(ValuesHandle::take) {
    match answer {
        Ok(values) => { /* values[i] for splat i */ }
        Err(error) => { /* the shader didn't compile: show why */ }
    }
}
```

The values are indexed like the document's splats. Splats a filter wouldn't be asked about
get NaN, so leave those out (`values.iter().filter(|v| !v.is_nan())`). One request runs at a
time; a newer one waits its turn, replacing one still waiting, whose handle then gets an
error. The values come back to the CPU (4 bytes per splat), so ask when the user does
something, not every frame. `height_panel.rs` measures the lowest, median and highest height
this way.

### A color per splat

To show what a plugin worked out (a value as a heat map, what a rule would keep), a
`ShaderColors` changes how the splats are drawn. Its source defines
`fn color(i: u32) -> vec4<f32>`, with the same helpers: `rgb` is a color (0–1,
sRGB-encoded like `splat_color`), `a` how much of it replaces the splat's own color
(0 keeps it, 1 replaces it).

```rust
const RAMP: &str = "
fn color(i: u32) -> vec4<f32> {
    let range = param(1u);
    let height = dot(splat_position(i), param(0u).xyz);
    let t = clamp((height - range.x) / max(range.y - range.x, 1e-6), 0.0, 1.0);
    return vec4<f32>(t, 1.0 - abs(2.0 * t - 1.0), 1.0 - t, 1.0);
}
";

ctx.set_splat_colors(Some(ShaderColors {
    source: Arc::clone(&self.ramp), // RAMP, kept in an Arc
    params: vec![up.extend(0.0).to_array(), [low, high, 0.0, 0.0]],
}));
```

The colors stay until someone sets them again, and nothing comes back to the CPU. They run
on the GPU each time the splats are shaded again (when the camera moves or the document
changes), mixed in after the splat's own shading, so exposure, relighting and contact shadows
don't show under a full replacement. Selected splats are still highlighted. Only the
drawing changes: the document and exports don't. There's one set of colors for all plugins:
compare `ctx.splat_colors` with yours (`Arc::ptr_eq` on the source) before setting `None`, so
you don't clear someone else's. Setting the same colors each frame costs nothing; changing
`params` shades the splats again. If the shader doesn't compile, the splats are drawn as they
are and the status bar says why, once. `height_panel.rs` has a "Color by height" box that
draws its ramp over the heights it measured.

## Drawing the splats from a camera

`ctx.run_view_job` has the app draw the splats from cameras you give, then runs a job on
the images: what the scene looks like from a point (the Lighting panel's "Capture from
splats" draws a cube's six faces and turns them into an environment map), or its depth from
a capture's photos (Splats to Mesh, Capture → Compare depth).

```rust
use gw_plugin_api::{ViewCamera, ViewOutput, ViewRequest};

let cameras = vec![ViewCamera::look_to(eye, dir, up, fov_y, 512, 512)];
let request = ViewRequest {
    layers: Some(vec![layer]), // these layers, shown or not (None: as the viewport shows them)
    ..ViewRequest::new(cameras, ViewOutput::Color)
};
let handle = ctx.run_view_job(
    "Measure Coverage",
    request,
    // On the UI thread, as each view comes back: keep it cheap.
    |_index, image| image.into_color().expect("drawn in color"),
    // In the background once all are in, like run_job's work.
    move |views, progress| {
        let covered = views[0].pixels.iter().filter(|p| p[3] > 0.5).count();
        progress.set(1.0)?;
        Ok(JobOutput { message: format!("{covered} pixels covered"), ..Default::default() })
    },
);
```

- A `ViewCamera` is a view and a projection matrix in the renderer's conventions
  (right-handed, looking along −z, y up, Direct3D's 0..1 depth: `glam::camera::rh`) and a
  size, 1 to 8192 pixels a side. `look_to` makes a perspective one; build the matrices
  yourself for other lenses (`RenderCamera::view_camera` does a COLMAP view's).
- `ViewOutput::Color` hands back a `ColorView`: per pixel the linear color premultiplied by
  coverage, and the coverage. `ViewOutput::Depth` hands back a `ViewDepth`: depth along the
  camera's view direction, in the view matrix's units, blended like a color (`weighted` and
  `alpha`; `depth(i)` divides them, `solid(x, y)` keeps only well-covered pixels).
- The splats are drawn as captured: placed and cropped as in the viewport, without the
  scene's relighting, exposure, contact shadows, tints or previews. `only_selected`,
  `mip_filter` and `max_sh_degree` choose the rest; `progress_share` how much of the job's
  progress drawing counts for (the work's `Span` covers the rest).
- It's a job: one runs at a time, the document isn't edited meanwhile, and it shows in the
  status bar with Cancel. The app draws a few views a frame. `each` sees each view as it
  arrives (in any order, with its index) and keeps what you need, so a job of hundreds of
  views needn't hold every full image; `work` gets what `each` kept, in the cameras' order.
- For a capture's views, `gw_io::capture::CaptureViews` picks them, sizes the maps, makes
  the cameras, cuts each map down to its surface (`map`) and adds the views' priors
  (`finish`): see `crates/plugins/splats-to-mesh`.

## Drawing in the scene

`ctx.painter` draws flat over the viewport, on top of everything. `ctx.scene` (a
`ScenePainter`, in `ToolContext` and `OverlayContext`) draws lines, markers and meshes in
the 3D scene instead, depth tested:

```rust
use gw_plugin_api::overlay::GeometryMesh;

// Once, kept in the panel: uploaded to the GPU the first time it's drawn.
let square = GeometryMesh::new(corners, vec![0, 1, 2, 0, 2, 3]);

// Every frame, in `viewport_overlay` (or a tool's `update`):
ctx.scene.mesh(&self.square, model, Color32::from_rgba_unmultiplied(255, 190, 40, 60));
ctx.scene.line_strip(&outline, true, Stroke::new(2.0, AMBER));
ctx.scene.marker(point, 4.0, Color32::WHITE);
```

Like the 2D painter's shapes, they're drawn for one frame, so draw them every frame you
want them shown. Widths and radii are in points. Lines and markers face the camera and
are pulled a little towards it, so ones lying on a surface aren't hidden by it. Meshes
are shaded by how squarely each face looks at the camera. A `GeometryMesh` can't change:
keep the `Arc` between frames and make a new one for a new shape.

Opaque colors (alpha 255) are drawn with the meshes: meshes in front hide them, and they
hide the splats behind them. See-through colors are drawn over the splats (which have no
depth to test against) and are hidden only by meshes and opaque geometry in front; they
hide nothing. Neither kind goes through the scene's exposure or tone mapping, nor into
picks (a `SurfacePicker` sees through them), nor into saved images or the document. The
example Height Filter panel's "Show the plane" draws its cut as a see-through square with
an opaque outline, while its dialog is open.

## Keeping state

**Settings between sessions.** Tools, panels and menu items can implement
`save_settings() -> Option<String>` and `load_settings(&str)`. The app saves them when
it quits and hands them back on the next start. JSON through the re-exported serde is
easiest:

```rust
#[derive(Serialize, Deserialize)]
#[serde(crate = "gw_plugin_api::serde", default)] // serde comes through the API
pub struct ThinOutPanel { keep: f32, seed: u32 }

fn save_settings(&self) -> Option<String> {
    serde_json::to_string(self).ok()
}

fn load_settings(&mut self, saved: &str) {
    if let Ok(saved) = serde_json::from_str::<Self>(saved) { /* check, then take it */ }
}
```

Saved settings may come from an older version of your plugin, or be edited by hand,
so `default` fills in missing fields, and values are checked before use.

**Data in the document.** `Layer::plugin_data` and `Document::plugin_data` hold your
plugin's strings by key. Projects save them, and undo covers them. Start keys with
your plugin's name (`"example/note"`) and change values with the undoable
`SetPluginData`:

```rust
if let Some(edit) = SetPluginData::new("Edit Note", ctx.document, DataOwner::Layer(layer), NOTE_KEY, value) {
    ctx.execute(edit);
}
```

`notes_panel.rs` keeps a note per layer this way. It commits the text when the field
loses focus, so typing a sentence is one undo step, not one per key.

## Helpers

In `gw-plugin-kit`:

- `overlay::to_screen`, `overlay::label`: draw world points and labels over the viewport,
  with any painter (`ctx.painter` in a tool's `update` or an overlay).
- `SurfacePicker`: hover and click points on the surface (splats or meshes).
- `PlanePicker`: the same, and each click also fits the plane of the surface around it
  (`SurfacePoint { point, fit, eye }`, the fit a `gw_plugin_kit::plane::SurfaceFit`);
  `plane_of(&clicks)` makes one `Plane` of them (the first click's fit, or the plane
  through three or more). `radius_ui` is its "Fit area" setting. Measure's From plane and
  the Level tool use it.
- `gizmo::interact` (plus `row_matrix`, `gizmo_transform`, `matrix`): drive a
  `transform_gizmo_egui` gizmo. Don't use the gizmo crate's own `interact`: it steals
  the camera's mouse drags. `gizmo::update` and `gizmo::draw` are its two halves, for a
  tool that draws the gizmo later in the frame than it feeds it the pointer.
- `widgets`: compact toggles and value fields for the options bar, `more_options`,
  `selection_mode`, `PanelJob`, and `format_count` for splat/triangle counts
  ("1 234 567"), so every panel writes them alike. Two keep panels approachable:
  `add_unless(ui, why_not, widget)` greys a control out with the reason as its tooltip
  (a disabled control should always say what it waits for), and `advanced(ui, id, ..)`
  is a closed "Advanced" section for the settings most people leave alone, so a panel
  shows the few that matter first. `axis_stripe(ui, &field, axis)` marks an X/Y/Z
  number field with its axis's color (`AXIS_COLORS`, the viewport's) down its left edge.

## Testing

- Unit-test your edits on a `Document` built in the test, with `History` for undo
  (`thin_out_panel.rs`, `xyz_format.rs`). No GPU or UI is needed.
- End-to-end tests run the real app with `egui_kittest`, in
  `crates/gausswerk/src/app/tests/` (a module per area). Put yours behind your feature
  (`#[cfg(feature = "my-plugin")]`), as `the_example_plugins_panels_and_menu_item_work`
  does, and run them with `cargo test -p gausswerk --features my-plugin`. GPU tests must
  use the shared device helpers (`harness()`, `harness_with()`), never a device of
  their own; see `docs/notes/testing.md`.
- `cargo clippy --workspace --all-targets --features gausswerk/my-plugin` and
  `cargo fmt --all` before you send it in.

## Sandboxed plugins

Everything above is for plugins compiled into the app. A plugin can also be a
WebAssembly component that the app loads at start-up (feature `wasm-plugins`), once the
user allows what it can do (see [Rights](#rights)). It runs in a sandbox: it can't touch files, the network or the app's memory, and
it only reads what the app lends it and returns what it wants done. Each call has a
5 s time limit and the plugin a 1 GB memory limit; a plugin that runs over, or crashes,
is switched off and the app carries on. The released builds, desktop and web, have the
feature. On the web (locally `trunk serve --features wasm-plugins`) plugins run on
another engine, wcmp; their file formats and jobs run in a second instance of the plugin: in the threaded build on a worker of its own (with a
memory of its own, so stopping it costs the app nothing), where a format over its time
limit is stopped and a job can be cancelled; in the single-threaded
build on the page's thread, so a job there holds up the page until it's done and can't be
cancelled. The
memory limit holds there; the time limit can't stop a call yet: one
that runs over switches the plugin off once it returns, and one that never returns hangs
the page, after which the next start switches that plugin off (`?safe` in the address
starts without plugins). The design, and what may come next, is in
`docs/design/sandboxed-plugins.md`.

A component adds menu items, panels, splat and mesh file formats, background jobs and
viewport tools, and edits splats. The contract is `crates/gw-plugin-wasm/wit/gausswerk.wit`
(version 0.2), one exported interface per area: `about` (the plugin's name, the only one
required), `menus`, `panels`, `tools`, `formats` and `jobs`. The app looks for each on
its own, so a plugin has only what it exports. What the app provides is imported: `host`
(the document a call is lent), `editing`, `job-control` and `tool-control`.

In Rust, write one with the `gausswerk-plugin` crate (`plugins/sdk`, a path or git
dependency): a `cdylib` crate implementing its `Plugin` trait, whose methods have defaults
that add nothing, so a plugin implements only what it uses:

```rust
use gausswerk_plugin::prelude::*;

struct Hello;

impl Plugin for Hello {
    fn name() -> String {
        "Hello".into()
    }

    fn menu_items() -> Vec<MenuItem> {
        vec![MenuItem::new("faint", "Select Faint Splats", Menu::Edit).hint("Below 10%")]
    }

    fn run_menu_item(id: String, doc: &Document) -> Result<Vec<Action>, String> {
        let mut faint = Vec::new();
        for (start, count) in chunks(doc.splat_count()) {
            let opacities = doc.opacities(start, count); // before the sigmoid
            // ...
        }
        Ok(vec![Action::Select((faint, SelectionMode::Set, "Select Faint Splats".into()))])
    }
}

gausswerk_plugin::export!(Hello);
```

- `doc` is lent for that call: `splat-count`, `sh-rest-count`, `revision` (changes with
  every edit, undo or file), and by range (read in chunks of tens of thousands, as
  `chunks` gives them) `positions` and `rotations` (in the layer's space),
  `world-positions`, `scales` (log), `opacities` (before the sigmoid), `colors` (SH DC),
  `sh-rest` (the higher SH, as `set-splats` takes them), `selectable` and `selected`;
- a call returns a list of actions: `select` (splat indices, a mode and an undo label),
  `select-by-filter` (a WGSL rule, as in [Running a rule on the GPU](#running-a-rule-on-the-gpu)),
  `set-splat-colors` and `status`. The app makes them undoable edits as for any
  plugin.

A component built with the SDK exports every interface, but imports only the functions
it calls, which is what its rights are read from. `plugins/wasm-example` uses all of it
(each area's functions in a module of its own, `impl Plugin` in `lib.rs` passing calls
on). `plugins/wasm-minimal` is the same Select Faint Splats without the SDK: wit-bindgen
on the WIT file's `plugin` world, which exports only `about` and `menus`, as a component
in any language with WIT tools (e.g. ComponentizeJS for JavaScript and TypeScript)
would. Neither is part of the workspace.

### Sandboxed panels

A plugin can't draw with egui itself, so a panel describes its UI as data, and the app
draws it (the Elm architecture):

- `panels()` lists them: an id, a tab title and a category, as for
  [`Panel::category`](#panels);
- `view(panel, doc)` returns the panel's widgets as a flat list: `heading`, `text`,
  `separator`, `button`, `checkbox`, `slider`, `number` (dragged or typed in, with
  optional limits, a speed, decimals and a suffix), `text-input`, `text-area` (several
  lines), `choice`, `color`, `image` (RGBA pixels, shown at a size in points), `plot`
  (lines through points, with names, colors and axis labels), `progress` (a bar, 0 to 1),
  and `row` or `collapsing` … `end` for groups (WIT types can't contain themselves, so
  there is no tree). Each widget has an id, a label, a tooltip and whether it's enabled;
- `update(panel, event, doc)` is called when the user clicks or changes a widget, with
  its id and the new value, and returns actions like `run-menu-item`. Then the app asks
  for the view again;
- `overlay(panel, doc)` returns lines and markers to draw in the scene, in world space
  (`doc.world-positions` gives splat centers there), depth tested, whether or not the
  panel's tab is open (none for most panels). Like `view`, it's asked again only after
  the plugin's events and menu items, its panel's `view`, or a change to the document,
  and has the same 50 ms limit; at most 10000 shapes;
- `save-settings(panel)` returns a string the app keeps between sessions (at most
  64 kB), handed back to `load-settings(panel, saved)` on the next start. Start it with
  a version number, since it may come from an older build of the plugin.

The plugin owns every value: a slider shows the number `view` gave it, and moving it
sends an event (if the plugin ignores it, the slider jumps back). An event's `done` is
false while the user is still dragging or typing, so a plugin can preview on every event
and make one undoable edit when it's true:

```rust
impl Plugin for Example {
    // name, menus ...

    fn panels() -> Vec<PanelInfo> {
        vec![PanelInfo::new("filter", "Opacity Filter", Category::Edit)]
    }

    fn view(panel: String, doc: &Document) -> Vec<Widget> {
        let filter = FILTER.lock().unwrap();
        vec![
            Widget::new("threshold", "Opacity", WidgetKind::Slider(Slider {
                value: filter.threshold, min: 0.001, max: 1.0, logarithmic: true,
            })),
            Widget::new("select", "Select", WidgetKind::Button).hint("Selects the splats below"),
        ]
    }

    fn update(panel: String, event: Event, doc: &Document) -> Result<Vec<Action>, String> {
        match (event.id.as_str(), event.value) {
            ("threshold", Value::Number(v)) => { FILTER.lock().unwrap().threshold = v; Ok(vec![]) }
            ("select", Value::Clicked) => Ok(vec![Action::Select(/* ... */)]),
            _ => Err("no such widget".into()),
        }
    }
}
```

The app keeps the last view until an event or a change to the document, so an idle panel
costs nothing. `view` runs while a frame is drawn and has a 50 ms limit: keep it quick,
and do slow work (reading every splat of a large cloud) in `update`, which has the usual
5 s. A view the app can't draw (an unclosed group, the same id twice, more than 1000
widgets, an image whose pixels don't match its size or larger than 1024 a side, more than
16 MB of images or 100000 points of plots) shows the reason in place of the panel.

An image is sent again with every view, but the app uploads it to the GPU only when its
pixels change (it keeps a hash of them per widget id), so a panel can show one next to a
slider being dragged. Plots are drawn by the app, every frame: a curve or a histogram to
look at, without zooming or ticks.

### Sandboxed file formats

The `formats` interface adds splat formats, offered by File → Open, Import and "Save
visible splat layers as" next to the app's own:

- `formats()` lists them: an id, a name, extensions, the bytes a file starts with (to
  recognize one whose extension doesn't say; empty to go by extension), and whether it
  reads and writes;
- `read(format, data, out)` gets the whole file and adds its splats to `out` (a
  `cloud-builder`) a chunk at a time, as 3DGS PLY files store them (log scales,
  opacities before the sigmoid, SH);
- `write(format, cloud, out)` reads the visible splats (world space) from `cloud` by
  range and appends bytes to `out`.

The app reads and writes files on worker threads, and each call runs in a fresh instance
of the plugin: it sees nothing kept from other calls. Reading or writing has a 60 s limit,
and the cloud or file the host holds for the plugin at most 4 GB. The example adds point
lists (`.xyz`: `x y z` or `x y z r g b` per line), each point a small splat (`points.rs`):

```rust
fn read(format: String, data: Vec<u8>, out: &CloudBuilder) -> Result<(), String> {
    let mut splats = no_splats();
    for line in std::str::from_utf8(&data).map_err(|e| e.to_string())?.lines() {
        // parse x y z (r g b), push a splat; every 65536, out.add(&splats)?
    }
    out.add(&splats)
}

fn write(format: String, cloud: &Cloud, out: &Output) -> Result<(), String> {
    let splats = cloud.splats(0, 65536); // and so on, by range
    out.write(b"...")
}
```

The same interface does meshes, offered next to glTF, OBJ and PLY:

- `mesh-formats()` lists them, as `formats()` does, plus `writes-y-up`;
- `read-mesh(format, data, out, files)` builds the scene in `out` (a `mesh-builder`) a
  piece at a time, each piece named by its number in the order added: `add-texture`
  (RGBA8 pixels: decode PNGs and the like in the plugin), `add-material` (glTF's
  metallic-roughness, linear colors), `add-mesh`, `add-primitive(mesh, material)`,
  `add-vertices` (positions, and optionally normals, two UV sets and colors, in chunks)
  and `add-triangles` (indices of vertices already added), and `add-node` (a parent added
  before, a 4×4 transform, a mesh; with no nodes each mesh gets one). Each checks what it's
  given and says what's wrong;
- `files.resolve(path)` fetches a file the one being read refers to, by a path relative
  to its folder: only that folder and the ones under it (no `..`, absolute paths, drives
  or links leading out), at most 1000 files per read;
- `write-mesh(format, scene, out)` reads the visible mesh layers from `scene` (a
  `mesh-scene`: `nodes`, `world-transforms`, `meshes`, `materials`, `texture(i)`, and
  `vertices` and `triangles` by range) and appends bytes to `out`.

The example reads and writes ASCII STL, and reads mesh lists (`.gwlist`) that place STL
files from the list's folder with a color or a PPM texture (`meshes.rs`):

```rust
fn read_mesh(format: String, data: Vec<u8>, out: &MeshBuilder, files: &Resolver)
    -> Result<(), String> {
    let stl = files.resolve("parts/leg.stl")?; // the list's folder, or below
    let mesh = out.add_mesh("leg")?;
    let primitive = out.add_primitive(mesh, None)?;
    out.add_vertices(mesh, primitive, &Vertices { positions, ..no_vertices() })?;
    out.add_triangles(mesh, primitive, &[0, 1, 2])?;
    Ok(())
}
```

### Sandboxed jobs

Work that takes a while (anything that reads every splat of a large cloud more than once)
can run as a background job, with its progress shown and a button to cancel it, while the
UI stays responsive:

- during `run-menu-item`, `update` or a tool's `input`, `key`, `picked` or `gizmo-moved`,
  the plugin calls `start-job(name, job, input, options)` (imported from `job-control`):
  `name` is shown while it runs, `job` is the plugin's own name for it, `input` any
  bytes;
- once that call returns, the app runs the plugin's `run-job(job, input, doc, progress)`
  (the `jobs` export) on a worker thread, and `progress.report(fraction)` moves its bar;
- what it returns is done when it finishes: its `select`s and edits (see below) as one
  undoable edit, then its GPU work (`select-by-filter`, `set-splat-colors`) in the order
  asked, on the document as that edit left it (a selection by filter is an undo step of
  its own, as from a menu item), and its last `status` as the message.
  The example's Select Brightest 10% works out in a job how bright the brightest tenth
  is (every splat's brightness, partly sorted), and ends with a GPU filter for it.

As with formats, a job runs in a fresh instance of the plugin, so it sees only `input`
and the document as it was when the job started (a snapshot; the app makes no edits
while a job runs). `doc.sh-rest` reads nothing there unless `options` asks for the higher SH
(`JobOptions { sh_rest: true }`): jobs used to get a copy, and those up to 180 bytes a
splat were left out of it.
It has no time limit, but Cancel stops it where it is. The example's Isolated Splats panel
selects splats with no other within a distance:

```rust
// In `update`, when the button is clicked:
start_job("Select Isolated Splats", "isolated", &distance.to_le_bytes(), JobOptions { sh_rest: false })?;

fn run_job(job: String, input: Vec<u8>, doc: &Document, progress: &Progress)
    -> Result<Vec<Action>, String>
{
    // read doc.world-positions in chunks, progress.report(...), then:
    Ok(vec![Action::Select((isolated, SelectionMode::Set, "Select Isolated Splats".into()))])
}
```

### Sandboxed edits

Besides selecting, a plugin edits the splats themselves by calling the imported `editing`
interface while `run-menu-item`, `update`, `run-job` or a tool's call runs:

- `change-states(indices, change, label)`: delete, hide, unhide, lock or unlock;
- `set-splats(indices, values, label)`: new positions, scales, rotations, opacities,
  colors or higher SH for those splats, in the `splats` record formats use, with each
  list either empty (kept) or one value per index;
- `add-layer(name, splats, select, label)`: a new layer of splats, in the scene's space.

Each is checked at once (lists that disagree, values that aren't finite, a rotation of
zero), and the error is returned to the plugin. Once the call returns, each becomes an
undoable edit, in the order asked and before the actions the call returns, so a `select`
after a delete leaves out the deleted splats. Like the app's own tools, edits only touch
splats that can be selected (unhide and unlock only those hidden or locked). A job's edits
are made when it finishes, with its selections, as one undo step. The example's Delete
Faint Splats, Grey Out Selection, Add Axis Splats and Soften View-Dependent Color items
(`edits.rs`), and its Delete Isolated button, use them:

```rust
change_states(&faint, StateChange::Delete, "Delete Faint Splats")?;
set_splats(&selected, &Splats { colors: vec![0.0; 3 * n], ..nothing() }, "Grey Out Selection")?;
// `doc.sh_rest` reads them in the order `set-splats` takes them.
let rest = doc.sh_rest(start, count).iter().map(|v| v * 0.5).collect();
```

### Sandboxed tools

A plugin's tools go in the tool strip next to the app's own (the `tools` interface).
While one is active it has the left mouse button in the viewport, and the app tells it
what the pointer does rather than handing it a frame to draw:

- `tools()` lists them: a name, a group in the strip, a Phosphor icon by name
  (`"eraser"`), a one-line hint, a letter shortcut (dropped if the app or an earlier tool
  has it), whether the shared selection options apply (`selects`), and the keys of its
  own it hears while active (`keys`, below);
- `input(tool, pointer, doc)` is called when the pointer moves or presses (`hover`,
  `press`, `drag`, `release`, `leave`), with its position in viewport pixels, the keys
  held, the selection mode they pick (Shift adds, Ctrl subtracts) and the camera. It
  answers with actions, a step of a selection stroke for the GPU (a box, lasso, capsule
  or click, as the app's selection tools make), and marks to draw until its next answer
  (paths, circles and text over the viewport, lines and dots in the scene). It may call
  `editing` and `start-job` too. An answer with a number that isn't one is turned away
  whole, edits included;
- a stroke with `purpose: tool` isn't selected: once it finishes, its hits go to
  `hits(tool, hits, doc)`, whose edits and selections become one undo step (a brush that
  deletes, hides or recolors what it touches), followed by its GPU work, as a job's;
- `options(tool)` lists widgets for the options bar (a panel's widgets), and
  `set-option(tool, event)` hears what the user did to them; `deactivate(tool)` says
  another tool was picked;
- `save-tool-settings(tool)` returns a string the app keeps between sessions (at most
  64 kB), handed back to `load-tool-settings(tool, saved)` on the next start; `options`
  is asked for again afterwards. The Erase Brush keeps its size and Hide option this way;
- `keys` names the keys the tool wants while active (`"enter"`, `"delete"`,
  `"arrow-up"`, letters, digits, `"["`; the list is in the WIT file), and
  `key(tool, event, doc)` hears each going down (also repeats) or up, with Shift and Alt,
  the selection mode, the pointer's position and the camera, and answers like `input`.
  Those keys are the tool's while it's active, even the app's own (Delete, H), but not
  with Ctrl held (Ctrl+Z stays undo); Escape, Tab and D aren't offered. The Erase Brush's
  [ and ] change its size this way;
- during `input`, `key`, `picked` or `gizmo-moved`, `tool-control`'s
  `pick-surface(at, tag)` asks the GPU for the surface seen at a viewport pixel (the
  nearest splat or mesh, as the app's Measure tool finds it), and the answer comes to
  `picked(tool, pick, doc)` a frame or more later: the tag, the pixel and the point in
  world space (none if nothing solid is there), answered like `input`. One pick is out
  at a time; one asked for meanwhile waits, replaced by any newer one, so a tool can ask
  at every move and hear about where the pointer is now. `preview-hits(paint)` in the
  call whose `tool` stroke begins shows the stroke's hits painted (a color or Tint,
  strength, an opacity) until it finishes, as the app's Paint brush shows its strokes.
  The Erase Brush shows its hits red this way, and the Tape Measure measures between
  surface points;
- `tool-control`'s `show-gizmo(gizmo)` and `hide-gizmo()`, at the same times: a tool
  shows a transform gizmo, as the app's Move, Rotate and Scale tools draw, at a transform
  it picks (translation, rotation as w, x, y, z, scale), with the handles it wants
  (`translate`, `rotate`, `scale`, any of them) along its own axes or the scene's. The
  app keeps showing it until the tool hides it, shows another or is deactivated. A press
  on one of its handles is the gizmo's: `input` hears nothing until it's let go, and
  `gizmo-moved(tool, transform, done, doc)` hears each move (`done` false) and the end
  (`done` true, once, for one undoable edit), answered like `input`. The gizmo follows
  the drag itself and stays where it's let go; while it's dragged it can't be shown
  again or hidden. Numbers that aren't, a zero rotation or scale, and no handles are
  refused with the reason. There are no gizmo keys of its own: W, E and R pick the app's
  tools, so a tool offers its modes in its options or with its keys. The example's Box
  Select 3D (`box_select.rs`) places a box with a click on the surface, moves, turns and
  sizes it with a gizmo (mode in its options), and selects what's inside on Enter with a
  GPU filter.

The example's Erase Brush and Band Select (`tools.rs`):

```rust
fn input(tool: String, pointer: Pointer, _doc: &Document) -> Result<Response, String> {
    // The Erase Brush, on a drag: a capsule from the last position to this one.
    let stroke = Stroke {
        shape: ScreenShape::Capsule((last, pointer.position, radius)),
        mode: SelectionMode::Set,
        begin: false,
        finish: false,
        purpose: StrokeUse::Tool,
    };
    Ok(Response { stroke: Some(stroke), marks: vec![circle(pointer.position, radius)], ..Default::default() })
}

fn hits(tool: String, hits: Vec<u32>, _doc: &Document) -> Result<Vec<Action>, String> {
    change_states(&hits, StateChange::Delete, "Erase")?;
    Ok(vec![])
}
```

Build and run it:

```sh
rustup target add wasm32-wasip2
cd plugins/wasm-example && cargo build --release --target wasm32-wasip2
# then, from the repository root:
GAUSSWERK_PLUGIN_DIR=plugins/wasm-example/target/wasm32-wasip2/release cargo run --features wasm-plugins
```

Without `GAUSSWERK_PLUGIN_DIR` the app looks in `plugins/` next to its executable. A
component that doesn't load is skipped, with the reason in the log (one built for
another version of the contract says which); Help → Plugins lists the ones that did.
Users install a plugin with Help → Plugins → Install plugin…, or by dropping its `.wasm`
file on the window: the app checks that it loads, copies it into the plugins folder and
asks about its rights. One with the id of a plugin already there replaces that one's
file (an update), and loads at the next start if the older one is running. Remove… in
Help → Plugins deletes a plugin's file and forgets what it was allowed (one running stays
loaded until the app restarts). On the web,
which has no plugins folder, the app keeps them in the browser's storage for the site
(its origin private file system, cleared with the site's data). The
host's tests (`cargo test -p gw-plugin-wasm`) build the example and need the
`wasm32-wasip2` target; without it they skip.

### Versions

A plugin built for version 0.2.x of the WIT file loads in any app whose contract is that
version or a later 0.2; one built for 0.1 doesn't (the log says so). Within 0.2, the file
only grows in ways older plugins don't notice: new functions in an imported interface,
new methods on a resource, new types, new exported interfaces. A new widget, action or
field means a new type and a new function, never a change to one plugins already use.
`tests/compat.rs` checks each released copy (`wit-released/`) against the current file.

### Rights

The first time the app finds a plugin, it asks the user before starting it, listing what
the plugin can do. That list comes from what the component imports, not from anything
it says about itself. A component imports only the functions it calls (wit-component
leaves out the rest of its world, even `full-plugin`), so a right is only asked for
when the plugin calls one of these:

| Functions imported | Right shown to the user |
|---|---|
| any of `host` and `tool-control` | Read the splats of the open scene, select splats and color them in the view (every plugin has this one) |
| any of `editing` | Change splats: delete, hide, lock, move or recolor them, and add layers |
| `job-control`'s `start-job` | Run work in the background, without a time limit, on a copy of the splats |
| `files`' `resolve` | Read the files next to a file opened with its formats |
| `splat-io`'s and `mesh-io`'s | Nothing more: a format only gets the file the user opens or saves with it |
| WASI's (from Rust's std) | Nothing: the host grants none of it but stderr |

An interface imported for its types alone adds nothing: every mesh format imports
`files` (its `read-mesh` is lent a `resolver`) and every job `job-control` (for
`progress`), but only calling `resolve` or `start-job` asks for the right.
`wasm-tools component wit plugin.wasm` shows what a component imports. What the user
allows is kept by the plugin's id (its manifest's, below, or else its file name) with
the SHA-256 of the file: renamed, it loads as before, but another file (an update, or
one that only gives the same id) is asked about again, with what changed ("Updated
from 1.0.0 to 1.1.0") and any new rights marked. A plugin the user refused isn't asked
about again until its rights change (Help → Plugins can still allow it). Of two files
with the same id, the first by file name loads and the other doesn't. A plugin says
why it needs each right in its manifest (below).

### Manifest

A plugin can say who it is and why it wants its rights in a custom section of its
component named `gausswerk:manifest`, holding JSON, which the app reads without running
it (as it reads the rights from its imports):

```json
{
  "id": "you.trees",
  "version": "1.2.0",
  "name": "Trees",
  "description": "Finds trees in a scan and selects them.",
  "homepage": "https://example.com/trees",
  "rights": {
    "edit": "Deletes the trees it finds, if you ask it to.",
    "jobs": "Looks for trees in the background."
  }
}
```

- `id` (required): `author.plugin`, two or more parts of lowercase letters, digits, `-`
  and `_` joined by dots, 64 characters at most. The same for every version of the plugin,
  and no one else's: it names the plugin whatever its file is called, and what the user
  allowed is kept by it.
- `version` (required): letters, digits, `.`, `-` and `+` (semver suits).
- `name`, `description` (500 characters), `homepage` (an `http(s)` URL): optional, shown
  before the plugin has run.
- `rights`: a reason for some or all of its rights, by key (`scene`, `edit`, `jobs`,
  `files`; 300 characters each). It explains a right; it can't grant one.

The app shows all of it where it asks about a plugin's rights and in Help → Plugins.

Fields the app doesn't know are skipped, so later versions can add some. A manifest that
isn't right (an id that isn't one, an unknown right, a field too long) keeps the plugin
from loading, with why in the log; a plugin without one is named by its file. In Rust,
`gausswerk_plugin::manifest!("gausswerk.json")` puts the file (next to `Cargo.toml`) in
the section, as the example does. In another language, add the section with your linker
(or `wasm-tools`).

## Rules

- License: MIT. New dependencies must be permissive, which `cargo deny check licenses`
  enforces. Never copy code from the Inria 3DGS repositories or their forks (their
  license is non-commercial); code from permissive projects keeps its notice. After
  adding a dependency, regenerate `THIRD_PARTY_LICENSES.txt` (see the README).
- egui is 0.36, whose API differs from most examples online; see the notes in
  `AGENTS.md`.
- The web build is part of the app: `cargo check --target wasm32-unknown-unknown -p
  gausswerk --features my-plugin`. There are no folders, memory is capped at 4 GB, and
  `std::thread` doesn't work: jobs, file reading and saving run on Web Workers in the
  threaded web build, and on the UI thread in the single-threaded one. For parallel loops
  use rayon (`par_iter`, `rayon::join`): in a job they run on the background pool, on the
  UI thread on a pool of its own, on workers too in the threaded web build. The browser
  traps the UI thread if it has to wait for a lock, so a loop the UI thread runs must not
  lock a `std::sync::Mutex` (nor wait on a `OnceLock` or a channel): its pieces run on
  workers at the same time. Collect results with `map`/`reduce` instead.
- Edits go through commands. Heavy per-splat work goes on the GPU (a filter) or in a
  job, never in a panel's `ui`.

## Not a seam yet

Some things still need changes to the app or the renderer:

- render passes of a plugin's own: plugins run per-splat rules, values and colors on the
  GPU, draw lines, markers and meshes in the scene and have the splats drawn from cameras
  of their own, but can't run shaders of their own on meshes or the image, nor compute
  passes with buffers of their own (see `docs/design/plugin-gpu.md` for what's planned);
- sandboxed plugins (above) only add menu items, panels, splat and mesh formats, jobs,
  tools and splat edits so far (no project formats; splat formats can't fetch other
  files; tools can't have Escape), and on the web their calls aren't stopped at their
  time limit.

If your plugin needs one of these, open an issue. New seams are added when a feature
needs them.
