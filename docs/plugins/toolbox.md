# Drawing, settings and helpers

[← Plugin guide](../plugins.md) · Compiled-in plugins

## Drawing in the scene

`ctx.painter()` draws flat over the viewport. `ctx.scene()`, a `ScenePainter`, draws in the 3D scene:

```rust
// Once, kept in the panel:
let square = GeometryMesh::new(corners, vec![0, 1, 2, 0, 2, 3]);

// Every frame, in `viewport_overlay` or a tool's `update`:
ctx.scene().mesh(&self.square, model, Color32::from_rgba_unmultiplied(255, 190, 40, 60));
ctx.scene().line_strip(&outline, true, Stroke::new(2.0, AMBER));
ctx.scene().marker(point, 4.0, Color32::WHITE);
```

- **Shapes last one frame**, so draw them every frame.
- **Opaque ones are hidden** by what's in front of them. See-through ones are drawn over the splats.
- **They're only for show:** they aren't in picks, saved images or the document.

"Show the plane", in `height_panel.rs`, draws both kinds.

## Keeping state

| What you keep | Where | Undone with Ctrl+Z |
|---|---|---|
| The user's settings | [`save_settings`](#settings-between-sessions) | No |
| What belongs to the scene | [Plugin data](#data-in-the-document) | Yes |

### Settings between sessions

Tools and panels have `save_settings` and `load_settings`, which the app calls when it quits and starts. Use
serde, through the API:

```rust
#[derive(Serialize, Deserialize)]
#[serde(crate = "gw_plugin_api::serde", default)] // serde comes through the API
pub struct ThinOutPanel { keep: f32, seed: u32 }
```

They may come from an older version of your plugin. `default` fills in what's missing. Check the values
before you use them.

### Data in the document

`Layer::plugin_data` and `Document::plugin_data` hold text by key. It's saved in projects, and undone like the
rest. Change it with `Edit::SetPluginData`, and start keys with your plugin's id:
`"someone.my-plugin/note"`. `notes_panel.rs` does.

**On a layer or on the document?** Keep positions on a layer, in its space. They then move with it, and with
the scene.

| When the layer is | Its data |
|---|---|
| Moved, or the scene is | Stays right, if it's in the layer's space |
| Duplicated, or copied and pasted | Is kept |
| Merged into another | Goes; the other's stays |

**Don't keep splat numbers.** They hold only while the document is open. The app puts the splats of files it
opens, and of layers it adds, in an order that draws fast (`Document::morton_order`, `permute_splats`). So
after `AddLayer`, find your splats by their layer.

## Helpers

All are in `gw-plugin-kit`.

### In the viewport

| Helper | Does |
|---|---|
| `SurfacePicker` | Hovers and clicks points on the surface |
| `PlanePicker` | The same, and fits a plane around each click |
| `gizmo::interact` | Drives a gizmo. Don't use the gizmo crate's own `interact`, which steals the camera's drags |
| `overlay::to_screen`, `overlay::label` | Puts world points and labels on the screen |
| `overlay::pointer_ray` | The line through the scene under a point of the viewport |

### In panels

| Helper | Does |
|---|---|
| `form` | [Forms](forms.md) |
| `widgets` | Fields for the options bar, `axis_stripe`, and `add_unless`, which greys a control out with the reason as its tooltip |
| `widgets::PanelJob` | [Follows a job](background.md#following-it) |
| `dropping::DropPlace` | Where in a list a dragged line would land, and its mark |

### Behind the scenes

| Helper | Does |
|---|---|
| `Slot` | [Takes a job's result](background.md#getting-a-result-back-to-your-panel) |
| `PerEdit` | [Works a value out again](background.md#values-that-follow-the-document) only when the document changes |
| `active_splat_layer`, `active_mesh_layer` | The layer to work on when nothing is selected. On `None`, ask the user to pick one, rather than working on them all |
| `files::file_error` | The message for a file that didn't open, read or save |
| `views` | [Cameras to train splats from](gpu.md#training-splats-to-look-like-others) |

### Maths

`plane::Plane`, `format_count` ("1 234 567"), `format_length` and `euler_degrees` are in the `gw-maths` crate.
The kit re-exports them, and sandboxed plugins have them as `gausswerk_plugin::maths`.
