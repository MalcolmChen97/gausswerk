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
gaps below are edits nobody has wrapped yet.

Two more hold for every plugin:

- `gw-plugin-kit` can't be used by a guest: it's on egui and `gw-plugin-api`. What
  the kit gives compiled-in plugins (`fit_surface`, `PlanePicker`, `trs`,
  `format_length`) would need copies in the SDK (`plugins/sdk`), written against the
  WIT's reads.
- A record or variant can't grow within 0.2 (`layer-info`, `tool-info`, `menu-item`,
  `widget-kind`, `stroke`). Many additions below therefore come as a second function
  or type next to the first. Gathering them for 0.3 would spare most of those copies.

## Plugin by plugin

Rated by the hardest of its gaps: **additive** (a new function, method, type or exported
interface, within the rules in `sandboxed-plugins.md`, "Versions"), **design** (a new
concept in the contract, still feasible) or **hard** (at odds with the sandbox, or with
copying data across the boundary).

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
| level | Moving every layer; the up axis; the surface fit on meshes; undo and Escape inside the tool | design |
| measure | Setting units per meter; rescaling every layer as one step; undo and Escape inside the tool | design |
| lattice | The lattice preview; `DeformSplats`; applying on a tool switch (`take_pending`); undo and redo inside the tool | design |
| layers | Rename, remove, merge, reorder, duplicate, Reduce SH, crop on and off, layer settings; previewing a color while dragged; drag and drop, context menus | design |
| similar | Selections previewed and then amended (`SelectionStep::amend`); `set-option` that answers; the depth limit; the camera | design |
| attributes | Histograms from the GPU, delivered to the panel; an interactive histogram; amended selections; `show-panel` | design |
| decimate | The GPU refine and the capture's cameras (the merge itself ports) | design |
| lighting | Lighting settings and the environment; capturing one from the splats (GPU views); a file dialog | design |
| mesh-to-splats | Reading a mesh layer; the bake, then merge and refine | design |
| splats-to-mesh | Making a mesh layer; depth views on the GPU; the capture and its priors | design |
| outliner | Reading and editing a mesh layer's nodes; picking a node by its faces; previewing a moved node | design |
| outer-shell | Mesh geometry; faces (selection, tint preview); a job's result back to the panel; rayon | design, slow |
| capture | A folder picker and reading the dataset; the capture as part of the document; depth views; Export Aligned's hard links | hard |

## Additive gaps

What the host has already, or a command it has, given to guests.

1. **Layer and scene edits.** Rename, remove, merge, reorder and duplicate a layer;
   Reduce SH; a layer's crop (read, set, apply); its color adjustment, contact shadows
   and relit settings; layers in display order (`layers` is in creation order);
   `add-layer` with a layer transform (it's identity now, so a new layer doesn't turn
   with its contents under Local); moving every layer (`SetLayerTransforms`, for Level
   Scene, level and measure); setting units per meter (`SetUnits`). Each wraps an
   existing command. Users: layers, crop, transform, level, measure, fill, primitives.
2. **Previews the host already makes.** `ToolAction::PreviewTransform`,
   `PreviewLattice` and `PreviewLayer` (a crop being dragged, layers hidden while
   aligning), from a tool's calls and a panel's `update`. They want one rule for how
   long a preview lasts: until the next answer, the event with `done`, or
   `deactivate`. Users: transform, align, crop, lattice. (A preview of a layer's color
   while a slider moves is the same call, but see "Retained previews" below.)
3. **What the app knows outside a tool's call.** The camera's focus (target, distance,
   up frame, eye, orthographic), which panels and menu items don't get at all; the
   transform target, with its count of selected faces; the shared transform settings
   (orientation, soft selection, uniform scale) and selection settings; view and
   lighting settings, and setting the environment from pixels. And each layer's color
   adjustment: without it paint, similar, attributes, clipboard and fill see the stored
   colors, not the shown ones, and get them wrong on adjusted layers.
   A guest can work out a selection's center and axes itself, but not the axes the app
   carries through transforms, nor selected faces: with only faces selected, a
   sandboxed gizmo sits on the layer's pivot while `commit-transform` moves the faces.
4. **Menu items and panels.** Menu items: shortcuts, enabled state and why not, checked
   state, submenu, group, a selection bar button, the clipboard commands, with
   `copy-text` and the pasted text. Panels: `is_dialog`, `in_properties`, icon,
   keywords, `show-panel`, and the modifier keys in a panel's events (Shift on Select
   contents). Users: edit-menu, view-menu, clipboard, attributes, layers, every dialog.
5. **Tools.**
   - The depth limit on a tool's own strokes: the host turns it off for
     `purpose: tool` (`gw-plugin-wasm/src/tool.rs`, `SelectionStep`'s `depth`), so
     paint bleeds through to splats behind the surface.
   - The splat behind on a repeated click.
   - Shared options chosen one by one (`selects` is all or nothing, so paint would
     show the mode and whole-Gaussian options it doesn't use), and `shows_selection`.
   - A `set-option` that answers like `input` and can make edits: today a changed
     option takes effect on the next pointer move (similar's re-select, paint's Paint
     Selection button).
   - A letter shortcut shared by several tools, and keys claimed only when wanted
     (align's Backspace).
6. **One undo step per call.** A menu item's or a panel's `update` edits each become a
   step of their own; only a tool's `hits` and a job make one of all (`one_step` in
   `answer.rs`). Paste is two steps (select none, add the layer), and so is measure's
   Set length. A host change, or a call that names the step a call's edits make.
7. **Formats found by content.** A `sniff` in an exported interface of its own, for
   formats whose files start alike (PLY splats and meshes, SOG's zip).

## Design gaps

New concepts in the contract, listed by how much they unblock.

1. **Meshes and faces.** Nothing in `host.document` is about meshes. What's needed: a
   mesh layer's scene (`document.mesh-scene(layer)` could lend the `mesh-scene`
   resource formats already write from), new mesh layers (built with `mesh-builder`),
   node edits (visibility, local transform), faces hit by strokes and picks
   (`surface-pick` has only a point), face selection, and faces tinted as a preview.
   Users: outliner, outer-shell, mesh primitives, mesh-to-splats, splats-to-mesh, the
   face half of edit-menu, paint and clipboard, and the mesh surface fit of level and
   measure.
2. **A job's result back to the plugin.** A job runs in a fresh instance and answers
   with edits only; natively `JobOutput::then` runs on the UI thread with the
   `EditorContext` (sets the environment, fills a panel's slot). Without it a
   measurement can't reach the panel that asked for it, short of `set-plugin-data`,
   which is an undo step and saved with the project. Something like an export called
   with a job's output bytes in the plugin's own instance. Users: outer-shell, capture,
   lighting, splats-to-mesh, attributes.
3. **A tool's lifecycle.** Undo and redo within the tool (`Tool::undo`, `redo`),
   Escape as "drop what's half done and stay" (`Tool::cancel`, `cancel_drag`), and
   edits when the tool is left (`take_pending`, so a lattice isn't lost on a tool
   switch). Today Ctrl+Z in a sandboxed align, level, measure or lattice session undoes
   the document's last edit, not the last point placed: a trap, not only a missing
   feature. Users: align, level, measure, lattice, outliner.
4. **Selections previewed, then amended.** Natively a tolerance being dragged previews
   the selection and replaces the last one when let go (`SelectionStep::amend`,
   `SelectionKey`); `select-by-filter` is always a new, final step. Users: similar,
   attributes.
5. **Retained previews** beyond those in the additive list: a layer's settings while a
   slider moves, a moved node, faces tinted.
6. **GPU work that answers with data.** Views of the splats (color or depth) as a job
   (`run_view_job`; `plugin-gpu.md` planned it as a job kind with cameras in and
   images out), histograms and `compute-values` answered to a panel, the mesh bake,
   the refine, and continuation jobs that chain them (bake, then merge, then refine).
   Users: lighting, capture, splats-to-mesh, attributes, decimate, mesh-to-splats.
7. **Overlays.** A tool's marks are drawn again only when it answers, so pixel-space
   marks go stale when the camera moves on its own (scroll zoom, flying); there's no
   text anchored in the scene; scene lines are always depth tested (crop's outline
   inside the cloud hides); panels draw no 2D overlay.
8. **Richer UI.** A grid, lists and trees with drag and drop, context menus, rename on
   double-click, an image or canvas that reports clicks and drags (attributes'
   histogram), slider suffixes and formatters. The two ways out of `widget-kind`
   being fixed (a `custom` case, or a view builder) are in `sandboxed-plugins.md`,
   "Next phases".
9. **Files.** A folder picker and reading a dataset's files (a `resolver` for jobs),
   open dialogs (an environment map), and the capture as part of the document, which
   decimate's refine and splats-to-mesh read and projects save.

## Hard gaps

1. **Heavy CPU work in the guest.** A `wasm32-wasip2` component has no threads, so
   what's on rayon natively (outer-shell's visibility, meshing, decimation, a 4M-splat
   paint stroke) runs single-threaded, slower by about the number of cores. Its data is
   copied in (the whole cloud, SH included, for a decimation), the guest's memory stops
   at 4 GB, and a format gets the whole file at once. Ways around it, none a fix: heavy
   ops behind host functions, streaming readers and writers, and `view` left out of it
   (its 50 ms limit rules out scanning a large cloud there).
2. **GPU-sized work in the guest.** The bake and the refine's training only make sense
   on the renderer; they can be offered as services (design, above), not written in a
   guest.
3. **Edits of any kind.** As above: each needs its own wrapper in the host, for good.
   `set-splats` is the general escape for splat data; nothing like it exists for
   layers, meshes or the scene's settings.
4. **Writing into folders.** Capture's Export Aligned hard-links the dataset's images
   into a folder; write access, and links above all, run against the sandbox. A host
   "save these into a folder" call that copies would cover most of it.
5. **The project format** is the app's own (every layer, mesh, capture, state, plugin
   data, the environment, camera, view and lighting): `sandboxed-plugins.md`'s
   "Project formats" sketches it, but it may be best kept native.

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

Additive gaps 1 to 3 together (layer, crop and scene edits; the previews the host has;
what the app knows outside a tool's call) make crop, transform, fill and view-menu
portable, and most of layers, level, measure and lattice. Meshes and faces (design 1)
come next: they unblock the most. Then a tool's lifecycle (design 3), for the Ctrl+Z
trap.
