# Writing a plugin

Every feature in Gausswerk is added through the plugin API (`crates/gw-plugin-api`). The
built-in tools, panels, menu items and formats are plugins too, a crate each in
`crates/plugins/`, and they have the same limits as yours: each depends on
`gw-plugin-api` and its helper crate `gw-plugin-kit` only (plus `gw-io` or a crate in
`crates/ops/` if it needs one), never on another plugin or the app. A test checks this
(`builtin_plugins_keep_to_the_plugin_api`). So if a built-in needs something, so will
you, and it goes into the API for everyone.

- **`gw-plugin-api`** is the contract: what a plugin can't do without the app (the
  traits, the registry, the contexts a plugin is handed, the requests it can make). It
  grows only when a plugin needs a new seam.
- **`gw-plugin-kit`** holds helpers written on the API's public items alone: widgets,
  surface pickers, gizmo and overlay helpers. Code two plugins share goes here. A helper
  that seems to need more than the API offers is a sign of a missing seam: add the seam
  to the API first, then the helper.

**For a plugin others will install, write a sandboxed one** ([Compiled in or
sandboxed](#compiled-in-or-sandboxed)); most of this guide is about compiled-in ones,
whose ideas (tools, panels, edits, answers that come later) the two share.

| To | Read |
|---|---|
| Choose a kind of plugin | [Compiled in or sandboxed](#compiled-in-or-sandboxed) |
| Write a sandboxed one | [Sandboxed plugins](#sandboxed-plugins), with its [rights](#rights), [manifest](#manifest), [versions](#versions) and [other languages](#other-languages) |
| Write a compiled-in one | [The shape of a plugin](#the-shape-of-a-plugin), [What you can register](#what-you-can-register), then [Editing the document](#editing-the-document) |
| Work over millions of splats | [Running a rule on the GPU](#running-a-rule-on-the-gpu), [Jobs](#jobs) |
| Test it | [Testing](#testing) |

This guide gives the overview. Each trait method and request is described in its doc
comment (`cargo doc -p gw-plugin-api --open`). Start from `crates/gw-plugin-example`, a
small plugin with a tool, panels, a menu item and formats of each kind, plus GPU filters,
a background job, settings and plugin data; for what it doesn't show, this guide names a built-in plugin to read.

## Compiled in or sandboxed

There are two kinds, and both can add tools, panels, menu items, formats, jobs and edits:

| | Sandboxed | Compiled in |
|---|---|---|
| Who can use it | Anyone with Gausswerk, desktop or web: they install its `.wasm` in Help → Plugins | People who build the app with it, or download a build someone made with it |
| Written in | Rust, Go, or another language with WebAssembly component tools | Rust |
| Across releases | One build keeps working while the contract's minor version does | Built again for each release |
| What it can touch | What the app lends it, and the user allows | All the app's process can |
| UI | Widgets it lists and the app draws | The same widgets ([panels written as data](#panels-written-as-data)), and egui |
| Speed | One thread, on data copied in; the GPU through the app's rules | Every core, on the document itself |

- **Sandboxed** is the way to extend Gausswerk for others: nobody has to build or download
  another app to use your plugin. See [Sandboxed plugins](#sandboxed-plugins).
- **Compiled in** is for what becomes a part of the app (the built-in plugins), for an app of
  your own, and for what the sandbox can't do yet.

The sandbox's contract isn't kept to some kinds of plugin: what a compiled-in plugin can do
and a sandboxed one can't is a gap to close, unless the sandbox itself is the reason
(threads, files the user didn't pick). `docs/design/sandboxed-plugin-gaps.md` lists the gaps and which come
first. If one stops your plugin, open an issue.

## The shape of a plugin

A compiled-in plugin is a crate:

```toml
# crates/plugins/my-plugin/Cargo.toml
[package]
name = "gw-plugin-my-plugin"
version.workspace = true
edition.workspace = true
license.workspace = true

[dependencies]
gw-plugin-api.workspace = true
gw-plugin-kit.workspace = true  # if you use its helpers
```

The API re-exports what a plugin needs at the app's versions: `gw_core` (the document,
commands, undo), `glam`, `egui`, `serde`, `serde_json` and `transform_gizmo_egui`. Use
them through it (`use gw_plugin_api::glam::Vec3;`) rather than depending on them
yourself.

Keep your algorithm in a module that doesn't use egui, so it can be tested without the
UI (Fill Holes: `fill.rs` beside the panel in `lib.rs`). If something besides the plugin
runs it too, such as `gwcli`, it becomes a crate in `crates/ops/` on `gw-core` alone
(decimating is `gw-op-decimate`).

The crate has one `Plugin`, which registers everything else:

```rust
use gw_plugin_api::{Plugin, Registry};

pub struct MyPlugin;

impl Plugin for MyPlugin {
    fn id(&self) -> &str {
        "someone.my-plugin"
    }

    fn name(&self) -> &str {
        "My plugin"
    }

    fn register(&self, registry: &mut Registry) {
        registry.register_tool(MyTool::default());
        registry.register_panel(MyPanel::default());
        registry.register_menu_item(MyCommand);
    }
}
```

`id` is what the plugin is known by, as `author.plugin` (lowercase letters, digits, `-` and
`_`, in parts joined by dots). Each tool, panel and menu item has an id too, its own within
the plugin, and both together name it: `someone.my-plugin/my-lasso`. Settings, a plugin's
data in projects and other plugins go by these ids, so never change one, even when you
rename what it names. `Registry::tool_id`, `Registry::panel_id` and
`Registry::menu_item_id` give the full id of the item at an index, and
`Registry::tool_with_id` and `Registry::panel_with_id` find one by it, for a test that
looks for yours.

Each kind has its `register_*`: besides those three, `register_format` (splats),
`register_mesh_format`, `register_project_format` and `register_frame_hook`.

To load it in this repository (or see [In a repository of your own](#in-a-repository-of-your-own)):

1. Name the crate `gw-plugin-<name>` (here `gw-plugin-my-plugin`), and hand the app
   the plugin from its root:
   ```rust
   pub fn plugin() -> impl Plugin {
       MyPlugin
   }
   ```
2. `crates/gausswerk/Cargo.toml`: an optional dependency on it:
   ```toml
   [dependencies]
   gw-plugin-my-plugin = { path = "../plugins/my-plugin", optional = true }
   ```
   Its name is its feature: the app's build script registers each `gw-plugin-*` crate
   whose feature is on. Crates in `crates/plugins/` are workspace members already; a
   built-in one is also listed in the app's default `builtin-plugins`. In this repository
   `cargo xtask sync` writes both lines (as does `cargo test`, failing once to say so).

Then `cargo run --features gw-plugin-my-plugin`. Help → Plugins lists what each plugin added.

### In a repository of your own

The app is a library too, so a plugin needs no fork: a small program runs the app with it.
There the plugin's crate can have any name, or be a module of the program:

```toml
# Cargo.toml
[dependencies]
gausswerk = { git = "https://github.com/Mistale/gausswerk", tag = "vX.Y.Z" }
gw-plugin-api = { git = "https://github.com/Mistale/gausswerk", tag = "vX.Y.Z" }
gw-plugin-kit = { git = "https://github.com/Mistale/gausswerk", tag = "vX.Y.Z" }  # if you use its helpers

# Splats are slow to work through unoptimized.
[profile.dev.package."*"]
opt-level = 2
```

```rust
// src/main.rs
// No console window beside a release build on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() -> Result<(), Box<dyn std::error::Error>> {
    gausswerk::Gausswerk::default() // with the built-in plugins
        .plugin(my_plugin::plugin())
        .run()
}
```

`crates/gausswerk/examples/with_plugin.rs` is such a program (`cargo run -p gausswerk
--example with_plugin`). Name the same tag for each crate: the plugin's API has to be the
app's. The built-in plugins are the app's Cargo features: `default-features = false` leaves
them out, and `features` adds back the ones you name. The program shares its settings and
sandboxed plugins with an installed Gausswerk. Its executable has no icon of its own on
Windows until your build script gives it one, as `crates/gausswerk/build.rs` does.

Cargo takes some settings from your repository only, so copy `.cargo/config.toml` (the web's
random numbers and threads, and Windows programs that need no Visual C++ runtime installed).
For the web, copy `index.html`, `assets/icon.ico` and the `web` folder from `crates/gausswerk`
too, with `Trunk.toml` and the `xtask` folder, and run `cargo xtask web serve`: `xtask` is a
workspace of its own, and `.cargo/config.toml` has the command.

### Across releases

The Rust API makes no promise between versions yet: while at 0.x, a minor release may
change it, and CHANGELOG.md says how. (Sandboxed plugins have a contract that holds
across releases: see [Versions](#versions).) Written this way, a plugin keeps building
when the API only grows:

- **Structs you build** start from the constructor, preset or `Default` their docs name,
  with `..` for the rest: `SelectionStep { mode, finish, ..SelectionStep::new(shape) }`.
- **Enums the app hands you** that may grow are `#[non_exhaustive]` (`JobOutcome`,
  `Orientation`, `ViewImage`): match with a `_` arm, or use their methods.
- **Enums you hand the app** (`ToolAction`, `Menu`, `Role`, `PanelKind`, ...) may gain kinds
  too, but aren't marked, so the app's own matches stay exhaustive: don't match on them
  without a `_` arm.
- **Structs the app hands you** (the contexts, the settings) may gain fields: read them
  by name, and destructure them only with `..`.
- **The crates the API re-exports are part of it.** `gw_core` is re-exported whole, and
  changes more often than the API; CHANGELOG.md lists what breaks in it too. `egui`, `glam`,
  `egui_phosphor`, `transform_gizmo_egui`, `serde` and `serde_json` come at the app's
  versions: a release that moves to a breaking one (egui 0.36 to 0.37) says so as a breaking
  change, and your code follows egui's own changelog.

## What you can register

| Trait | What it is | Example |
|---|---|---|
| `Tool` | A viewport tool on the tools rail: it owns the left mouse button while active | `probe_tool.rs` |
| `Panel` | A page, a section of the active object, or a command: its `kind` | `thin_out_panel.rs`, `notes_panel.rs`, `height_panel.rs` |
| `MenuItem` | A one-shot command in a menu, with an optional shortcut | `halve_menu_item.rs` |
| `Command` | An operation on the document with parameters, which menus, `gwcli` and recipes run | `crates/plugins/decimate` |
| `SplatFormat`, `MeshFormat` | A file format to open, import and save | `xyz_format.rs`, `off_format.rs` |
| `ProjectFormat` | A whole scene: layers, camera, view, lighting, environment map | `xyz_scene_format.rs` |
| `FrameHook` | Work done every frame, outside tools, panels and menu items | `gw-plugin-wasm`'s `answer.rs` |

What a tool, panel or menu item is, as the app shows it (its name, icon, role or kind,
key, description, keywords), is one struct its `about()` returns: `ToolAbout`,
`PanelAbout` or `MenuAbout`. Build it from its `new` (its id, then its name) with `..`, so only what differs
from the defaults is written, and a field added later keeps its default:

```rust
impl Tool for MyTool {
    // `'_`: the struct borrows its strings from the tool, so they can be
    // constants or the tool's own fields.
    fn about(&self) -> ToolAbout<'_> {
        ToolAbout {
            icon: icons::LASSO,
            role: Role::Select,
            description: "Selects the splats inside a loop drawn around them.",
            keywords: &["freehand"],
            ..ToolAbout::new("my-lasso", "My Lasso")
        }
    }
    // ...
}
```

Its `order` says where it goes among the others in its place: a tool among its role's
tools on the rail, a panel among its group's sections, its role's commands or the pages,
a menu item in its menu. Lower comes first, the same order goes by name, and the default
(`i32::MAX`) comes after those that give one; the order plugins are registered in places
nothing. The built-in ones number theirs 0, 10, 20… (a menu's groups a hundred apart, as
`MenuAbout::order` lists them), so yours can go between them.

Other methods with a default are optional. Tools, panels and menu items are also found by
the command palette (Ctrl+K), which searches their names and descriptions: give them
`keywords` too, the words a user who doesn't know the name would type ("trim" for Crop).
Where a tooltip's one sentence is too little, `help` says more, optionally: what the feature
is for and how to get the most out of it, in a few plain sentences that stand on their own.
[features.md](features.md) is made from the built-in plugins' `help`, or their `description`
where there's none, by `cargo xtask sync`; a built-in tool, panel or menu item has to have a
description (a test checks).
Names and titles have no full stop; what a tool, command or menu item does (its
`description`), why it's greyed out, and every tooltip are sentences that end with one
(a lint checks the built-in plugins, `lints/src/description_without_full_stop.rs`).

### Tools

`Tool::update` is called every frame while the tool is active, with a `ToolContext`: the
egui `ui()`, the viewport's `response()`, a 2D `painter()` and a 3D `scene()` painter, the
camera matrices (`view()`), and the `EditorContext` (below), which it dereferences to; `to_viewport_px` and
`points_to_px` turn screen positions and lengths into the viewport pixels a
`SelectionShape` is in. Its `icon` (one of `icons`) and `role` place its button on the
tools rail at the viewport's top left (the commands rail for a command with handles): a
`Role` (`Select`, `Transform`, `CleanUp`, `Color`, `Measure`, `Create`, `Output`, or
`More` for what fits none of them) is a group of buttons there. Its `instructions` (how to use it with the mouse) and its
`keys` show in the instructions at the viewport's lower right, under its name, a row a
gesture or key: write their parts as `gesture: what it does`, joined by ` · `
(`"Drag: select in a box · Click: select the splat seen there"`), the gesture short
("Drag", "Ctrl+click", "Drag a point") and the rest starting with a verb; a part
without `: ` says what state the tool is in ("Next, point 2 on the reference"). Its
`options_ui` in the options bar beside the tools rail, with an `EditorContext` like a
panel's, so a button there can make its edit.
A tool whose work ends in one action (place points, then align; bend a lattice, then
apply it) is a **command with handles**: its `action()` returns that action's
`CommandAction`, as a command panel's does, and while it's active the app shows the command
panel at the viewport's lower left with its name, its `options_ui` (top to bottom there,
in place of the options bar) and `Cancel  Esc` beside the action's button with `Enter`.
The button or Enter calls `run_action()`, which makes the edit (and says what it did
with a `Notice::Done`: the panel closes); Cancel or Escape calls `cancel`. Either way the
tool used before comes back. Leaving it another way keeps the work (`take_pending`). An
action that can fail, or that's worked out elsewhere, says so with `run_state()`, as a
panel's does: the tool stays active while it's `Working`, and once it `Failed` its panel
shows why.
`crates/plugins/align`, `crates/plugins/level` and `crates/plugins/lattice` are such tools.
Its `ToolAbout`'s `shared_options` picks which of the options all tools share apply to it
(`SharedOptions::SELECTION`, `::TRANSFORM`; a tool with the depth limit but no selection mode,
as a brush that changes what it touches, starts at the surface seen), and `shows_selection` can turn off the
selection's highlight while it's active, for a tool that shows colors (Paint).
`deactivate` is called when another tool is chosen: drop any half-finished interaction
there.

Some conventions every tool keeps:

- **The camera keeps the other buttons**: middle drag orbits, right drag flies, and
  Alt + left stands in for the middle button, so a tool starts nothing on Alt + left. The
  kit's `SurfacePicker` and `gizmo::interact` already leave them alone.
- **The bars float over the viewport**, inside `response().rect`: draw what follows the
  pointer (a brush's ring) only while `response().contains_pointer()`, which is false over
  them, or while a stroke that started in the view goes on.
- **Escape peels off one layer per press**: while the button is held it cancels the drag
  (`cancel_drag`), otherwise it drops a pending edit (`cancel`). It leaves only a
  command with handles, as its Cancel.
- **Keys** are read in `update`, after the app's own shortcuts. A key that must win over
  the app's is taken earlier, in `claim_keys`. List every key the tool reads in `keys`,
  with what it does (`ToolKey::new(Key::Backspace, "remove the point")`, `ToolKey::undo("last point")`
  for what Ctrl+Z does in it), rather than in the `instructions`: the app names them in the
  instructions and the Controls window. Mark the ones `claim_keys` takes `claimed()`:
  the app gives a key it takes that isn't back to its own shortcuts, and the Controls
  window says which of the app's commands a claimed one stands in for.
- **Shortcut letters** are shared by every tool and menu item: check the Controls window
  (F1) for free ones, or go without. Tools may share one on purpose (Box, Brush and Lasso
  Select share Q, and it cycles between them).

Read these for more:

- **Strokes handed to the tool**: a selection step with `purpose: StrokeUse::Tool` keeps
  its hits (in the active layer, as a selection's) for `Tool::receive` instead of selecting
  them, as a `StrokeResult::Hits`, for which it returns the edit to make, if any
  (`Named::new(name, edit, doc)`):
  `crates/plugins/paint`, `crates/plugins/similar`. A panel asks for a filter's hits
  instead (`Request::Hits`, below).
- **Previewing a stroke**: its `PaintPreview` draws the hit splats painted meanwhile, by
  the brush falloff with a `hardness`; a later step's preview replaces the stroke's. With
  `live: true` on its steps, the tool gets the hits so far every few frames while the
  stroke goes on, as `StrokeResult::LiveHits`, for what it previews (its edit still comes
  with `Hits`): Paint's Blend hands over its radius once its first hits are read back.
- **Blend and Stamp previews**: a `PaintPreview` with `blend` draws each hit splat moving
  toward the average of the hit splats around it in 3D, over that radius (Paint's Blend,
  whose edit works the same averages out), and `falloff_span` below 1 hits the splats
  around the brush too, at weight 0, for the averages. When the stroke ends,
  `StrokeResult::BlendCells` hands over the cells those averages came from (blurred sums
  per cell), before `Hits`, unless the renderer's table had no room
  for them all. With `stamp`, each hit splat takes on the colors of the splat seen that
  offset away on screen (Paint's Stamp): at each pixel, the nearest fairly opaque splat, if
  it's of the stroke's layer. `StrokeResult::StampCells` hands those over (whose
  `source_at` gives a splat's source), unless the renderer had no room for a cell per
  pixel.
- **Previewing a selection by a filter**: ask for an attribute or shader filter's step with
  `finish: false` at each frame, then with `finish: true`. It goes once a frame doesn't ask
  for it.
- **Re-running a selection with other settings**: `SelectionStep::amend` with a
  `StepKey` replaces the last selection instead of adding an undo step (the
  attribute panel, Select Similar), and `ctx.replace_edit(key, named)` does it for any
  other edit.
- **Pending edits with steps of their own**: a tool can undo its own steps before
  applying (`undo`/`redo`) and hand an unfinished edit over when the user switches tools
  (`take_pending`, an edit made against the document it's given): `crates/plugins/lattice`,
  `crates/plugins/align`.
- **Drawing while another tool is active**: `viewport_overlay` (the example Probe's pins).

### Panels

A panel draws itself in `Panel::ui(ui, ctx)`, in the column beside the viewport (the
outliner on top and the context area below it), or, for a command, in its panel at the
viewport's lower left. Its `kind` (in its `PanelAbout`), a `PanelKind`, says which it is, by what it's for
(a page by default). Its `icon` shows before its title in the View menu and the palette,
and is a command's button on the commands rail.

- `PanelKind::Page`, for what's looked at or changed now and then on its own: opened from
  the View menu or the palette, it takes the context area until it's closed.
- `PanelKind::Section(section)`, for what belongs to the active object
  (Placement, Look, Light, the example's Notes), shown in the context area while no page
  is open. The active object (`ctx.active_object()`, an `ActiveObject`) is what's picked
  in the outliner or the viewport: a layer, which is also the active layer, a node of a
  mesh layer, a crop volume of a splat layer, a kept measurement, saved view or camera path
  (of the scene, not of a layer), or the scene as a whole (the tree's first row, whose sections are the lighting);
  `ctx.set_active_object` picks one, and `ctx.show_panel` on a section picks one it
  applies to if the active one isn't. A section is a row that opens below it, one at a
  time, so a closed row should say what a glance needs, which `Panel::row` returns as a
  `SectionRow`: its `summary` puts a fact at its right end, a word or a number ("8
  cameras", "None"), never a description of the settings; `edited` puts a dot on it while
  the section isn't at its defaults, which resets the section when clicked if it's
  `resettable` (`Panel::reset` makes the edit, one undo step named "Reset" and the title);
  `Panel::row_ui` adds on/off settings as icon toggles (a form's checkboxes with
  `.look(CheckboxLook::Toggle(icon))`, marked while they aren't at their default as the dot
  marks the section), changed without opening it (a choice
  between modes goes inside, in words). The `Section` gives its group (Placement,
  Appearance or Information, drawn in that order; its place in the group is the panel's
  `order`) and the objects it applies to: an `AppliesTo`, the kinds
  of object joined with `|` (`AppliesTo::LAYERS | AppliesTo::MESH_NODES`; in a `const`,
  `AppliesTo::LAYERS.union(..)`): it isn't shown for others. Build it with `..` from
  `Section::new(group)` (every layer) or `Section::default()` (an Information section
  for every layer). A section's values are lines that fit any width of the column, which a
  panel [written as data](#panels-written-as-data) gets by itself: a label, the widget, and ↺
  while the value isn't at its default, which sets it back. Rarely used settings go under
  `form.collapsing("Advanced", false, ..)`. A line drawn with egui is laid out the same by
  `widgets::value_line` (`checkbox_line` for a checkbox, `labeled_line` for what has no
  default, `xyz_line` under `xyz_header` for X, Y and Z), and `widgets::choice` draws the
  options to pick one of as one control. A command's
  settings are laid out the same way, against the command's defaults (its `Default`); a
  value the panel holds to the scene (a count to the splats there are) has its default held
  the same way, or ↺ could never go. `Panel::handles` gives the object handles in the viewport, what's
  changed by pointing at it (the Crop plugin's Volume section: a crop volume's face dots
  and gizmo): called every frame the object is active, whatever tool is active, after the
  tool, it draws them, drags them through its `ToolContext`, and returns whether the
  pointer is on one or dragging one, which keeps the press from the tool. The tool runs
  first, so `ctx.layer_preview` there gives the layer as the tool previews it this frame,
  for handles that follow a drag (a crop volume's dots while Move drags it).
- `PanelKind::Command(role)`, for an operation that's set up, run and closed (Decimate,
  Fill Holes, the example's Thin Out): opened in the command panel at the viewport's lower
  left from its button on the commands rail beside it (in its `Role`'s group, as for
  tools) or the palette. One is open at a time. Its main action is `action()`, a
  `CommandAction` (label, tooltip, why it can't run now, and the result line: what running
  it would make, "≈ 2 026 splats") the app draws as the button at the bottom, beside
  `Close  Esc`, and `run_action()` does it. While its job runs the button and the
  settings are disabled; the job's progress is in the panel's header, and Close becomes
  Cancel, which cancels it. After a run the panel folds to its header, which reads what the
  run said it made (the job's message, a `ctx.say` or a `Notice::Done`), in place of a
  toast. Once a setting changes the app offers Update, which undoes the result and calls
  `run_action()` again, while the result is still the last undo step: it compares
  `save_settings()` with its value at the run, so a command that keeps none has Update
  all along. So the panel draws only its settings: no buttons to run or close it, no
  progress, nothing about what a run made. A run whose job fails shows why in the panel,
  whose button then reads Try again. A command that works its result out elsewhere, without
  a job, says so with `run_state()` (`RunState::Working`, then `Made` or `Failed` with why),
  as a sandboxed plugin's does: the app waits for the result meanwhile. A command that works
  on the selection gives `selection_bar(ctx)` a `BarButton` while the selection is one it
  takes (Decimate's, for selected splats): the selection bar suggests it after the menu
  items' buttons, and a click opens it. A live command, whose result follows its settings as they change
  (Select by Attributes), has no `action()`.
- `PanelKind::Outliner` is the tree of the scene's objects at the column's top: the
  built-in Layers panel.

`viewport_overlay` draws over the viewport every frame, open or not, in the viewport's
`rect()`, seen through `view()` (and `camera()`, for the scene's up); check
`OverlayContext::is_open()` for what only goes with the open panel (the Height Filter's
plane). What it draws of the panel's objects of the scene is picked by a click with
`Panel::pick`: given the pointer's place, it returns the object under it (an `ActiveObject`)
and how far away it is in points; the nearest within `PICK_REACH` of every panel's shows a
pointing hand, and a click there makes it the active object instead of going to the tool
(the Output plugin's saved views and camera paths).

A section with `bar: true` in its `Section` has a bar in the viewport while its object is
active: `Panel::object_bar` draws it, on one line, at the bottom center, where the selection
bar is while there's a selection (picking an object clears it). A camera path's timeline is
one. Only the first such section of the object shows its bar.

### Panels written as data

`gw_plugin_kit::form` writes a panel as a list of widgets, which the kit lays out and draws as
the built-in panels are, rather than with egui. Its calls read like egui's, and a sandboxed
plugin's panel is drawn by the same code. Write panels, a section's row controls and tools' options
with it, and use egui only for what it can't express. The built-in plugins do, which a lint checks
(`lints/src/plugin_draws_own_controls.rs`):

```rust
fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
    form::show(ui, |form| {
        form.slider("Keep", (&mut self.keep, 50.0), 0.0..=100.0)
            .unit(" %")
            .hint("How many of the splats stay.");
        form.xyz("Center", &mut self.center).headed();
        form.xyz("Size", (&mut self.size, Vec3::ONE)).unit(" m");
        if form.button("Center on the view").clicked() {
            self.center = ctx.camera().target;
        }
    });
}
```

- **A value** is given as `&mut value`, or as `(&mut value, default)` for one with a ↺ while it
  isn't at its default. It has what the user made it when the call returns, and the `Entry` the
  call returns says what was done (`changed`, `dragging`, `clicked`, ...) and sets the widget up
  (`unit`, `decimals`, `limits`, `hint`, `enabled`, ...).
- **A widget is known by its label.** Two with one label, as in the lines of a list, go in
  a `form.scope(name, ..)` each, by the line's place, say; without one, the panel shows the mistake.
- **In a frame in which the user did something the closure runs twice**, the second time with what
  they did, so a click is answered at once. So what it does whether or not it's answered (asking for
  histograms, counting) has to be fine to do twice, or belongs outside `form::show`.
- **A value of the document's** goes in a `form.draft`, which gives its widgets a copy and says what
  they made of it: `Draft::Held` in every frame the user is still at one, to be shown with
  `ctx.preview`, then `Draft::Made` once, to be the edit, one undo step. The panel keeps nothing
  meanwhile (`crates/plugins/layers/src/layer_properties.rs`).
- **Lists and trees**: `form.item` is a line that can be picked, dragged onto others (`drag`,
  `takes_beside`, `takes_onto`, `dropped`) and have a `menu`; `form.branch` a line with others under
  it. What's folded, and a menu that's closed, isn't asked for, so a large tree costs what shows
  of it. `Fold::Unfold` and `reveal` bring a line into view once, as they come on.
- **On a section's row** (`row_ui`), `form::show` lays its widgets out along the row:
  a `checkbox` with `.look(CheckboxLook::Toggle(icon))` is a switch there. `form.link` leads to
  another object's settings.
- **A transform**: `form.xyz` with `.scales(together)` for its scale, which stays off zero and can
  change all three by one's ratio, `form.xyz_buttons` for something done along an axis, and
  `form.orientation` for which axes are meant (`crates/plugins/transform`).
- **Lines that belong together**: `form.labeled_row` puts several widgets after one label,
  `form.indented` has the options of the line above it, and `form.together(..).enabled(on)` greys
  its lines out with their labels. `form.warning` says what may go wrong as things are, and
  `form.light_color` picks a color kept in linear light. `.unless(why_not)` greys a widget out
  with the reason as its tooltip, if there's one.
- **A tool's options** (`options_ui`) are a form too, laid out along the options bar, or top to
  bottom in the command panel of a command with handles: `form.number_within` is a number over a
  range in less room than a slider, `form.more_options` a popup for what needn't be in view all the
  time, and `form.swatch` says what a color in the viewport stands for. An entry's `hovered` says
  whether the pointer is on it, to mark in the viewport what it's about (`crates/plugins/align`).
- `form.histogram` has a range picked on it, and `form.footer` stays at the bottom while what's
  above it scrolls.

What it has no widget for (a plot, a picture, a text of several lines) is drawn with egui, before or
after `form::show` in the same `Panel::ui`. Handles and what's drawn over the viewport are egui's
painter and input too: they answer the pointer within the frame.

### Menu items

A `MenuItem`'s `MenuAbout` has a `name`, a `menu` (`Menu::File`, `Edit` or `View`), a
`group` and optionally a `shortcut` and `description`. `enabled` greys it out, and its
`why_disabled` should then
say what it waits for ("Select some splats first."), or `why_not` where that depends on the
document. `run` runs it. Besides plain items:

- **Clipboard**: Ctrl+C/X/V reach egui as events, not keys, so an item answers one through
  `clipboard` (`crates/plugins/clipboard`).
- **On/off settings**: `checked` draws a checkbox (`Some` of whether it's on).
- **Submenus**: `submenu`, such as View → Standard Views.
- **More keys**: `alt_shortcuts`, for other platforms' habits (Backspace for Delete).
- **A name that changes**: `about` borrows its `name` and `description` through `&self`; `refresh(&mut self)`,
  called at the start of every frame, is where an item takes a new one from somewhere
  `&self` can't read (a channel, say).
- **Selection bar**: `selection_bar` gives it a button (an icon, maybe a label) in the bar
  at the bottom of the viewport while anything is selected, and the viewport's right-click
  menu lists it (Hide and Delete are, from `crates/plugins/edit-menu`).
- **On the tools rail**: `role` puts it in that role's group, after the tools, with its `icon`,
  for a step of the role's task done in one click (Crop, in Clean up, adds a crop volume and
  makes it the active object, whose section and handles do the rest).

The built-in View menu's are menu items too (`plugins/view-menu`, a sandboxed plugin); the Edit
menu's are commands (`crates/plugins/edit-menu`), below.

### Commands

A `Command` is something done to a document that needs no window, such as Decimate or Hide
Selected: data and a function, which draws nothing. `registry.register_command(command)` adds it,
the app makes a menu item or a panel of it, and `gwcli` and recipe files run it by its id. Prefer
one to a `MenuItem` or a command `Panel` where nothing has to be drawn that its parameters
don't say. It implements:

- `about`, a `CommandAbout`: its `id`, `name` and place (`CommandPlace::Menu` with the menu and
  the group in it, `Panel` with its role, or `Own` when its plugin has a panel of its own for
  it), and what a `MenuAbout` has. Icons and keys are given by name (`"arrows-in"`,
  `"shift+h"`): those of `gw_plugin_api::names`.
- `params` and `defaults`: each `Param` has an id, a name, a hint and a `ParamKind` (`Switch`,
  `Number`, `Count`, `Choice`, `Color`, `Point`, `List`), may be `advanced`, and may have an effect
  only `when` another has some value. The defaults are usually a settings struct's, through
  `to_values(&Settings::default())`; `command_problems(&command)`, in a test, finds where the two
  disagree.
- `check`: a `Check` with why it can't run now, if it can't, and in a line what it would make.
- `run`: makes a `Run`, an edit or a job, from a `CommandInput` (the document, its active
  layer and its counts) and the values, which are all there and checked:
  `from_values::<Settings>(values)` reads them back.
- `without_gpu`, for one that trains splats (`JobOutput::refine`): what to give it to do without,
  as `gwcli` has no GPU.

One whose panel is its own (`CommandPlace::Own`) can put the panel, with `gw-plugin-api`, behind a
Cargo feature that's on by default, so `gwcli` takes the crate without: see
`crates/plugins/attributes`, whose panel keeps the command's settings struct as its state.

It gets no editor context: what only a window knows, such as the point the view orbits, is a
parameter.

A `Recipe` is a file of commands to run one after another:
`{"recipe": 1, "steps": [{"command": "gausswerk.decimate/decimate", "with": {"percent": 25}}]}`.
All of it is checked before the first step runs, so a misspelled parameter or a value out of
its range changes nothing. The app runs one from File → Run Recipe, each command an undo step, and
`gwcli run --recipe` runs the same file. A command that can't run on the scene (`check`'s
`why_not`) is left out, and the user told. A plugin's test can run a step without either:
`ReadyStep::run_on` a document, for a `StepDone`.

### Frame hooks

A `FrameHook` gets an editor context every frame (`frame`), after the tools, panels and
menu items and before the frame's edits: for finishing what one of them started, since a
menu item has a context only while `run` runs. What it asks (`ctx.ask`, below) comes to
its `answered`, so it can hear the end of a job a menu item started. `after_frame`
comes after the edits, the place to hand `doc.snapshot()` to another thread. Most compiled-in plugins need neither:
background work with a follow-up is a job (below).

### Events

A frame hook has `on_events(&mut self, events)`, called at the start of a frame with
what happened since the last call. An `AppEvent` is `Opened { name }` (a scene became the document, in place of the one
before), `Closed`, `Edited { name }`, `Undone { name }`, `Redone { name }`, `Replaced { name }`
(taken back for another edit in its place, as a dragged slider's is; all by the
edit's name, as the History panel shows it), `Saved { path }` (as a project) or
`ToolChanged { tool }`; more kinds may come, so a `match` needs a `_` arm.
`replaces_document()` and `changes_document()` group them. There's no context in
`on_events`: note what you need, and act on it in your next `frame`, or in the `ui`,
`update` or `run` of a tool, panel or menu item the plugin hands the same note when it
registers both (an `Rc<RefCell<..>>`).

An edit made in answer to `Edited` should join the step it answers: ask for it with
`ctx.edit_named(Named { joins: true, ..Named::new(name, edit, doc) })`, or set `joins` in a
`SelectionStep` or a `JobOutput`. It's then undone, redone and replaced with that step, is
dropped if that was undone meanwhile, and isn't told as an event, so two plugins can't
answer each other for good. Don't answer `Undone`, `Redone` and `Replaced` with edits: they'd
lose what there is to redo.

Dropping what you keep about a document once it's replaced is the usual use of events;
for a value worked out from the document, a kit `PerEdit` (below) is simpler.

### File formats

A `SplatFormat` has a `name`, `extensions` (it saves with the first), `read` and/or
`write` with `can_read`/`can_write` saying which (both `false` by default), and `sniff` if
files can be recognized by their content. Both get the file as a `SourceFile`: `open()` reads it
a part at a time (`Read`, `BufRead` and `Seek`), `bytes()` is all of it, and `starts_with(magic)`
is what most `sniff`s need. Read big files with `open()`: on the web, a file held whole takes from
the 4 GB its splats have. In tests, `SourceFile::from_bytes(name, bytes)` makes one. `read` also
gets a `resolve` to fetch the files it refers to, for a format of more than one file. A `MeshFormat` is the same for meshes (its
`read` returns a `MeshFile`: the meshes,
and any splats the file places among them, which the app adds as splat layers). What the
file has that its meshes can go without, such as a texture that isn't found, goes in the
`MeshFile`'s `left_out`, a short line each, rather than failing the read: the app warns with
them once the file is open. A project format's `Scene` has a `left_out` too. The app turns the scene Y-up before a
mesh format's `write`, as glTF and OBJ expect, unless its `writes_y_up` says no (the PLY
mesh export, to line up with splat files in other tools); a splat format's `writes_y_up`
asks for the same, off by default (glTF splats turn it on). A `ProjectFormat` reads and writes
whole scenes; one that writes is listed under File → Export scene as. Formats run on
worker threads, so they must be `Send + Sync` (a plain struct is).

The app calls `write_shared`, whose default calls `write`: keep it, unless the format writes on a
thread that may go on after its caller stops waiting, as sandboxed plugins' formats do.

A file is read by a project, mesh or splat format that recognizes its content, in that
order, then by extension (`FileFormats::reader_for`, which a plugin reading files itself can
use too, on the `registry.file_formats()` it's registered in). So a mesh format that shares an extension with splats
(PLY) needs `sniff`, and a project format's `sniff` must be sure.

`gwcli` writes the format a file's name ends in (`writer_for`). A splat format that shares its
extension with another says what its files' names end in with `suffix`, as compressed PLY does
(`compressed.ply`).

A plugin that adds only formats and commands can be a `HeadlessPlugin`: the same as a `Plugin`,
but `register` gets a `HeadlessRegistry` (`registry.formats.register_format(..)`,
`registry.register_command(..)`), and its crate depends on `gw-plugin-headless`, which has
no egui. The app registers it as any other. The built-in formats are one, which is how
`gwcli` has them too.

## Editing the document

Plugins never change the document directly. They read `ctx.document()` (a
`gw_core::Document`: `splats()` as a structure of arrays, each a `Column` to index or
go over in `runs()`, `states()` (per-splat flags), `layers()`, ...) and ask for changes, each of which goes in the undo history.

Each is an edit: a `gw_core::Edit`, plain data saying what to change, handed
over with `ctx.edit(name, edit)`. The app applies it to the document as it is then and
records it as one undo step called `name`:

```rust
use gw_plugin_api::gw_core::{Edit, SelectionMode, Splats, StateChange};

ctx.set_active_layer(1); // the selection lies in the active layer
ctx.edit("Select Layer", Edit::Select { splats: Splats::Layer(1), mode: SelectionMode::Set });
ctx.edit("Hide", Edit::SetStates { splats: Splats::Selected, change: StateChange::Hide });
ctx.edit("Cut", Edit::Batch(vec![/* parts, applied in order */]));
```

`Splats` names what an edit touches: `Indices`, a `Mask` (a bit per splat), or a set the
app works out when it applies it (`All`, `Selected`, `Unselected`, a `Layer`); `Faces`
does the same for mesh faces. An edit that changes nothing adds no undo step. One that
doesn't fit the document (a layer that isn't there) does nothing, and the app tells the
user. Test them with `gw_core::assert_edit_undoes(&mut doc, edit)`.

The kinds of edit, each documented on `Edit`:

- selection and states: `Select`, `SetStates` (hide, lock, delete, unhide, unlock), and
  `SelectFaces`, `SetFaceStates`, `SplitOffFaces` for mesh faces. The selection lies in
  the active layer only: `Select` and `SelectFaces` act there (`Set` also clears what's
  selected elsewhere), and making another layer active clears the selection first. In
  every edit, `Splats::All` and `Splats::Unselected` (and `Faces`' alike) are the active
  layer's, as commands work there; name a layer (`Splats::Layer`) for another one's;
- splats' values: `SetSplats`, with a list per kind of value set (`SplatValues`,
  built with `..Default::default()`), for the selectable ones; `RewriteSplats` sets
  hidden, locked and cropped ones too, for edits that make whole layers over;
  `MergeSplats` merges groups of splats into one each (as Decimate does);
- layers: `AddLayer` (splats or a mesh, with `LayerChange`s for its settings;
  `LayerChange::settings_of` copies another layer's), `DuplicateLayer`,
  `RemoveLayer`, `MoveLayer`, `MergeLayer`, and `ChangeLayer`, which sets one part
  (name, visibility, transform, color, crop, a node's transform, ...);
- the scene: `MoveScene` (level, rescale; it moves the measurements, views and paths too),
  `SetUnits`, `SetUpAxis`, `SetLighting`, `SetEnvironment`, the kept measurements (`gw_core::measure::Measurement`, in world space):
  `AddMeasurement`, `ChangeMeasurement`, `RemoveMeasurement`, and the saved views
  (`gw_core::saved_view::SavedView`, a camera's `ViewPose`): `AddView`, `ChangeView`,
  `RemoveView`, and the camera paths (`gw_core::camera_path::CameraPath`, a duration and keys of a
  time and a `ViewPose` each): `AddPath`, `ChangePath`, `RemovePath`; splat positions: `MoveSelection`,
  or `ctx.commit_transform`, which adds soft selection as the user set it;
- heavier work done as the edit is applied: `Paint`, `PaintFaces`, `Deform` (a
  lattice), `ApplyCrop`, `ReduceSh`;
- your plugin's data: `SetPluginData` (below);
- several as one undo step: `Batch`, each part applied to what the parts before it left.
  A layer a batch adds is named by the index it gets: the number of layers before it.

An edit names splats and layers by index, so make it from the document of the frame
you hand it over in. One made against a document that an undo has since cut short is
turned away rather than applied to the wrong splats. An edit worked out from an earlier
frame's document (an answer that took a while) goes with that document's revision:
`ctx.edit_named(Named::new(name, edit, &earlier))`, so the same check covers it.

An edit made again with other settings, as a slider moves, stays one undo step with
`ctx.replace_edit(key, named)`: the last one made with that `StepKey` is undone first, if
it's the last step there is: undone and redone, or with later steps undone, it still is.
Keep a key per operation and take a new one (`StepKey::new()`) for the next. The document
you read has the last one in it, but the edit is made without it: name only what was there
before it.

Deleting only sets a flag; deleted splats are dropped when the file is saved, which
keeps undo cheap.

`Edit` is closed: a plugin can't add a kind of its own. `gw-core`'s commands, which keep
what undo needs, are its own, made from an edit as it's applied, so the app knows what
every edit does, and each kind is one sandboxed plugins can make too. What has no kind
is made from those there are:

- splats' new values, worked out by your plugin from the frame's document: `SetSplats`;
- splats added to a layer: `AddLayer`, then `MergeLayer` into it, in one `Batch`;
- a kind of thing of your own in the scene (pins, notes, a rig): its data under your
  keys with `SetPluginData` (below), drawn by your plugin (`viewport_overlay`). Keep
  positions in a layer's data, in that layer's space: moving the layer, or the scene
  (`MoveScene` moves every layer), moves them too, while the scene's own data stays as
  it is. Duplicating a layer, or copying and pasting it, keeps its data; merging keeps
  the target layer's, and the merged one's goes with it;
- a mesh layer's geometry changed: a `Batch` that removes the layer and adds the new
  mesh in its place (`AddLayer` with `LayerChange::settings_of` the removed layer, then
  `MoveLayer`), at a new index.

All of it as one undo step: a `Batch`, which fails as a whole. What can't be made this
way is a new kind added to `gw-core`, which built-in plugins can use as well, with its
`editing` function in the WIT or the reason it waits (`app/conventions.rs` checks that
each kind has one).

Edits and selections only run while `ctx.can_edit()` is true (not while a job runs, a
selection is worked out on the GPU, a project is saved, or a command with handles shows
its preview: `Busy::preview`, which the command's own context leaves out). Grey out your
buttons with it, and use `why_no_edit()` (or `why_no_job()`) as their tooltip.

### What else the context offers

| Call | What it does |
|---|---|
| `ctx.select(step)` | A selection step (screen shapes, attribute filters, clicks) |
| `ctx.select_by_filter(filter, mode, label)` | Selects what a GPU filter keeps (below) |
| `ctx.ask(id, request)` | Asks the GPU for something it takes a few frames to answer (below) |
| `ctx.set_splat_colors(colors)` | Draws the splats with a WGSL color per splat |
| `ctx.run_job(name, work)` | Heavy CPU work in the background with progress and cancel |
| `ctx.run_view_job(name, request, each, work)` | The same, on images of the splats drawn from cameras of yours |
| `ctx.run_view_stream(name, request, work)` | The same, the images handed to the work one at a time as they're drawn |
| `ctx.run_view_job_on_ui(name, request, work)` | The same, the work on the UI thread, polled until it ends (`ViewsOnUi`) |
| `ctx.run_folder_job(name, title, work)` | Asks for a folder, then runs a job on it with its path, to write into it, say (desktop only; `Request::OpenFolder` below is for reading one, on the web too) |
| `ctx.preview(edit)` | Shows the scene as `edit` would leave it for one frame, without making it: a move of the target (`ctx.target().moved(delta)`), a bend of the selection (`Edit::Deform`), a layer's settings (`Edit::ChangeLayer`), the lighting (`Edit::SetLighting`), or a batch of them. Ask at each frame of a drag, then for the same edit with `ctx.edit` when it ends |
| `ctx.tint_faces(tint)` | Covers faces of meshes in a color for one frame, as the selected ones are in theirs: a `FaceTint`, kept in an `Arc` from frame to frame |
| `ctx.draw_mesh_as(layer, scene)` | Draws a mesh layer as another scene for one frame (Outer Shell's hidden faces in red, from both sides) |
| `ctx.commit_transform(delta, name)` | Moves the selection, or the active layer |
| `ctx.bake_mesh(request)`, `bake_mesh_then(request, then)`, `bake_mesh_with(request, finish)` | Bakes a mesh layer into splats on the GPU; `then` gets them first, in the background (Splats from Mesh merges them down), and a `BakeFinish` built `.refined(RefineRequest::new(cameras))` has the app train them against views of the layer from `cameras`, lit as baked, on the GPU |
| `ctx.bake_light(request)` | Bakes relit splat layers' look into their colors on the GPU (`BakeLightRequest::new(layers)`), then turns their relighting off, marks their light baked in and resets their color adjustment, in one undo step |
| `ctx.request_histograms(request)` | Counts the active layer's attribute histograms on the GPU |
| `ctx.notify(notice, message)` | A notice at the viewport's bottom (`Notice::Done`, `Info`, `Warning`, `Error`; the last two stay until closed), for what the user should see even when looking elsewhere. `Message::new("..").with_details("..")` puts what the headline leaves out (an error's code, a path) under a Details button; `say` says something in passing, in one notice the next replaces |
| `ctx.set_tool(Some(id))` | Picks the tool with that id, any plugin's (`"gausswerk.select/box-select"`; `None`: no tool), as the rail does; `ctx.active_tool()` is the active one's id |
| `ctx.open_dialog(mode)`, `show_panel`, `move_camera`, `copy_text`, `say`, `set_active_layer`, `set_active_object`, `set_local_axes` | What their names say |

### Answers that come later

What the GPU works out comes back a few frames later, and a job ends when it ends, so a
tool, a panel or a frame hook asks for it with `ctx.ask(id, request)` and gets it in its `answered(id, answer, ctx)`, with an
editor context to act on it (make an edit, ask again):

| `Request` | `Answer`, read with |
|---|---|
| `Pick { at }`: the surface point at a viewport pixel | `pick()`: the point, or `None` where there's no surface |
| `Color { at, radius, lit }`: the average color seen in a circle around a viewport pixel, of any layer, as lit on screen or the surfaces' own | `color()`: the color (sRGB, 0–1), or `None` where nothing is seen |
| `JobEnded(handle)`: the end of a job (below) | `job()`: how it ended |
| `Hits(filter)`: the splats a `ShaderFilter` keeps | `into_hits()`: a bit per splat (bit `i % 32` of word `i / 32`) |
| `Values(shader)`: a number per splat (below) | `into_values()`: the values, or the shader's error |
| `OpenFiles { description, extensions, several }`: files for the user to pick in the open dialog, to read; ask when the user does something, as a browser shows the dialog only just after a click or a key | `into_picked()`: a `PickedFiles`, or `None` if cancelled |
| `OpenFolder { title }`: a folder for the user to pick, with everything under it | `into_picked()`, as `OpenFiles` |
| `SaveFile { name, description, extension }`: where to save a file, asked with the save dialog (on the web, a download) | `into_file()`: a `FileTarget`, or `None` if cancelled; a job writes it once with `file.write(\|out\| ..)` |

What `Answer::Picked` holds, a `PickedFiles`, lists what was picked a folder at a time (`files("images")`,
`folders("images")`), to any depth, and opens a file by its path under it
(`open("images/left/0001.jpg")`: a `PickedFile`, read with `std::io::Read` and `Seek`). It never
says where that is on the disk, and works on the web too, where files are read in a job
(`run_job`): the page's own thread can't wait for them. A test makes one from a folder of its own
with `PickedFiles::of_folder(path)`.

`id` is a `RequestId::new()` kept until the answer comes: it tells apart what a plugin
asked for, and an answer to an id it no longer waits for is one to drop. A tool asks from
`update` or its options, a panel from `ui`, a frame hook from `frame`: the app answers
whoever asked (it calls `set_asker` on the context it hands them). Menu items get no
answers, so a menu item opens a panel that asks, or leaves the asking to a frame hook. A tool that is no longer active when its answer comes gets
none; a newer pick from the same tool in one frame replaces the older one. The kit's
`SurfacePicker` and `PlanePicker` ask for picks under the pointer and on clicks: forward
`answered` to theirs.

It also carries the editor's state, read through methods:

| Call | Gives |
|---|---|
| `ctx.selection()`, `ctx.transform()` | The options all selection or transform tools share (`selection_mut()`, `transform_mut()` to change them) |
| `ctx.lighting()`, `ctx.view_settings()` | The scene's lights (the document's: change them with `Edit::SetLighting`, and show a slider's value while it's dragged with `ctx.preview`) and how the viewport shows it (changed with `view_settings_mut()`). Both changes show next frame. `LightingSettings::sun_direction` and `point_sun` turn the sun's azimuth and elevation into a world direction and back, for the scene's up (`ctx.camera().up_frame`) |
| `ctx.selection_color()` | The color of what's selected or active in the viewport, the theme's or the user's own: draw a selection's shape and what it picks in it (`OverlayContext` has it too) |
| `ctx.environment()` | The environment map (`None`: the default sky): the document's, changed with `Edit::SetEnvironment` |
| `ctx.target()`, `ctx.camera()` | What transforms act on (pivot, axes, how much is selected, soft selection's radius if it applies) and where the camera looks: `camera().pose()` is the camera to save as a view, and `ctx.move_camera(CameraMove::Go(pose))` goes back to one; `move_camera` also frames the scene or the selection (`FrameScene`, `FrameSelection`), looks from a side (`Look`) and switches the projection (`ToggleProjection`) |
| `ctx.counts()`, `ctx.face_counts()` | Selected, hidden, locked and deleted splats; selected, hidden and locked faces |
| `ctx.histograms()`, `ctx.sh_usage()` | The last histograms counted (check their `tag`), the SH bands each layer uses |
| `ctx.tool_preview()` | The transform a tool previewed last frame, to show live |
| `ctx.pasted()` | The text pasted, while a clipboard menu item runs for a paste |

The read-only ones hand out what they return for the whole frame, so
`let doc = ctx.document();` leaves `ctx` free for `ctx.edit(..)` while `doc` is in
use. A `_mut` borrows all of `ctx` while what it returns is in use: read what else you
need first. Results that come later (picks, hits, values, a job's end) come to your
`answered` ([Answers that come later](#answers-that-come-later)); a job's progress is in the handle
`run_job` returns, and the app shows it: a command's in its panel's header, any other in the top
bar, with Cancel. `widgets::PanelJob`
follows the handle (`poll()` every frame) and keeps how it ended (the example's Thin Out).
What you work out from the document to show every frame (a count, an area) can wait in a
kit `PerEdit`, which works it out again only once the document changes (the example
Height Filter's plane).

### Jobs

A job's work runs on another thread and returns a `JobOutput`: the edit to make
(`JobOutput::edit(name, edit)`, made against the document as it was when the job
started, which can't change while it runs), a message, optionally a `warning` (a `Message`
saying what it left out, such as files that didn't read, shown in a notice of its own that
stays until closed), and optionally a `hand_back`
closure run on the UI thread once the edit is made, which hands the job's result to your
panel. What the worker can't ask for, such as GPU work, the panel does once it hears the
job ended: `ctx.ask(id, Request::JobEnded(handle))` answers `answered` with
`Answer::Job(outcome)`, after the hand-back:

```rust
let slot = self.threshold.clone(); // a kit `Slot<f32>`
let handle = ctx.run_job("Select Bright", move |progress| {
    let threshold = brightest_tenth(&colors, progress)?;
    let output = JobOutput {
        message: format!("Above {threshold}"),
        ..Default::default()
    };
    Ok(output.hand_back(move || slot.put(threshold)))
});
self.selecting = Some(RequestId::new());
ctx.ask(self.selecting.unwrap(), Request::JobEnded(handle));

// In `answered`, with the id kept:
if let Some(JobOutcome::Done(_)) = answer.job()
    && let Some(threshold) = self.threshold.take()
{
    ctx.select_by_filter(above(threshold), SelectionMode::Set, "Select Bright");
}
```

- A job that fails returns an error: text converts into one with `?` or `.into()`, and so
  does `Message::new("..").with_details("..")`, which keeps a path or an error's code
  out of the headline and under Details.
- Move a `ctx.document().snapshot()` into a job that reads the document: it copies nothing
  and stays as it was. Functions that only read can take `&Snapshot`.
- Hand results back to your panel through `hand_back`, into a kit `Slot` your panel
  keeps a clone of (`slot.put(value)` in `hand_back`, `slot.with(..)` or `take()` in
  `ui` or `answered`), or a channel. Never lock an `Arc<Mutex<..>>` from the job's work that your `ui` locks too: in
  the browser the job runs in a Web Worker, and a UI thread is trapped
  if it waits for a lock.

## Running a rule on the GPU

Work over millions of splats belongs on the GPU. A plugin can't add render passes, but
it can run per-splat WGSL: a rule to select with, a number per splat, or a color to draw
each splat with. A rule defines `fn keep(i: u32) -> bool`:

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

The source may use these helpers, for splat `i` (`crates/gw-render/src/filter.wgsl`):

| Helper | Gives |
|---|---|
| `splat_count()` | the number of splats |
| `param(k)` | parameter `k` (`params`, up to 16 `vec4<f32>`) |
| `splat_position(i)` / `splat_local_position(i)` | the center, in the world / in its layer |
| `splat_color(i)` | the base color, 0–1, with the layer's color adjustment; ask it of the splat the function is called for only, as on scenes of tens of millions of splats others may give black |
| `splat_opacity(i)` | the opacity as seen (after the sigmoid and the layer's opacity) |
| `splat_covariance(i)` | the shape in the world, a `mat3x3<f32>` |
| `splat_selected(i)` | whether it's selected |
| `splat_layer_index(i)` / `splat_transform(i)` | its layer: the index, or its space to the world's, a `mat4x4<f32>` |

The helpers are all a shader sees of the app. Names starting with `gw_` or `splat_` are the app's: a
shader with one that isn't a helper doesn't compile, nor does one that binds buffers. Any other name
is yours, but don't redefine WGSL's own functions (`mix`, `saturate`), which the app's part uses too.

Each distinct source is compiled once, so put what changes in `params`. A filter that
doesn't compile selects nothing, and a notice shows the error with its line number.

The same helpers serve the other two:

- **A number per splat**: `ShaderValues`, whose source defines `fn value(i: u32) -> f32`,
  asked for with `ctx.ask(id, Request::Values(shader))`. The values come back to the CPU a few frames later,
  indexed like the document's splats (NaN for splats a filter wouldn't be asked about),
  so ask when the user does something, not every frame.
- **A color per splat**: `ShaderColors`, whose source defines
  `fn color(i: u32) -> vec4<f32>` (`rgb` a color, `a` how much it replaces the splat's
  own), set with `ctx.set_splat_colors`. It changes only the drawing, so undo doesn't
  take it back. A panel's colors are a preview of what it would do: they go once it isn't
  open (`OverlayContext::is_open`), so set them again when it opens if they're still
  wanted (`height_panel.rs` does, while its box is ticked). A tool's, a menu item's or a
  frame hook's stay until set again. There's one set for all plugins, so compare
  `ctx.splat_colors()` with yours before setting `None`.

`height_panel.rs` uses all three: it selects above a height, measures the heights, and
colors the splats by height.

## Drawing the splats from a camera

`ctx.run_view_job` has the app draw the splats from cameras you give, in color or as
depth, or the whole scene as the viewport shows it, then runs a job on the images (the Scene's Environment section's "Capture from splats", Mesh
from Splats):

```rust
let cameras = vec![ViewCamera::look_to(eye, dir, up, fov_y, 512, 512)];
let request = ViewRequest {
    layers: Some(vec![layer]), // None: as the viewport shows them
    ..ViewRequest::new(cameras, ViewOutput::Color)
};
let handle = ctx.run_view_job(
    "Measure Coverage",
    request,
    // On the UI thread, as each view comes back: keep what you need, cheaply.
    |_index, image| image.into_color().expect("drawn in color"),
    // In the background once all are in, like run_job's work.
    move |views, progress| {
        let covered = views[0].pixels.iter().filter(|p| p[3] > 0.5).count();
        progress.set(1.0)?;
        Ok(JobOutput { message: format!("{covered} pixels covered"), ..Default::default() })
    },
);
```

The splats are drawn as captured: placed and cropped as in the viewport, without the
scene's lighting, exposure or tints. `ViewOutput::Shown { transparent }` draws the scene
instead, as the viewport shows it (lit, with its meshes and background, or without the
background if `transparent`) but without the grid, tints or handles, into a `ShownView`
of 8-bit sRGB pixels (`into_shown()`): Render Image (`crates/plugins/output`) saves one
from the viewport's camera.

For more views than fit in memory at once, such as a video's frames,
`ctx.run_view_stream(name, request, work)` hands `work` a `ViewStream` instead: an
iterator of `Result<(index, ViewImage), JobError>` in the cameras' order, which waits for
each view to be drawn. The work starts at once, and the app draws only a few views ahead of
it. Behind it is the stream's `ViewSink`:
`ViewSink::start` hands the app the work to start, and `ViewSink::ready` says whether the
work has taken what it was handed, so the app draws no more until it has. Render Video
(`crates/plugins/output/src/video.rs`) encodes its frames this way with `gw_io::video` on
the desktop:

```rust
ctx.run_view_stream("Render Video", request, move |frames, progress| {
    let count = frames.len() as f32;
    for frame in frames {
        let (i, image) = frame?;
        // ... use the image, then let it go
        progress.set((i + 1) as f32 / count)?;
    }
    Ok(JobOutput::default())
});
```

Some work can only be done on the UI thread, and ends in its own time: the browser's video
encoder answers through the page's events, which a job's work, running straight through,
never sees. `ctx.run_view_job_on_ui(name, request, work)` takes a `ViewsOnUi`: its `view`
gets each view in the cameras' order as it's drawn, `ready` holds drawing back while it's
behind, and `finish` is called once a frame after the last view until it returns the
job's output. Keep each call short: the interface waits for it. The app knows such a sink
by `ViewSink::on_ui` and polls it with `ViewSink::poll_finish`. Render Video uses it in
the browser, where `gw_io::video::ON_UI_THREAD` is true.

A sandboxed plugin asks for views with `requests.ask-views`, in color or as depth, and reads
them in `answered` or a job (see [Sandboxed plugins](#sandboxed-plugins), "Views of the splats").

For a capture's photos, `gw_io::capture::CaptureViews`
makes the cameras and adds the views' priors: see `crates/plugins/splats-to-mesh`.

### Training splats to look like others

A job's work can hand back `JobOutput::refine(SplatRefine::new(parts, then))` instead of
an edit: the app trains each `RefinePart`'s splats on the GPU against views of its
target splats, drawn as they are from the part's `RefineRequest::new(cameras)`, then runs
`then` in the background on what came of them (`Refined`: the splats left, which of
yours they are, and PSNR before and after) for the job's output. Decimate refines its
merged splats against views of the splats before merging, a layer at a time in the
layer's space (`crates/plugins/decimate/src/refine.rs`). The kit's `views` places
cameras all around what's trained and closer in, keeping out of a `Surface` of a mesh or
of splat centers.

## Drawing in the scene

`ctx.painter()` draws flat over the viewport. `ctx.scene()` (a `ScenePainter`) draws lines,
markers and meshes in the 3D scene, depth tested:

```rust
// Once, kept in the panel:
let square = GeometryMesh::new(corners, vec![0, 1, 2, 0, 2, 3]);

// Every frame, in `viewport_overlay` or a tool's `update`:
ctx.scene().mesh(&self.square, model, Color32::from_rgba_unmultiplied(255, 190, 40, 60));
ctx.scene().line_strip(&outline, true, Stroke::new(2.0, AMBER));
ctx.scene().marker(point, 4.0, Color32::WHITE);
```

Shapes last one frame, so draw them every frame. Opaque colors are hidden by what's in
front of them; see-through ones are drawn over the splats. Neither goes into picks, saved
images or the document. The example Height Filter's "Show the plane" draws both.

## Keeping state

**Settings between sessions**: tools and panels implement `save_settings`
and `load_settings`, which the app calls at quit and start. JSON through the re-exported
serde is easiest:

```rust
#[derive(Serialize, Deserialize)]
#[serde(crate = "gw_plugin_api::serde", default)] // serde comes through the API
pub struct ThinOutPanel { keep: f32, seed: u32 }
```

Saved settings may come from an older version of your plugin, so `default` fills in
missing fields, and check values before using them.

**Data in the document**: `Layer::plugin_data` and `Document::plugin_data` hold strings
by key, saved in projects and covered by undo. Start keys with your plugin's id
(`"someone.my-plugin/note"`) and change them with `Edit::SetPluginData` (`notes_panel.rs`). Don't keep
splat indices there: the app puts the splats of every file it opens in Morton order
(`Document::morton_order`, `permute_splats`), so they draw fast, and a project opened
again may number them differently. Indices hold for as long as the document is open.
`AddLayer` puts the splats it adds in that order too: select or change them through
their layer, not by where they were in the cloud you handed it.

## Helpers

In `gw-plugin-kit`:

- `SurfacePicker`: hover and click points on the surface (splats or meshes).
  `PlanePicker` also fits the plane around each click (Measure, Level).
- `gizmo::interact`: drive a `transform_gizmo_egui` gizmo. Don't use the gizmo crate's
  own `interact`, which steals the camera's mouse drags.
- `overlay::to_screen`, `overlay::label`: world points and labels over the viewport;
  `overlay::pointer_ray`: the line through the scene under a point of the viewport.
- `widgets`: compact fields for the options bar, `PanelJob`, `format_count` ("1 234 567"),
  `add_unless` (greys a control out with the reason as its tooltip: a disabled control
  should always say what it waits for), `axis_stripe` (an X/Y/Z field's axis color).
- `form`: a panel [written as data](#panels-written-as-data).
- `dropping::DropPlace`: where on a list's line a dragged one would land (above, onto or
  below it), and the mark that shows it.
- `active_splat_layer`, `active_mesh_layer`: the layer a command works on when nothing is
  selected, the active object's (`None` with the Scene, a measurement, view or path active: say to
  pick one, rather than working on every layer).
- `files::file_error`: the message for a file that didn't open, read or save: its name and
  why in the headline, its path and the system's error code in the details.
- `views`: where a refine's views look from: `cameras_around` a box, and
  `cameras_closer` in, outside a `Surface` (`of_mesh`, `of_points`), `close_distance`
  from them.

What of it isn't UI is the `gw-maths` crate's, which the kit re-exports (`plane::Plane`,
`widgets::format_count`, `format_length`, `euler_degrees`), all of which native plugins have
as `gw_core::maths` and sandboxed ones as `gausswerk_plugin::maths`.

## Testing

- Run a panel's, tool's or menu item's code on a `gw_session::Session`, the app's own
  editing session, which needs no window or GPU: `Session::run` lends it the context it gets
  in the app and makes the edits it asks for, a background job's too, so the test sees what
  changed and can undo it (`thin_out_panel.rs`). `gw-session` is a dev-dependency, from
  where `gw-plugin-api` comes:
  ```rust
  let mut session = Session::default();
  session.open("test.ply".into(), document);
  let left = session.run(|ctx| panel.run_action(ctx));
  assert_eq!(session.document().unwrap().selected_count(), 1);
  assert!(session.undo());
  ```
  `left` is what only the app can do (a GPU selection, a notice, the camera). For another
  camera, while something keeps edits from running, or for a tool's `update` (whose
  `ToolContext` is made from the context), take the two steps apart: `Session::context`,
  then `Session::perform`.
- Test what takes no context, like a format, on a `Document` or cloud built in the test
  (`xyz_format.rs`).
- End-to-end tests run the real app with `egui_kittest`, in
  `crates/gausswerk/src/app/tests/`, as `the_example_plugins_panels_and_menu_item_work`
  does. Put yours behind your feature, and run them with
  `cargo test -p gausswerk --features gw-plugin-my-plugin`. See `docs/notes/testing.md`.
- A sandboxed plugin's crate builds for the computer you're on too, where `cargo test` in
  its folder runs the tests of what doesn't call the app (`plugins/starter`'s `is_faint`):
  keep the plugin's logic in functions on plain values, and the calls to the app (which
  panic there) around them. What calls the app is tried in the app, run with
  `GAUSSWERK_PLUGIN_DIR` (see [Sandboxed plugins](#sandboxed-plugins)).
- `cargo clippy --workspace --all-targets --features gausswerk/gw-plugin-my-plugin` and
  `cargo xtask fmt` before you send it in.

## Sandboxed plugins

A plugin can also be a WebAssembly component that the app loads at start-up, once the
user allows what it can do (see [Rights](#rights)). It runs in a sandbox: it can't touch
files, the network or the app's memory, and it only reads what the app lends it. Each
call has a time limit and the plugin a memory limit; a plugin that runs over or crashes
is switched off, and the app carries on. What it writes to stderr (`eprintln!`, a panic's
message) goes to the app's log as warnings, a line each, tagged with its file name. The
default build has the sandbox (feature `wasm-plugins`), on the desktop and the web. On the web a call that runs over is stopped a second or
so after its limit, and `?safe` in the address starts without plugins. How the host is built, and why,
is in `gw-plugin-wasm`'s crate docs.

The contract is `crates/gw-plugin-wasm/wit/gausswerk.wit`, whose comments describe every
function and its limits. A plugin exports the interfaces it uses (`about`, the only one
required, `menus`, `panels`, `sections`, `actions`, `commands`, `tools`, `formats`, `jobs`, `events`,
`answering`) and imports
what the app provides (`host`, `registry`, `selecting`, `editing`, `app-control`,
`job-control`, `tool-control`, `requests`, `widgets`, `viewport`). The plugin tells the app
things by calling it, on handles the app lends or returns, never by returning records: so
the contract can grow without breaking plugins built for it (see [Versions](#versions)).
In Rust, write one with the `gausswerk-plugin` SDK (`plugins/sdk`): a `cdylib` crate
implementing its `Plugin` trait, whose methods all have defaults. To start,
copy `plugins/starter`: one file with a menu item, a panel and a tool, each the least it
can be, and a test. In short:

```rust
use gausswerk_plugin::prelude::*;

struct Hello;

impl Plugin for Hello {
    fn register(app: &Registrar) -> Result<(), String> {
        let item = app.add_menu_item("faint", "Select Faint Splats", names::menu::EDIT)?;
        item.set_description("Selects the splats below 10% opacity.");
        Ok(())
    }

    fn run_menu_item(id: String, doc: &Document) -> Result<(), String> {
        let mut faint = Vec::new();
        for (start, count) in chunks(doc.splat_count()) {
            let opacities = doc.opacities(start, count); // before the sigmoid
            // ...
        }
        selecting::select(&SplatSet::Indices(faint), SelectionMode::Set, "Select Faint Splats")
    }
}

gausswerk_plugin::export!(Hello);
gausswerk_plugin::manifest!("gausswerk.json");
```

`gausswerk.json`, beside `Cargo.toml`, is the plugin's [manifest](#manifest), which it must
have: `{ "id": "you.hello", "version": "0.1.0", "name": "Hello" }` is enough.

`register` runs once, when the plugin loads: each `add-` (menu items, panels, tools, splat
and mesh formats) takes the item's id and returns a handle to set the item up with (a description, keywords, a role, an
order and an icon on the rail, a tool's keys and shortcut, a format's first bytes). The id is the plugin's own
name for the item, 1 to 64 lowercase letters, digits, `-` and `_`: a tool's and a panel's
settings are saved by it and the plugin's id, so keep it when the item's name changes. A dropped handle leaves the
item as registered; one kept (in a static) changes it in the plugin's later calls, as
`set-enabled`, `set-checked` or a tool's `set-takes` do. An error from `register` refuses
the plugin, with the error in the log. A menu item names its menu (`"file"`, `"edit"`,
`"view"`), and a submenu in one after it, as a path: the app's (`"view/standard-views"`) or
one of the plugin's own, added first (`add-submenu`), by its id; `set-needs-selection` greys it
while nothing is selected, saying why. Mark one that only changes how the scene is shown
(the camera, the view's settings, splat colors) with `set-view-only`: it can then be run
while a job runs or the scene is saved, but can't edit.

Where the contract names a set by strings (menus, roles, icons, keys, commands, kinds of notice, camera
moves, app events, input kinds, ...), `wit/names.txt` beside the WIT file lists each set's
names, and the SDK's `names` module has a constant for each (`names::role::CLEAN_UP`,
`names::key::OPEN_BRACKET`): a misspelled constant doesn't compile, where a misspelled
string fails only when the app is asked (in `register`, refusing the plugin). The app may
send names newer than the plugin (an event or input kind), so a `match` on them keeps a
`_` arm.

The document is lent for one call and read by range, in chunks (`positions`, `scales`,
`opacities`, `colors`, or both as shown (`shown-opacities`, `shown-colors`), `selectable`, `selected`, `states`,
`layer-of`, ...; `selectable` and `selected` as a mask, bit `i % 32` of word `i / 32` for the chunk's `i`th
splat, which the SDK's `bits` goes through and `mask` makes from indices), with its `layer`s, the
`active-layer`, `units-per-meter`, the scene's `up` direction and the `active-object`
whole. For something made to fit the selection, `sample-selection` gives some of its points
with their colors and the splats' size (Add Beads in `edits.rs`), without reading it all. While a call runs, the plugin selects
(`selecting`: `select`, `select-by-filter` with a WGSL rule as in [Running a
rule on the GPU](#running-a-rule-on-the-gpu)), edits (`editing`), and asks for what isn't
an edit (`app-control`: `status`, `show-splat-colors`, ...); the app does it all once the
call returns, the selections and edits as undoable edits. `select` and `change-states` take a
`splat-set`: indices, a mask, every splat of the active layer, the selected or unselected
ones, or a layer's.

`plugins/wasm-example` shows every area of the WIT file (its `lib.rs` has a table of which
module shows what):

- **Menu items** (`menu.rs`): kept handles change an item later: Color by Opacity is a
  checked toggle, whose state the plugin holds; Grey Out Selection waits for a selection
  (`set-needs-selection`); Show Hidden Layers (`scene.rs`) is greyed, saying why, until
  Hide Other Layers runs. Delete Faint Splats is on the rail too, in Clean up (`set-role`,
  `set-icon`), and Grey Out Selection in the selection bar (`set-selection-bar`). Show Splat
  Reach has a key (`add-shortcut`, "shift+o"; more calls add keys that do the same), a group
  of its own in its menu (`set-group`) and a check mark that follows the view's rings, whoever
  turns them on (`set-checked-by`). It only changes how the scene is shown
  (`set-view-only`), as Color by Opacity does, so both run while a job does too, when items
  that may edit are greyed out. Filter by Opacity… opens the plugin's own panel
  (`app-control.show-panel`). The three selections by how splats look are in a submenu of
  the plugin's own, Edit → Select by Look (`registrar.add-submenu`).
- **The clipboard** (`clipboard.rs`): `app-control.copy-text` puts text on it, as Copy as
  Points does the selected splats. An item answers Ctrl+C, X or V with `set-clipboard` (they
  aren't keys, so `add-shortcut` doesn't take them), and `app-control.pasted` has the text
  while it runs for a paste. Every item that answers runs, the app's own too: Paste Points
  leaves a text that isn't points alone.
- **Panels** (Opacity Filter's settings, in `opacity_filter.rs`): a plugin can't draw with
  egui, so `view` builds the panel's widgets with the `ui` it's lent (`slider`, `checkbox`, `plot`,
  `image`, rows, indented options and collapsing sections, ...), each call returning a `widget` handle to set
  it up with (`set-step`, `set-decimals`, `set-suffix`, `set-hint`, `set-option-hints` and
  `set-option-icons` for a choice's options, ...). The app lays them out as the built-in panels': a value's label in a
  column, a choice's options side by side where they fit, and at the line's end, for a value
  the plugin says isn't at its default (`set-reset`), a ↺, whose click is an event of its own
  (`event.reset`). A widget the plugin greys out itself (`set-enabled`) still shows its hint, which can say
  why; `begin-together` greys out several with their labels. While edits can't be made the app greys them all out, saying why. And `update` hears
  the user's `event`s (the Elm architecture), with the keys held (`event.shift`, ...) and the
  selection mode they pick (`event.mode`: Isolated Splats' Select Them adds with Shift). An image or a plot can hear the
  pointer (`set-hears-pointer`), whose events say where it is and was pressed (`event.at`,
  `event.pressed-at`): the filter's threshold is dragged on its histogram, and an image
  `set-full-width` makes as wide as the panel can be a widget of the plugin's own.
  To pick a range, `ui.histogram` is made for it (Select by Range, in `range.rs`): the app moves the
  range under the pointer, and the plugin hears where it went (`event.range`), so it doesn't
  lag however long the plugin takes. A plugin still at work on one event of a drag isn't told
  of the others one after the other: it hears the newest once it's done, and always the last.
  Working out the splats at each move is the GPU's to do: a filter in a `replace-preview`,
  and in a `replace-step` once it's let go.
  A place, a size or a turn is `ui.xyz`, X, Y and Z on one line (Crop to Box, in
  `crop_box.rs`), whose `event.xyz` has all three; what's set of a number (`set-range`,
  `set-suffix`, ...) is set of each.
  Lists and trees are made of lines that can be picked (`ui.item`), under branches that fold
  (`begin-branch`), as in the example's Layers panel (`layers.rs`): an item is clicked and
  double-clicked, dragged onto those that take its kind (`set-drag`, `take-beside`, `take-onto`,
  heard with `event.dropped`), and has a menu at a right click (`begin-menu`, whose buttons and
  checkboxes send events as any do). An eye before it is a checkbox with `set-icons`, and a
  name is edited in its place with a text input that has the keyboard as it appears
  (`set-focused`), left as it was if `event.cancelled`. When the active object changes elsewhere, the
  branch it's under unfolds (`fold.unfold`) and the list scrolls to it (`set-reveal`), each once,
  so the user can fold it and scroll away again. What there is to say of the line picked goes in a
  footer (`begin-footer`), which stays in sight below a list longer than the page. The plugin owns every value, but a
  field shows what the user is typing until they leave it, whatever a view says it has, so
  the plugin needn't hold on to it; an event's
  `done` is false while the user is still dragging, so a plugin can preview on each and
  make one undoable edit at the end. The panel shows its last widgets until `view` returns,
  so do slow work in `update`: a picture (`make-picture`) is made once and
  shown by its handle, as the filter's map is, made again only when the document changes.
  Panels can also draw over the viewport (`overlay`, with the `camera` and a `painter`:
  lines and markers in the scene, paths, circles and text on the screen), keep settings,
  and ask the GPU (`brightness.rs`): `requests.ask-hits` (a filter's hits, unselected) and
  `ask-values` (a number per splat, of every layer's: a selection lies in the active one, so
  tell them apart with `document.layer-of`), from `update` or `answered`, return an id, and the
  answer comes to the plugin's `answered` with it, read there with `requests.hits` and
  `values` (in the SDK, `Plugin::answered`, `read_hits` and `read_values`). Menu items and
  tools ask the same way (Box Select 3D's C counts what's in its box): an answer comes
  whether or not the panel that asked is still shown, or the tool still active.
  `ask-color` gets the color seen in a circle of the viewport, of any layer, read with
  `requests.color`: Read Color, in `color_tool.rs`, copies the one clicked.
- **Commands** (Scatter Splats and Thin Out, in `commands.rs`): `registrar.add-command` adds what
  [`Command`](#commands) is natively, something done to the scene with parameters. The
  `command` it returns takes its place (`set-role` on the commands rail, or `set-menu`), and a
  parameter of each kind but lists (`add-switch`, `add-number`, `add-count`, `add-choice`,
  `add-color`, `add-point`), whose `param` has the hint, unit and when it has an effect. The app draws the
  panel, keeps and checks the values, and recipes run it by `<plugin id>/<command id>`; `gwcli`
  doesn't load sandboxed plugins. The `commands` export's `run` (in the SDK,
  `Plugin::run_command`) does it as a job, in a fresh instance, reading the parameters from
  the `command-values` it's lent. It works on the document alone: the GPU, panels and the
  camera aren't there for it. What it needs to run (`add-need`: a selection, a layer of splats) the app
  checks without asking the plugin; what only the plugin can tell, `run` fails for,
  saying why. Prefer this to a panel made a command where the parameters say it all.
- **Panels made commands** (Opacity Filter): a panel made a command (`panel.set-command`, with its role
  on the commands rail) opens over the viewport, as the built-in ones do, and the
  `actions` export says its main action: `action` sets the button's label on the
  `command-action` it's lent, with a tooltip, why it can't run now and what running it
  would make, asked again whenever the document or the plugin changes. `run-action` does
  it, as one undo step or a job, and the app shows the result, offers Update once a setting
  changes, and shows in the panel why a run failed. Without a label it's a live command,
  whose result follows its settings. The view draws only the settings. One that works on
  the selected splats has a button in the selection bar while there are some
  (`panel.set-selection-bar`).
- **Tools made commands** (Set Floor, in `floor.rs`): a tool whose work ends in one action
  (`tool.set-command`) has the command panel while it's active, with its `options`, Cancel
  and the same `actions` export's action, given the tool's id. Enter runs the action, and
  Cancel and Escape send the tool "cancel" (`tools.command`), which drops what was placed.
  Once `run-action` returns, the tool used before comes back; if it fails, the tool stays,
  its panel saying why.
- **Sections** (Layer Note, in `notes.rs`): a panel made a section (`panel.set-section`:
  its group and the kinds of objects it applies to) is shown among the active
  object's sections rather than as a page of its own. What its row says while it's closed
  comes from the `sections` export: `row` sets a summary, the dot of a section changed
  from its default and whether it offers Reset on the row it's lent, asked again whenever
  the document or the plugin changes; `reset` is called when the user resets it. A switch
  on the row (`section-row.add-switch`, whether the note is drawn) turns something on and
  off at a glance, heard by `panels.update` as a checkbox is, and `ui.link` leads to another
  panel. Handles
  its overlay draws (`painter.scene-handle`, the note's pin) can be dragged with any tool
  while the section applies to the active object: `handle-moved` hears the press, each
  move and the let-go, where the plugin makes its one undoable edit.
- **File formats** (`points.rs`, `meshes.rs`): a format reads its file from a `source`, a
  piece at a time (in the SDK, a `Reader`, for `std::io`), so a large file needn't fit in
  the plugin's memory. Splat formats add splats to a builder a chunk at a time, mesh
  formats build a scene piece by piece, and both may fetch the files next to the one being
  read (`files.resolve`). Each call runs in a fresh instance of the plugin, which sees nothing kept from
  other calls. A format registered with `set-magic` is picked by its file's first bytes
  (`gwlist`). Where those don't settle it, `set-sniffed` has the plugin's `formats.sniff`
  or `sniff-mesh` look into the file: a binary STL may start with `solid` as an ASCII one
  does. With `set-magic` too, it's only asked of the files that start so, which spares
  starting the plugin for every other file. And a mesh format with `set-y-up(false)` writes the scene in its own axes rather than turned to +Y up.
  What a mesh file has that its scene goes without (a texture not found) it says with
  `mesh-builder.leave-out`, which the app warns with.
  Point lists keep whether the scene was trained with anti-aliasing (`set-antialiased`
  reading, `antialiased` writing); the STL writer names each part after its material
  (`materials`) and logs the textures an STL can't hold (`texture-count`). A `material` read
  is a copy: change it and hand it to a builder's `add-material`, rather than make one like it,
  and it keeps what the plugin doesn't know of. Its textures are numbers, so add the scene's
  textures to the builder first, in their order.
- **Jobs**: during a call, `start-job` asks for `run-job` to run on a worker thread with
  progress and Cancel, in a fresh instance on a snapshot of the document, and returns a
  `job` handle. What the job selects and edits is done when it finishes, as one undo step
  (Select Brightest 10%, and Soften View-Dependent Color in `edits.rs`, whose job reads
  the higher SH: `set-sh-rest`; its copy has no meshes either without `set-meshes`). To hear when it ends, call the handle's `ask-ended`: it
  returns an id, and once the job has ended (its edit and GPU work made) the plugin's
  `answered` gets it, whoever started the job (a menu item, a panel or a tool), and reads
  how it ended with `requests.job-ended` (its `kind`, done, failed or cancelled, its `message` and
  its `details`). What it left out it
  says with `job-control.warn`, and an error's lines after the first show under Details. The job's own
  instance is gone by then, so it hands its result back with `job-control.hand-back(bytes)`,
  read in `answered` with `requests.job-result` (in the SDK, `read_job_result`). A job can't
  ask the GPU itself (it has no `answered`): ask in `answered` for its end, where `ask-hits`
  and `ask-values` work, or call `select-by-filter` from `run-job`. Isolated Splats
  (`isolated.rs`) chains all of it: its job hands back the splats it found, `answered` asks
  the GPU how bright they are and plots that, and its buttons select or delete them by a
  mask.
- **Files the user picks** (`point_files.rs`): `requests.ask-files` and `ask-folder` show the
  app's open dialogs, and `ask-save` its save dialog, from a call the user makes (a menu item,
  a panel's `update`, a command's action, a tool's command or option), once in each. Ask first
  thing in it: a browser shows a dialog only shortly after a click. The answer comes to
  `answered`, which reads it with `picked` or `save-to`: none if the user cancelled.
  A `picked-files` lists a folder at a time, to any depth (`files("images/left")`, `folders`;
  the SDK's `every_file` goes through them all), and opens a file by its path in it as a
  `source`, read a piece at a time as a format's is. It never says where on the disk it is.
  To read more than a little, start a job in `answered` and give it what was picked
  (`job.give`), which `run-job` gets with `job-control.given`: Add Folder of Points makes one
  layer of every list under a folder. A `save-target` is written a piece at a time and saved
  with `files.save`, whole or not at all, in `answered` or in a job given it
  (`job.give-target`, `given-target`), as Save Selection as Points does. What was picked can be
  kept while the app runs, not between sessions.
- **Views of the splats** (`seen_points.rs`): `requests.ask-views` has the app draw the splats
  from cameras of the plugin's own, in color or as depth, from the calls `ask-hits` works in.
  The cameras go in a `view-request`, each by where it is and looks (`add-camera`) or by its
  matrices (`add-camera-matrices`: without perspective, say), with which layers are drawn, or
  only the selection. They're drawn in the background, as a job the user can cancel, and come to
  `answered`, which reads them with `requests.views`: none if the user cancelled. Read them
  there if they're small (in the SDK, `read_view_colors`, `read_view_depths` and
  `read_view_coverage`), or give them to a job (`job.give-views`, `given-views`): Add Points Seen
  from Here asks for the depth, then the colors, and its job makes a splat of each pixel. The app
  keeps them outside the plugin's memory until it drops them, up to a limit.
- **Edits** (`edits.rs`, and the Layers panel's in `layers.rs`): `change-states` (delete, hide, lock, ...), `set-splats`,
  `merge-splats`, `add-layer` and `add-mesh-layer`, `set-plugin-data` (read back with the document's
  `plugin-data`; the app keeps each plugin's keys apart, by its id), a layer's `set-layer-visible`, `-name` and `-transform`,
  `set-layer-setting` (its color and lighting by name, read with the layer's `setting`),
  `remove-`, `duplicate-`, `move-` and `merge-layer`, `set-layer-crop` (its volumes, read with
  the layer's `crop` and made with `make-crop-volume`), `apply-crop`, `reduce-sh`,
  `move-scene`, `set-units`, `set-up-axis`, `set-setting` (the lighting by name, read with the
  document's `setting`; settings with one label in a row are one undo step, a layer's too, as Golden
  Hour's in `scene.rs`, and the SDK's `names::setting` and `names::layer_setting` have the
  names, so a misspelt one doesn't build), `add-`, `change-` and `remove-measurement` (read with
  `measurements` and made with `make-measurement`), `move-selection` and `commit-transform` (with the
  user's soft selection), `paint-splats`
  (with a `paint` made and set up by the plugin) and `deform` (by a lattice), called while a
  call runs, each made an undoable edit once it returns: the same
  `gw_core::Edit`s a compiled-in plugin makes. Edits asked for while a step is open
  (`open-step`, named by its label) are one undo step instead, as Scale to Meters' move
  and units are; the step closes when its handle is dropped or the call returns, and
  `cancel` takes its edits back. The Layers panel lists the layers as the app's Layers
  panel orders them (the document's `layer-order`, which `move-layer` goes by) and offers
  Apply Crop where a crop is on (the layer's `cropped`).
- **A result made again** (the Brightness panel's sliders, in `brightness.rs`): a step opened
  with `replace-step` and a number of the plugin's choosing replaces the last one opened with
  that number, if nothing has changed the document since, so a slider that selects at each
  move leaves one undo step, and Delete or any other command acts on what's selected
  meanwhile. Another number starts the next. The edits are made on the document as it was
  before the last step, while the call reads it with that step in it. A `select-by-filter`
  asked for in one, alone, is replaced the same way, and previewed with `replace-preview`
  while its slider is dragged.
- **New layers** (`mesh_layers.rs`, and Add Axis Splats in `edits.rs`): `add-layer` adds splats
  and `add-mesh-layer` meshes, each as a `new-layer` says: a name, and where it is, its
  settings and its crop if they're set. The splats are added to a `cloud-builder` of the
  plugin's own, in chunks if there are many, so it needn't hold them all. The meshes are built in a `mesh-builder` of the
  plugin's own, with the functions a mesh format's read builds with: Add Pyramid's stands
  where the camera looks.
- **A layer's meshes** (`mesh_layers.rs`): `layer.meshes` gives the scene a mesh format's
  write reads, as it is now, with which nodes are shown (`visible`), and
  `set-layer-node-visible` and `set-layer-node-transform` change a node by its number in it:
  Hide Small Parts measures every part. A job has to ask for the meshes
  (`job.set-meshes`), as Spread Parts' does.
- **Faces of meshes** (`faces.rs`): a `face-set` names them, by bits (the SDK's `mask`) for a primitive of a
  node as `layer.meshes` numbers them, or as all, the selected or unselected ones, or a
  layer's. `selecting.select-faces`, `change-face-states`, `split-off-faces` and
  `paint-faces` do for them what the splats' functions do, apart from the splats, and
  the document's `face-states` reads what's true of each. A tool finds them with a stroke
  handed to it (`stroke-step.with-faces`, then `stroke-hits.faces`: the Erase Brush) or a
  pick (`surface-pick.face`), and `app-control.show-face-tint` marks them in a color until
  it's cleared, or for a panel's while it's open: Pick Face, in `face_tool.rs`, does both.
- **Previews** (Crop to Box in `crop_box.rs`, the Layers panel's Opacity in `layers.rs`):
  edits asked for while a preview is open (`open-preview`, a step's handle) are shown rather
  than made, until the tool or panel opens another or makes an edit: the app keeps showing
  them, where a compiled-in plugin calls `ctx.preview` each frame. So a drag is one function,
  asking for its edits in a preview while it lasts and in a step once it's done
  (`event.done`, `gizmo-drag.done`), and a command's is its preview's too, run by its main
  action. A preview closed without edits shows nothing, as Crop to Box's Cancel does. It
  can show what `ctx.preview` can: moves and bends of the selection, layers' settings and
  crops, the lighting. Any other edit fails while it's open. In `answered` it's the preview
  of the tool or panel that asked, for what the GPU or a job found: the Brightness panel's
  Auto Level, in `brightness.rs`, with its Apply and Cancel.
- **A filter's preview** (the Brightness panel's "Brighter than"): a `select-by-filter` asked
  for in a preview, alone, draws the splats as it would select them. With `replace-preview`
  and a `replace-step`'s number, it's on the document without the last result, which it takes
  back. Nothing else can change the scene while it shows, so show it while a value is
  dragged and make it, or show nothing, once that's let go.
- **The app** (`scene.rs`): `app-control` asks for what isn't an edit (`notify`, `notify-with-details`, `status`,
  `show-splat-colors`, `clear-splat-colors`, `show-face-tint`, `clear-face-tint`, `set-tool`, `show-panel`, `set-active-layer`, `set-active-object`,
  `move-camera`, `set-view-setting`, `set-shared-setting`, `set-local-axes`, `copy-text`), done once the call returns. The view's settings (the
  grid, the rings, the projection; `names::view_setting`) are read with `view-setting`, and the options tools share
  (Global / Local, soft selection and its radius; `names::shared_setting`) with `shared-setting`.
  `focus` is where the camera looks, for placing new things in view, and `target` what
  transforms act on: its middle, its axes as the user picked them, what's selected
  (`looking.rs`). `set-tool` takes the id of one of the plugin's own tools, or another plugin's
  with that plugin's id before it (`names::tool::GAUSSWERK_SELECT_BOX_SELECT`; the built-in
  ones are the `tool` lines of `crates/gausswerk/built_in_ids.txt`), and `show-panel` a panel's. A plugin that exports `events` hears what happens (`on-event`, once for each: a
  scene opened or closed, an edit made, undone, redone or replaced, a save, another tool), each an
  `app-event` with a `kind` and maybe a `name`; in the SDK, `Plugin::on_event`, with
  `AppEvent::happened` saying what it is. It gets the document too, if one is open, and may
  start jobs, ask the GPU and ask the app there as in `answered` (not for file dialogs or
  previews). After `opened` its edits are undo steps of their own; after `edited` they join the
  step they answer (`tidy.rs`, which keeps faint splats out of every selection), are undone with
  it and are told as no event, so no plugin answers itself; after anything else they fail, and
  after `tool-changed` so does `set-tool`. The same goes for the job or the `answered` that comes
  of it. It's called for every edit, a dragged slider's too, so keep it short.
  Settings that make a selection or an edit are what was asked for: on an undo the app takes
  the result back and leaves them, as its own commands do, so read what's there now from the
  document (`selected-count`, `selected`, a layer's own settings), which `view` gets again
  after every change. To have them go back too, keep what they were before and after each edit
  you make, by `edited`, and put them back at `undone` and `redone`, which are the user's:
  a step your next one takes the place of is told as `replaced`.
- **Tools** (`tools.rs`, `box_select.rs`): a tool hears pointer and key events (`input`)
  rather than frames, and answers by calling the app: a selection stroke (`stroke`, whose
  `stroke-step` can instead hand its hits to the tool, or preview them, as the Erase Brush
  does), edits, surface picks and a transform gizmo (`tool-control`), which can snap (`gizmo.set-snap`:
  Box Select 3D's, with Ctrl). A pen's `pressure` comes with the pointer: the Erase Brush narrows
  by it. It draws its marks
  when asked (`marks`, with the `camera` and a `painter`, as panels' overlays do): when
  it's picked, after a call of its own that asks (`redraw`), and after each change to the
  document or the plugin, as Box Select 3D shows its count by the box; `painter.keep()`
  keeps those drawn, and `painter.selection-color()` is what to draw a selection in (a new
  color asks for the marks again). Box Select 3D's arrow keys nudge what's selected along the box
  (`move-selection`, with Shift a soft falloff), the box with it. Registering, a tool
  says what it does (`set-description`, and `set-help` for more) and how to use it
  (`set-instructions`), its role on the rail (`set-role`: an eraser cleans up, though it
  paints), its keys (`add-key`) and its shortcut, which the plugin's tools may share (B goes
  from Band Select to Box Select 3D and back). `set-shared-options` shows options all tools
  share before its own, by name (`names::shared_option`): the selection mode, whole Gaussian and
  the depth limit, which its strokes then go by, Global / Local, which its gizmo follows, and
  soft selection. A `stroke-step` can also keep to the surface (`on-surface`: the Erase Brush
  with Shift) or take the splat behind the one clicked (`set-behind`: Band Select, clicked
  again). A tool that holds work in progress
  takes the app's undo, redo, Escape and Enter while it has some (`set-takes` on its kept
  handle, heard in `command`): the Tape Measure measures a path, where undo takes its last
  point back, Escape clears it and Enter (or its Keep button) keeps it as a measurement;
  `deactivate`, when another tool is picked, keeps what's pending, and scene text labels
  each part (`painter.scene-text`: text at a point of the scene, which follows it as the
  camera moves, where `text`, in pixels, stays put).

`plugins/starter` is the least of a menu item, a panel and a tool, to copy and start from.
`plugins/wasm-minimal` is Select Faint Splats without the SDK (raw wit-bindgen on the WIT
file's `plugin` world), as a component in another language with WIT tools would be, and
`plugins/wasm-go` and `plugins/wasm-js` are the same in Go and TypeScript, with a panel
(see [Other languages](#other-languages)). `plugins/measure`
is the app's own Measure tool and its Measurement section, built into the app:
a whole tool on the SDK, with surface picks and fits, sections with handles and labels in
the scene. `plugins/scene` is the Scene's Units and Up Axis sections, built in the same way
and short enough to read first, `plugins/view-menu` the View menu's camera moves and
toggles, and `plugins/primitives` a command whose panel sets up a layer of splats or meshes. None is part of the workspace. Build and run the example:

```sh
rustup target add wasm32-wasip2
cd plugins/wasm-example && cargo build --release --target wasm32-wasip2
# then, from the repository root:
GAUSSWERK_PLUGIN_DIR=plugins/wasm-example/target/wasm32-wasip2/release cargo run
```

Without `GAUSSWERK_PLUGIN_DIR` the app looks in `plugins/` next to its executable (on
macOS in `~/Library/Application Support/Gausswerk/plugins`, outside the signed app bundle;
on the web, in the browser's storage for the site). A component that doesn't load is
skipped, with the reason in the log. Users install a plugin with Help → Plugins →
Install plugin…, or by dropping its `.wasm` on the window; one with the id of a plugin
already there replaces it once allowed, the one running staying until then. Reload, in the
same window, reads a plugin's file again: copy a rebuild over the installed file and reload
it to try it without restarting the app (a changed file is asked about, as an update is).
The host's tests (`cargo test -p gw-plugin-wasm`) build the
example and skip without the `wasm32-wasip2` target; they run the Go and
TypeScript examples from their builds kept in `crates/gw-plugin-wasm/tests/fixtures/`.

### Heavy work

A sandboxed plugin's code is slower than the same code compiled in, and its memory is
limited. For one that decodes files or goes over millions of splats:

- **Optimize for speed.** The examples' `opt-level = "s"` makes a small component; use
  `opt-level = 3` in the plugin's `[profile.release]`.
- **Turn on SIMD**, which Rust leaves off for WebAssembly, in `.cargo/config.toml` in the
  plugin's folder (cargo finds it when run from there). The app runs it on the desktop and
  on the web:

  ```toml
  [target.wasm32-wasip2]
  rustflags = ["-C", "target-feature=+simd128"]
  ```

- **Read a file as a stream** (the SDK's `Reader`) rather than whole (`Reader::read_all`),
  and hand splats and vertices over in chunks.
- **Hand each texture over once it's decoded**, and free it: decoded, a picture takes four
  bytes a pixel, many times its file's size.

### Other languages

A plugin can be written in any language whose tools make WebAssembly components (WASI
0.2) from a WIT file. There are two examples, which do the same: an Edit → Select Faint
Splats of their own, and a panel that counts and selects the splats below an opacity set
with a slider.

**Go**, `plugins/wasm-go`, needs Go 1.27 or later and [componentize-go](https://github.com/bytecodealliance/componentize-go)
0.5 (`go install github.com/bytecodealliance/componentize-go@latest` fetches a release;
on Windows, which has none, build it with
`cargo install --git https://github.com/bytecodealliance/componentize-go --tag v0.5.4`):

```sh
cd plugins/wasm-go
go run ./cmd/build   # gw_wasm_go.wasm, with its manifest
```

**TypeScript** (or JavaScript), `plugins/wasm-js`, needs Node 22 or later; npm installs the
rest, [componentize-qjs](https://github.com/andreiltd/componentize-qjs) among it:

```sh
cd plugins/wasm-js
npm install
npm run build   # gw_wasm_js.wasm, with its manifest
```

The component holds the QuickJS engine, which interprets the plugin's code:

- **Loops over every splat are slow**, many times slower than in Rust or Go. Menus, panels
  and most tools don't notice. For the rest, have the GPU do it
  (`selecting.select-by-filter` with a WGSL filter), or write the plugin in Rust or Go.
- **It adds over a megabyte** to each plugin.
- **There's no browser and no Node**: no `fetch`, `setTimeout` or `TextEncoder`, and no
  `node:` modules. npm packages work if they need none of that.
- **The contract is typed.** `build.mjs` makes `types/` from the WIT file, with its
  comments, so run it once before opening the folder in an editor. `list<u32>`,
  `list<f32>` and the like are typed arrays, and a `u64` is a `bigint`.

What a plugin in any language needs to know:

- **A world of its own.** It names the app's contract and exports what the plugin
  provides (`plugins/wasm-go/wit/world.wit`: the `plugin` world, and `panels`). The
  app looks for each exported interface on its own, so export only what you use. The
  WIT file goes in `wit/deps/` beside it, where `cmd/build` copies it.
- **Lent handles go back before the call returns.** An export that's lent a handle (the
  document, a `ui`, a `painter`, an `event`: any `borrow<..>`) must drop it before it
  returns, or the call fails ("borrow handles still remain at the end of the call"), as
  must the handles it got from them and doesn't keep (a `widget`, a `mark`, a `layer`).
  Rust's bindings do it when theirs go out of scope; in Go, each export starts with
  `defer doc.Drop()` and the like, and drops what each call returns. QuickJS does it too: a
  lent handle kept in a global throws when it's used after the call.
- **Errors are results.** Return the error of a `result` to show it in a notice; in
  TypeScript, throw it (a string or an `Error`), as calls into the app throw theirs.
  A trap (a Go panic, or an exception the bindings don't turn into an error) stops the
  plugin, and the app switches it off.
- **WASI is stood in for.** The app links WASI's CLI interfaces, clocks, random numbers
  (secure ones too: Go's runtime seeds itself from them) and filesystem, with no folders
  in it, so no file can be opened. Others (sockets, HTTP) aren't there: a component that
  imports one doesn't load, and the log says which. Log with the host's `log`, or to
  stderr (`console.error`); stdout (`console.log`) goes nowhere.
- **The manifest is added after the build**, as a custom section ([Manifest](#manifest)):
  the Go example's `cmd/build` runs `cmd/add-manifest`, and the TypeScript one's
  `build.mjs` appends it.

### Versions

A plugin built for 0.3.x of the WIT file loads in any app whose contract is that version
or a later 0.3; one built for 0.1 or 0.2 doesn't, and the log says so. Within 0.3 the file
only grows in ways older plugins don't notice: new functions in an imported interface,
new methods on a resource, new types, new exported interfaces, and new names where a set
is named by strings (menus, roles, icons, keys, commands; `wit/names.txt` lists them, and
a name stays once released). The WIT file's header says how it's shaped for that.

### Rights

The first time the app finds a plugin, it asks the user before starting it, listing what
the plugin can do. The list is read from what the component imports, not from anything
it says about itself, and a component built with the SDK imports only the functions it
calls:

| Functions imported | Right shown to the user |
|---|---|
| any of `host`, `selecting`, `tool-control`, `app-control` and `requests` (but the file dialogs, below) | Read the open scene, select splats, color them in the view, show notices, pick tools, panels, the active layer and camera views, and put text on the clipboard (every plugin has this one) |
| any of `editing` | Change the scene: select, delete, hide, lock, move, paint, bend or recolor splats, add, change and remove layers, and keep data in it |
| `job-control`'s `start-job` (and the `job` it returns), `registry`'s `add-command` in a plugin that exports `commands` | Run work in the background, without a time limit, on a copy of the splats |
| `files`' `resolve` | Read the files next to a file opened with its formats |
| `requests`' `ask-files`, `ask-folder` and `ask-save` | Ask for files and folders to read, and where to save files: only what the user picks |
| `splat-io`'s and `mesh-io`'s | Nothing more: a format only gets the file the user opens or saves with it |
| the rest of `registry`'s, `widgets`', `viewport`'s, `views`' and `types`' | Nothing more: what it adds to the app, draws in its own panels and marks, and shaders and cameras that are only used through the functions above |
| WASI's (from Rust's std or another language's runtime) | Nothing: the host grants none of it but stderr, the time and random numbers, and a filesystem with no folders |

`wasm-tools component wit plugin.wasm` shows what a component imports. What the user
allows is kept by the plugin's id with a hash of its file, so an update is asked about
again, with any new rights marked.

### Manifest

A plugin says who it is, and why it wants its rights, in its manifest: a custom section of
its component named `gausswerk:manifest`, holding JSON, which the app reads without running
it:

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
  and `_` joined by dots, at most 64 characters, the same for every version of the plugin and
  no other plugin's: its settings, its data in projects and what the user allowed are kept
  by it. A plugin with the id of one built into the app isn't loaded.
- `version` (required): letters, digits, `.`, `-` and `+` (semver suits).
- `name` (required): what the app calls it, 64 characters at most.
- `description` (500 characters), `homepage` (an `http(s)` URL): optional, shown in Help →
  Plugins.
- `rights`: a reason for some or all of its rights, by key (`scene`, `edit`, `jobs`,
  `files`, `dialogs`; 300 characters each). It explains a right; it can't grant one.

Unknown fields are skipped; a plugin without a manifest, or with one that's wrong, isn't
loaded, with why in the log. In Rust,
`gausswerk_plugin::manifest!("gausswerk.json")` adds the section, as the example does;
in another language, use your linker or `wasm-tools`, or append it after the build, as
`plugins/wasm-go/cmd/add-manifest` and `plugins/wasm-js/build.mjs` do.

## Rules

- License: MIT. New dependencies must be permissive (`cargo deny check licenses`). Never
  copy code from the Inria 3DGS repositories or their forks (their license is
  non-commercial); code from permissive projects keeps its notice. After adding a
  dependency, run `cargo xtask sync`, which remakes `THIRD_PARTY_LICENSES.txt`.
- egui is 0.36, whose API differs from most examples online; see the notes in
  `AGENTS.md`.
- The web build is part of the app: check it with `cargo xtask web
  cargo check -p gausswerk --features gw-plugin-my-plugin`. There are no folders, memory
  is capped at 4 GB, and `std::thread` doesn't work: use rayon for parallel loops, and
  don't lock a `Mutex` (or wait on a `OnceLock` or channel) in a loop the UI thread runs,
  since its pieces run on workers and the browser traps a UI thread that waits.
- Edits go through `ctx.edit` (or a job's `JobOutput::edit`). Heavy per-splat work goes
  on the GPU (a filter) or in a job, never in a panel's `ui`.

## Not a seam yet

- Render passes of a plugin's own: plugins can't run shaders on meshes or the image, nor
  compute passes with buffers of their own (the roadmap's "Plugin API" has what they'd take).
- Sandboxed plugins have no project formats (`docs/design/sandboxed-plugin-gaps.md` has the
  rest).

If your plugin needs one of these, open an issue. New seams are added when a feature
needs them.
