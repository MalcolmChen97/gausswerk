# Panels

[← Plugin guide](../plugins.md) · Compiled-in plugins

A panel draws its settings in `Panel::ui(ui, ctx)`, best as [a form](forms.md). The app draws everything
around them.

## Which kind?

Set `kind` in its `PanelAbout`, by what the panel is for:

| `PanelKind` | For | Read |
|---|---|---|
| `Page` | What's looked at now and then, opened from the View menu | |
| `Section` | Settings of the active object, such as a layer | `notes_panel.rs` |
| `Command` | An operation that's set up, run and closed | `thin_out_panel.rs` |
| `Outliner` | The tree of the scene's objects: the built-in Layers panel | |

A page is the default. It's in the context area until the user closes it.

[The UX grammar](../ux-grammar.md#where-a-setting-belongs) helps you choose.

## Sections

A section belongs to **the active object**: what's picked in the outliner or the viewport.

It can be a layer, a node of a mesh, a crop volume, a measurement, a saved view, a camera path, or the
scene as a whole. `ctx.active_object()` gives it, as an `ActiveObject`, and `ctx.set_active_object` picks
another.

### Where it shows

A `Section` says its group, and the objects it applies to:

```rust
kind: PanelKind::Section(Section {
    applies_to: AppliesTo::LAYERS | AppliesTo::MESH_NODES,
    ..Section::new(group)
}),
```

- **The groups** are Placement, Appearance and Information, in that order. The panel's `order` is its
  place within one.
- **`Section::new(group)`** applies to every layer. `Section::default()` does too, in Information.
- **In a `const`**, join the kinds with `AppliesTo::LAYERS.union(..)`.

### The closed row

A section is closed most of the time, so its row should tell what a glance needs. Return it from
`Panel::row`, as a `SectionRow`:

| Field | Shows |
|---|---|
| `summary` | A word or a number at the row's end: "8 cameras", "None". Never a description |
| `edited` | A dot, while something isn't at its default |
| `resettable` | That clicking the dot resets the section. `Panel::reset` makes the edit, as one undo step |

`Panel::row_ui` adds on/off settings to the row, as icons to click.

### Its settings

Written as a form, each is a line: a label, the value, and ↺ while it isn't at its default. Put what's
rarely used under `form.collapsing("Advanced", false, ..)`.

### Handles in the viewport

`Panel::handles` draws handles for the active object, and drags them, whatever tool is active. Crop's
Volume section has the dots on a box's faces.

- It's called every frame while the object is active, after the tool.
- It returns whether the pointer is on a handle, or dragging one. The press is then yours, not the
  tool's.
- `ctx.layer_preview` gives the layer as the tool previews it, for handles that follow a drag.

### A bar in the viewport

With `bar: true` in its `Section`, `Panel::object_bar` draws one line at the viewport's bottom, such as a
camera path's timeline. It shows while nothing is selected, and only the object's first such section has
one.

## Commands

A command's panel opens beside the commands rail, from its button there, in the group of its `Role`. One
is open at a time.

> Do parameters say all it needs? Then write [a `Command`](commands.md#commands) instead, and the app
> draws the panel for you.

**You draw only the settings.** No buttons to run or close it, no progress, nothing about the result:
those are the app's.

### The main action

`action()` returns a `CommandAction`: the button's label, a tooltip, why it can't run now, and a line on
what it would make, such as "≈ 2 026 splats". `run_action()` does it.

```mermaid
flowchart LR
    setup(Set up) -->|Enter| run(Running)
    run -->|done| made(Applied)
    run -->|failed| setup
    made -->|a setting changes,<br>then Update| run
```

- **While its job runs**, the button and the settings are disabled, and Close becomes Cancel.
- **Once it's done**, the panel folds to a line with what the run said it made.
- **When a setting changes** after that, the app offers Update. It undoes the result, and runs again.
- **If it fails**, the panel shows why, and the button says Try again.

To know that a setting changed, the app compares `save_settings()` with its value at the run. So
implement it, or Update is offered all the time.

If the result is worked out without a job, say how it's going with `run_state()`: `RunState::Working`,
then `Made` or `Failed`.

### In the selection bar

`selection_bar(ctx)` can return a `BarButton` while the selection is one the command takes. Decimate has
one, for selected splats.

### Live commands

Without an `action()`, a command is live: its result follows its settings as they change, as in Select by
Attributes.

## Drawing over the viewport

`viewport_overlay` is called every frame, whether the panel is open or not. Its `OverlayContext` has the
viewport's `rect()`, and `view()` and `camera()`.

Check `is_open()` for what should go when the panel closes, such as the plane in `height_panel.rs`.

### Objects to click

If your panel draws objects of the scene, `Panel::pick` lets the user click them. Given the pointer's
place, return the `ActiveObject` under it, and how many points away it is.

The nearest within `PICK_REACH` of any panel's gets the click, before the tool. The Output plugin's
saved views and camera paths work this way.
