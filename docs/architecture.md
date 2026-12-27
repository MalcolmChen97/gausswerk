# Architecture

How Gausswerk is put together, on one page. For where a change of yours goes, see
[CONTRIBUTING.md](../CONTRIBUTING.md); for writing a plugin, [plugins.md](plugins.md).

## The idea

- **One document.** The splats, layers and selection are plain data in `gw-core`, which knows
  nothing of windows or GPUs.
- **Every feature is a plugin.** The tools, panels, menu items and file formats that come with
  the app use the same API as anyone else's. The app doesn't know them by name.
- **Every change is an edit.** So every change can be undone, whichever plugin made it.

## The crates

An arrow means "depends on". Arrows that follow from others are left out: the app uses
`gw-core` too.

```mermaid
flowchart TD
    app["gausswerk<br>the app: window, panels, viewport"]
    cli["gw-cli<br>gwcli, the command line"]
    plugins["plugins/*<br>the built-in features"]
    wasm["gw-plugin-wasm<br>runs sandboxed plugins"]
    session["gw-session<br>open document, undo history"]
    render["gw-render<br>draws with wgpu"]
    gpuwork["gpu/*<br>features' work on the GPU"]
    gpu["gw-gpu<br>what GPU work builds on"]
    kit["gw-plugin-kit<br>helpers for plugins"]
    api["gw-plugin-api<br>what a plugin can do"]
    headless["gw-plugin-headless<br>its part without a window"]
    io["gw-io<br>file formats"]
    ops["ops/*<br>shared algorithms"]
    threads["gw-threads<br>background work"]
    core["gw-core<br>the document and its edits"]
    maths["gw-maths<br>shared maths"]

    app --> plugins & wasm & session & gpuwork
    gpuwork --> render
    cli --> plugins
    plugins --> kit & io & ops
    wasm --> kit & threads
    kit --> api
    session --> api
    api --> headless
    headless --> core
    render --> core & gpu
    io --> core
    ops --> core
    core --> maths
```

| Crate | Purpose |
|---|---|
| `gausswerk` | The app: its window, panels and viewport, on the desktop and the web. |
| `plugins/*` | The built-in tools, panels, menu items and formats, a crate each. |
| `gw-plugin-api` | The contract: the traits a plugin implements and what it can ask of the app. |
| `gw-plugin-headless` | The part of the contract that needs no window, file formats and commands, for `gwcli` too. |
| `gw-plugin-kit` | Helpers on top of the API: widgets, surface pickers, gizmos, overlays. |
| `gw-plugin-wasm` | Runs sandboxed plugins: WebAssembly components loaded at start-up. |
| `gw-plugin-example` | A small plugin to start from (`cargo run -p gausswerk --example with_plugin`). |
| `gw-session` | The editing session: the open document, its undo history, what's active. No window or GPU. |
| `gw-core` | The data model: splats, layers, selection, edits. No window or GPU. |
| `gw-maths` | Maths that both kinds of plugin share. |
| `gw-io` | Reads and writes splats, meshes, projects, COLMAP captures, pictures and video. |
| `gw-render` | Draws splats and meshes, and sorts the splats on the GPU. |
| `gpu/*` | Features' work on the GPU, which the app runs for the plugins that ask: baking light into splats, training them against views, previewing paint strokes. |
| `gw-gpu` | What GPU work builds on: reading buffers back, sorting, a test device. |
| `ops/*` | Algorithms that more than one crate runs: meshing, decimation, collision. |
| `gw-threads` | Background work on threads, or Web Workers in the browser. |
| `gw-cli` | `gwcli`, the command line. |

## What happens when you edit

A plugin never changes the document itself. It asks, and the app does it at the end of the
frame, so one plugin's edit can't change the scene while another is being drawn.

```mermaid
sequenceDiagram
    participant P as Plugin
    participant A as App
    participant S as Session
    participant G as GPU copy
    P->>A: ctx.edit("Hide", edit)
    Note over A: waits for the end of the frame
    A->>S: apply the edit
    Note over S: changes the document,<br>keeps what undo needs
    A->>G: bring up to date
    A->>P: next frame: "Hide" was done
```

In the code: `crates/gw-core/src/edit.rs` (what an edit can be),
`crates/gw-session/src/lib.rs` (applying and undoing it) and
`crates/gausswerk/src/app/frame.rs` (everything a frame does, in order).

Deleting only marks splats as deleted, which keeps undo cheap. They're left out when a file is
exported.

## Two kinds of plugin

```mermaid
flowchart LR
    subgraph inside [Compiled into the app]
        builtin(Rust crate)
    end
    subgraph outside [Installed by the user]
        guest(.wasm file<br>Rust, Go, ...) --> sandbox(Sandbox)
    end
    builtin --> registry(Plugin API)
    sandbox --> registry
    registry --> shell(Tools, panels, menus,<br>formats, jobs)
```

Both reach the app through the same API. Write a sandboxed one for others to install, and a compiled-in one
for what becomes a part of the app:
[Compiled in or sandboxed](plugins.md#compiled-in-or-sandboxed) compares them.

## Further reading

| To learn about | Read |
|---|---|
| Writing a plugin | [plugins.md](plugins.md) |
| How the interface is structured, and why | [ux-grammar.md](ux-grammar.md) |
| Tests | [notes/testing.md](notes/testing.md) |
| Open work | [notes/roadmap.md](notes/roadmap.md) |
| The architecture's rules in full | [AGENTS.md](../AGENTS.md) |
