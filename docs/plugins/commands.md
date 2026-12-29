# Menu items and commands

[← Plugin guide](../plugins.md) · Compiled-in plugins

Both do something when the user asks. Which one?

- **A command** changes the document, and may have parameters. The app draws its panel, and recipes and
  `gwcli` can run it. Prefer it when you can.
- **A menu item** is for the rest: what needs the window, such as the camera or a dialog.

## Menu items

Implement `MenuItem`, and do the work in `run`. `halve_menu_item.rs` is a whole one.

Its `MenuAbout` has its `name`, its `menu` (`Menu::File`, `Edit` or `View`), a `group` and, if you like, a
`shortcut`.

**Grey it out** with `enabled`, and say what it waits for in `why_disabled`: "Select some splats first."
Where the reason depends on the document, use `why_not`.

| To | Use |
|---|---|
| Show a check mark | `checked`: `Some(on)` |
| Put it in a submenu | `submenu` |
| Give it more keys | `alt_shortcuts`, for other platforms' habits |
| Answer Ctrl+C, X or V | `clipboard`, as those aren't ordinary keys (`crates/plugins/clipboard`) |
| Offer it for a selection | `selection_bar`, which also puts it in the right-click menu |
| Put it on the tools rail | `role` and `icon`, as Crop does |
| Change its name | `refresh(&mut self)`, called every frame, to fetch a new one `about` can lend |

## Commands

A `Command` is data and a function. It needs no window, and draws nothing.

| Method | Says |
|---|---|
| `about` | Its id, name and place, as a `CommandAbout` |
| `params` | Its parameters |
| `defaults` | Their values to begin with |
| `check` | Why it can't run now, if it can't, and what it would make |
| `run` | What it does: an edit, or a job |
| `without_gpu` | For one that trains splats: what to give it to do without, as `gwcli` has no GPU |

### Its place

| `CommandPlace` | Puts it |
|---|---|
| `Menu` | In a menu, in a group of it |
| `Panel` | On the commands rail, by its role, with a panel the app draws |
| `Own` | Nowhere: your plugin has a panel of its own for it |

Icons and keys are given by name, such as `"arrows-in"` and `"shift+h"`. `gw_plugin_api::names` has them.

### Its parameters

A `Param` has an id, a name, a hint and a `ParamKind`: `Switch`, `Number`, `Count`, `Choice`, `Color`,
`Point` or `List`. It can be `advanced`, or matter only `when` another has some value.

Keep the values in a settings struct:

- `defaults` returns `to_values(&Settings::default())`.
- `run` reads them back with `from_values::<Settings>(values)`. They're all there, and checked.
- A test with `command_problems(&command)` finds where the struct and the parameters disagree.

### Running

`run` gets a `CommandInput`, with the document, its active layer and its counts, and makes a `Run`. There's
no editor context, so what only a window knows, such as where the camera looks, is a parameter.

Read `crates/plugins/edit-menu` for small ones, and `crates/plugins/decimate` for a large one.

<details>
<summary>A command with a panel of its own</summary>

Put the panel, and `gw-plugin-api`, behind a Cargo feature that's on by default. `gwcli` then takes the
crate without it. `crates/plugins/attributes` does, and its panel keeps the command's settings struct as
its state.

</details>

## Recipes

A `Recipe` is a file of commands to run one after another:

```json
{
  "recipe": 1,
  "steps": [
    { "command": "gausswerk.decimate/decimate", "with": { "percent": 25 } }
  ]
}
```

Run it with File → Run Recipe, where each command is an undo step, or with `gwcli run --recipe`.

- **It's all checked first**, so a misspelled parameter changes nothing.
- **A command that can't run** on the scene is left out, and the user is told.

In a test, `ReadyStep::run_on` runs one step on a document, and gives a `StepDone`.

## Frame hooks

Most plugins need none. A `FrameHook` is called every frame, whatever is open, to finish what something
else started. `gw-plugin-wasm` has one, in `answer.rs`.

| Method | Called | For |
|---|---|---|
| `frame` | After tools, panels and menu items | Making edits, and asking for answers |
| `after_frame` | After the frame's edits | Handing `doc.snapshot()` to another thread |
| `answered` | When an answer comes | [What it asked for](background.md#asking-and-hearing-back) |
| `on_events` | At the start of a frame | [What happened since](#events) |

A menu item can't get answers itself, so this is where it hears that its job ended.

For background work that ends in an edit, you don't need a hook: use [a job](background.md#jobs).

## Events

A frame hook's `on_events(&mut self, events)` hears what happened. Each is an `AppEvent`:

| Event | When |
|---|---|
| `Opened { name }` | Another scene became the document |
| `Closed` | The scene was closed |
| `Edited { name }` | An edit was made |
| `Undone { name }`, `Redone { name }` | It was undone, or redone |
| `Replaced { name }` | It was taken back for another in its place, as while a slider is dragged |
| `Saved { path }` | The scene was saved as a project |
| `ToolChanged { tool }` | Another tool was picked |

More may come, so keep a `_` arm. `replaces_document()` and `changes_document()` group them.

**There's no context here.** Note what you need, and act on it in your next `frame`. To tell a tool or
panel of yours, share an `Rc<RefCell<..>>` between them when you register them.

> Only want to know when a value worked out from the document is stale? The kit's `PerEdit` is simpler.

### Answering an edit with an edit

Make yours join the step it answers:

```rust
ctx.edit_named(Named { joins: true, ..Named::new(name, edit, doc) });
```

The two are then undone together. Yours isn't told as an event, so two plugins can't answer each other
forever. `SelectionStep` and `JobOutput` have `joins` too.

Don't answer `Undone`, `Redone` or `Replaced` with an edit: the user would lose what there is to redo.
