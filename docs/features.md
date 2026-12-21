# Features

What each tool and command is for. In the app, hover a button for its key and how to use it,
press **Ctrl+K** to find anything by name, or open Help → Controls for every shortcut.

[Select](#select) · [Transform](#transform) · [Clean up](#clean-up) · [Color](#color) ·
[Measure](#measure) · [Create](#create) · [Output](#output) ·
[Scene and layers](#scene-and-layers) · [Moving around](#moving-around) ·
[File formats](#file-formats) · [Command line](#command-line)

## Select

| | Key | |
|---|---|---|
| **Box, Brush and Lasso Select** | Q | Q again switches between them. A click with Box or Lasso selects the splat seen there; another click, the one behind it. |
| **Select Similar** | K | Click a splat to select every splat like it: click the sky, get the sky. Goes by color, and optionally size, opacity and distance. |
| **Separate** | | Selects an object apart from what it rests on: paint a stroke on the object, and one on its surroundings with Ctrl. |
| **Select by Attributes** | | Rules on color, opacity, size, shape and position, each picked on a live histogram. |
| **Select Linked** | Ctrl+L | Adds every splat that touches the selection, directly or through others. Select a floater to get its whole island, or the scene and then invert to get every floater. |
| **Grow / Shrink Selection** | + / − | Adds the splats touching the selection, or takes off its edge. |
| **Outer Shell** | | Selects a mesh's faces that can't be seen from outside, such as the inside of a scanned building. |

While selecting, **Shift** adds, **Ctrl** subtracts, and both together intersect. Select All is
Ctrl+A, None Ctrl+Shift+A, Invert Ctrl+I.

## Transform

| | Key | |
|---|---|---|
| **Move, Rotate, Scale** | W, E, R | Drag the gizmo, or type exact numbers in the Placement section. Acts on the selection, or on the active layer or object when nothing is selected. |
| **Lattice** | T | Bends the selection with a cage of points around it. Enter applies it, Escape drops it. |
| **Align** | | Fits one scan to another from pairs of matching points: three or more, clicked on each in turn. |
| **Level** | | Turns the scene so its floor is level, from one click on the floor or several. Its Wall mode then turns it so a wall faces along an axis. |

## Clean up

| | Key | |
|---|---|---|
| **Crop** | C | Adds a box or sphere that hides what's outside it, or inside. Nothing is deleted until you apply the cut, and a layer can have several. |
| **Hide / Lock** | H / L | Puts splats out of sight, or out of reach of edits. Alt+H and Alt+L bring them back; Shift+H hides everything else in the layer. |
| **Delete** | Del | Deletes the selected splats and faces. |
| **Fill Holes** | | Patches holes in a selected, roughly flat surface, as a new layer. |
| **Decimate** | | Fewer splats that still look like the original. *Refine* then trains those kept to look like the splats before merging. |

## Color

| | Key | |
|---|---|---|
| **Paint** | P | A brush for color or opacity, on splats and mesh faces. *Blend* smooths blotches and seams; *Stamp* copies from elsewhere in the scene. Ctrl+click picks up a color, or sets where Stamp copies from. |

A layer's hue, saturation, brightness and opacity are in its Look section.

## Measure

| | Key | |
|---|---|---|
| **Measure** | U | Distances between clicked points, or square to a plane, such as the height between two floors. *Set length* scales the scene from one length you know. *Keep* saves a measurement with the project. |

## Create

| | |
|---|---|
| **Primitives** | Planes, discs, boxes, spheres and cylinders made of splats or triangles: patches for bare ground, blockers for windows. |
| **Splats to Mesh** | A smooth, closed mesh of the selected splats, or of the active layer's. |
| **Mesh to Splats** | Bakes a mesh, lit as you see it, into splats that standard splat viewers can show. |

## Output

| | |
|---|---|
| **Save View** | Keeps the camera, to go back to and render from. |
| **New Camera Path** | A flight through the scene, edited as keys on a timeline. |
| **Render Image** | The view as an image file, at the size you choose. |
| **Render Video** | A camera path as an MP4 video. |

## Scene and layers

- **Layers:** show, hide, rename, reorder and merge them, and reduce a splat layer's spherical
  harmonics (SH). Paste and Duplicate make a new layer.
- **Lighting:** an environment map and a sun light the meshes, with shadows. Splats keep the
  light they were captured in, unless you relight them to match.
- **Capture:** attach the COLMAP dataset a scan was trained from (File → Attach Capture, in the
  desktop app) to show its cameras and check the splats' depth against it.

## Moving around

| | |
|---|---|
| **Orbit, pan, zoom** | Middle drag; with Shift to pan, with Ctrl or the wheel to zoom. Alt + left drag works as the middle button does. |
| **Fly** | Hold the right button: WASD and Q/E to move, Shift and Ctrl for speed. |
| **Walk** | Tab while flying: the camera stops at the scene's surfaces. |
| **Frame** | F frames the selection, Home the whole scene. |

## File formats

| | Opens | Saves |
|---|:-:|:-:|
| **Splats:** 3DGS PLY, compressed PLY, `.spz`, `.splat`, SOG | ✓ | ✓ |
| `.ksplat` | ✓ | |
| **Meshes:** glTF (`.gltf`, `.glb`), PLY | ✓ | ✓ (`.glb`, `.ply`) |
| OBJ | ✓ | |
| **glTF with splats** (`KHR_gaussian_splatting`) | ✓ | ✓ (`.glb`) |
| **Projects:** `.gwproj`, which keeps everything | ✓ | ✓ |

## Command line

`gwcli` inspects, converts and batch-processes splat files without a window. Its steps run in
the order you give them: `--decimate`, `--sh`, `--translate`, `--rotate`, `--scale`, `--up`
and `--center`.

```sh
gwcli info scan.ply
gwcli run scan.ply --decimate 1M --sh 1 -o scan.sog
gwcli run "scans/*.ply" --up=-y:+z -o "out/{stem}.spz"
gwcli run --help
```
