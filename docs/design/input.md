# Input: one mapping for every tool

Today the left mouse button orbits when no tool is active and belongs to the
tool otherwise. Most other inconsistencies come from that one fact:

- Alt + left drag orbits, but only with a tool active.
- Shift + left drag pans, but only without a tool (with one, Shift adds to the
  selection).
- Double-click focuses, except with a tool, where it takes Alt + double-click.
- Esc ends by going back to Navigate, a mode change.

The keys come from three traditions: Unity/Maya (QWER), Blender (1/3/7, 5, H,
L, Alt+A) and our own (G lasso, B brush, ...).

A first attempt (commit `bcb4c7b`, follow-ups in a stash) offered a Blender
scheme next to the old one. Two schemes meant two meanings for double-click
and Esc, so it was taken out. This design has **one** scheme and no presets.

## Rules

1. **Navigation never depends on the tool.** Every navigation gesture works the
   same with any tool active, so none of them uses the plain left button.
2. **The left button always belongs to the active tool**, and a tool is always
   active: the Navigate pseudo-tool goes away and the app starts on Box select.
   Clicking the active tool's button leaves it active.
3. **The app routes, tools never see navigation.** The middle button, the right
   button and Alt + left are taken before tools get the pointer, built-in or
   sandboxed (WIT `tools`). `docs/plugins.md` states this as a guarantee.
4. **One meaning per modifier:**
   - Shift: add, extend, chain.
   - Ctrl: subtract while selecting, snap while dragging a gizmo.
   - Ctrl+Shift: intersect.
   - Alt: on the mouse, only navigation (key chords like Alt+A, Alt+H and
     Alt+L are unaffected).

   Paint's Ctrl+click eyedropper stays, since Paint has no subtract.
5. **Enter applies and Esc cancels** in every multi-step tool. Esc goes through
   the drag, then the tool's pending edit, then does nothing: it doesn't change
   the tool or clear the selection (Blender, Photoshop). **Ctrl+Z steps back**
   in every point-placing tool.

## Mouse

| Gesture | Does |
|---|---|
| Left | The active tool |
| Middle drag | Orbit |
| Shift + middle drag | Pan |
| Ctrl + middle drag | Zoom |
| Middle click (press and release without moving) | Focus on the point under the cursor |
| Alt + left (+ Shift / Ctrl) | Same as the middle button: orbit, pan, zoom, focus |
| Right drag | Fly (Tab: walk), unchanged |
| Right click | Edit menu, unchanged |
| Wheel | Zoom (towards the orbit target, or the cursor: see below) |
| View cube | Click a face / drag to orbit, unchanged (a widget over the viewport) |

Double-click has no meaning in the viewport any more. Box and Lasso's "click
again: the splat behind" is a repeated click and keeps working.

Alt + left is Blender's "emulate 3-button mouse", always on, so laptops and
mice without a middle button get everything, focus included.

The **focus** pick and its easing are the same as today's (`pick.wgsl`,
`OrbitCamera::look_at_from_eye`); only the gesture changes.

**Web:** Chrome on Windows starts autoscroll on a middle press unless the page
prevents it. Check that eframe's canvas handler does, else prevent it in
`raw_input_hook`'s JS side.

### Zoom towards the cursor

`NavigationSettings::zoom_to_cursor`, off by default (zoom towards the orbit
target, as today), in the Scene panel's navigation settings.

When it's on, zooming by a factor `k` scales the eye and the orbit target
about the point `P`: the point under the cursor on the plane through the
target, facing the camera.

```
target' = P + (target − P) · k
distance' = distance · k        (ortho: height' = height · k)
```

so `eye' = P + (eye − P) · k`. Every point on the ray through the cursor stays
under it, and the target moves with the zoom, so the next orbit turns around
roughly what you zoomed into. This is what Blender's "Zoom to Mouse Position"
does: no GPU pick, so the wheel stays immediate. A depth-picked `P` could come
later as an option.

## Keys

| Key | Does | Change |
|---|---|---|
| Q | Back to the last-used selection tool. When one is already active: next in strip order (Box → Brush → Lasso). Shift+Q: previous. Generic: any tools declaring the same key take turns on it | Lasso loses G, Brush loses B |
| W / E / R | Move / Rotate / Scale | unchanged |
| C, K, T, U, P | Crop, Similar, Lattice, Measure, Paint | unchanged |
| F | Frame the selection, or the scene when nothing is selected | was Frame Scene |
| Home, Shift+F | Frame the scene | new |
| Enter | Apply (Lattice, Level, Align, and now Crop) | Crop gains it |
| Ctrl+Z in Measure | Remove the last point | new, as in Level and Lattice |
| Esc | See rule 5 | no longer switches to Navigate |
| Ctrl+A / Ctrl+Shift+A, Alt+A / Ctrl+I | Select all / none / invert | unchanged |
| H, Shift+H, Alt+H, L, Alt+L, Delete | Hide, lock, delete | unchanged |
| 1 / 3 / 7 (Ctrl: opposite), 5 | Standard views, ortho | unchanged |
| D (hold) | Edit the local axes | unchanged |

Letter keys stay ignored while right-dragging (flying), so QWE don't fight
fly mode's WASD and Q/E.

## What Navigate leaves behind

- **Its options** (FOV, the standard views, Fly speed): in a camera popover
  from the tool strip's bottom group, by Frame scene. Not in the options bar:
  its room is the tools' (Crop's options didn't fit in a narrow window any
  more). The Views stay in the View menu.
- **The status bar** shows the tool's hint followed by a short fixed
  navigation line ("Middle: orbit · Shift+middle: pan · Right: fly · Middle
  click: focus").
- **`active_tool: Option<usize>`** stays an `Option`: `None` only when no tool
  is registered (all tool plugins disabled), in which case the left button does
  nothing.
- **The Controls window** lists the new mapping; its Camera rows no longer
  need "(with a tool)" variants.

## Out of scope for now

- Trackpad gestures (two fingers orbit, Shift + two fingers pan, pinch zoom).
- A key-remapping UI. The default bindings should still live in one table
  that the Controls window and hints read from, so it stays cheap to add.
- Blender-style modal G/R/S with X/Y/Z axis locks (R is Scale's key).

## Steps

Each step comes with its tests and its Controls window and notes updates
(`docs/notes/app.md`, `editing.md`), and a CHANGELOG line.

1. **Navigation and focus**: middle orbit / Shift pan / Ctrl zoom, Alt + left
   as middle, middle click focuses, double-click no longer does, routing
   before tools. Take the viewport parts of `bcb4c7b` and the stash (invert
   orbit), without the scheme switch and the Box/Lasso double-click.
2. **Zoom towards the cursor** setting.
3. **No Navigate**: start on Box, Esc stops at the tool, the camera popover,
   the status bar line.
4. **Keys**: Q cycling, F / Home framing, Crop's Enter, Measure's Ctrl+Z.
