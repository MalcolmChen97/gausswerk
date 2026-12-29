# Jobs and answers

[← Plugin guide](../plugins.md) · Compiled-in plugins

A frame has only a few milliseconds. What takes longer runs in the background, and its result comes
later.

| Your work | Use |
|---|---|
| Is heavy, on the CPU | [A job](#jobs) |
| Is the same small rule for every splat | [The GPU](gpu.md) |
| Needs a file, a pick or a color | [Ask for it](#asking-and-hearing-back) |

## Jobs

`ctx.run_job` runs your closure on another thread. The app shows its progress, and Cancel.

```rust
let doc = ctx.document().snapshot(); // copies nothing
ctx.run_job("Remove Faint Splats", move |progress| {
    let edit = remove_faint(&doc, progress)?;
    Ok(JobOutput::edit("Remove Faint Splats", edit))
});
```

The edit is made when the job ends. The document can't change until then.

**What a `JobOutput` can hold:**

| | |
|---|---|
| `edit(name, edit)` | The edit to make |
| `message` | What it did, for the user |
| `warning` | What it left out, such as files that didn't read. It stays until closed |
| `hand_back(..)` | A closure to run on the UI thread, after the edit |

**If it fails**, return an error. Text turns into one with `?` or `.into()`, as does
`Message::new("..").with_details("..")`.

### Getting a result back to your panel

Use a kit `Slot`. The panel keeps one, and the job a clone:

```rust
let slot = self.threshold.clone(); // a `Slot<f32>`
let handle = ctx.run_job("Select Bright", move |progress| {
    let threshold = brightest_tenth(&colors, progress)?;
    let output = JobOutput {
        message: format!("Above {threshold}"),
        ..Default::default()
    };
    Ok(output.hand_back(move || slot.put(threshold)))
});
```

Read it in `ui`, with `slot.with(..)` or `take()`.

### Doing something when it ends

A job can't use the GPU. So ask to hear when it ends, and go on from there:

```rust
let id = RequestId::new();
self.selecting = Some(id);
ctx.ask(id, Request::JobEnded(handle));

// In `answered`, with the id kept:
if let Some(JobOutcome::Done(_)) = answer.job()
    && let Some(threshold) = self.threshold.take()
{
    ctx.select_by_filter(above(threshold), SelectionMode::Set, "Select Bright");
}
```

The answer is an `Answer::Job`, which holds how the job ended. The hand-back has run by then.

### Following it

The app shows a job's progress by itself. To know how it's going in your panel, the kit's
`widgets::PanelJob` follows the handle (`poll()` it every frame) and keeps how it ended. Read
`thin_out_panel.rs`.

### On the web

Jobs run in Web Workers there, which brings two rules:

- **Never share a `Mutex` between a job and your `ui`.** A browser traps a UI thread that waits for a
  lock. Use a `Slot` or a channel.
- **Use rayon for parallel loops**, never `std::thread`. In a loop the UI thread runs, don't lock a
  `Mutex`, or wait on a `OnceLock` or a channel: its pieces run on workers.

## Asking and hearing back

`ctx.ask(id, request)` asks for something, and `answered(id, answer, ctx)` gets the answer a few frames
later, with a context to act on it.

1. Make an id with `RequestId::new()`, and keep it.
2. Ask, from a tool's `update`, a panel's `ui` or a frame hook's `frame`.
3. In `answered`, check the id. Drop an answer you no longer wait for.

| `Request` | Asks for | Read the `Answer` with |
|---|---|---|
| `Pick { at }` | The surface point at a pixel | `pick()` |
| `Color { at, radius, lit }` | The color seen in a circle | `color()` |
| `Hits(filter)` | The splats [a rule](gpu.md#running-a-rule-on-the-gpu) keeps | `into_hits()` |
| `Values(shader)` | [A number per splat](gpu.md#a-number-per-splat) | `into_values()` |
| `JobEnded(handle)` | A job's end | `job()` |
| `OpenFiles { .. }` | Files the user picks | `into_picked()` |
| `OpenFolder { title }` | A folder, with all that's under it | `into_picked()` |
| `SaveFile { .. }` | Where to save a file | `into_file()` |

**Who gets the answer?** Whoever asked: the app notes it with `set_asker`. There are two exceptions:

- A tool that's no longer active gets none.
- Menu items get none. Have one open a panel that asks, or leave it to [a frame
  hook](commands.md#frame-hooks).

For picks under the pointer, use the kit's `SurfacePicker` or `PlanePicker`, and forward `answered` to
them. If a tool asks for two picks in one frame, only the newer is answered.

## Files the user picks

**Ask when the user does something.** A browser shows a dialog only just after a click or a key.

`OpenFiles` and `OpenFolder` answer with `Answer::Picked`, which holds a `PickedFiles`, or nothing if the
user cancelled:

- `files("images")` and `folders("images")` list one folder, to any depth.
- `open("images/left/0001.jpg")` gives a `PickedFile`, to read with `std::io::Read` and `Seek`.

**Read them in a job.** On the web, the UI thread can't wait for a file. You're never told where on the
disk they are.

`SaveFile` answers with a `FileTarget`. A job writes it, once, with `file.write(|out| ..)`.

In a test, `PickedFiles::of_folder(path)` makes one from a folder.

## Values that follow the document

For something worked out from the document and shown every frame, such as a count, use a kit `PerEdit`. It
works it out again only when the document changes, as for the plane in `height_panel.rs`.
