# Jobs, files and the GPU

[← Plugin guide](../plugins.md) · Sandboxed plugins

Each call of your plugin has a time limit. What takes longer is asked for, and its answer comes to
**`answered`** later.

Files named here are in `plugins/wasm-example/src`.

## How answers work

1. In a call, such as `run-menu-item` or `update`, ask for something. You get an **id**. Keep it.
2. Your call returns, and the app does the work.
3. The app calls `answered` with that id. Read the answer there.

The answer comes even if your panel has been closed since, or another tool picked.

| Ask with | Read with | You get |
|---|---|---|
| `requests.ask-hits` | `hits` | The splats a GPU filter keeps, unselected |
| `requests.ask-values` | `values` | A number per splat, worked out on the GPU |
| `requests.ask-color` | `color` | The color seen in a circle of the viewport (`color_tool.rs`) |
| `requests.ask-views` | `views` | [Pictures of the splats](#views-of-the-splats) |
| `requests.ask-files`, `ask-folder` | `picked` | [Files the user picks](#files-the-user-picks) |
| `requests.ask-save` | `save-to` | A place to save a file |
| `ask-ended`, on a job's handle | `job-ended`, `job-result` | [How a job ended](#hearing-that-its-done) |

In the SDK, `Plugin::answered` hears it, and `read_hits`, `read_values` and their like read it.

> Hits and values cover every layer, while a selection lies in the active one. Tell them apart with
> `document.layer-of`.

## Jobs

`start-job` runs your `run-job` in the background, with progress and Cancel.

The job works on **a snapshot of the document**, in **a fresh copy of your plugin**: it sees nothing
your plugin kept in memory. What it selects and edits is done when it finishes, as one undo step.

To keep that snapshot small, it leaves two things out unless you ask:

| The job needs | Ask with |
|---|---|
| Higher SH, for view-dependent color | `set-sh-rest` |
| The layers' meshes | `set-meshes` |

### Hearing that it's done

Call `ask-ended` on the job's handle. `answered` then reads how it went with `requests.job-ended`: its
`kind` (done, failed or cancelled), its `message` and its `details`.

The job's own copy of the plugin is gone by then. To pass on what it found:

1. in the job, `job-control.hand-back(bytes)`;
2. in `answered`, `requests.job-result` (`read_job_result` in the SDK).

### Telling the user

- **It left something out:** `job-control.warn`.
- **It failed:** return an error. Its first line is the headline, and the rest goes under Details.

### Jobs and the GPU

A job has no `answered`, so it can't ask the GPU itself. Either ask once you hear that it ended, or
call `select-by-filter` from `run-job`.

`isolated.rs` chains it all: a job finds the isolated splats, the GPU says how bright they are, and the
panel plots that.

## Files the user picks

A plugin can't open files by itself, but it can ask the user to pick some (`point_files.rs`):

- `ask-files` and `ask-folder` show the open dialog.
- `ask-save` shows the save dialog.

**Ask first thing in a call the user makes**, such as a menu item or a button, and once in each. A
browser shows a dialog only shortly after a click.

### Reading

A cancelled dialog answers with none. Otherwise you get `picked-files`:

- `files("images/left")` and `folders` list one folder. The SDK's `every_file` goes through them all.
- Open a file by its path there, and read it a piece at a time.

It never says where on the disk the files are.

For more than a little, use a job: start it in `answered`, and hand it the files with `job.give`.
`run-job` gets them with `job-control.given`.

### Saving

Write to the `save-target` a piece at a time, then call `files.save`. The file is saved whole or not at
all. A job gets the target with `job.give-target` and `given-target`.

What was picked can be kept while the app runs, but not between sessions.

## Views of the splats

`ask-views` has the app draw the splats from cameras of yours, in color or as depth (`seen_points.rs`).

1. **Set up a `view-request`.** Add each camera by where it is and looks (`add-camera`) or by its
   matrices (`add-camera-matrices`). Say which layers to draw, or only the selection.
2. **The app draws them** in the background, as a job the user can cancel.
3. **Read them in `answered`** with `requests.views`.

Read small ones right there, with the SDK's `read_view_colors`, `read_view_depths` and
`read_view_coverage`. Give larger ones to a job, with `job.give-views` and `given-views`. The app keeps
them outside your plugin's memory, up to a limit.

## File formats

Add a splat or mesh format in `register`, and the app opens and saves that kind of file (`points.rs`,
`meshes.rs`). Each call runs in a fresh copy of your plugin.

**Reading** is a piece at a time, from a `source` (a `Reader` in the SDK), so a big file needn't fit in
memory. Splats go to a builder in chunks, and a mesh scene is built part by part. `files.resolve`
fetches a file next to the one being read.

### Recognizing a file

| When | Use |
|---|---|
| Its first bytes tell | `set-magic` |
| They don't settle it | `set-sniffed`, and answer in `formats.sniff` or `sniff-mesh` |
| Both | Set both: your plugin is then started only for files that begin right |

For example, a binary STL may begin with `solid`, as a text one does, so it takes a look inside.

### Worth knowing

- **Something's missing**, such as a texture: say so with `mesh-builder.leave-out` rather than failing.
  The app warns the user.
- **Axes:** `set-y-up(false)` writes the scene in its own axes, instead of turned to +Y up.
- **Anti-aliasing:** `set-antialiased` and `antialiased` keep whether the scene was trained with it.
- **Materials:** a `material` you read is a copy. Change it and pass it to `add-material`, rather than
  making one like it, and it keeps what your plugin doesn't know of.
- **Textures** are numbers in materials, so add the scene's textures first, in their order.

## Making heavy work faster

Sandboxed code is slower than the same code compiled in, and its memory is limited. If yours decodes
files or goes over millions of splats:

1. **Let the GPU do it**, with `select-by-filter`, `ask-hits` or `ask-values`.
2. **Optimize for speed.** The examples use `opt-level = "s"`, for a small file. Use `opt-level = 3` in
   `[profile.release]`.
3. **Turn on SIMD**, in `.cargo/config.toml` in the plugin's folder:

   ```toml
   [target.wasm32-wasip2]
   rustflags = ["-C", "target-feature=+simd128"]
   ```

4. **Stream files** with `Reader`, rather than `Reader::read_all`, and hand splats over in chunks.
5. **Hand over each texture once it's decoded**, and free it. Decoded, a picture takes four bytes a
   pixel, many times its file's size.
