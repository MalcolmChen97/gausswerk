// The TypeScript example: a sandboxed Gausswerk plugin built into a WebAssembly
// component with componentize-qjs, which puts the QuickJS engine in it
// (build.mjs; see docs/plugins.md, "Other languages"). It adds Edit → Select
// Faint Splats (TypeScript) and the Faint Splats (TypeScript) panel.
//
// Each interface the WIT world exports (wit/world.wit) is an exported object
// here, whose type has the compiler check it against the contract.

import type * as About from "gausswerk:plugin/about@0.3.0";
import { log } from "gausswerk:plugin/host@0.3.0";
import type * as Menus from "gausswerk:plugin/menus@0.3.0";
import type * as Panels from "gausswerk:plugin/panels@0.3.0";

import { faintSplats, selectFaint } from "./faint.ts";

/** What the plugin adds, registered once, when it loads. */
export const about: typeof About = {
  register(app) {
    app
      .addMenuItem("faint", "Select Faint Splats (TypeScript)", "edit")
      .setDescription("Selects splats less than 10% opaque.");
    app.addPanel("faint", "Faint Splats (TypeScript)").setIcon("sliders-horizontal");
  },
};

export const menus: typeof Menus = {
  runMenuItem(id, doc) {
    // A thrown string is the call's error, which the app shows in a notice.
    if (id !== "faint") throw `no menu item ${id}`;
    selectFaint(doc, 0.1);
  },
};

// The panel's state. A plugin's globals last as long as it's loaded.

/** What the slider is at, 0 to 1. */
let threshold = 0.1;
/** The last count, and the document's revision it was made at. */
let counted: { revision: bigint; splats: number } | undefined;

/** Counts and selects the splats below an opacity set with a slider, kept
 * between sessions. */
export const panels: typeof Panels = {
  // It runs while the app draws a frame, so it only shows what `update` worked
  // out: counting a large cloud here could run over the short time limit `view`
  // calls have.
  view(_panel, ui, doc) {
    ui.slider("threshold", "Opacity below", threshold, 0, 1).setDecimals(2);
    // Greyed out once the document has changed since the count.
    ui.text(counted ? `${counted.splats} splats` : "Not counted yet").setEnabled(
      counted?.revision === doc.revision(),
    );
    ui.beginRow();
    ui.button("recount", "Count");
    ui.button("select", "Select");
    ui.end();
  },

  update(_panel, event, doc) {
    const recount = () => {
      counted = { revision: doc.revision(), splats: faintSplats(doc, threshold).length };
    };
    const id = event.id();
    switch (id) {
      case "threshold":
        threshold = event.number() ?? threshold;
        // Counted once the slider is let go, not on every step of a drag.
        if (event.done()) recount();
        break;
      case "recount":
        recount();
        break;
      case "select":
        selectFaint(doc, threshold);
        break;
      default:
        throw `no widget ${id}`;
    }
  },

  // Nothing in the viewport.
  overlay() {},

  saveSettings() {
    return JSON.stringify({ threshold });
  },

  // What `saveSettings` returned in an earlier session, perhaps by an older
  // version of the plugin: what doesn't fit is left as it is.
  loadSettings(_panel, saved) {
    try {
      const value: unknown = JSON.parse(saved).threshold;
      if (typeof value === "number" && value > 0 && value < 1) {
        threshold = value;
        return;
      }
    } catch {
      // Not JSON: logged below.
    }
    log(`settings not used: ${saved}`);
  },
};
