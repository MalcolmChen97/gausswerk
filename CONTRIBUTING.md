# Contributing to Gausswerk

Gausswerk aims at hundreds of features, written by many people, so most of what follows is
about keeping features apart: a new one should touch its own crate and little else.

The rules in full are in [AGENTS.md](AGENTS.md) (written for coding agents, and as binding
for people). How to add a feature through the plugin API is in
[docs/plugins.md](docs/plugins.md). How each existing area works is in its code: module
docs, and comments where the reason for a choice isn't obvious. Open work is in
[docs/notes/roadmap.md](docs/notes/roadmap.md).

## Setting up

- Rust stable. `rust-toolchain.toml` installs it, with rustfmt, clippy and the
  `wasm32-unknown-unknown` target, the first time you run `cargo`.
- For the sandboxed-plugin tests: `rustup target add wasm32-wasip2` (without it those tests
  skip themselves).
- For the web build: [trunk](https://trunkrs.dev). The threaded web build
  (`crates/gausswerk/trunk-threads.sh`) installs the nightly it needs on first use.
- On Windows, a full build can run out of virtual memory ("paging file too small", os
  error 1455): build with fewer jobs (`cargo build -j 4`).

`cargo run` starts the app, `cargo run -p gw-cli -- --help` the command line, and
`cd crates/gausswerk && trunk serve --open` the web app.

## Finding your way

You don't need the whole codebase to change a part of it. This much holds everywhere:

1. The document (`gw-core`'s `Document`) is plain data. Everything else reads it, and only
   an `Edit` changes it, which is what makes every change undoable.
2. A tool, panel or menu item never edits it directly: it asks the app through the context
   it's handed (`ctx.edit(name, edit)`), and the app does what was asked at the end of the
   frame.
3. The GPU's copy follows the document by itself: a feature that edits splats has nothing
   to upload.

Then read what your change needs, and leave the rest:

| You're changing | Read first | You can ignore |
|---|---|---|
| A tool, panel or menu item | `crates/gw-plugin-example`: `src/probe_tool.rs` (a tool), `src/notes_panel.rs` (a panel), `src/halve_menu_item.rs` (a menu item). Then `docs/ux-grammar.md`, and a built-in: `crates/plugins/select` (tools), `crates/plugins/crop` (a menu item and a section) | The app (`crates/gausswerk`), the renderer, sandboxed plugins |
| A file format | `crates/gw-io/src/ksplat.rs` (a reader), `crates/gw-io/src/lib.rs` (the list `gwcli` reads too), `crates/plugins/formats` | Undo, the UI, the renderer |
| A kind of edit | "Editing the document" in `docs/plugins.md`: a `Batch` of those there may do. Then `crates/gw-core/src/edit.rs`. Sandboxed plugins get it too, or a reason why not (a test asks) | The app, the renderer |
| How splats or meshes look | The module docs of `crates/gw-render/src/lib.rs` and `scene.rs`, and the top of `splat.wgsl` | Plugins of both kinds, but for the panel with its setting |
| The window, its panels, shortcuts | `crates/gausswerk/src/app/frame.rs` (what a frame does, in order), `docs/ux-grammar.md` | The renderer, sandboxed plugins |
| What's selected or active, saved or not | `crates/gw-session/src/lib.rs` | The app, but for what it says to the user (`app/editing.rs`) |
| What sandboxed plugins can do | "Sandboxed plugins" in `docs/plugins.md`, `crates/gw-plugin-wasm/wit/gausswerk.wit`, `docs/design/sandboxed-plugin-gaps.md` | The renderer, the other plugins |

`crates/gw-plugin-wasm` and `crates/gw-render` are among the largest crates, and most
features need neither. Rules you'd break without knowing are mostly checked by tests, whose
messages say what to do instead.

## Where a change goes

| You're adding | It goes in |
|---|---|
| A plugin for others to install, not a part of the app | A repository of your own: a sandboxed plugin, started from a copy of `plugins/starter` ("Compiled in or sandboxed" in `docs/plugins.md`). |
| A tool, panel, menu item, file format or GPU filter | A plugin crate of its own in `crates/plugins/` (`gw-plugin-<name>`, also its Cargo feature), an optional dependency of `crates/gausswerk` listed in its `builtin-plugins` (a test says what a new one lacks), which its build script registers. Start from `crates/gw-plugin-example`. |
| Its algorithm | A module of that plugin crate that doesn't use egui (like `plugins/fill/src/fill.rs`). |
| An algorithm more than one crate runs (the CLI, the app, another crate's tests) | A crate of its own in `crates/ops/` (`gw-op-<name>`), on `gw-core` alone. |
| Code two plugins share, or a plugin and the app | `gw-plugin-kit`, written on the plugin API's public items. |
| Something a plugin can't do through the API yet | A new seam in `gw-plugin-api`, in a change of its own, then the feature on top. |
| Data model: splats, layers, selection, commands | `gw-core`. A module there that only one plugin uses belongs in that plugin. |

A built-in plugin depends on `gw-plugin-api` and `gw-plugin-kit` only (plus `gw-io` or
`ops/*` crates if it needs them), never on another plugin or on the app. The test
`builtin_plugins_keep_to_the_plugin_api` fails if it does, and its neighbours in
`crates/gausswerk/src/app/conventions.rs` check the other rules a test can (which
libraries plugins link, no globals in plugin code, the plugin guide covering the API, ...).
Each list of exceptions there gives a reason per entry.

Some rules are easy to break without noticing:

- **Every edit goes through a command** (`gw_core::Edit`), so it can be undone.
- **Keep the plugin API growable.** A struct plugins build gets a constructor or `Default`,
  and built-in plugins fill it with `..` from that. An enum the app hands plugins that may
  grow is `#[non_exhaustive]`. See "Across releases" in `docs/plugins.md`. CI compares the
  API and what it re-exports with the last release (`scripts/semver.sh`, on `cargo-semver-checks`): a change that
  breaks plugins anyway needs a `**Breaking: ...**` line in `CHANGELOG.md`.
- **The sandboxed-plugin contract (`gw-plugin-wasm/wit/gausswerk.wit`) only grows** within
  its minor version, and every change bumps its patch version. `tests/compat.rs` checks it.
- **The web is a target.** Write parallel loops with rayon, never `std::thread`. Never
  share a `Mutex` between the UI thread and a job. Keep GPU buffers within per-device
  limits. AGENTS.md, "Gotchas", has the rest.

## Before you commit

CI (`.github/workflows/ci.yml`) runs its checks on pushes to main and on pull requests, on
Linux and without a GPU, so the GPU tests skip there. Run them yourself before you push,
the tests with a GPU: `scripts/check.sh` runs the same steps (in Git Bash on Windows;
`scripts/check.sh quick` for formatting and clippy only). Run `scripts/fmt.sh` first to fix
what the formatting check finds: `cargo fmt`, then the imports grouped (std, other crates,
this crate) by a pinned nightly rustfmt it installs on first use.

Two git hooks check each commit once enabled, with `git config core.hooksPath .githooks`:
`pre-commit` that the code is formatted, `commit-msg` that a change to the plugins, the
plugin API, the kit or the sandboxed plugins' contract comes with its `CHANGELOG.md` line
(see "Docs" below).

Clippy also stops some calls `clippy.toml` lists, such as `std::thread::spawn` (the web
has none), each with its reason. Code that has to make one says why with
`#[expect(clippy::disallowed_methods, reason = "...")]`.

If you changed dependencies, also remake the notices the app shows with `scripts/sync.sh`
(`check.sh` fails until you do). It also builds the sandboxed plugins built into the app,
which the pre-commit hook does for you when their files change.

## Tests

- Unit tests sit next to the code. Most features can be tested with no GPU or UI: a panel's,
  tool's or menu item's code on a `gw_session::Session`, the app's own editing session
  ("Testing" in `docs/plugins.md`), an algorithm on a `Document` or a cloud.
- End-to-end tests drive the real app with `egui_kittest`. They live in
  `crates/gausswerk/src/app/tests/`, one module per area. Put yours behind your plugin's
  feature.
- GPU tests must use the shared device (`harness()` / `harness_with()` in the app's tests,
  `device()` in gw-render's), never create their own: on NVIDIA, Vulkan devices created
  side by side deadlock now and then.
- Tests on real scenes are `#[ignore]`d and driven by `GAUSSWERK_TEST_*` variables. See
  `docs/notes/testing.md`.
- A new file reader goes into `crates/gw-io/tests/malformed_files.rs` too, which checks
  that broken files are refused rather than crashing the app.

## Docs

- Explain a non-obvious choice in a comment next to its code, above all what was tried and
  didn't work. Update `docs/plugins.md` when the plugin API changes, and
  `docs/notes/roadmap.md` with what your change finishes or leaves open. What gets a
  comment and how it's worded: `.claude/skills/code-comments/SKILL.md`.
- Add a line to `CHANGELOG.md` under "Unreleased", in the section it belongs to (Added,
  Changed, Plugin API, Sandboxed plugins, Fixed). Write it for users: what they can do now,
  not how it's done. A commit that needs none (tests, a change nobody sees) says so in
  its message with a line `Changelog: none (why)`.

## Commits

One change per commit, with a subject of the form `Area: what changed`
(`Measure: from a plane`, `gw-io: readers tested against broken files`) and a body that
says why, when that isn't obvious.

## License

Gausswerk is MIT-licensed, and what you contribute is too (see the README). New
dependencies must have a permissive license (`cargo deny check licenses` enforces the list
in `deny.toml`). Never copy code from the original Inria 3DGS repositories
(graphdeco-inria/gaussian-splatting, diff-gaussian-rasterization) or their forks: their
license allows non-commercial research only. Their published maths and file layouts are
fine to use. Code copied from a permissive project keeps its copyright notice in a comment.
