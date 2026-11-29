# Design note: edits as data

Status: steps 1 to 5 are built (2026-11-30): every plugin, compiled in or sandboxed,
changes the document with `gw_core::Edit`s, and the commands are private to `gw-core`.
Step 6, requests and answers, is open. "What's there today" below describes where it
started.
It follows from `sandboxed-plugin-gaps.md`: most gaps there are edits that sandboxed
plugins can't ask for. This note proposes that every plugin, compiled in or not, asks
for edits the same way.

Tracking: #1 to #6, one issue per step under [Steps](#steps).

## The idea

A [`Command`](../../crates/gw-core/src/command.rs) does two jobs today. It says what to
change, and it keeps what undo needs to put things back. Plugins build commands
themselves, often against the document:

- `SetLayer { name, index, old, new }`, where the plugin clones `old` from the document;
- `MergeLayer::new(doc, ..)`, `SetLayerOrder::moving(doc, ..)`,
  `SetLayerTransforms::moving(doc, ..)`, `ApplyCrop::new(doc, ..)`;
- `SelectionChange::from_fn(.., closure)` and `FaceChange::from_fn(.., closure)`.

They then hand the app a `Box<dyn Command>` (`EditorContext::execute`,
`ToolAction::Execute`, `JobOutput::command`).

Edits as data splits those two jobs:

- **`Edit`**, a public enum in `gw-core`, says what to change. It's plain data: owned,
  `Clone`, `Debug` and `PartialEq`, with no closures and no reference to the
  document.
- **Commands** keep what undo needs. They become internal to `gw-core`, and are made from
  an `Edit` when it's applied.

Plugins hand the app edits. The app applies each one, which makes a command and records
it in the history. Undo and redo work as before.

## What's there today

The sandboxed host already works like this, privately.
[`gw-plugin-wasm/src/edit.rs`](../../crates/gw-plugin-wasm/src/edit.rs) has an
`Edit` enum (states, splat values, a new layer, a layer's visibility, plugin data).
`Commands::edit` turns it into commands that resolve what they touch when first applied
(idea 13 in `sandboxed-plugins.md`). Several of them do what a
`gw-core` command already does:

| `gw-plugin-wasm` | `gw-core` |
|---|---|
| `ChangeStates` | `FlagSelected`, `ClearFlag` |
| `LayerVisible` | `SetLayer` |
| `PluginDataEdit` | `SetPluginData` |
| `Select` | `SelectionChange` |
| `SetSplats` | none (`TransformSplats`, `PaintSplats` set some of the same values) |

So there are two vocabularies of edits: an eager one for native plugins and a deferred
data one for sandboxed plugins. This proposal makes them one.

Some facts that bear on the cost:

- `gw-core` has 19 commands, `ops/decimate` has 1 (`DecimateSplats`), and
  `gw-plugin-wasm` has the 5 above. `undo_check.rs` has 3 that only its tests use.
- **No crate in `crates/plugins/` defines a command.** Plugins can add kinds of edit,
  since `Command` is a trait, but none does.
- Plugins make edits at 26 places (`ctx.execute`), and jobs make them at 2 places
  (`JobOutput::command`, in capture and decimate).
- `gw-core` depends only on bytemuck, glam and rayon. `Edit` needs nothing more:
  nothing is serialized natively.

## The shape

```rust
// gw-core/src/edit.rs: what plugins hand the app, so unmarked (not
// #[non_exhaustive]) and the app's matches stay exhaustive.
#[derive(Clone, Debug, PartialEq)]
pub enum Edit {
    Select { splats: Splats, mode: SelectionMode },
    SetStates { splats: Splats, change: StateChange },
    MoveSelection { delta: Mat4, soft: Option<f32> },
    AddLayer { name: String, content: NewLayer, settings: Vec<LayerChange>, select: bool },
    DuplicateLayer { layer: usize },
    RemoveLayer { layer: usize },
    // ...the rest in "The kinds of edit" below
    Batch(Vec<Edit>),
}

/// Which splats an edit touches: a list, a mask, or a set the document
/// knows, resolved when the edit is applied. `Faces` is the same for faces.
pub enum Splats { Indices(Vec<u32>), Mask(Vec<u32>), All, Selected, Unselected, Layer(usize) }

/// An edit with the name it has in the history ("Crop", "Paste"), and the
/// document and revision it was made against (see "What an edit names").
pub struct Named { pub name: String, pub edit: Edit, pub base: Base }
pub struct Base { pub document: Id, pub revision: u64 }
```

The targets save a plugin from listing every index for the common cases (select all,
invert, unhide all, a layer's splats), which would also copy them across the WIT. They
are resolved against the document the edit meets, as the selection is.

- **Native plugins** call `ctx.edit(name, Edit::..)` in place of `ctx.execute(..)`.
  `JobOutput` gets `edit` (a name and an `Edit`) in place of `command`: the app makes
  it against the document as it was when the job started, which no edit changes while
  the job runs, so a job can't name the wrong base.
- **The app** applies it with `history.apply(doc, named)`. That makes a command,
  applies it and records it. An edit that would change nothing makes no command, so it
  adds no undo step. This is the same rule `Commands::select` applies today.
- **`Batch`** becomes `Edit::Batch`: one undo step, applied in order, each part
  seeing the document the parts before it left. Clipboard's cut and the primitives
  plugin's create-and-select are batches.
- **Commands** stay as they are inside `gw-core`, with their undo data (`before`
  buffers, flags from before). `edit.rs` makes them with their constructors, against
  the document as it is when the edit is applied, and step 5 makes those private.

In Rust terms: plugins stop making trait objects (`Box<dyn Command>`, a value whose
type is known only at run time, called through a table of function pointers). They make
values of one enum instead, which the app takes apart with a `match`.

## The kinds of edit

Each variant comes from what plugins do today, sorted by the rules in
"Keeping seams general" in `sandboxed-plugin-gaps.md`. Primitives cover most of them. A
few heavy kinds stay specific, since doing their work in the plugin would cost a copy
of the splats or the parallel loop that applies them.

**Primitives**

| Edit | Replaces | Who uses it today |
|---|---|---|
| `Select { splats, mode }` | `SelectionChange` (`from_fn`, `from_hits`, all, none, invert) | edit menu, layers, clipboard, fill, primitives, splats to mesh |
| `SelectFaces { faces, mode }` | `FaceChange` for the selection | edit menu, clipboard, primitives, outer shell |
| `SetStates { splats, change }` | `FlagSelected`, `ClearFlag` | edit menu |
| `SetFaceStates { faces, change }` | `FaceChange` for the other flags, the hide and lock batches in `faces.rs` | edit menu |
| `SplitOffFaces { faces }` | `split_off_selected_faces` | edit menu, outer shell |
| `SetSplats { splats, values }` | the WASM host's `SetSplats` (step 4, with the command) | sandboxed plugins |
| `MoveSelection { delta, soft }` | `TransformSplats`, `DeformBand` (`transform_command_soft`) | transform (`CommitTransform`) |
| `AddLayer { name, content, settings, select }` | `AddLayer::new`, `AddLayer::mesh` | layers, clipboard, fill, primitives, outer shell |
| `DuplicateLayer { layer }` | `AddLayer` of a copied `Layer` and its splats | layers |
| `RemoveLayer { layer }` | `RemoveLayer` | layers |
| `MoveLayer { layer, target, above }` | `SetLayerOrder::moving` | layers |
| `MergeLayer { src, dst }` | `MergeLayer` | layers |
| `ChangeLayer { layer, change }` | `SetLayer` | layers, crop, capture, outliner |
| `MoveScene { scene_move }` | `SetLayerTransforms::moving` | transform, level, measure |
| `SetUnits { per_meter }` | `SetUnits` | the app (walk scale) |
| `SetPluginData { key, layer, value }` | `SetPluginData`, `PluginDataEdit` | sandboxed plugins |

**Heavy kinds**

| Edit | Replaces | Why it isn't a primitive |
|---|---|---|
| `Paint { splats, weights, paint }` | `PaintSplats` | the colour is worked out per splat as it's applied: as `SetSplats` the plugin would read and send every painted splat's SH |
| `PaintFaces { faces, paint }` | `paint_faces` | the same, for mesh faces' vertices |
| `Deform { lattice }` | `DeformSplats` | resolves the selection when applied, and deforms it in parallel |
| `ApplyCrop { layer }` | `ApplyCrop` | deletes what the layer's crop leaves out, whatever is there when it's applied |
| `ReduceSh { layer, keep }` | `ReduceShBands` | shrinks the SH storage, which `SetSplats` can't |
| `MergeSplats { splats, sizes, weights, merged }` | `DecimateSplats` | see below |

`DecimateSplats` is in `ops/decimate`, so `gw-core` can't name it. What it does is
general, though. Each group of splats becomes one: the first splat of the group gets
the merged values, its SH is averaged from the group by weight, and the others are
deleted. Deduplication and clustering would need the same edit. So `MergeSplats`
belongs in `gw-core` with that meaning, and decimate makes one. This is the test for
every heavy kind: it has to be described without naming the feature that asked for it.
Its parameters follow the rules in [One shape on both sides](#one-shape-on-both-sides),
since a heavy kind's parameters (`Paint`, `Lattice`) grow the way its feature does.

`ChangeLayer` is the one decision with knock-on effects. `SetLayer { old, new }`
replaces the whole `Layer` today. That works natively, but `Layer` grows (transform,
colour adjustments, crop, mesh scene, nodes), and the WIT can't take a type that grows.
So the change says which part it sets:

```rust
pub enum LayerChange {
    Name(String),
    Visible(bool),
    Transform(Trs),
    Adjust(ColorAdjust),
    ContactShadows(ContactShadowSettings),
    Relit(bool),
    Crop(Option<Crop>),
    Capture(Option<CaptureRef>),
    NodeVisible { node: usize, visible: bool },
    NodeTransform { node: usize, local: Mat4 },
}
```

Each WIT function then sets one part. This fits "names for what grows" and "effects, not
parameters". Two edits made from the same document, such as a colour slider and a
rename, also no longer undo each other's change. Today, whole-layer `SetLayer`s made on
one revision and applied on another do.

`AddLayer` follows the same rule. It takes the new layer's content (`NewLayer`: splats
or a mesh scene) and a list of the parts set differently from `Layer::new`'s, not a
whole `Layer`. `DuplicateLayer` copies a layer, every part included, so a plugin
doesn't have to read each part (and a part added later is copied too) or send back the
layer's splats.

## One shape on both sides

An edit that holds a native type the WIT can't carry gives compiled-in plugins more than
sandboxed ones, which is the split this proposal removes. So every field of every
variant is one of:

- **indices and value buffers**: `Vec<u32>`, `SplatValues`, `SplatCloud`, and the
  `Splats` and `Faces` targets made of them;
- **plain maths**: `Mat4`, `Vec3`, `Quat`;
- **an enum that won't grow**, such as `SelectionMode` (set, add, subtract, intersect);
- **a type with a WIT counterpart that can grow**: a list of parts (`LayerChange`),
  or a resource with a setter per field;
- **a name**, for an enum that will grow (`PaintMode`, `Interpolation`, crop shapes).
  Natively it stays an enum; the WIT passes its name, checked when called.

A whole `Layer` breaks the rule, so `AddLayer` takes parts. Heavy kinds' parameters
are where it matters most. `Paint` has eight fields, a mode among them, and grows
with the paint tool. Natively it's a struct with a `Default`, built with `..`, as
`AGENTS.md` asks. In the WIT it's a `paint` resource with a constructor and a setter
per field, so a field added later is a method added later. `Lattice` is plain data
except `interpolation`, which crosses as a name. A `MeshScene` in `NewLayer::Mesh`
crosses as the `mesh-builder` formats already use.

A conventions test lists every type an `Edit` holds, each with its WIT counterpart or
the reason it needs none. A field of a new type fails it until the counterpart is
named.

## What an edit names

Edits name layers by index and splats by index, and are applied after they're made: a
job's, an answer from a sandboxed plugin a frame or more later, the edits in an open
step, a recorded macro. That's only sound while an index keeps meaning the same thing.

Mostly it does. A deleted splat is a flag and a removed layer stays in the list
(`Layer::removed`), so no edit renumbers anything. The exception is undo of `AddLayer`:
`Document::undo_add_layer` pops the layer and truncates the splats, so the next layer
added gets the same index and the same range of splats. An edit made before the undo and
applied after it lands on the new layer, with no error. This already holds for a
sandboxed plugin's answers, which are worked out against the document they meet.

Each `Named` carries the document and revision it was made against (`base`), and an
edit made against another document is refused. `History` keeps a short log of the
steps that shrank the layers or splats (undos of `AddLayer`), each with its revision and
the lengths left. `History::apply` refuses an edit that names an index at or past a length
that was cut after its base, and the app says so in the status bar. An edit made and
applied in one frame always passes, since nothing was undone between. A batch that adds a
layer and then edits it names it by the index it will get (the layer count at `base`,
plus one per layer the batch added before it), which the same check keeps sound.

Stable layer ids would fix the layers but not the splats, so the check above is needed
either way. They can come later on their own, if referring to layers by id proves
simpler for plugins. The base is also where "answers made on an older document
adjusted" (`sandboxed-plugins.md`, "Next phases") would start: the check refuses
an old edit, an adjustment would move it.

## For compiled-in plugins

Better:

- **Edits are built without the document.** No cloning `old` out of
  `ctx.document().layers()[index]`, no `Box::new` around parts of a batch, and no
  constructor that needs `&Document`. Code that only decides what to do no longer
  needs the document, so it gets simpler to call and to test.
- **Tests can compare edits.** A test can check that the crop tool asks for
  `ApplyCrop { layer: 0 }` without building a document and inspecting it afterwards.
  `undo_check.rs` can make random edits and check that applying, undoing and redoing
  each returns the document it started from. That covers every kind of edit at once,
  including ones added later.
- **One list of edits** for compiled-in plugins, sandboxed ones, the `automation` JS
  API, `gwcli` batches, and later recorded macros or shared sessions. A contributor
  learns one vocabulary, and the docs for it live on one enum.
- **Edits made earlier are applied the same way everywhere.** A job's result, an answer
  that arrives a few frames later and a step that stays open (see
  `sandboxed-plugin-gaps.md`) all say what to do and are resolved against the
  document they meet.
- **The gaps become a check.** A test in `app/conventions.rs` can require a WIT function
  for each variant, or an entry in a list of exceptions saying why there isn't one.

Worse:

- **No closures.** `SelectionChange::from_fn(.., |i, selected| ..)` becomes the plugin
  computing the indices itself, usually with `gw_core::parallel` (the same work, in the
  plugin's code instead of the constructor's). Helpers that worked out a selection
  from the document, like `select_layer` or `hide_selected_faces`, either return an
  `Edit`, or become edits of their own when they're general (`SetStates` with an
  index list that means "the selection").
- **"Nothing changes" is known later.** Constructors return `None` today, and some
  callers use that: crop reports how many splats it deletes, transform says "Already
  level". Where a plugin needs the count before applying, it computes it from the
  document, as the constructors do now. Where it doesn't, the app drops the edit when
  it's applied.
- **An edit can fail when it's applied**, for example on a layer removed in the
  meantime. Natively this can't happen within a frame, but a job's edit can meet it.
  The app says so in the status bar and adds nothing to the history.
- **A new kind of edit is a change to `gw-core`.** That's the one loss of openness: a
  fork or a compiled-in plugin can't invent one without touching the core. None does
  today. Every kind added is one sandboxed plugins could have too, which is the point.
  There's no escape hatch (an `Edit::Native(Box<dyn Command>)`): everything awkward to
  model would go through it, and each use would be an edit sandboxed plugins can't make.
  The app's own edits (walk scale's `SetUnits`) are edits like any plugin's.

## Performance

About the same as today:

- **Dispatch**: a `match` instead of a call through a vtable, which is negligible.
- **Payloads** are the same `Vec<u32>` indices, value buffers and `SplatCloud`s. They are
  moved into the enum, never copied or serialized. Only the sandbox boundary encodes
  them, and it copies them today anyway.
- **Undo memory** is unchanged: the commands keep the same `before` data.
- **Resolving when applied** is the same work at a different time. A native edit is
  applied in the frame it's made, and the document doesn't change while a job runs
  (`can_edit`), so native plugins see the same document either way.

Where it could cost:

- **Too few heavy kinds.** If paint were `SetSplats`, the plugin would read the SH of
  every painted splat, compute the new values and send them: one more buffer the size of
  the stroke, and a loop the plugin has to make parallel itself. Hence the heavy kinds.
  The rule is that a kind stays specific when the primitive would need an extra copy of
  the data or the parallel loop, and when the kind can be described without naming its
  feature.

Where it could gain: **edits can be merged**, such as a brush stroke's dabs, or a row of
changes to one layer property, into one undo step and one apply. GPU uploads gain little,
since `Dirty` already tracks which ranges of the splats and states changed. None of this
has been measured.

## In the WIT

- **Not a WIT `variant`.** A variant can't grow within 0.2, and `Edit` will grow with
  every feature. Each `Edit` variant gets its own `editing` function instead, which is
  what `editing` has now. Adding a variant adds a function, which is additive. The host
  turns each call into an `Edit` mechanically, and `gw-plugin-wasm`'s own `Edit` and
  its five commands go away.
- **Types that grow** (`Layer`, `LayerAdjustments`, the crop volume) cross as
  resources with methods, or as one function per part, as "resources, not records"
  says. `LayerChange` is how the native side matches that.
- **The step** in `sandboxed-plugin-gaps.md` is a list of edits that can be replaced
  until it's committed. With edits as data, the host can preview each kind cheaply: a
  layer's transform drawn on the GPU, a selection's tint. Today a preview needs an
  action of its own (`PreviewTransform`, `PreviewLattice`, `PreviewLayer`). An open
  step could replace all three, natively too.

## Requests and answers

Edits are only part of what `ToolAction` carries. The rest has the same problem in the
WIT, and it's half of what makes the native API the WIT's shape, so it belongs to this
design rather than after it. Two kinds of code cross today:

- **The plugin's own work**, run where the app chooses: a job's work, `FolderWork`,
  `ViewSink`, `BakeFinish`, `RefineThen`. These are fine as closures natively. The
  WIT already has their counterpart, an exported function run in a fresh instance with
  the bytes the plugin gave when asking (`start-job`, `run-job`). What's missing for
  sandboxed plugins is their inputs (views, a folder's files), not the shape.
- **What the app runs or fills in later, on the UI thread**: `JobOutput::then` and
  `FollowUp` (a closure given the editor's context once the job's edit is made), and
  `PickHandle`, `HitsHandle`, `ValuesHandle` (`Arc<Mutex>`s the app fills in a few
  frames later, which the plugin polls).

The second kind becomes requests and answers. The plugin asks for something as data,
with an id it chose. When the answer is in, the app tells the part of the plugin that
asked, which reads it:

```rust
/// Chosen by the plugin: says which request an answer is for.
pub struct RequestId(pub u64);

// What plugins hand the app: unmarked, like `Edit`.
pub enum Request {
    Pick { at: Pos2 },
    ComputeValues(ValuesRequest),
    Histograms(HistogramRequest),
    // ...
}

// What the app hands plugins: #[non_exhaustive], with methods per kind.
#[non_exhaustive]
pub enum Answer {
    Pick(Option<Vec3>),
    Hits(Vec<u32>),
    Values(Result<Vec<f32>, String>),
    Job(JobResult),
    // ...
}

// On `Tool` and `Panel`, with a default that ignores it:
fn answered(&mut self, id: RequestId, answer: Answer, ctx: &mut EditorContext);
```

`answered` is called on the UI thread with the editor's context, so it can make edits
and further requests, as `then` can now. Handles that are polled go, and with them the
`Mutex`es between the GPU's readback and the plugin.

In the WIT, `Answer` can't be a variant, since it grows. The guest exports one
`answered: func(id: u64, doc: borrow<document>) -> result<list<action>, string>`, in an
interface of its own, whose signature never changes. It reads the answer by calling in,
with one import per kind (`answers.values(id)`, `answers.pick(id)`), which grows
additively: "what the host must know, the plugin tells it by calling in", turned around.
A guest that never takes an answer leaves it to be dropped when the call returns.

Open:

- **A job's own result.** In the WIT it's bytes. Natively, bytes would make each plugin
  encode and decode what it hands itself. A value of a type the plugin names would need
  carrying through `Answer` without a downcast in plugin code, which `app/conventions.rs`
  forbids. Decide with two of the plugins that need it (outer-shell, capture, lighting,
  splats-to-mesh, attributes).
- **Menu items**, which hold no state between runs: whether they get answers, or ask
  through a panel.
- **Who gets an answer after the asker is gone**: a tool left, a panel closed. Dropping
  it is simplest. A job's edit is made either way, as now.

The previews in `ToolAction` (`PreviewTransform`, `PreviewLattice`, `PreviewLayer`) go
to the open step (see "In the WIT"), not to requests.

## Steps

1. Add `gw_core::edit` with `Edit`, `Named` and `LayerChange`, and
   `History::apply`, which makes the commands and checks an edit's base against the
   undos that shrank the document, and `ctx.edit` (`ToolAction::Edit`) for plugins to
   hand one over. Keep `execute` for now. Add the property test (apply, undo and redo
   return the document they started from) and the conventions test of what an `Edit`
   holds now, so every step after is checked by them. `SetSplats` waits for step 4 and
   `MergeSplats` for step 3, which bring the commands they're made from.
2. Move plugins over one at a time, starting with layers (8 places, most kinds of edit),
   and `Tool::take_pending` to hand over an edit. `Tool::receive_hits` waits for step
   4: the sandboxed host's tools answer it with commands of their own.
3. Move `JobOutput::command` to `edit`, and move decimate to `MergeSplats` (groups as
   flat lists: millions of small `Vec`s would cost more than the splats). A refined
   decimation is a `MergeSplats` of the groups whose kept splat stayed, each trained
   splat in no group alone, and a delete of what the refine dropped.
4. Point `gw-plugin-wasm` at `gw_core::Edit`, and delete its own edits. `Tool::receive_hits`
   then returns a `Named`, and paint, Select Similar and Transform Nodes make edits there. Add an
   `editing` function for each kind it lacks, shaped as "One shape on both sides"
   says (additive: a patch version each). A call's edits name the document the call saw
   as their base, handed over with `ctx.edit_named` once its answer comes; the host
   leaves out indices past the end, as the WIT promises, so `Splats::Indices` can stay
   strict for compiled-in plugins.
5. Make `Command` private to `gw-core`, remove `ToolAction::Execute` and
   `EditorContext::execute`, and add the conventions check that every `Edit` variant has
   its WIT function, or is listed with what it waits for: the mesh kinds (faces, nodes,
   a mesh layer) for plugins to read meshes, a layer's colour adjustment, contact
   shadows and crop for settings set by name (`sandboxed-plugin-gaps.md`, "Reshape
   before adding"), and a capture for plugins to read a dataset. `docs/plugins.md` and CHANGELOG.md's `**Breaking: ...**` line
   describe the move.
6. Requests and answers, one handle at a time: picks, hits and values first (their
   answers are app data), then `JobOutput::then` once a job result's type is decided.
   The WIT's `answered` export and its `answers` imports come with the first.

Until step 5, both APIs exist side by side, so each step is a commit on its own that
leaves everything working. Step 6 works the same way, handle by handle.
