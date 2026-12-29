# Forms

[← Plugin guide](../plugins.md) · Compiled-in plugins

A form is a panel written as a list of widgets. You say what's in it, and the kit lays it out like the
built-in panels, with labels in a column, units, tooltips and ↺.

Use forms for panels, a section's row and tools' options.

## A first form

```rust
fn ui(&mut self, ui: &mut egui::Ui, ctx: &mut EditorContext<'_>) {
    form::show(ui, |form| {
        form.slider("Keep", (&mut self.keep, 50.0), 0.0..=100.0)
            .unit(" %")
            .hint("How many of the splats stay.");
        form.xyz("Center", &mut self.center).headed();
        form.xyz("Size", (&mut self.size, Vec3::ONE)).unit(" m");
        if form.button("Center on the view").clicked() {
            self.center = ctx.camera().target;
        }
    });
}
```

`form` is in `gw_plugin_kit::form`.

**A value** is `&mut value`. Write `(&mut value, default)` to get a ↺ while it isn't at its default.

**An entry** is what each call returns. It sets the widget up (`unit`, `decimals`, `limits`, `hint`,
`enabled`), and says what the user did (`changed`, `dragging`, `clicked`, `hovered`).

## Two things to know

**Labels must differ.** A widget is known by its label. Where two have the same, as in the lines of a
list, put each line in a `form.scope(name, ..)`. Without one, the panel shows the mistake.

**The closure may run twice.** In a frame where the user did something, it runs again with what they did.
So whatever it does every time, such as asking for histograms, must be fine to do twice, or go outside
`form::show`.

## Which widget?

| For | Use |
|---|---|
| A number over a range | `slider`, or `number_within` where there's less room |
| X, Y and Z | `xyz`; `.scales(together)` for a scale |
| Something done along an axis | `xyz_buttons` |
| Which axes are meant | `orientation` |
| On or off | `checkbox` |
| A color kept in linear light | `light_color` |
| A range on a histogram | `histogram` |
| A line that can be picked, dragged and right-clicked | `item` |
| A line with others under it | `branch` |
| What a color in the viewport stands for | `swatch` |
| Another object's settings | `link` |
| What may go wrong as things are | `warning` |

## Arranging them

| To | Use |
|---|---|
| Put several widgets after one label | `labeled_row` |
| Show a line's own options under it | `indented` |
| Grey several lines out, labels and all | `together(..).enabled(on)` |
| Grey one out, with the reason as its tooltip | `.unless(why_not)` |
| Hide what's rarely used | `collapsing`, or `more_options` in a tool's options |
| Keep something in sight at the bottom | `footer` |

## A value in the document

A layer's opacity, say, should follow the slider while it's dragged, but be one undo step. `form.draft`
does it: its widgets work on a copy, and it tells you what they made of it.

| It gives | When | You |
|---|---|---|
| `Draft::Held` | Every frame the user is still at it | Show it, with `ctx.preview` |
| `Draft::Made` | Once, at the end | Make the edit |

Your panel keeps nothing meanwhile. Read `crates/plugins/layers/src/layer_properties.rs`.

## Lists and trees

An `item` can be dragged onto others (`drag`, `takes_beside`, `takes_onto`, `dropped`), and have a `menu`.

A folded `branch` and a closed `menu` aren't asked for what's in them, so a large tree costs only what
shows of it.

`Fold::Unfold` and `reveal` bring a line into view, once, as they come on.

## In a row or a bar

The same calls work in tighter places:

- **On a section's row** (`row_ui`), widgets go side by side. A `checkbox` with
  `.look(CheckboxLook::Toggle(icon))` is a switch there. A choice between modes goes inside the section,
  in words.
- **In a tool's options** (`options_ui`), they go along the bar, or top to bottom in a command's panel.

## What forms don't have

Draw a plot, a picture or a text of several lines with egui, before or after `form::show` in the same
`ui`. What's drawn over the viewport is egui's too.

A built-in plugin's other controls have to be forms: a lint checks, in
`lints/src/plugin_draws_own_controls.rs`.

To line something of your own up with the form's lines, the kit's `widgets` have `value_line`,
`checkbox_line`, `labeled_line` and `xyz_line` (under `xyz_header`), and `choice` for options to pick one
of.

> When a default depends on the scene, as a count can't exceed the splats there are, hold the default to
> it as well. Otherwise ↺ never goes away.
