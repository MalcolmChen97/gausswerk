# File formats

[← Plugin guide](../plugins.md) · Compiled-in plugins

A format opens files, saves them, or both. There are three kinds:

| Trait | For | Example |
|---|---|---|
| `SplatFormat` | A cloud of splats | `xyz_format.rs` |
| `MeshFormat` | Meshes, with any splats among them | `off_format.rs` |
| `ProjectFormat` | A whole scene: layers, camera, view, lighting | `xyz_scene_format.rs` |

## The methods

| Method | Says |
|---|---|
| `name` | What the format is called |
| `extensions` | Its files' extensions; it saves with the first |
| `can_read`, `can_write` | Which it does. Both are `false` by default |
| `read`, `write` | How |
| `sniff` | Whether a file is one of its own, by its content |

Formats run on worker threads, so they must be `Send + Sync`. A plain struct is.

## Reading

You get the file as a `SourceFile`:

- **`open()`** reads it a part at a time. Use it for big files: on the web, a file held whole takes from
  the same 4 GB as its splats.
- **`bytes()`** is all of it.
- **`starts_with(magic)`** is what most `sniff`s need.

A format of several files gets the others with `resolve`, which `read` is handed.

**If something's missing** that the scene can do without, such as a texture, don't fail. Put a short line
in `left_out`, which a `MeshFile` and a project's `Scene` have, and the app warns the user.

## Writing

For meshes, the app turns the scene +Y up before `write`, as glTF expects. Return `false` from
`writes_y_up` to have it as it is. For splats it's the other way round: `true` asks for the turn.

A project format that writes is listed under File → Export scene as.

Keep the default `write_shared`, which calls `write`. Only a format that may go on writing after its caller
stops waiting needs its own.

## Which format gets a file?

1. A project, mesh or splat format, in that order, whose `sniff` knows the content.
2. Otherwise, one with the file's extension.

So a mesh format that shares an extension with splats, as PLY does, needs `sniff`. A project format's
`sniff` has to be sure, as it's asked first.

`gwcli` picks the format to write by the file's name. If yours shares its extension, say what its names
end in with `suffix`, such as `compressed.ply`.

To read files yourself, `FileFormats::reader_for` and `writer_for` find a format, on the
`registry.file_formats()` your plugin is registered in.

## Formats in `gwcli` too

A plugin of formats and commands alone can be a `HeadlessPlugin`. It depends on `gw-plugin-headless`,
which has no egui, so the command line can load it as well as the app. The built-in formats are one.

It's a `Plugin` in all but its registry, a `HeadlessRegistry`:

```rust
registry.formats.register_format(MyFormat);
registry.register_command(MyCommand);
```

## Testing one

`SourceFile::from_bytes(name, bytes)` makes a file to read in a test. `xyz_format.rs` has some.
