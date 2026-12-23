# Design note: what sandboxed plugins can't do yet

What stops each built-in plugin from being written as a sandboxed one against contract
0.3.0, which isn't released: until it is, its shapes can change. How sandboxed plugins work is in `gw-plugin-wasm`'s crate
docs.

They're a main way for others to extend the app, whose users then needn't build or download
another one, so the contract isn't kept to formats or other simple kinds: each gap here is
one to close, or to give the sandbox as the reason for. "Where to start" has the order.

## The finding

Measure and Scene are written against it: `plugins/measure` and `plugins/scene`, sandboxed
plugins built into the app (what they needed is below). None of the plugins in
`crates/plugins/` can be, with the same behaviour and UX. Their algorithms port (`gw-core`, `gw-io` and `ops/*` compile into
a guest); what's missing is the seam around them: reads, edits, previews, UI and the GPU.
`editing` has a function for every `gw_core::Edit` kind but those
`app/conventions/wit.rs` lists with what they wait for.

The table below measures the contract; it isn't a plan to port them all. Small built-ins are
ported to prove a seam (Measure and Scene, then the View menu); the others stay compiled in,
on every core and the document itself.

One more holds for every plugin: `gw-plugin-kit` is on egui, so a guest can't use it.
What it shares that isn't UI is in `gw-maths`, which the SDK re-exports as `maths` (planes,
lengths as text); `fit_surface` is the host's, through `surface-pick.fit`. What 0.3 hands
over and takes back is resources with methods and names checked when called (the WIT
file's header has the rules), so most of what follows can come within 0.3.

## Plugin by plugin

Rated by the hardest gap: **additive** (within 0.3, as the WIT file's header says),
**design** (a new concept in the contract) or **hard** (at odds with the sandbox).

| Plugin | What stops it | Rating |
|---|---|---|
| select | A repeated click doesn't reach the splat behind; its tools can't share Q and cycle with it | additive |
| view-menu | View settings (Mip filter, rings); menu items' shortcuts | additive |
| crop | Reading and setting a layer's crop, previewed while dragged | additive |
| transform | Live preview; the transform target (pivot, axes, selected faces); soft selection and the shared orientation | additive |
| fill | The transform target's axes; `add-layer` with a layer transform | additive |
| primitives | As fill; making a mesh layer | additive |
| formats | Telling PLY splats from PLY meshes by content; project formats | additive (project: design) |
| edit-menu | Menu items' shortcuts and selection bar buttons; mesh faces | design |
| clipboard | The clipboard commands, `copy-text`, pasted text; mesh faces | design |
| paint | The depth limit on strokes; painting mesh faces | design |
| align | Preview of the fit; hiding layers while isolated | design |
| level | The surface fit on meshes | design |
| lattice | Live preview | additive |
| layers | Crop on and off; previewing a color while dragged; drag and drop, context menus; a mesh layer's nodes (read, edited, picked, previewed while moved) | design |
| linked | Shortcuts for Grow and Shrink Selection; the neighbour graph without threads (see "Heavy CPU work") | additive, slow |
| similar | Selections previewed and amended (`SelectionStep::amend`); `set-option` that answers; the depth limit; the camera | design |
| attributes | An interactive histogram; amended selections; `show-panel` | design |
| decimate | The GPU refine and the capture's cameras | design |
| lighting | Previewing a setting while it's dragged; the environment map (`set-environment`, the map's pixels); capturing one (GPU views); baking the relit look into a layer (`bake_light`, the app's GPU work); a file dialog | design |
| mesh-to-splats | Reading a mesh layer; the bake, then merge and refine | design |
| splats-to-mesh | Making a mesh layer; depth views on the GPU; the capture and its priors | design |
| outer-shell | Mesh geometry; faces (selection, tint preview); rayon | design, slow |
| output | A save dialog and writing the file (`SaveFile`); views of the whole scene (`ViewOutput::Shown`); the viewport's camera and an overlay; saved views and camera paths (reading them, `add-view`, `add-path` and their kin, going to one); a section's object bar; picking its objects in the viewport (`Panel::pick`); views handed over as they're drawn (`run_view_stream`, `run_view_job_on_ui`) and the video encoder | design |
| capture | A folder picker and reading the dataset; the capture in the document; depth views; hard links | hard |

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

### Previews

Natively a preview is an edit shown rather than made: `ctx.preview(edit)`, asked for at each
frame, then `ctx.edit` with the same edit once the drag ends. `gw_core::Preview` says which
edits can be shown: those that change a few numbers the renderer reads (a move or a bend of
the selection, layers' settings, crops included, the lighting). Others aren't shown by
making and undoing them, which copies the splats they change at every step of a drag.

A sandboxed plugin has no frames, so the host keeps its preview and asks for it each frame:

```wit
// In `editing`: a step whose edits are shown rather than made.
open-preview: func() -> result<step, string>;
```

- The edits asked for while the step is open are the preview, in place of the plugin's last
  one; `step.cancel` leaves the last one shown, and a step without edits shows nothing. The
  handle is `open-step`'s, so a plugin's drag is one function: open a preview while it's
  dragged, a step when it's let go, then ask for the same edits.
- An edit that can't be shown fails when it's asked for.
- It shows until the plugin shows another, or makes an edit (in the frame the edit is made,
  so a handle let go doesn't jump back); a tool's, while the tool is active; a panel's,
  while the panel is open, as its splat colors do.
- It's asked for on the document as it is then: once that changes so that the edits no longer
  fit (an undo takes their layer away), it goes.
- Only a tool's or a panel's calls can open one: a job or a menu item has nothing that would
  end it. A job hands back what it found (`job-control.hand-back`), and the panel shows that.
- A tool made a command holds the scene still while its preview shows, as native ones do
  (`Busy::preview`).

A step kept open from call to call instead, refilled and then closed, needs rules for
everything a preview made anew at each call doesn't: which later calls' edits are the step's,
what an undo meanwhile does to it, and what becomes of a handle the plugin forgets.

### A step made again

Amended selections (Similar, Select by Attributes) aren't previews: the selection is made, so
Delete and every other command act on it, and is made again with other settings until
something else changes the document. That's what a command's Update does too. So it's a third
way to open a step, after previews, with the same handle: `replace-step(label)`, which takes
the plugin's last step back first if nothing changed since. `select-by-filter` is GPU work
done after the call's edits, as a step of its own: how the two go together is open.

## What to add

### General as proposed

1. **Mesh layers:** `document.mesh-scene(layer)`, a `mesh-builder` for new layers, a
   node's visibility and transform; then faces, hit by strokes and picks, selected,
   tinted in a preview. Design. Users: layers, outer-shell, primitives, mesh-to-splats,
   splats-to-mesh, and the mesh halves of edit-menu, paint, clipboard and level.
2. **Layers:** `add-layer` with a layer transform. Additive. Users: fill, primitives.
3. **What the app knows, as resources:** the camera's focus (on `camera`; panels'
   `view` and menu items get none), a layer's crop and color as shown (on `layer`), and
   the transform target (pivot, axes, what's selected, faces). Additive.
   Users: transform, align, level, lattice, primitives, fill, similar,
   attributes, decimate, lighting.
4. **Small requests:** `show-panel`, `copy-text` and the pasted text. Additive.
5. **Formats found by content** beyond their first bytes (`set-magic`): a `sniff` export
   (PLY splats or meshes, SOG's zip). Additive.
6. **GPU views** of the splats from given cameras, color or depth, as a job
   (`run_view_job`), which asks the GPU through the plugin's own instance: its end is
   heard in `answered`, which can ask for hits and values. Design. Users: lighting, capture,
   splats-to-mesh.
7. **Files:** a folder the user picks, read through a `resolver` in a job; an open
   dialog. Design. Users: capture, lighting, splats-to-mesh.
8. **Tools' options by name:** the shared options a tool takes (`set-selects` is all or
   nothing), the depth limit and the splat behind on a repeated click, a `set-option`
   that answers and can edit, and a letter shared by several tools. Additive. Users:
   select, similar, paint, transform, lattice, align.
9. **More from tools:** a pick's normal and what it hit (on `surface-pick`); the gizmo's
   snapping, dragged handle, several targets and the shared Global / Local setting;
   pressure, tilt and scroll on `input-event`. Additive.

### Settle the shape first

1. **View settings** by name, as the lighting's are (`document.setting`,
   `editing.set-setting`): the view's are the app's, not the document's, so not an edit.
   Users: view-menu, similar.
2. **Crops** as volumes whose shape is a name, or a `crop` resource. Users: crop, layers.
3. **Previews** (`open-preview`) and **steps made again** (`replace-step`), as above, not a
   `preview-*` function or flag each. Users: transform, align, crop, layers, lighting; similar
   and attributes.
4. **Menu items and panels**, as setters on their handles: shortcuts as names, groups,
   selection bar buttons, clipboard commands, a plugin's own submenu
   (`registrar.add-submenu`, whose id then works in menu paths); panels'
   selection bar buttons (`Panel::selection_bar`), and modifier keys in events. Users: edit-menu, view-menu, clipboard,
   attributes, layers, every dialog.
5. **Marks:** lines over the cloud, as a `painter` method (text anchored in the scene is
   `scene-text`).
6. **Richer UI**, as `ui` methods: grids, lists and trees with drag and drop, context
   menus, images that hear clicks, slider formatters.

### Wait for a second user

- **The bakes (a mesh's, a layer's relit look) and the refine** as host services with jobs chained after them.
- **Captures in the document**, shaped after COLMAP, used by one feature's plugins.
- **Project formats:** the app's own file; it may be best kept native. `ViewSettings` and
  `LightingSettings` would want versioned records or their JSON.

### Later

- Answers made on an older document adjusted (a tool's stroke lands where it was meant),
  not only re-applied.
- `add-encoded-texture` (PNG or JPEG decoded by the host), if decoding in a guest proves
  too costly.
- Finer rights: "only selects" against "deletes and moves" (`editing` split), rights by
  file format.
- The component model's async (WASI 0.3) on the same request-and-answer model.

## Hard gaps

1. **Heavy CPU work in a guest:** no threads (slower by about the core count), data
   copied in, 4 GB of memory. Host functions for heavy ops help (formats already read
   their file a piece at a time); none fixes it.
2. **GPU-sized work** (the bake, training): host services, never guest code.
3. **Every edit kind needs a host wrapper.** `set-splats` is the escape for splat data
   and settings by name for the lighting and layers; nothing like them exists for meshes.
4. **Writing into folders** (Export Aligned's hard links): a host call that copies files
   into a folder would cover most of it.

## Smaller losses

- A tool's marks lag a frame or so; Shift without a pointer move leaves select's badge.
- Sandboxed menu items are disabled whenever edits can't be made (a job, a selection
  worked out, a save, another command's preview), those that don't edit too.
- The host's gizmo wins a press over a tool's own handles; no cursor icons.
- A job's progress and cancel show in its panel only when a command's `run-action` started it;
  another panel's, in the top bar.

## Where to start

1. Previews, with crops by shape name: crop, transform, the lattice, most of layers.
2. The camera's focus, the transform target and colors as shown: fill, primitives, paint,
   similar and the rest of transform.
3. View settings by name, as the lighting's are, and menu items' shortcuts: view-menu,
   edit-menu for splats.
4. Mesh layers and faces: the most plugins for one seam.
