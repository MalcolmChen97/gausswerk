// Finds the splats below an opacity, for the menu item and the panel.

import { status } from "gausswerk:plugin/app-control@0.3.0";
import type { Document } from "gausswerk:plugin/host@0.3.0";
import { select } from "gausswerk:plugin/selecting@0.3.0";

// Splats are read a chunk at a time, so a large cloud isn't copied at once.
const CHUNK = 1 << 16;

/** The splats less opaque than `threshold` (0 to 1) that can be selected. */
export function faintSplats(doc: Document, threshold: number): number[] {
  // Opacities are stored before the sigmoid: below threshold is below its logit.
  const limit = Math.log(threshold / (1 - threshold));
  const total = doc.splatCount();
  const found: number[] = [];
  for (let start = 0; start < total; start += CHUNK) {
    const opacities = doc.opacities(start, CHUNK);
    const selectable = doc.selectable(start, CHUNK);
    for (let k = 0; k < opacities.length; k++) {
      if (opacities[k]! < limit && isSet(selectable, k)) found.push(start + k);
    }
  }
  return found;
}

/** Whether splat `k` of a chunk is in `mask`, as `Document.selectable` gives one
 * for the chunk: 32 splats a word, the first in its lowest bit. */
function isSet(mask: Uint32Array, k: number): boolean {
  const word = Math.floor(k / 32);
  const bit = k % 32;
  return (mask[word]! & (1 << bit)) !== 0;
}

/** Selects the splats less opaque than `threshold`, saying how many. The app
 * makes the selection, an undo step, once the call returns. */
export function selectFaint(doc: Document, threshold: number): void {
  const found = faintSplats(doc, threshold);
  status(`${found.length} faint splats`);
  select({ tag: "indices", val: new Uint32Array(found) }, "set", "Select Faint Splats");
}
