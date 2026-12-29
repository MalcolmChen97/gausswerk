# Testing

[← Plugin guide](../plugins.md) · Compiled-in plugins

Most of a plugin can be tested without a window or a GPU:

| You're testing | Use |
|---|---|
| The algorithm, or a format | A `Document` or a cloud, built in the test |
| A panel, tool or menu item | [A `Session`](#on-a-session) |
| How it all works in the app | [The real app](#in-the-app) |
| A command's parameters | [`command_problems`](commands.md#its-parameters) |

For a sandboxed plugin, see [Your first plugin](first-plugin.md#when-it-doesnt-work).

## On a session

`gw_session::Session` is the app's own editing session, without the window. It gives your code the context
it gets in the app, and makes the edits it asks for, a job's too:

```rust
let mut session = Session::default();
session.open("test.ply".into(), document);

let left = session.run(|ctx| panel.run_action(ctx));

assert_eq!(session.document().unwrap().selected_count(), 1);
assert!(session.undo());
```

`left` is what only the app can do, such as a selection on the GPU, a notice, or moving the camera.

Add `gw-session` as a dev-dependency, from where `gw-plugin-api` comes. `thin_out_panel.rs` has tests like
this.

### Step by step

`Session::run` does two things: `Session::context`, then `Session::perform`. Call them yourself:

- for another camera;
- while something keeps edits from running;
- for a tool's `update`, whose `ToolContext` is made from the context.

## In the app

End-to-end tests run the real app with `egui_kittest`. They're in `crates/gausswerk/src/app/tests/`. Look at
`the_example_plugins_panels_and_menu_item_work`, and put yours behind your plugin's feature:

```sh
cargo test -p gausswerk --features gw-plugin-my-plugin
```

[The testing notes](../notes/testing.md) have more on these.

## Before you send it in

```sh
cargo xtask fmt
cargo clippy --workspace --all-targets --features gausswerk/gw-plugin-my-plugin
cargo xtask web cargo check -p gausswerk --features gw-plugin-my-plugin
```

The last one checks the web build, which is part of the app too. [Contributing](../../CONTRIBUTING.md) has the
rest.
