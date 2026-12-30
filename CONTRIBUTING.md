# Contributing to Gausswerk

Gausswerk aims at hundreds of features, written by many people. So features are kept apart: a
new one should touch its own crate and little else, and you don't need to know the whole
codebase to add one.

1. **[Set up](#setting-up)** and run the app.
2. **[Find your way](#finding-your-way)**: what to read for your change, and what to skip.
3. **[Put it in the right place](#where-a-change-goes)**.
4. **[Check it](#before-you-commit)** and commit, then run `cargo xtask check` before you push.

[docs/architecture.md](docs/architecture.md) shows how the parts fit together, on one page. The
rules in full are in [AGENTS.md](AGENTS.md), written for coding agents and as binding for
people.

For something to work on, start with the
[good first issues](https://github.com/Mistale/gausswerk/issues?q=is%3Aissue+is%3Aopen+label%3A%22good+first+issue%22).
The [roadmap](docs/notes/roadmap.md) has the rest of the open work, as notes.

## Setting up

```sh
cargo run                                       # the app
cargo run -p gw-cli -- --help                   # the command line
cargo xtask web serve --open                    # the web app
git config core.hooksPath .githooks             # checks each commit (once per clone)
```

- **Rust:** `rust-toolchain.toml` installs the right version the first time you run `cargo`.
- **Linux:** needs a few system libraries. On Debian and Ubuntu:
  `sudo apt-get install libxkbcommon-dev libwayland-dev libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev`.
- **Web build:** needs [trunk](https://github.com/trunk-rs/trunk). `cargo xtask web` installs the pinned nightly
  toolchain the first time: the app's threads need the standard library rebuilt.
- **Sandboxed plugins' tests:** need `rustup target add wasm32-wasip2`, and skip without it.
- **Gausswerk's own lints:** need `cargo install --locked cargo-dylint dylint-link`, and
  `cargo xtask check` skips them without it (CI doesn't). `cargo xtask lints` runs them, and
  installs the compiler's crates they're built on the first time.
- **In the editor:** VS Code shows clippy's findings when you save, and with dylint installed
  those of Gausswerk's own lints (`cargo xtask editor-check`, which `.vscode/settings.json` has
  rust-analyzer run). RustRover runs only `cargo check` or clippy by itself: choose clippy in
  Settings | Rust | External Linters, and run `cargo xtask lints` for the rest.
- **Windows:** if a build fails with "paging file too small" (os error 1455), use fewer jobs:
  `cargo build -j 4`.
- **The project's own commands**, `cargo xtask ..`, are a small Rust program (`xtask/`), so they
  run in any shell. Run them from the repository's root; `cargo xtask` lists them.

## Finding your way

Three things hold everywhere:

1. **The document is plain data** (`gw-core`'s `Document`), and only an `Edit` changes it. That's
   what makes every change undoable.
2. **Plugins ask, the app does.** A tool, panel or menu item calls `ctx.edit(name, edit)`, and
   the app applies it at the end of the frame.
3. **The GPU's copy follows by itself.** A feature that edits splats has nothing to upload.

Then read what your change needs, and leave the rest:

### A tool, panel or menu item

1. The example, `crates/gw-plugin-example/src`: `probe_tool.rs` (a tool), `notes_panel.rs` (a panel) and
   `halve_menu_item.rs` (a menu item).
2. [The plugin guide](docs/plugins/compiled-in.md) and [the UX grammar](docs/ux-grammar.md).
3. A built-in one: `crates/plugins/select` (tools), or `crates/plugins/crop` (a menu item and a section).

You can ignore the app, the renderer and sandboxed plugins.

### A file format

1. `crates/gw-io/src/ksplat.rs`, a reader, and the list in `crates/gw-io/src/lib.rs`.
2. `crates/plugins/formats`, which gives it to `gwcli` as well.

You can ignore undo, the interface and the renderer.

### A kind of edit

1. [Editing the document](docs/plugins/editing.md): a `Batch` of the edits there are may do.
2. `crates/gw-core/src/edit.rs`.

Sandboxed plugins should get it too, or a reason why not: a test asks.

### Something else

| You're changing | Read first |
|---|---|
| How splats or meshes look | The module docs of `crates/gw-render/src/lib.rs` and `scene.rs`, and the top of `splat.wgsl` |
| The window, its panels, shortcuts | `crates/gausswerk/src/app/frame.rs` (what a frame does, in order), and [the UX grammar](docs/ux-grammar.md) |
| What's selected or active, saved or not | `crates/gw-session/src/lib.rs`. What the app says to the user is in `app/editing.rs` |
| What sandboxed plugins can do | [Sandboxed plugins](docs/plugins.md#sandboxed-plugins), `crates/gw-plugin-wasm/wit/gausswerk.wit`, and [the gaps](docs/design/sandboxed-plugin-gaps.md) |

`crates/gw-plugin-wasm` and `crates/gw-render` are among the largest crates, and most
features need neither.

## Where a change goes

```mermaid
flowchart LR
    what{What are<br>you adding?}
    what -->|a plugin for others to install| own(a repository of your own,<br>from plugins/starter)
    what -->|a tool, panel, menu item,<br>file format or GPU filter| plugin(crates/plugins/name)
    what -->|an algorithm| who{Who runs it?}
    who -->|one plugin| module(a module of that plugin,<br>without egui)
    who -->|more than one crate| ops(crates/ops/name)
    what -->|code that plugins share| kit(gw-plugin-kit)
    what -->|something the plugin API<br>can't do yet| api(gw-plugin-api,<br>then your feature on top)
    what -->|splats, layers, selection, undo| core(gw-core)
```

- **A plugin crate** is named `gw-plugin-<name>` and wired up in a few lines: see
  [The shape of a plugin](docs/plugins/compiled-in.md#the-shape-of-a-plugin).
- **It depends on `gw-plugin-api` and `gw-plugin-kit` only** (plus `gw-io` or `ops/*` crates if
  it needs them), never on another plugin or the app.
- **An `ops/*` crate** is named `gw-op-<name>` and builds on `gw-core` alone.
- **A `gpu/*` crate** is named `gw-gpu-<name>`: a feature's work on the GPU, on `gw-gpu` and
  `gw-render`. The app runs it when a plugin asks, as plugins don't get the device.

Tests in `crates/gausswerk/src/app/conventions.rs` check these rules and others, and their
messages say what to do instead. Rules about the code itself are lints, in `lints/src/`, a file
each that says what the rule asks and why. Where code has to break one, say so on the spot:
`#[expect(plugin_global_state, reason = "..")]`.

Some rules are easy to break without noticing:

- **Every edit goes through a command** (`gw_core::Edit`), so it can be undone.
- **The web is a target.** Write parallel loops with rayon, never `std::thread`, and never share
  a `Mutex` between the UI thread and a job. AGENTS.md, "Gotchas", has the rest.
- **The plugin API has to be able to grow** without breaking plugins:
  [Across releases](docs/plugins/compiled-in.md#across-releases) says how. A change that breaks them anyway
  needs a `**Breaking: ...**` line in `CHANGELOG.md`.
- **The sandboxed plugins' contract** (`gw-plugin-wasm/wit/gausswerk.wit`) only grows within its
  minor version, and every change bumps its patch version.

## Before you commit

| Run | When |
|---|---|
| `cargo xtask fmt` | To format the code and group its imports. |
| `cargo xtask check quick` | For each commit: formatting, clippy and Gausswerk's own lints. |
| `cargo test -p <crate>` | For each commit: the crates you changed. If many others build on one (gw-core, the plugin API or kit, gw-render), also the app: `-p gausswerk`. |
| `cargo xtask check` | Before you push, once for all your commits: everything CI checks, and the GPU tests. It takes some minutes. |
| `cargo xtask sync` | After changing dependencies or what a plugin says of itself: remakes the license notices, the list of features and the built-in items' ids. `cargo test` remakes the last two as well, failing once to say so. |

CI has no GPU and skips the GPU tests, so run those yourself. Some calls, such as
`std::thread::spawn`, are lints too: `lints/src/calls.rs` has them, with each one's reason.

## Tests

| You're testing | How |
|---|---|
| An algorithm | A unit test next to the code, on a `Document` or a cloud. |
| A tool, panel or menu item | On a `gw_session::Session`, with no window or GPU: [Testing](docs/plugins/testing.md) in the plugin guide. |
| The whole app | With `egui_kittest`, in `crates/gausswerk/src/app/tests/`, behind your plugin's feature. |
| A file reader | Also in `crates/gw-io/tests/malformed_files.rs`: broken files are refused, not a crash. |

GPU tests share one device (`harness()` in the app's tests, `gw_gpu::testing::device()`
elsewhere) and never create their own, which can deadlock. [docs/notes/testing.md](docs/notes/testing.md) has the rest,
with the tests on real scenes.

## Docs

- **Comments** say why, next to the code, above all what doesn't work and why. The rules are in
  `.claude/skills/code-comments/SKILL.md`.
- **`CHANGELOG.md`** gets a line under "Unreleased", written for users: what they can do, not how
  it's done. A commit that needs none says so in its message: `Changelog: none (why)`.
- **[docs/features.md](docs/features.md)** is made from the plugins' `about()`: give a new tool,
  panel or menu item a `description` (its tooltip) and, if there's more to say, a `help`. Then
  run `cargo xtask sync`, or the tests twice.
- **[docs/plugins.md](docs/plugins.md)** follows the plugin API, and the
  [roadmap](docs/notes/roadmap.md) what your change finishes or leaves open.

## Commits

One change per commit, with a subject of the form `Area: what changed`
(`Measure: from a plane`, `gw-io: readers tested against broken files`) and a body that
says why, when that isn't obvious.

Send changes as a pull request from a fork. For something large, or a change to the plugin API,
open an [issue](https://github.com/Mistale/gausswerk/issues) first, so the approach is agreed on
before you've written it.

## License

Gausswerk is MIT-licensed, and what you contribute is too (see the README). New
dependencies must have a permissive license (`cargo deny check licenses` enforces the list
in `deny.toml`). Never copy code from the original Inria 3DGS repositories
(graphdeco-inria/gaussian-splatting, diff-gaussian-rasterization) or their forks: their
license allows non-commercial research only. Their published maths and file layouts are
fine to use. Code copied from a permissive project keeps its copyright notice in a comment.
