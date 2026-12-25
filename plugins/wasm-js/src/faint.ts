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
      // A mask: bit `k % 32` of word `k / 32`.
      const can = (selectable[k >> 5]! >>> (k & 31)) & 1;
      if (can && opacities[k]! < limit) found.push(start + k);
    }
  }
  return found;
}

/** Selects the splats less opaque than `threshold`, saying how many. The app
 * makes the selection, an undo step, once the call returns. */
export function selectFaint(doc: Document, threshold: number): void {
  const found = faintSplats(doc, threshold);
  status(`${found.length} faint splats`);
  select({ tag: "indices", val: new Uint32Array(found) }, "set", "Select Faint Splats");
}
