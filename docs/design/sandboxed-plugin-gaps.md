# Design note: what sandboxed plugins can't do yet

What stops each built-in plugin from being written as a sandboxed one against contract
0.2.3. How sandboxed plugins work is in `sandboxed-plugins.md`.

## The finding

None of the plugins in `crates/plugins/` can be written against the WIT with the same
behaviour and UX. Their algorithms port (`gw-core`, `gw-io` and `ops/*` compile into
a guest); what's missing is the seam around them: reads, edits, previews, UI and the GPU.
`editing` has a function for every `gw_core::Edit` kind but those
`app/conventions.rs` lists with what they wait for.

Two more hold for every plugin: `gw-plugin-kit` is on egui, so what it gives
(`fit_surface`, `PlanePicker`, `format_length`) needs copies in the SDK; and no
record or variant can grow within 0.2 (`layer-info`, `tool-info`, `menu-item`,
`widget-kind`, `stroke`).

## Plugin by plugin

Rated by the hardest gap: **additive** (within `sandboxed-plugins.md`, "Versions"),
**design** (a new concept in the contract) or **hard** (at odds with the sandbox).

| Plugin | What stops it | Rating |
|---|---|---|
| select | A repeated click doesn't reach the splat behind; its tools can't share Q and cycle with it | additive |
| view-menu | View settings (Mip filter, rings); checked state; shortcuts; the Standard Views submenu | additive |
| crop | Reading and setting a layer's crop, previewed while dragged | additive |
| transform | Live preview; the transform target (pivot, axes, selected faces); soft selection and the shared orientation; the up axis | additive |
| fill | Layers' color adjustment; the transform target's axes; `add-layer` with a layer transform | additive |
| primitives | As fill; making a mesh layer | additive |
| formats | Telling PLY splats from PLY meshes by content; project formats | additive (project: design) |
| edit-menu | Shortcuts, enabled state, selection bar buttons; mesh faces | design |
| clipboard | The clipboard commands, `copy-text`, pasted text; color adjustment; mesh faces | design |
| paint | The depth limit on strokes; color adjustment; painting mesh faces | design |
| align | Preview of the fit; hiding layers while isolated; undo and Escape inside the tool | design |
| level | The up axis; the surface fit on meshes; undo and Escape inside the tool | design |
| measure | Moving the scene and setting the units as one undo step; undo and Escape inside the tool | design |
| lattice | The preview; applying on a tool switch (`take_pending`); undo and redo inside the tool | design |
| layers | Crop on and off, color and contact shadows; previewing a color while dragged; drag and drop, context menus; a mesh layer's nodes (read, edited, picked, previewed while moved) | design |
| linked | Shortcuts for Grow and Shrink Selection; the neighbour graph without threads (see "Heavy CPU work") | additive, slow |
| similar | Selections previewed and amended (`SelectionStep::amend`); `set-option` that answers; the depth limit; the camera | design |
| attributes | An interactive histogram; amended selections; `show-panel` | design |
| decimate | The GPU refine and the capture's cameras | design |
| lighting | Previewing a setting while it's dragged; the environment map (`set-environment`, the map's pixels); capturing one (GPU views); a file dialog | design |
| mesh-to-splats | Reading a mesh layer; the bake, then merge and refine | design |
| splats-to-mesh | Making a mesh layer; depth views on the GPU; the capture and its priors | design |
| outer-shell | Mesh geometry; faces (selection, tint preview); rayon | design, slow |
| output | A save dialog and writing the file (`SaveFile`); views of the whole scene (`ViewOutput::Shown`); the viewport's camera and an overlay; saved views and camera paths (reading them, `add-view`, `add-path` and their kin, going to one); a section's object bar; picking its objects in the viewport (`Panel::pick`); views handed over as they're drawn (`run_view_stream`, `run_view_job_on_ui`) and the video encoder | design |
| capture | A folder picker and reading the dataset; the capture in the document; depth views; hard links | hard |

## Keeping seams general

Within a minor version an import can't be taken back, so it freezes its types, its
behaviour (a change comes as an option the guest asks for) and the host code behind it.
Before adding a seam:

1. **Hand out effects, not the app's parameters:** colors as shown
   (`document.shown-colors`), not a `ColorAdjust` record; the transform target, not
   `TransformSettings`.
2. **Resources with methods, not records:** a method can be added, a field can't.
3. **Names for what will grow:** settings (`"lighting.sun-azimuth"`), shortcuts, a tool's
   shared options, crop shapes, as tools' keys already are. Checked when called, not
   linked; a name the app dropped answers nothing.
4. **Primitives and a way to group them**, not a function per feature: Level Scene, Set
   length, a paste or applying a crop are a few primitive edits in one step
   (`open-step`).
5. **What the host needs within a frame, the plugin tells it by calling in**
   (`menu-control.set-enabled(id, on, why)`), since imports grow and exported records
   don't.
6. **Two users first:** the bake, the refine, captures in the document and the project
   format have one each.

### A step that stays open

`editing.open-step` makes a call's edits one undo step; the step closes when its handle
is dropped or its call returns. Previews, amended selections and edits made on leaving a
tool are the same step kept open past its call: refilled at each round of a drag while
the host shows it, then closed or cancelled. Kept open is a choice the guest makes when
it opens one (a new function, as a step closing with its call is fixed within 0.2):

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
means, and a preview left open when its tool is left.

### Widgets and marks first

`widget-kind`, `mark`, `response`, `tool-info` and `menu-item` can't grow, and growing
them a copy at a time repeats 0.1's `panels2`. Before any new widget or mark, for 0.3,
choose between:

- a `custom(tuple<string, list<u8>>)` case: a kind's name and encoded fields, drawn if
  the host knows the name, a placeholder if not (a format to check by hand);
- views built by calls into the host (a `view-builder` lent to `view`, a method per
  widget kind), additive but a call per widget; it suits marks too.

## What to add

### General as proposed

1. **Mesh layers:** `document.mesh-scene(layer)`, a `mesh-builder` for new layers, a
   node's visibility and transform; then faces, hit by strokes and picks, selected,
   tinted in a preview. Design. Users: layers, outer-shell, primitives, mesh-to-splats,
   splats-to-mesh, and the mesh halves of edit-menu, paint, clipboard, level and measure.
2. **A tool's lifecycle:** undo, redo and Escape inside the tool, and leaving it with a
   step open, through one export given the kind by name and answering whether it was
   used. Design. Without it, Ctrl+Z in a sandboxed align, level, measure or lattice would
   undo the document's last edit. Users: align, level, measure, lattice, layers.
3. **Layers:** `add-layer` with a layer transform. Additive. Users: fill, primitives.
4. **What the app knows, as resources:** the camera's focus (panels and menu items get
   none) and the transform target (pivot, axes, what's selected, faces). Additive.
   Users: transform, align, level, measure, lattice, primitives, fill, similar,
   attributes, decimate, lighting.
5. **Small requests:** `show-panel`, `copy-text` and the pasted text. Additive.
6. **Formats found by content:** a `sniff` export (PLY splats or meshes, SOG's zip).
   Additive.
7. **GPU views** of the splats from given cameras, color or depth, as a job
   (`plugin-gpu.md`, seam 1). Design. Users: lighting, capture, splats-to-mesh.
8. **Files:** a folder the user picks, read through a `resolver` in a job; an open
   dialog; a splat format's neighbouring files (`read-with`, e.g. SOG's `meta.json`).
   Design. Users: capture, lighting, splats-to-mesh, formats.
9. **Tools' options and keys by name:** the shared options a tool takes (`selects` is all
   or nothing), the depth limit and the splat behind on a repeated click, a `set-option`
   that answers and can edit, a letter shared by several tools, and what each key does
   for the instruction line (a `tool-info2`). Additive. Users: select, similar, paint,
   transform, lattice, align.
10. **More from tools:** a pick's normal and what it hit; the gizmo's snapping, dragged
    handle, several targets and the shared Global / Local setting. Additive.

### Reshape before adding

1. **View settings** by name, as the lighting's are (`document.setting`,
   `editing.set-setting`): the view's are the app's, not the document's, so not an edit.
   Users: view-menu, similar.
2. **Layers' color adjustment** read as its effect, set by name like contact shadows.
   Users: paint, similar, attributes, clipboard, fill, layers.
3. **Crops** as volumes whose shape is a name, or a `crop` resource. Users: crop, layers.
4. **Previews and amended selections** through a step kept open, not a `preview-*`
   function or flag each. Users: transform, align, crop, layers, similar, attributes,
   lighting.
5. **Menu items and panels:** shortcuts as names, state by calling in, submenus, groups,
   selection bar buttons, clipboard commands; panels' dialog and Properties placement,
   their selection bar buttons (`Panel::selection_bar`), icon, keywords, and modifier
   keys in events. Users: edit-menu, view-menu, clipboard, attributes, layers, every
   dialog.
6. **Overlays:** text anchored in the scene, lines over the cloud, 2D overlays for panels;
   anchored marks need no call when the camera moves. Waits for the marks decision.
7. **Richer UI:** grids, lists and trees with drag and drop, context menus, images that
   hear clicks (and a guest-held image that doesn't cross with every view), slider
   formatters. Waits for the widgets decision.

### Wait for a second user

- **A lattice preview** (`plugin-gpu.md`, seam 2).
- **The bake and the refine** as host services with jobs chained after them.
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
- Taking a right back at once rather than at the next start, which needs `Registry` to
  remove a plugin's items.
- The component model's async (WASI 0.3) on the same request-and-answer model.

## Hard gaps

1. **Heavy CPU work in a guest:** no threads (slower by about the core count), data
   copied in, 4 GB of memory, a format's whole file at once. Host functions for heavy
   ops and streaming readers help; none fixes it.
2. **GPU-sized work** (the bake, training): host services, never guest code.
3. **Every edit kind needs a host wrapper.** `set-splats` is the escape for splat data
   and `set-setting` for the lighting; nothing like them exists for layers or meshes.
4. **Writing into folders** (Export Aligned's hard links): a host call that copies files
   into a folder would cover most of it.

## Smaller losses

- No keywords in the command palette (a hint is the description).
- A tool's marks lag a frame or so; Shift without a pointer move leaves select's badge.
- Sandboxed menu items are disabled whenever edits can't be made (a job, a selection
  worked out, a save, another command's preview), those that don't edit too.
- The host's gizmo wins a press over a tool's own handles; no cursor icons.
- A job's progress and cancel show in the top bar only, not in its panel.

## Where to start

1. The step kept open, with crops by shape name: crop, transform, the lattice's apply on
   leaving, most of layers.
2. The camera's focus, the transform target and colors as shown: fill, primitives, paint,
   similar and the rest of transform.
3. View settings by name, as the lighting's are, and menu state by calling in:
   view-menu, edit-menu for splats.
4. Mesh layers and faces: the most plugins for one seam.
5. A tool's lifecycle, for the Ctrl+Z trap.

Before any widget or mark: the decision above.
