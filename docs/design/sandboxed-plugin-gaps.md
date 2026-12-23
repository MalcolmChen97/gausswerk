# Design note: what sandboxed plugins can't do yet

What stops each built-in plugin from being written as a sandboxed one against contract
0.3.0, which isn't released: until it is, its shapes can change, and "Before 0.3.0 is
released" lists those to settle. How sandboxed plugins work is in `gw-plugin-wasm`'s crate
docs.

They're a main way for others to extend the app, whose users then needn't build or download
another one, so the contract isn't kept to formats or other simple kinds: each gap here is
one to close, or to give the sandbox as the reason for. "Where to start" has the order.

## The finding

Measure is written against it: `plugins/measure`, a sandboxed plugin built into the app
(what it needed is below). Of the plugins in `crates/plugins/`, Scene comes close; none of
the others can be, with the same behaviour and UX. Their algorithms port (`gw-core`, `gw-io` and `ops/*` compile into
a guest); what's missing is the seam around them: reads, edits, previews, UI and the GPU.
`editing` has a function for every `gw_core::Edit` kind but those
`app/conventions/wit.rs` lists with what they wait for.

The table below measures the contract; it isn't a plan to port them all. Small built-ins are
ported to prove a seam (Measure, then Scene and the View menu); the others stay compiled in,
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
| scene | Its sections' keywords; saying why edits can't be made (`why_no_edit`); a tooltip per option of a `choice` | additive |
| select | A repeated click doesn't reach the splat behind; its tools can't share Q and cycle with it | additive |
| view-menu | View settings (Mip filter, rings); menu items' shortcuts | additive |
| crop | Reading and setting a layer's crop, previewed while dragged | additive |
| transform | Live preview; the transform target (pivot, axes, selected faces); soft selection and the shared orientation | additive |
| fill | Layers' color adjustment; the transform target's axes; `add-layer` with a layer transform | additive |
| primitives | As fill; making a mesh layer | additive |
| formats | Telling PLY splats from PLY meshes by content; project formats | additive (project: design) |
| edit-menu | Menu items' shortcuts and selection bar buttons; mesh faces | design |
| clipboard | The clipboard commands, `copy-text`, pasted text; color adjustment; mesh faces | design |
| paint | The depth limit on strokes; color adjustment; painting mesh faces | design |
| align | A tool's main action; preview of the fit; hiding layers while isolated | design |
| level | A tool's main action; the surface fit on meshes | design |
| lattice | A tool's main action; the preview | design |
| layers | Crop on and off, color, contact shadows, captured light and light baked in; previewing a color while dragged; drag and drop, context menus; a mesh layer's nodes (read, edited, picked, previewed while moved) | design |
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

Lost on the way, for want of a setter: the tool's and the section's keywords. (The Scene's Units section stayed native, in
the Scene plugin: it describes the scene, which Measure's Set length only writes to.) Set length checks the layers' transforms itself, as the
app refuses a move that leaves one uninvertible only after the call.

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

### A step that stays open

`editing.open-step` makes a call's edits one undo step; the step closes when its handle
is dropped or its call returns. Previews, amended selections and edits made on leaving a
tool are the same step kept open past its call: refilled at each round of a drag while
the host shows it, then closed or cancelled. Kept open is a choice the guest makes when
it opens one (a new function, as a step closing with its call is fixed within 0.3):

```wit
// In `editing`: a step shown as a preview until it's closed or cancelled,
// across calls.
open-preview: func(label: string) -> result<step, string>;

resource step {
    cancel: func() -> result<_, string>;
    clear: func();      // for the next round of a drag
}
```

The host shows what it can preview cheaply that way (a layer's transform or settings, a
crop, the selection) and applies and undoes the rest, which copies what it changes: fine
for a few hundred splats, not a lattice over a million. Open: what a job's preview
means, and a preview left open when its tool is left (`tools.deactivate` can close it).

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
   dialog; a splat format's neighbouring files (`read-with`, e.g. SOG's `meta.json`).
   Design. Users: capture, lighting, splats-to-mesh, formats.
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
2. **Layers' settings** (color adjustment, contact shadows, captured light, light baked in)
   by name, as the lighting's are, with the color adjustment read as its effect too.
   Users: paint, similar, attributes, clipboard, fill, layers.
3. **Crops** as volumes whose shape is a name, or a `crop` resource. Users: crop, layers.
4. **Previews and amended selections** through a step kept open, not a `preview-*`
   function or flag each. Users: transform, align, crop, layers, similar, attributes,
   lighting.
5. **Menu items and panels**, as setters on their handles: shortcuts as names, groups,
   selection bar buttons, clipboard commands, a plugin's own submenu
   (`registrar.add-submenu`, whose id then works in menu paths); panels'
   selection bar buttons (`Panel::selection_bar`), keywords, and modifier keys in events. Users: edit-menu, view-menu, clipboard,
   attributes, layers, every dialog.
6. **Marks:** lines over the cloud, as a `painter` method (text anchored in the scene is
   `scene-text`).
7. **Richer UI**, as `ui` methods: grids, lists and trees with drag and drop, context
   menus, images that hear clicks, slider formatters.

### Wait for a second user

- **A lattice preview** (the roadmap's "Plugin API").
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
   and `set-setting` for the lighting; nothing like them exists for layers or meshes.
4. **Writing into folders** (Export Aligned's hard links): a host call that copies files
   into a folder would cover most of it.

## Smaller losses

- No keywords in the command palette.
- A tool's marks lag a frame or so; Shift without a pointer move leaves select's badge.
- Sandboxed menu items are disabled whenever edits can't be made (a job, a selection
  worked out, a save, another command's preview), those that don't edit too.
- The host's gizmo wins a press over a tool's own handles; no cursor icons.
- A job's progress and cancel show in its panel only when a command's `run-action` started it;
  another panel's, in the top bar.

## Before 0.3.0 is released

The release waits for these: afterwards each takes a parallel interface or a 0.4, as an
exported interface can't gain a function or an argument, nor a function change what it does.

1. **A tool's main action** (`Tool::action`, `run_action`): the command panel with its
   button, outcome and why it can't run, which `set-takes`' Apply button lacks. The
   `commands` export has it for panels only.
2. **Splat formats' neighbouring files:** whether `formats.read` is lent a `resolver`, as
   `read-mesh` is.
3. **A step's end:** whether a step can outlive its call ("A step that stays open"), and so
   whether `open-step` takes that choice or a function of its own does.
4. **Layers' settings by name** ("Settle the shape first"), and so whether
   `set-layer-relit` stays a function of its own.

## Where to start

After those, and Scene ported:

1. The step kept open, with crops by shape name: crop, transform, the lattice's apply on
   leaving, most of layers.
2. The camera's focus, the transform target and colors as shown: fill, primitives, paint,
   similar and the rest of transform.
3. View settings by name, as the lighting's are, and menu items' shortcuts: view-menu,
   edit-menu for splats.
4. Mesh layers and faces: the most plugins for one seam.
