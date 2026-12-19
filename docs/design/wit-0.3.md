# Design note: contract 0.3

The one breaking change to the sandboxed contract (`wit/gausswerk.wit`) before others write
plugins against it. After it, 0.3 only grows (0.3.1, 0.3.2, ...), as 0.2 does now, so this
note is about shapes that can grow, not about adding features: most of what
`sandboxed-plugin-gaps.md` lists comes later as additive patches.

## What can grow within a minor version

wasmtime links a component only if every type it uses matches the host's exactly
(`tests/compat.rs` runs the same check). So, within 0.3:

| Grows | Frozen |
|---|---|
| New functions in an imported interface | A record's fields |
| New methods on a resource | A variant's, enum's or flags' cases, in either direction |
| New types, new exported interfaces | An exported function's signature, an exported interface's functions |
| Strings the host reads (names) | |

0.2 hands most things over as records and variants, so each new field is a new type and a
new function or export (`roles` is one such copy, for what `tool-info` and `menu-item`
couldn't take). 0.3 follows four rules instead:

1. **The plugin tells the app things by calling it**, on handles the host lends or
   returns, never by returning records. Exports return `result<_, string>`.
2. **What the host hands the plugin and may grow is a resource** with a method per fact.
3. **Sets that grow are names**, checked when called (an unknown one returns an error, so a
   typo shows), not enums: menus, panel categories, tool groups, roles, icons, shortcuts.
   Enums stay for closed sets (`selection-mode`, `job-end`); an enum the host hands over
   that may still grow gets an `other` case and a method naming the kind.
4. **What's already growable stays**: `document`'s methods, settings by name,
   `app-event`'s kind as a string, `mesh-builder` and `mesh-scene` (a material's new
   property is a new method on both).

## Widgets: the decision

A panel's or a tool's options are a list of `widget` records, whose `widget-kind` can't
gain a kind and whose records can't gain a property. Three ways out:

| | For | Against |
|---|---|---|
| **A builder** (recommended): a `ui` resource lent to `view`, a method per widget kind, returning a `widget` handle with setters | Typed in the WIT, so every language's bindings show it; new kinds and properties are new methods; images can stay in the host | A call per widget, and one per optional setter |
| **A `custom(name, bytes)` case** in a record kept otherwise | One call per view; grows without the WIT | An encoding the WIT doesn't describe, written by hand in every language and checked by hand in the host; two ways to make a widget |
| **Records copied at each change** (`widget-kind2`) | Nothing new to learn | 0.1's `panels2` again; every copy stays in the host for good |

The builder's cost is the one to check before committing to it: natively a host call is
cheap, on the web (wcmp) each crosses JavaScript. A dragged slider redraws its panel every
frame (`lib.rs`, "What it costs"), so the measure is a panel of a few hundred widgets
dragged at 60 fps in the threaded and single-threaded web builds. Keeping a widget's
common case to one call (the core values as arguments, setters only for the rest) keeps
the count near the widget count.

Sketch, in an imported interface, as the host implements these:

```wit
resource ui {
    heading: func(text: string);
    text: func(text: string) -> widget;
    separator: func();
    button: func(id: string, label: string) -> widget;
    checkbox: func(id: string, label: string, on: bool) -> widget;
    slider: func(id: string, label: string, value: f64, min: f64, max: f64) -> widget;
    number: func(id: string, label: string, value: f64) -> widget;
    text-input: func(id: string, label: string, value: string) -> widget;
    choice: func(id: string, label: string, options: list<string>, picked: u32) -> widget;
    color: func(id: string, label: string, value: rgb) -> widget;
    image: func(id: string, picture: borrow<picture>) -> widget;
    plot: func(id: string) -> widget;
    progress: func(fraction: f32) -> widget;
    begin-row: func();
    begin-collapsing: func(id: string, label: string, open: bool);
    end: func();
}

// One handle for every kind: a setter that doesn't fit the kind returns
// an error. A resource per kind would repeat the shared setters on each,
// as WIT resources don't inherit.
resource widget {
    set-hint: func(hint: string);
    set-enabled: func(on: bool);
    set-step: func(step: f64) -> result<_, string>;
    set-suffix: func(suffix: string) -> result<_, string>;
    set-logarithmic: func(on: bool) -> result<_, string>;
    add-series: func(name: string, points: list<tuple<f32, f32>>, color: option<rgb>) -> result<_, string>;
}

// Pixels kept in the host, made once and shown in any number of views.
resource picture {
    constructor(width: u32, height: u32, rgba: list<u8>);
}

// What a widget did. A new widget's answer (a row dropped, a context menu
// item) is a new method.
resource event {
    id: func() -> string;
    done: func() -> bool;
    clicked: func() -> bool;
    on: func() -> option<bool>;
    number: func() -> option<f64>;
    text: func() -> option<string>;
    picked: func() -> option<u32>;
    color: func() -> option<rgb>;
}
```

and in `panels` (`tools.options` and `set-option` likewise):

```wit
view: func(panel: string, ui: borrow<ui>, doc: borrow<document>) -> result<_, string>;
update: func(panel: string, event: borrow<event>, doc: borrow<document>) -> result<_, string>;
```

The host records the calls into the list it draws today, so `widget.rs`'s checks and
drawing stay; a handle used after its `view` returned fails. The Rust SDK wraps `ui`
thinly (`ui.slider(..).step(0.1)`) rather than keeping a declarative list of its own,
so it has no second model to keep in step.

## Marks and overlays

A tool's `mark` and a panel's `shape` are two frozen variants for one thing. Both become
a `painter` lent to the call that draws:

```wit
resource painter {
    path: func(points: list<pixel>, closed: bool) -> mark;
    circle: func(center: pixel, radius: f32) -> mark;
    text: func(at: pixel, text: string) -> mark;
    scene-line: func(a: point, b: point) -> mark;
    scene-marker: func(center: point, radius: f32) -> mark;
}

resource mark {
    set-color: func(color: rgba);
    set-fill: func(color: rgba);
    set-width: func(width: f32);
}
```

Text anchored in the scene, lines over the cloud and 2D overlays for panels then come as
new methods. Marks are drawn in one place, `tool-marks.marks(tool, camera, painter, doc)`
(`panels.overlay` for panels); a tool's other calls ask for it with
`tool-control.redraw()` instead of returning marks.

## Registration

`menu-items`, `panels`, `tools`, `roles` and `formats`' info records become one call at
start-up, `about.register(app: borrow<registrar>)`, returning a handle per item:

```wit
resource registrar {
    add-menu-item: func(id: string, label: string, menu: string) -> result<menu-item, string>;
    add-panel: func(id: string, title: string) -> result<panel, string>;
    add-tool: func(id: string, name: string) -> result<tool, string>;
    add-format: func(id: string, name: string, extensions: list<string>) -> result<format, string>;
    add-mesh-format: func(id: string, name: string, extensions: list<string>) -> result<format, string>;
}

resource tool {
    set-group: func(name: string) -> result<_, string>;
    set-role: func(name: string) -> result<_, string>;
    set-icon: func(name: string) -> result<_, string>;
    set-hint: func(hint: string);
    set-shortcut: func(key: string) -> result<_, string>;
    set-selects: func(on: bool);
    add-key: func(key: string, does: string) -> result<_, string>;
}
```

(`menu-item`, `panel` and `format` alike.) An item stays registered when its handle is
dropped; a plugin that keeps the handle changes the item in later calls:
`menu-item.set-enabled(on, why)`, `set-checked`, a label. That is the design note's
"state by calling in" without a `menu-control` interface, and `add-key`'s description is
the instruction line's `tool-info2`. Changes are recorded during the call and taken with
its answer, as edits are, so the UI never waits on the plugin's thread.

## Asking the app for things

0.2 has two ways: returning `action`s, and calling `editing`, `requests` or
`tool-control`. 0.3 keeps the calls only:

- `action`'s select, select by filter, splat colors and status become functions in an
  interface of the base right (selecting stays allowed without the edit right).
- `response` goes: a tool's selection stroke is `tool-control.stroke(shape, mode)`, returning
  a handle (begin, finish, purpose as setters), and its marks as above.
- `show-gizmo` and `preview-hits` return handles with setters in place of the `gizmo` and
  `hit-paint` records (snapping, the dragged handle, several targets come later).
- `start-job` returns a handle in place of `job-options`.
- `run-menu-item`, `update`, `hits`, `answered`, `run-job` and the tool calls return
  `result<_, string>`.

## What the host hands plugins

| 0.2 | 0.3 |
|---|---|
| `pointer`, `key-event`, `modifiers` | An `input` resource: kind (`other` and a name for new ones), position, key, repeat, mode, camera, and `shift`, `ctrl`, `alt`, `command` (Ctrl, or Cmd on macOS) as methods; pressure, tilt and scroll later |
| `camera` | A resource: view, projection, size, pixels per point; the focus later |
| `layer-info`, `layers()`, `layer-cropped` | `document.layer(i)`, a resource: name, kind (with `other`), visible, removed, transform, cropped; crop, color as shown and a mesh layer's scene later |
| `surface-pick`, `gizmo-transform` | Resources: the pick's normal and what it hit, the dragged handle, later |
| `event`, `value` | The `event` resource above |

## Formats

`formats.read` takes the whole file as `list<u8>`, which a later patch can't change.
In 0.3 it takes a `source` resource (`size()`, `read(offset, length)`, `name()`), so a
reader can stream, and a format's neighbouring files (SOG's `meta.json`) come later
through the `resolver` mesh formats get, which carries the files right. `output` already
streams.

## Kept as they are

- `splats` (the 3DGS fields), `splat-state` (the four states the document has),
  `selection-mode`, `job-end`, `screen-shape` (a new shape is a new function).
- `setting-value` and `measurement`, both ways: a setting of a new kind (a vector) or a
  measurement of a new kind (an angle) would need a new type and functions. Open: add
  cases now, or carry settings' values as text.

## Versions after 0.3

A later minor version refuses every 0.3 plugin unless the host links 0.3 as well: a
second set of bindings, glue from each changed 0.3 interface to the current code, and 0.3's
fixtures in `compat.rs`. Recommended: aim never to need 0.4 (the rules above make that
realistic), and if one comes, keep 0.3 loading for a stated time (one app release, say),
written in `docs/plugins.md`'s Versions. Open: whether 0.3 is called 1.0. The component
model's semver treats 0.x minor and 1.x major alike, so it's only a signal to authors; and a
rename later is cheap, as the host can link the same code under both names.

## Plan

1. A prototype of the panel builder in the host and the example plugin, measured on the
   web as above. If wcmp's calls are too slow, the `custom` case is the fallback.
2. The whole 0.3 WIT file, reviewed before the host follows.
3. The host (`gw-plugin-wasm`), with `rights.rs` mapping the new interfaces.
4. The SDK (`plugins/sdk`, version 0.3.0), the example, the minimal guest and the Go guest.
5. `tests/compat.rs` starts from `wit-released/0.3.0.wit` (0.2's copies and fixtures go,
   as a 0.3 host refuses 0.2 plugins), `docs/plugins.md`, CHANGELOG.md, and
   `sandboxed-plugin-gaps.md` redone against 0.3.

## Open questions

- Builder or `custom` case for widgets (the prototype's numbers decide).
- One `widget` handle for every kind, or a resource per kind.
- The tool lifecycle (undo, redo, Escape inside a tool, the Ctrl+Z trap) as a new
  exported interface after 0.3, or a name-taking `tools.command(tool, name)` in 0.3 itself,
  which the host would start sending names to as each is done.
- Submenus as names (`"view/standard-views"`) or a call of their own.
- `setting-value` and `measurement` (above).
- 0.3 or 1.0.
