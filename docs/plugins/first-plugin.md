# Your first plugin

[← Plugin guide](../plugins.md)

You'll run a small plugin in the app, change it, and make it your own. It's written in Rust. For
Go or TypeScript, read this page for the ideas, then [Other languages](languages.md).

## 1. Get ready

You need [Rust](https://rustup.rs), this repository, and the target that plugins are built for:

```sh
git clone https://github.com/Mistale/gausswerk
cd gausswerk
rustup target add wasm32-wasip2
```

## 2. Build and run it

`plugins/starter` is a complete plugin in one file. Build it:

```sh
cd plugins/starter
cargo build --release --target wasm32-wasip2
cd ../..
```

Then start the app with it, from the repository's root:

```sh
GAUSSWERK_PLUGIN_DIR=plugins/starter/target/wasm32-wasip2/release cargo run
```

In PowerShell, set the variable first:

```powershell
$env:GAUSSWERK_PLUGIN_DIR = "plugins/starter/target/wasm32-wasip2/release"
cargo run
```

The app shows what the plugin wants to do and asks whether to allow it. Allow it, and open a scan.

## 3. Try what it adds

- **A menu item:** Edit → Select Faint Splats.
- **A panel:** Faint Splats, in the View menu, with a slider that says what counts as faint.
- **A tool:** Click Select, on the tools rail.

Ctrl+K finds all three by name.

## 4. See how it works

Open `plugins/starter/src/lib.rs`. A plugin is one type that implements `Plugin`, whose methods all
have defaults, so you write only those you need.

**`register` says what the plugin adds.** It runs once, when the plugin loads:

```rust
fn register(app: &Registrar) -> Result<(), String> {
    let item = app.add_menu_item("faint", "Select Faint Splats", names::menu::EDIT)?;
    item.set_description("Selects the splats fainter than the Faint Splats panel says.");
    app.add_panel("faint", "Faint Splats")?;
    // ...
    Ok(())
}
```

The first text is the item's id, which your other methods are handed. The second is the name users
see.

**`run_menu_item` does the work.** It reads the document, then asks for a selection:

```rust
fn run_menu_item(_id: String, doc: &Document) -> Result<(), String> {
    let mut faint = Vec::new();
    for (start, count) in chunks(doc.splat_count()) {
        let opacities = doc.opacities(start, count);
        // ... put the numbers of the faint ones in `faint`
    }
    selecting::select(&SplatSet::Indices(faint), SelectionMode::Set, "Select Faint Splats")
}
```

A scan can have millions of splats, so they're read a chunk at a time.

**`view` and `update` are the panel.** `view` lists the widgets, and the app draws them. When the user
moves the slider, `update` hears it, and `view` is asked again:

```rust
fn view(_panel: String, ui: &Ui, _doc: &Document) -> Result<(), String> {
    ui.slider("faint", "Faint below", *FAINT.lock().unwrap(), 0.0, 1.0);
    ui.button("select", "Select Faint Splats");
    Ok(())
}
```

**`input` is the tool.** It hears the pointer and the keys while the tool is active.

## 5. Change something

Add a line to `register`, before `Ok(())`:

```rust
item.set_role(names::role::CLEAN_UP)?;
item.set_icon(names::icon::CURSOR_CLICK)?;
```

Now the menu item is on the rail too, in the Clean up group.

Build again. To see the change without restarting the app, open Help → Plugins and choose Reload.
The app asks about the changed file, as it does for any update.

## 6. Make it yours

Copy the `starter` folder out of the repository, and change two files.

In `Cargo.toml`, give it your name, and take the SDK from GitHub, with the tag of a release:

```toml
[dependencies]
gausswerk-plugin = { git = "https://github.com/Mistale/gausswerk", tag = "vX.Y.Z" }
```

In `gausswerk.json`, say who the plugin is:

```json
{ "id": "you.my-plugin", "version": "0.1.0", "name": "My Plugin" }
```

**Choose the id with care.** Settings and data are kept by it, so it should never change. The same
goes for the ids of your menu items, panels and tools.

## 7. Install it

In Help → Plugins, choose Install plugin… and pick your `.wasm`, or drop it on the window. This is
what your users do too, on the desktop and on the web.

The app keeps installed plugins:

| Where | In |
|---|---|
| Windows and Linux | `plugins/`, next to the executable |
| macOS | `~/Library/Application Support/Gausswerk/plugins` |
| Web | The browser's storage for the site |

## What the sandbox means for you

- **It can't reach out:** no files, no network, none of the app's memory. It reads what the app
  lends it.
- **Its time and memory are limited.** A plugin that runs over, or crashes, is switched off, and the
  app carries on. Put slow work in [a job](sandboxed-background.md#jobs).
- **It remembers.** Its memory lasts while the app runs, so keep its state in statics, as the starter
  does with `FAINT`.

## When it doesn't work

- **It isn't in the app:** a plugin that doesn't load is skipped, and the app's log says why. An error
  returned from `register` does the same.
- **You want to print something:** `eprintln!` goes to the app's log, with the plugin's file name.
- **The web app won't start:** add `?safe` to the address, which starts it without plugins.

You can also test without the app: `cargo test` runs on your computer. Keep the logic in functions on
plain values, as the starter's `is_faint` is, since calls to the app panic there.

## Next

- [Menus, panels and tools](sandboxed-interface.md)
- [Reading and editing the scene](sandboxed-editing.md)
- `plugins/wasm-example`, which shows everything
