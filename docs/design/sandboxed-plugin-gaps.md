# Design note: what sandboxed plugins can't do yet

What stops each built-in plugin from being written as a sandboxed one against contract
0.3.0, which isn't released: until it is, its shapes can change. How sandboxed plugins work is in `gw-plugin-wasm`'s crate
docs.

They're a main way for others to extend the app, whose users then needn't build or download
another one, so the contract isn't kept to formats or other simple kinds: each gap here is
one to close, or to give the sandbox as the reason for. "Where to start" has the order.

## The finding

Measure, Primitives, Scene and the View menu are written against it: `plugins/measure`,
`plugins/primitives`, `plugins/scene` and `plugins/view-menu`, sandboxed plugins built into the app (what they needed is below). Of the plugins in
`crates/plugins/`, Crop and those with nothing known to stop them below could be, with the same
behaviour and UX. Their algorithms port (`gw-core`, `gw-io` and `ops/*` compile into
a guest); what's missing is the seam around them: reads, edits, previews, UI and the GPU.
`editing` has a function for every `gw_core::Edit` kind but those
`app/conventions/wit.rs` lists with what they wait for.

The table below measures the contract; it isn't a plan to port them all. Small built-ins are
ported to prove a seam (Measure, Primitives, Scene and the View menu); the others stay compiled in,
on every core and the document itself.

One more holds for every plugin: `gw-plugin-kit` is on egui, so a guest can't use it.
What it shares that isn't UI is in `gw-maths`, which the SDK re-exports as `maths` (planes,
lengths as text, shapes covered with splats); `fit_surface` is the host's, through `surface-pick.fit`. What 0.3 hands
over and takes back is resources with methods and names checked when called (the WIT
file's header has the rules), so most of what follows can come within 0.3.

## Plugin by plugin

Rated by the hardest gap: **additive** (within 0.3, as the WIT file's header says),
**design** (a new concept in the contract) or **hard** (at odds with the sandbox).

| Plugin | What stops it | Rating |
|---|---|---|
| select | Nothing known | |
| transform | Nothing known | |
| fill | Nothing known | |
| formats | Project formats; splats among a mesh file's meshes, and vertices' tangents (glTF); Mip-Splatting's 3D filter per splat (PLY) | design |
| edit-menu | Nothing known | |
| clipboard | Nothing known | |
| paint | Faces painted with a soft edge (a weight per vertex); Blend and Stamp: a stroke's hits while it lasts (`SelectionStep::live`), their previews, and the cells those used (`StrokeResult::BlendCells`, `StampCells`) | design |
| align | Nothing known | |
| level | The surface fit on meshes | design |
| lattice | Nothing known | |
| layers | Picking a mesh layer's nodes; unfolding a tree to an item picked elsewhere, and scrolling to it | additive |
| linked | The neighbour graph without threads (see "Heavy CPU work") | slow |
| similar | Nothing known | |
| attributes | Nothing known | |
| decimate | The GPU refine and the capture's cameras | design |
| lighting | The environment map (`set-environment`, the map's pixels), which a captured one (`ask-views`) needs too; baking the relit look into a layer (`bake_light`, the app's GPU work) | design |
| mesh-to-splats | The bake, then merge and refine | design |
| splats-to-mesh | The capture and its priors; the views, one a camera, held all at once (see "Smaller losses") | design |
| outer-shell | Rayon; its preview, a mesh layer drawn as another scene (`draw_mesh_as`) | slow |
| output | Views of the whole scene (`ViewOutput::Shown`); the viewport's camera and an overlay; saved views and camera paths (reading them, `add-view`, `add-path` and their kin, going to one); a section's object bar; picking its objects in the viewport (`Panel::pick`); views handed over as they're drawn (`run_view_stream`, `run_view_job_on_ui`) and the video encoder | design |
| capture | The capture in the document; hard links | hard |

## What Measure's port needed

Its undo, Escape and Apply inside the tool were 0.3's `set-takes` already. The rest came in
0.3.0 with the port: the scene's up direction (`document.up`), the active object
(`document.active-object`, `app-control.set-active-object`), the plane around a pick
(`surface-pick.fit`, `surface-pick.eye`), panels as sections of an object
(`panel.set-section`, the `sections` export), handles a section's overlay draws and the
user drags with any tool (`painter.scene-handle`, `sections.handle-moved`), labels
anchored in the scene (`painter.scene-text`: marks are asked for again when the plugin or
the document changes, not when the camera moves), and a click's pick counting as a change,
so the tool's options show what it measured.

Set length checks the layers' transforms itself, as the
app refuses a move that leaves one uninvertible only after the call.

## What Scene's port needed

No reads or edits, only looks: keywords (`set-keywords`), values laid out as the built-in
panels' are, with a tooltip per option (`widget.set-option-hints`) and a reset at the line's
end (`widget.set-reset`, `event.reset`), explanations in small text (`ui.note`), and a
greyed-out panel saying why. The exported interfaces lacked nothing.

## What the View menu's port needed

The view's settings by name (`app-control.view-setting`, `set-view-setting`), and of its
menu items keys, groups, a selection bar button, a check mark that follows a setting
(`set-checked-by`) and running while edits can't be made (`set-view-only`). A key's effect
comes a frame or two after it's pressed, once the plugin's thread has answered.

## What Primitives' port needed

The first to add layers of splats and of meshes: splats added in chunks to a `cloud-builder`
of the plugin's own, where a million of them had to be one record; a few points of the
selection (`document.sample-selection`), where fitting to it took a flag per splat of the
scene and a copy of its meshes; and of a panel's, a choice as icons
(`widget.set-option-icons`), indented options (`ui.begin-indented`) and greyed-out lines that
say why. The shapes are `gw-maths`'s, for the app and the plugin.

It makes splats at about half the speed of the same code compiled in, on the plugin's thread, so
the app draws meanwhile; the edit is then made as any plugin's.

## Keeping seams general

Within a minor version an import can't be taken back, so it freezes its types, its
behaviour (a change comes as an option the guest asks for) and the host code behind it.
Beyond the WIT file's rules for shapes (resources with methods, names for what grows,
the plugin calling in rather than returning records), before adding a seam:

1. **Hand out effects, not the app's parameters:** colors as shown
   (`document.shown-colors`), not a `ColorAdjust` record; the transform target, not
   `TransformSettings`.
2. **Names for what will grow:** settings (`"lighting.sun-azimuth"`), shortcuts, a tool's
   shared options, crop shapes, as tools' keys and roles already are. A name the app
   dropped answers nothing.
3. **Primitives and a way to group them**, not a function per feature: Level Scene, Set
   length, a paste or applying a crop are a few primitive edits in one step
   (`open-step`).
4. **Two users first:** the bake, the refine, captures in the document and the project
   format have one each.

## What to add

### General as proposed

1. **Acting on what happened**: `events.on-event` can only note an event, so a plugin acts on it
   at its next menu item, panel or tool call, where one compiled in has `FrameHook::frame`. One
   that does something to every file opened can't be written. A new exported interface,
   called with the document after `on-event`, that may edit and start jobs as `answered` does.
   An edit made there is an event too: the plugin mustn't hear its own, or it could go on forever.
   Additive. Users: none built in.
2. **The environment map**: its pixels read, and one set (`set-environment`) from a name, a
   size and linear pixels, added in chunks as a `cloud-builder`'s splats are. Additive. User:
   lighting, whose Capture from splats has the rest of what it needs in `requests.ask-views`.
3. **Views of the whole scene** (`ViewOutput::Shown`): another name for `ask-views` to draw as,
   and a reader of `drawn-views` for its 8-bit pixels. Additive. User: output's Render Image.
4. **What formats leave out**: splats placed among a mesh file's meshes (`MeshFile::splats`), which a
   `mesh-builder` would take as a `cloud-builder` with a name and a transform; tangents, as
   functions of their own beside the `vertices` record, which can't gain a field; and the 3D
   filter (`SplatCloud::filter_3d`), read and written beside the `splats` record likewise.
   Additive. User: formats.

### Settle the shape first

1. **Marks:** lines over the cloud, as a `painter` method (text anchored in the scene is
   `scene-text`).
2. **Richer UI**, as `ui` methods: grids, slider formatters.

### Wait for a second user

- **The bakes (a mesh's, a layer's relit look) and the refine** as host services with jobs chained after them.
- **Captures in the document**, shaped after COLMAP, used by one feature's plugins.
- **Project formats:** the app's own file; it may be best kept native. `ViewSettings` and
  `LightingSettings` would want versioned records or their JSON.

### Later

- Answers made on an older document adjusted (a tool's stroke lands where it was meant),
  not only re-applied.
- Files dropped or picked together on the web: a format's `resolver` has none of them there,
  where the app's own formats get them (an OBJ's materials, a glTF's textures).
- Pictures decoded by the host, only if decoding them in a guest proves too costly: it would
  run an image decoder, `unsafe` code included, on bytes a plugin hands over, which the
  sandbox contains otherwise. A function that takes a PNG or JPEG for a texture isn't enough:
  an OBJ's reader looks at the pixels too (a normal map or a height map, roughness and
  metalness maps put together), so it would be a handle to a picture.
- Finer rights: "only selects" against "deletes and moves" (`editing` split), rights by
  file format.
- The component model's async (WASI 0.3) on the same request-and-answer model.

## Hard gaps

1. **Heavy CPU work in a guest:** no threads (slower by about the core count), data
   copied in, and memory up to the host's limit (`Limits::memory`; 4 GB at most, as wasm32
   is). A format reads its file a piece at a time, but one that has to hold what it
   parsed (an OBJ's vertices, SPZ's attributes, stored one after another) fails on very big
   files, which a format compiled in reads. Host functions for heavy ops help; none
   fixes it.
2. **GPU-sized work** (the bake, training): host services, never guest code.
3. **Every edit kind needs a host wrapper.** `set-splats` is the escape for splat data
   and settings by name for the lighting and layers; nothing like them exists for meshes.
4. **Writing into folders** (Export Aligned's hard links): a host call that copies files
   into a folder would cover most of it.

## Not needed

What a tool might miss, and what does it instead:

- A pick's normal: `surface-pick.fit`'s, as one splat's own is noise.
- The splat a pick hit: a `click` stroke handed to the tool (`stroke-step.for-tool`).
- A gizmo with several targets: `gizmo-drag.start` and `transform` give the move, to make of
  each.
- The wheel: it zooms whatever the tool, compiled in or not. A pen's tilt: egui has none.

## Smaller losses

- An image doesn't hear a hover, so it can't say what's under the pointer (a plot does, by
  itself).
- A tool's marks lag a frame or so; Shift without a pointer move leaves select's badge.
- The host's gizmo wins a press over a tool's own handles; no cursor icons.
- A plugin's views (`requests.ask-views`) are all held until the last is drawn, where one
  compiled in keeps only what it makes of each (`run_view_job`'s `each`).
- A job's progress and cancel show in its panel only when a command's `run-action` started it;
  another panel's, in the top bar.

## Where to start

Acting on what happened (under "General as proposed"): it stops a whole kind of plugin, not one
port. Then the environment map: with it Lighting's Capture from splats can be
written against the contract, on the views `requests.ask-views` draws. After that, views of the whole
scene, the first of what Output waits for.
