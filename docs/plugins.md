# Writing a plugin

Every tool, panel, menu item and file format in Gausswerk is a plugin, the built-in ones too.
They get no shortcuts: what a built-in plugin can do, yours can.

New here? Go straight to **[Your first plugin](plugins/first-plugin.md)**. It takes a working
example, runs it in the app and changes it.

## Which kind?

There are two kinds of plugin. **If others will install it, write a sandboxed one.**

| | Sandboxed | Compiled in |
|---|---|---|
| **Who can use it** | Anyone with Gausswerk: they install a `.wasm` file in Help → Plugins | Those who build the app with it, or get a build someone made |
| **Written in** | Rust, Go, TypeScript, or another language with WebAssembly component tools | Rust |
| **After an app update** | Keeps working while the contract's minor version stays the same | Has to be built again |
| **Can touch** | What the app lends it, and the user allows | Everything the app can |
| **Its interface** | Widgets it lists and the app draws | The same widgets, and egui |
| **Speed** | One thread, on data copied in, and GPU rules | Every core, on the document itself |

Compiled in suits what becomes a part of Gausswerk, an app of your own, and the few things the
sandbox can't do yet. [The list of those gaps](design/sandboxed-plugin-gaps.md) says which come
first. If one stops your plugin, open an issue.

## Three ideas both kinds share

1. **You read the document, and ask for changes.** A plugin never changes the scene directly. It
   asks for an edit, and the app makes it.
2. **Every edit can be undone.** You get that for free, as each edit is an undo step.
3. **Slow answers come later.** Work on the GPU or in the background is asked for now, and its
   answer arrives in a later call.

## Sandboxed plugins

Read the first page, then whichever you need:

| Page | For when you want to |
|---|---|
| [Your first plugin](plugins/first-plugin.md) | Build, run and change a small plugin |
| [Menus, panels and tools](plugins/sandboxed-interface.md) | Give your plugin an interface |
| [Reading and editing the scene](plugins/sandboxed-editing.md) | Select, edit, preview, and work with layers and meshes |
| [Jobs, files and the GPU](plugins/sandboxed-background.md) | Do slow work, open files, or add a file format |
| [Sharing your plugin](plugins/sharing.md) | Write its manifest, and know what users are asked to allow |
| [Other languages](plugins/languages.md) | Write it in Go, TypeScript or something else |

## Compiled-in plugins

| Page | For when you want to |
|---|---|
| [Getting started](plugins/compiled-in.md) | Set up the crate, here or in a repository of your own |
| [Tools](plugins/tools.md) | Work with the mouse in the viewport |
| [Panels](plugins/panels.md) | Add a page, a section or a command panel |
| [Forms](plugins/forms.md) | Fill a panel with sliders, lists and buttons |
| [Menu items and commands](plugins/commands.md) | Add one-click actions, or operations with parameters |
| [File formats](plugins/formats.md) | Open and save another kind of file |
| [Editing the document](plugins/editing.md) | Change the scene |
| [The editor context](plugins/context.md) | Look up what the app offers your code |
| [Jobs and answers](plugins/background.md) | Do slow work, and hear when it's done |
| [Working on the GPU](plugins/gpu.md) | Go over millions of splats, or draw them from a camera |
| [Drawing, settings and helpers](plugins/toolbox.md) | Draw in the scene, keep state, reuse the kit |
| [Testing](plugins/testing.md) | Test it, and send it in |

## Plugins to learn from

| Read | It shows |
|---|---|
| `plugins/starter` | The least a sandboxed plugin can be: a menu item, a panel and a tool |
| `plugins/wasm-example` | Everything a sandboxed plugin can do. The table at the top of its `lib.rs` says which file shows what |
| `plugins/scene` | A short, real one: the Scene's Units and Up Axis sections |
| `plugins/measure`, `plugins/primitives`, `plugins/view-menu` | Larger real ones: a whole tool, a command that makes layers, menu items |
| `crates/gw-plugin-example` | A small compiled-in plugin: a tool, panels, a menu item, formats, GPU filters and a job |
| `crates/plugins/*` | The built-in ones. This guide names one for what the example doesn't show |

## Find a topic

| Topic | Where |
|---|---|
| Across releases | [Getting started](plugins/compiled-in.md#across-releases) |
| In a repository of your own | [Getting started](plugins/compiled-in.md#in-a-repository-of-your-own) |
| Manifest | [Sharing your plugin](plugins/sharing.md#manifest) |
| Rights | [Sharing your plugin](plugins/sharing.md#rights) |
| Versions | [Sharing your plugin](plugins/sharing.md#versions) |
| Running a rule on the GPU | [Working on the GPU](plugins/gpu.md#running-a-rule-on-the-gpu) |
| Events | [Compiled in](plugins/commands.md#events), [sandboxed](plugins/sandboxed-editing.md#hearing-what-happens) |
| How the sandbox is built, and why | The crate docs of `crates/gw-plugin-wasm` |
| Every function, in full | Compiled in: `cargo doc -p gw-plugin-api --open`. Sandboxed: the comments of `crates/gw-plugin-wasm/wit/gausswerk.wit` |

## What plugins can't do yet

- **Render passes of their own:** a plugin can't run shaders on meshes or the image, nor compute
  passes with its own buffers.
- **Project formats, from the sandbox.**

New possibilities are added when a feature needs them. If yours does, open an issue.
