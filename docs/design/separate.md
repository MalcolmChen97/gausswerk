# Separate: splitting an object from what it rests on

An object captured where it lies (a bag on a patio floor, a statue on its plinth, a car
on a road) touches what it rests on, so Select Linked takes both. The tools that select
by color fail where the surroundings vary: a floor's boards have dark gaps between them
and shadows near the object, some of them as dark as parts of the object, so Select
Similar on the floor takes parts of the object too. A height range takes the floor but
also what of the object lies flat on it (a bag's straps). Today the rest is brush and
lasso work, from several angles.

Separate splits them from a stroke on each: one over the object, one over its
surroundings. It works on the neighbour graph of `gw-plugin-linked` (`graph.rs`) and
belongs in that plugin.

## Interaction

- A tool. Dragging paints the object's stroke; dragging with a modifier (or a second
  mode in the tool's options) paints the surroundings'. Strokes hit splats as the brush
  does (on the GPU, with its depth limit), so only what's seen is painted.
- After each stroke, a background job splits the splats, and the viewport shows the
  split (the object's side tinted, as the selection is). More strokes refine it; undo
  takes back a stroke.
- Apply selects the object's side (with a selection mode), to delete the rest, split it
  off to a layer, or keep working on it. Escape drops the strokes.

## Splitting

Each splat goes to whichever stroke reaches it more cheaply along the graph: two
shortest-path passes, one from each stroke's splats. A link between touching splats
costs its length times one plus the differences between them, each difference weighed.
Where the surroundings vary gradually, the cost adds up slowly; where the object meets
them, the differences jump, and that link costs much more than its neighbours.

Color alone doesn't find that edge. The floor's dark gaps are as sharp an edge as the
bag's, so the floor's stroke pays for every gap it crosses, and a board several gaps
away may be cheaper to reach from the bag. Across a gap the floor goes on in the same
plane, though; where the bag meets it, the surface turns. So the differences are of
several attributes, each with its own weight:

- **Color**, as lightness and chroma apart (perceptual, e.g. Oklab): shadows differ
  mostly in lightness, two materials mostly in chroma and hue.
- **Orientation**: the angle between flat splats' thin axes, which turns where one
  surface meets another.
- **Height** along the up axis (after Level), for objects standing on a floor.
- **Size and shape**: scale and how flat a splat is, which differ between materials
  trained from different detail.
- **Opacity**, and how much the color changes with the viewing angle (shiny surfaces).

The panel has a slider per attribute (0 leaves it out), so what counts as an edge can be
tuned per scene. By default the weights come from the strokes: an attribute whose values
differ much between the two strokes, compared with how much they vary within each,
separates them well and gets more weight. Changing a slider overrides that.

## Open questions

- A shortest-path split can leak where the object meets its surroundings along a weak
  edge for a long way. A graph cut on the same graph (links costing as above, and each
  splat's likeness to each stroke) finds the cheapest boundary instead; it costs more to
  build and to explain.
- Whether costs compare neighbours (edges, as above) or each splat with each stroke's
  splats (regions), or both, as a graph cut can.
- Whether Apply also offers splitting the object off to a layer directly.
- How strokes should show: as the selection does, or as marks of their own.
