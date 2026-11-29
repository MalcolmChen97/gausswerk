# Design note: what sandboxed plugins can't do yet

Status: a survey (2026-11-29, contract 0.2.1, at 0e83e8b). Nothing here is built. It lists
what stops each built-in plugin from being written as a sandboxed one, so that people can
add what they need as a plugin rather than a fork or a pull request. How sandboxed
plugins work is in `sandboxed-plugins.md`; this note is about what the contract leaves
out.

## The finding

None of the 24 plugins in `crates/plugins/` can be written against
`wit/gausswerk.wit` today with the same behaviour and UX. Their algorithms aren't the
problem: `gw-core`, `gw-io` and the `ops/*` crates are plain Rust, and a guest can
depend on them and compile them in. What's missing is the seam around the algorithm:
what the plugin can read, the edits it can ask for, its previews, its UI and the GPU.

One reason is structural. A compiled-in plugin can make any edit, since it hands the app
a `Box<dyn Command>` (`ToolAction::Execute`). Code can't cross the boundary, so each
kind of edit a sandboxed plugin makes has to be a function of `editing` that wraps a
command in the host. Today those cover the splats (states, values, a new layer, a layer's
visibility, moving the selection, plugin data) and little else, which is why most of the
gaps below are edits nobody has wrapped yet. `edits-as-data.md` proposes that every
plugin asks for edits as data, so that each kind of edit is one the WIT can carry.

Two more hold for every plugin:

- `gw-plugin-kit` can't be used by a guest: it's on egui and `gw-plugin-api`. What
  the kit gives compiled-in plugins (`fit_surface`, `PlanePicker`, `trs`,
  `format_length`) would need copies in the SDK (`plugins/sdk`), written against the
  WIT's reads.
- A record or variant can't grow within 0.2 (`layer-info`, `tool-info`, `menu-item`,
  `widget-kind`, `stroke`). An addition that needs one comes as a second function
  or type next to the first; [Keeping seams general](#keeping-seams-general) says how
  to need fewer, and what to gather for 0.3.

## Plugin by plugin

What each plugin is missing, rated by the hardest of its gaps: **additive** (a new
function, method, type or exported interface, within the rules in
`sandboxed-plugins.md`, "Versions"), **design** (a new concept in the contract, still
feasible) or **hard** (at odds with the sandbox, or with copying data across the
boundary). What to add for it, and in what shape, is under [What to add](#what-to-add).

| Plugin | What stops it | Rating |
|---|---|---|
| select | A repeated click doesn't reach the splat behind (the host always sends `behind: 0`); its tools can't share Q and cycle with it | additive |
| view-menu | View settings (Mip filter, rings); checked state; shortcuts; the Standard Views submenu | additive |
| crop | A layer's crop: read, set, previewed while dragged, applied | additive |
| transform | Live preview; the app's transform target (pivot, axes, selected faces); soft selection and the shared orientation; moving every layer (Level Scene); the scene's up axis | additive |
| fill | Layers' color adjustment; the transform target's axes; `add-layer` with a layer transform | additive |
| primitives | As fill; making a mesh layer for mesh output | additive |
| formats | Telling PLY splats from PLY meshes by content (`magic` is a prefix); project formats | additive (project format: design) |
| edit-menu | Shortcuts, enabled state, selection bar buttons; mesh faces | design |
| clipboard | The clipboard commands, `copy-text`, the pasted text; layers' color adjustment; mesh faces; one undo step per paste | design |
| paint | The depth limit on a tool's strokes; layers' color adjustment; painting mesh faces | design |
| align | Preview of the fit; hiding layers while isolated; undo and Escape inside the tool | design |
| level | The up axis; the surface fit on meshes; undo and Escape inside the tool | design |
| measure | Rescaling every layer and setting the units as one undo step; undo and Escape inside the tool | design |
| lattice | The lattice preview; `DeformSplats`; applying on a tool switch (`take_pending`); undo and redo inside the tool | design |
| layers | Crop on and off, layer settings (color, contact shadows); layers in display order; previewing a color while dragged; drag and drop, context menus | design |
| similar | Selections previewed and then amended (`SelectionStep::amend`); `set-option` that answers; the depth limit; the camera | design |
| attributes | Histograms from the GPU, delivered to the panel; an interactive histogram; amended selections; `show-panel` | design |
| decimate | The GPU refine and the capture's cameras (the merge itself ports) | design |
| lighting | Lighting settings and the environment; capturing one from the splats (GPU views); a file dialog | design |
| mesh-to-splats | Reading a mesh layer; the bake, then merge and refine | design |
| splats-to-mesh | Making a mesh layer; depth views on the GPU; the capture and its priors | design |
| outliner | Reading and editing a mesh layer's nodes; picking a node by its faces; previewing a moved node | design |
| outer-shell | Mesh geometry; faces (selection, tint preview); a job's result back to the panel; rayon | design, slow |
| capture | A folder picker and reading the dataset; the capture as part of the document; depth views; Export Aligned's hard links | hard |

## Keeping seams general

Additive doesn't mean free. Within a minor version an import can't be taken back: removing
it, or changing its types, refuses every guest that uses it. What it freezes:

- **Its types.** A record exposed to plugins can't grow, so a record copied from an app
  struct freezes that struct's shape for plugins while it goes on changing natively
  (`ViewSettings` and `LightingSettings` change often).
- **Its behaviour.** A function that starts doing something else breaks the guests that
  relied on what it did, types unchanged. A change to an existing function comes as an
  option the guest asks for.
- **The host behind it.** A function pins the native code that answers it. A
  `preview-lattice` would have to outlive the deform seam `plugin-gpu.md` plans to
  replace the lattice preview with, as a shim, until the next minor version.

So, before adding a seam:

1. **Hand out effects, not the app's parameters.** A plugin that reads `ColorAdjust`
   (hue, saturation, brightness, opacity) wants the colors as shown: a
   `document.shown-colors(start, count)` leaves the app free to change how layers adjust
   colors, a `color-adjust` record doesn't. Likewise the transform target (a pivot and
   axes) rather than `TransformSettings`.
2. **Resources with methods, not records, for what the host hands out.** A method can be
   added, a field can't. `document` is built this way; a `camera` record would need a
   `camera2` the first time someone wants the field of view.
3. **Names for what will grow**, as the contract has for tools' keys, events' kinds and
   `move-camera`: settings (`"lighting.sun-azimuth"`), shortcuts (`"ctrl+shift+a"`),
   the shared options a tool takes, crop shapes (`CropShape` is `Box | Sphere`; as a WIT
   enum, a cylinder would be a break). The price is checking names when called rather
   than when linked, and documenting them. A name the app no longer has can answer
   nothing instead of failing the link.
4. **Primitives and a way to group them, not a function per feature.** Level Scene,
   measure's Set length, a paste, applying a crop or a lattice are each a few primitive
   edits (a layer's transform, the units, the selection, `set-splats`,
   `change-states`) made as one undo step. With the primitives and the step below,
   guests build them; none needs a function of its own.
5. **What the host must know within a frame, the plugin tells it by calling in.** A menu
   item's state (enabled and why not, checked) as `menu-control.set-enabled(id, on,
   why)` and the like rather than a `menu-item2`: imports grow, exported records don't.
   It keeps the rule in `sandboxed-plugins.md`, "Calls off the UI thread": nothing the
   host needs in the frame is asked of the plugin.
6. **Two users first**, as for shared modules (`AGENTS.md`) and the GPU seams
   (`plugin-gpu.md`, the lattice). A seam shaped by its one user fits it and the next
   badly: the bake, the refine, histograms, captures in the document and the project
   format each have one.

### A step that stays open

Four gaps are one thing seen from different plugins: previews (a transform, a layer's
settings, a crop being dragged), selections previewed and then amended (similar,
attributes), several edits as one undo step (a paste, Set length), and edits made when a
tool is left (the lattice's `take_pending`). Each is an edit step the plugin opens,
fills, refills while the host shows it, and then commits or drops. A sketch:

```wit
// In `editing`. A step holds edits shown as a preview until it's committed
// (one undoable edit named `label`) or dropped. `editing` calls made while
// it's the open step go into it.
open-step: func(label: string) -> step;

resource step {
    // Empties it, for the next round of a drag.
    clear: func();
    commit: func() -> result<_, string>;
    drop: func();
}
```

As a resource it grows by methods, and every `editing` function, today's and later ones,
gets previews and amends from it. The cost is in the host. Natively previews are cheap
special cases: `PreviewTransform`, `PreviewLayer` and `PreviewLattice` are drawn on the
GPU, and an amended selection replaces the last undo step. The host would show the
edits that allow it that way (a layer's transform or settings, a crop, the selection)
and apply and undo the rest, which copies what they change (`sandboxed-plugins.md`,
"Costs"): fine for a few hundred splats, not for a lattice over a million. Open: how
long a step outlives the call that opened it (until committed, the tool left, or the
panel closed), and what a job's step means, in its fresh instance.

### Widgets and marks first

`widget-kind`, `mark`, `response`, `tool-info` and `menu-item` can't grow. Grown a
copy at a time, 0.2 becomes 0.1's `panels2` again. The choice between a `custom` case
and a view builder (`sandboxed-plugins.md`, "Next phases") comes before any new widget
or mark; the rest of these wait for 0.3 with it.

## What to add

The gaps sorted by the rules above. Each says how hard it is (additive or design) and
whom it serves.

### General as proposed

1. **Mesh layers** through the resources formats have: a layer's scene lent as a
   `mesh-scene` (`document.mesh-scene(layer)`), a new mesh layer built with a
   `mesh-builder`, a node's visibility and local transform. Then faces: hit by strokes
   and picks (`surface-pick` has a point only), selected, tinted in a preview, named by
   mesh, primitive and triangle as `mesh-scene` numbers them. Design. Users: outliner,
   outer-shell, primitives, mesh-to-splats, splats-to-mesh, the faces in edit-menu,
   paint and clipboard, the mesh surface fit of level and measure.
2. **A job's result back to the plugin.** A job runs in a fresh instance and answers
   with edits only; natively `JobOutput::then` runs on the UI thread (it sets the
   environment, fills a panel's slot). An export called in the plugin's own instance
   with bytes the job returned can't fit one plugin too closely. Design. Users:
   outer-shell, capture, lighting, splats-to-mesh, attributes.
3. **A tool's lifecycle:** undo and redo within the tool (`Tool::undo`, `redo`), Escape
   that drops what's half done and stays (`Tool::cancel`, `cancel_drag`), leaving the
   tool with a step open (see the step above). Every interactive tool has them. One
   export function given the kind by name (`"undo"`, `"redo"`, `"cancel"`) and
   answering whether the tool used it leaves room for more without another interface.
   Design. Today Ctrl+Z in a sandboxed align, level, measure or lattice session undoes the
   document's last edit, not the last point placed. Users: align, level, measure,
   lattice, outliner.
4. **Layers as primitives:** rename, remove, merge, reorder, duplicate, Reduce SH, a
   layer's transform, moving the scene and the units per meter are `editing`
   functions since 0.2.2. Still to come: layers in display order (a method; `layers`
   is in creation order), `add-layer` with a layer transform (identity now, so a new
   layer doesn't turn with its contents under Local), and several edits of one call as
   one undo step (Set length moves the scene and sets the units). Additive. Users:
   layers, transform, level, measure, fill, primitives, clipboard.
5. **What the app knows, as resources:** the camera's focus (target, distance, up,
   eye, orthographic), which panels and menu items don't get at all, and the transform
   target (pivot, axes, what's selected, faces counted). Without the faces, a sandboxed
   gizmo sits on the layer's pivot while `commit-transform` moves the selected faces.
   Additive. Users: transform, align, level, measure, lattice, primitives, fill,
   similar, attributes, decimate, lighting.
6. **Small app requests:** `show-panel`, `copy-text` and the text pasted. Additive.
   Users: attributes, clipboard.
7. **Formats found by content:** a `sniff` export, for formats whose files start alike
   (PLY splats and meshes, SOG's zip). Additive. User: formats.
8. **GPU work that answers with data:** views of the splats from given cameras (color or
   depth) as a job, as `plugin-gpu.md` planned it, and `compute-values` answered to the
   plugin later. Histograms are then worked out by the guest from the values. Design.
   Users: lighting, capture, splats-to-mesh, attributes.
9. **Files:** a folder chosen by the user, its files read through a `resolver` in a
   job, an open dialog (an environment map). Design. Users: capture, lighting,
   splats-to-mesh.
10. **Tools' options by name**, as their keys are: the shared options a tool takes
    (`selects` is all or nothing, so paint would show the mode it doesn't use), with
    `shows_selection`; the depth limit on the tool's own strokes and the splat behind on
    a repeated click, both asked for, since the host now turns the depth off for
    `purpose: tool` and always clicks the front splat; a `set-option` that answers like
    `input` and can make edits; a letter shared by several tools. Additive. Users:
    select, similar, paint, transform, lattice, align.

### Reshape before adding

1. **Lighting and view settings** by name (`get-setting`, `set-setting`), not as
   records. Users: lighting, view-menu, similar.
2. **Layers' color adjustment** read as its effect (colors and opacities as shown), and
   set by name, as other layer settings (contact shadows, relit). Users: paint, similar,
   attributes, clipboard, fill, layers.
3. **Crops** as volumes whose shape is a name, or a `crop` resource: read, set, on and
   off. Applying one is the guest's (`Crop::keeps` on positions, then
   `change-states`). User: crop, layers.
4. **Previews and amended selections** through the step, not `preview-transform`,
   `preview-layer` and an amend flag each. Users: transform, align, crop, layers,
   outliner, similar, attributes.
5. **One undo step per call** through the step, not a flag on menu items and panels.
   Today a menu item's or panel's edits are a step each, only a tool's `hits` and a job
   make one of all (`one_step` in `answer.rs`). Users: clipboard, measure.
6. **Menu items and panels:** shortcuts as names, state by calling in (enabled and why
   not, checked), submenu, group, a selection bar button, the clipboard commands;
   panels' `is_dialog`, `in_properties`, icon and keywords, and the modifier keys in
   their events (Shift on Select contents). Users: edit-menu, view-menu, clipboard,
   attributes, layers, every dialog.
7. **Overlays:** text anchored in the scene, lines drawn over the cloud as well as
   depth tested, 2D overlays for panels. Marks that stay where they belong in the scene
   need no call each time the camera moves (a pixel mark goes stale on a scroll zoom
   now, since a tool is called only when the pointer moves), so anchoring beats a
   camera-moved call. Waits for the marks decision above. Users: measure, align,
   outliner, crop, capture.
8. **Richer UI** (a grid, lists and trees with drag and drop, context menus, rename on
   double-click, an image that hears clicks and drags, slider suffixes and formatters):
   waits for the widgets decision. Users: layers, attributes, lighting, every dialog.

### Wait for a second user

- **A lattice preview and `DeformSplats`:** the deform seam in `plugin-gpu.md` waits
  for a second deformation, and the guest can apply the lattice with `set-splats`
  meanwhile (`Lattice::deform` gives the Jacobian).
- **The bake and the refine** as host services, with jobs chained after them (bake,
  merge, refine): one user each, mesh-to-splats and decimate, and `BakeRequest`
  changes with the renderer's lighting.
- **Histograms on the GPU:** `compute-values` covers them.
- **Captures in the document:** shaped after COLMAP datasets, read by three plugins of
  one feature.
- **Project formats:** the app's own file (every layer, mesh, capture, state, plugin
  data, the environment, camera, view and lighting). `sandboxed-plugins.md`'s
  "Project formats" sketches it; it may be best kept native.

## Hard gaps

What no seam above takes away:

1. **Heavy CPU work in the guest.** A `wasm32-wasip2` component has no threads, so
   what's on rayon natively (outer-shell's visibility, meshing, decimation, a 4M-splat
   paint stroke) runs single-threaded, slower by about the number of cores. Its data is
   copied in (the whole cloud, SH included, for a decimation), the guest's memory stops
   at 4 GB, and a format gets the whole file at once. Ways around it, none a fix: heavy
   ops behind host functions, streaming readers and writers, and `view` left out of it
   (its 50 ms limit rules out scanning a large cloud there).
2. **GPU-sized work in the guest.** The bake and the refine's training only make sense
   on the renderer: services if a second user comes, never guest code.
3. **Edits of any kind.** Each kind needs its wrapper in the host, for good.
   `set-splats` is the general escape for splat data; primitives and the step keep the
   number of wrappers down, but nothing like `set-splats` exists for layers, meshes or
   the scene's settings.
4. **Writing into folders.** Capture's Export Aligned hard-links the dataset's images
   into a folder; write access, and links above all, run against the sandbox. A host
   "save these into a folder" call that copies would cover most of it.

## Smaller losses

These don't stop a plugin, but make it feel second-class:

- No description or keywords in the command palette, for tools, panels and menu items.
- A tool's marks lag a frame or so, since calls are answered later; Shift pressed
  without moving the pointer leaves select's badge as it was.
- Sandboxed menu items are disabled whenever edits can't be made (`enabled` asks
  `can_edit`), view-menu's camera moves included; their answers wait for jobs.
- The host's gizmo always wins a press over a tool's own handles (crop's faces).
- No cursor icons (lattice's grab).
- No in-panel progress or cancel for a job (`PanelJob`): it shows in the status bar.

## Where to start

1. The step, with layers as primitives and crops by shape name: crop and transform
   become possible, so do level's and measure's edits and the lattice's apply, most of
   layers, and a paste as one undo step.
2. The camera's focus, the transform target and layers' colors as shown: fill,
   primitives, paint and similar, and the rest of transform.
3. Settings by name and menu state by calling in: view-menu, edit-menu for splats, and
   lighting's settings.
4. Mesh layers and faces: the most plugins for one seam (outliner, outer-shell, the
   mesh halves of eight more).
5. A tool's lifecycle, for the Ctrl+Z trap.

Before any widget or mark: the decision between a `custom` case and a view builder.
