# Design note: project files (`.gwproj`)

Status: version 1 is implemented (`gw_io::project`, app side `gausswerk/src/app/project.rs`).

## Goal

Save the whole editing state so a larger edit can carry on in a later session: every splat and
mesh layer with its unbaked settings, the per-splat editor flags, the camera and the lighting.
Export formats (PLY, SPZ, .splat, GLB) can't do this. They bake layers into one cloud or mesh,
drop hidden splats, and have no place for selection, locks or layer settings.

## Format

A zip of **stored** (uncompressed) entries. Each part is an ordinary file that other tools can
open after unzipping. Opening reads stored entries straight from the file's bytes, with no
decompression and no copy:

| Entry | Contents |
|---|---|
| `project.json` | Manifest: `format: "gausswerk-project"`, `version`, `generator`, `layers`, `active_layer`, `splats`, `environment`, `settings` |
| `splats.ply` | All splat layers' splats in one binary 3DGS PLY, in layer-local space (unbaked), keeping `filter_3D`. Extra float properties: `gw_state` (selected/hidden/locked bits) and `gw_layer` (manifest layer index) |
| `meshes/<n>.glb` | Mesh layer *n*'s scene, written by `gw_io::mesh::write_scene_glb` |
| `environment.hdr` | The environment map as Radiance HDR, if one is loaded (its original name is in the manifest) |

Each layer in the manifest has `name`, `kind` (`"splats"` or `"mesh"`, with `file`), `visible`,
`transform` (translation, rotation as `[x, y, z, w]`, scale) and `adjust` (hue/saturation/
brightness/opacity). `settings` is JSON owned by the app: camera, view settings and lighting.
`gw-io` doesn't interpret it.

Zip64 is turned on for the PLY entry when it might pass 4 GB. The zip writer needs `Seek`, so
saves write through `loader::WriteSeek`: a file natively, a `Cursor<Vec<u8>>` on the web (then
downloaded).

### Mesh scenes

`write_scene_glb` keeps the node tree, local matrices, meshes (positions, normals, two UV sets,
vertex colours, tangents, u32 indices), materials (metallic-roughness, normal/occlusion/emissive,
alpha mode, double-sided, `KHR_materials_unlit`, `KHR_materials_emissive_strength` for
emissive > 1, `KHR_texture_transform`), samplers and textures (re-encoded as PNG). Shared meshes,
materials and images are written once. Node visibility, tint and opacity have no glTF
equivalent, so they go in `node.extras.gausswerk`, which the reader applies and other tools
ignore.

The same writer now backs *Save visible mesh layers as glTF*. That export goes through
`gw_core::layer::export_meshes`: one root node per visible layer holding the layer transform
(turned to Y-up), hidden nodes left out, colour adjustments and tints baked by
`gw_core::tint::TintBaker`. A matrix doesn't distribute over `factor ∘ texture ∘ vertex colour`,
so it goes onto the texture (with the factor folded in), else the vertex colours, else the
factor. That's exact except for primitives with both a texture and coloured vertex colours.

## What isn't saved

- **Undo history.** Commands can hold large splat subsets, and editors usually reset undo on
  load.
- **Deleted splats and removed layers.** These are also a kind of undo. The running session
  keeps them (they're skipped while writing; the document is left alone), so undo still works
  until the session ends.
- Tool settings, selection/transform settings, and the remembered local axes per selection.

## Versioning

New manifest fields get `#[serde(default)]`, and the app's settings structs are all-default, so
older projects keep opening. `version` goes up only when an older Gausswerk could no longer read
what's written. A project from a newer version is refused with a clear message.

## Saving without a copy

Big scenes are gigabytes, so a save doesn't copy the document: the app holds it as
`Arc<Document>`, and `ProjectSave` shares it with the worker thread that writes it. Edits take
the document with `Arc::get_mut`, which fails while it's shared. So while a save runs
(`is_saving`: strong count > 1), `can_edit` is false. A background job's result and a GPU
selection readback wait until the save is done, rather than being dropped. Navigation and
rendering go on. The worker drops its `Arc` before it reports back.

## Unsaved changes

The app remembers the document state `(Document::id, revision)` from when it was opened or
last saved as a project. Exports to PLY/SPZ/GLB don't count, because they lose layers. While the
current state differs, the status bar and window title show "•". Opening a file that replaces
the scene asks *Save / Don't save / Cancel* first, and so does quitting (natively, by cancelling
the window close). *Save* writes the project, then goes ahead once the save has worked. If the
save fails, it asks again. Quitting while a save is being written waits for it. On the web
there's no question before the tab closes.

## Costs

The house scene (13.3M splats, SH 0): write 0.5 s (1.0 GB), read 0.5 s
(`real_project_round_trip`, ignored test, release). No extra memory while saving beyond the
list of kept splat indices (4 bytes per splat).

## Later

- Per-plugin sections in the manifest (a `Plugin` hook to save tool state).
- Keep the original texture/HDRI bytes, so re-saving doesn't re-encode them.
