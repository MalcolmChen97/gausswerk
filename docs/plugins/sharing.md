# Sharing your plugin

[← Plugin guide](../plugins.md) · Sandboxed plugins

A sandboxed plugin is one `.wasm` file. Send it to someone, and they install it in Help → Plugins →
Install plugin…, or drop it on the window.

A plugin with the id of one already installed replaces it, once the user allows it.

## Manifest

The manifest says who the plugin is, and why it wants what it asks for. The app reads it without
running the plugin. In Rust, write it as `gausswerk.json`, beside `Cargo.toml`:

```json
{
  "id": "you.trees",
  "version": "1.2.0",
  "name": "Trees",
  "description": "Finds trees in a scan and selects them.",
  "homepage": "https://example.com/trees",
  "rights": {
    "edit": "Deletes the trees it finds, if you ask it to.",
    "jobs": "Looks for trees in the background."
  }
}
```

Then one line in `lib.rs` builds it in:

```rust
gausswerk_plugin::manifest!("gausswerk.json");
```

| Field | | What it is |
|---|---|---|
| `id` | Required | `author.plugin`: lowercase letters, digits, `-` and `_`, in two or more parts joined by dots, 64 characters at most |
| `version` | Required | Letters, digits, `.`, `-` and `+`, such as `1.2.0` |
| `name` | Required | What the app calls it, 64 characters at most |
| `description` | Optional | Shown in Help → Plugins, 500 characters at most |
| `homepage` | Optional | An `http(s)` address, shown there too |
| `rights` | Optional | Why it wants each [right](#rights), 300 characters each |

**Never change the id.** The plugin's settings, its data in projects and what the user allowed are kept
by it. It can't be that of a plugin built into the app.

A plugin without a manifest, or with a wrong one, isn't loaded, and the log says why. Unknown fields
are skipped.

<details>
<summary>Adding it without the Rust SDK</summary>

It's a custom section of the component, named `gausswerk:manifest`, that holds the JSON. Add it with
your linker or `wasm-tools`, or append it after the build, as `plugins/wasm-go/cmd/add-manifest` and
`plugins/wasm-js/build.mjs` do.

</details>

## Rights

Before a plugin first runs, the app lists what it can do and asks the user to allow it.

**The list comes from what the plugin imports**, not from what it says about itself. With the SDK,
that's only the functions it calls. The manifest's `rights` can explain a right, but not grant one.

| Right | Key | The user is told it can |
|---|---|---|
| The scene | `scene` | Read the open scene, select, color splats in the view, show notices, pick tools, panels, layers and views, and put text on the clipboard. Every plugin has this one |
| Editing | `edit` | Change the scene: splats, layers, and the data kept in it |
| Jobs | `jobs` | Work in the background, without a time limit, on a copy of the splats |
| Nearby files | `files` | Read the files next to one opened with its formats |
| Dialogs | `dialogs` | Ask for files and folders to read, and where to save: only what the user picks |

What's allowed is kept with a hash of the file. So an update is asked about again, with any new
rights marked.

### Which functions bring which right

| Imported | Right |
|---|---|
| `host`, `selecting`, `tool-control`, `app-control`, and `requests` but its dialogs | `scene` |
| Any of `editing` | `edit` |
| `job-control.start-job`, and `registry`'s `add-command` if the plugin exports `commands` | `jobs` |
| `files.resolve` | `files` |
| `requests`' `ask-files`, `ask-folder` and `ask-save` | `dialogs` |
| `splat-io` and `mesh-io` | None: a format only gets the file the user opens or saves |
| The rest of `registry`, `widgets`, `viewport`, `views` and `types` | None |
| WASI, from a language's runtime | None: it's given only stderr, the time, random numbers, and a filesystem with no folders |

`wasm-tools component wit plugin.wasm` shows what yours imports.

## Versions

Plugins are built for a version of **the contract**, the WIT file, not for a version of the app.

| Built for | Loads in an app with |
|---|---|
| 0.3.x | That version, or a later 0.3 |
| 0.1 or 0.2 | None that has 0.3; the log says so |

Within 0.3 the contract only grows: new functions, types and names, but nothing taken away or changed.
So a plugin that works today keeps working until the next minor version.

## Languages other than Rust

See [Other languages](languages.md).
