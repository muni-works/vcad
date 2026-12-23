/**
 * An export that fails gives an error and no file: never a file that lacks a
 * part, and never another part's. Evaluation isolates failures (one bad part
 * becomes an empty mesh), so each way out has to look.
 */
import { describe, it, expect, beforeAll } from "vitest";
import { existsSync, mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Engine } from "@vcad/engine";
import type { Document } from "@vcad/ir";
import { exportCad } from "../tools/export.js";
import { flatPatternFromSolid } from "../tools/flat-pattern.js";
import { sheetMetalNest, sheetMetalUnfold } from "../tools/sheet-metal.js";
import { quoteManufacturing } from "../tools/order.js";
import { registerSession } from "../tools/session.js";
import { InMemoryFabricateStore } from "../fabricate/store.js";

let engine: Engine;
let dir: string;
beforeAll(async () => {
  engine = await Engine.init();
  dir = mkdtempSync(join(tmpdir(), "vcad-whole-model-"));
  process.env.VCAD_MCP_EXPORT_DIR = dir;
});

type Op = Record<string, unknown>;
const cube = (x: number, y: number, z: number): Op => ({ type: "Cube", size: { x, y, z } });
const sheet = (width: number, thickness = 2): Op => ({
  type: "SheetMetalBaseFlangeRect", width, depth: 40, thickness, material: "Al-soft",
});
const zero = { x: 0, y: 0, z: 0 };
/** Built from a node that doesn't exist: evaluating it is an error. */
const FAILS: Op = { type: "Fillet", child: 99, radius: 1 };
/** A cut that takes everything away. */
const CUT_AWAY: Op = { type: "Difference", left: 90, right: 91 };
const SKETCH: Op = {
  type: "Sketch2D", origin: zero, x_dir: { x: 1, y: 0, z: 0 }, y_dir: { x: 0, y: 1, z: 0 },
  segments: [{ type: "Line", start: { x: 0, y: 0 }, end: { x: 9, y: 0 } }],
};

/** A document with these parts as scene roots; `-name` is hidden. */
function parts(ops: Record<string, Op>, more: Record<string, unknown> = {}): Document {
  const entries = Object.entries(ops);
  const nodes: Record<string, unknown> = {
    "90": { id: 90, name: null, op: cube(10, 10, 10) },
    "91": { id: 91, name: null, op: cube(20, 20, 20) },
  };
  entries.forEach(([name, op], i) => {
    nodes[String(i + 1)] = { id: i + 1, name: name.replace(/^-/, ""), op };
  });
  return {
    version: "0.1",
    nodes,
    materials: {},
    part_materials: {},
    roots: entries.map(([name], i) => ({
      root: i + 1, material: "default", ...(name.startsWith("-") ? { visible: false } : {}),
    })),
    ...more,
  } as unknown as Document;
}

const body = (r: { content: Array<{ text: string }> }) =>
  JSON.parse(r.content[0].text) as Record<string, any>;
const run = (document: Document, filename: string) =>
  body(exportCad({ document, filename }, engine));

function refused(document: Document, filename: string, why: RegExp) {
  expect(() => run(document, filename)).toThrow(/^Nothing was exported\./);
  expect(() => run(document, filename)).toThrow(why);
  expect(existsSync(join(dir, filename))).toBe(false);
}

describe("export_cad", () => {
  it.each(["stl", "glb"])("%s: a failed part stops the export", (ext) => {
    refused(parts({ plate: cube(40, 30, 5), clip: FAILS }), `failed.${ext}`, /'clip' failed to build: .*99/);
  });

  it.each(["stl", "glb"])("%s: a part that was cut away stops the export", (ext) => {
    refused(parts({ plate: cube(40, 30, 5), clip: CUT_AWAY }), `empty.${ext}`, /'clip' came out empty/);
  });

  it.each(["stl", "glb"])("%s: a failed part of an assembly stops the export", (ext) => {
    const doc = parts({ arm: FAILS, base: cube(40, 30, 5) }, {
      partDefs: { arm: { id: "arm", root: 1 }, base: { id: "base", root: 2 } },
      instances: [
        { id: "base-1", partDefId: "base" },
        { id: "arm-1", partDefId: "arm", name: "left arm" },
      ],
    });
    doc.roots = [];
    refused(doc, `assembly.${ext}`, /'left arm' failed to build: .*99/);
  });

  it("step: a second part isn't dropped from a folded sheet-metal file", () => {
    refused(parts({ tray: sheet(60), lid: sheet(80) }), "two-sheets.step", /this document has 2/);
    refused(parts({ tray: sheet(60), pin: cube(5, 5, 20) }), "sheet-pin.step", /this document has 2/);
  });

  it("step: an assembly's placed parts aren't dropped", () => {
    const doc = parts({ base: cube(40, 30, 5) }, {
      partDefs: { base: { id: "base", root: 1 } },
      instances: [
        { id: "a", partDefId: "base" },
        { id: "b", partDefId: "base", transform: { translation: { x: 60, y: 0, z: 0 }, rotation: zero, scale: { x: 1, y: 1, z: 1 } } },
      ],
    });
    refused(doc, "assembly.step", /1 of 2 would be missing or in the wrong place/);
    // No loose copy of the part: the file would hold nothing at all.
    refused({ ...doc, roots: [] }, "placed.step", /2 of 2 would be missing/);
  });

  it("step: an assembly whose parts are modelled in place still exports", () => {
    const doc = parts({ base: cube(40, 30, 5), post: { type: "Translate", child: 90, offset: { x: 9, y: 9, z: 5 } } }, {
      partDefs: { base: { id: "base", root: 1 }, post: { id: "post", root: 2 } },
      instances: [{ id: "a", partDefId: "base" }, { id: "b", partDefId: "post" }],
    });
    expect(run(doc, "in-place.step").format).toBe("step");
  });

  it("still exports a complete document, whatever helpers it holds", () => {
    const alone = parts({ plate: cube(40, 30, 5) });
    const withHelpers = parts({
      plate: cube(40, 30, 5),
      "-broken but hidden": FAILS,
      "-hidden": cube(9, 9, 9),
      outline: SKETCH,
      "placed outline": { type: "Translate", child: 4, offset: { x: 1, y: 0, z: 0 } },
      nothing: { type: "Empty" },
    });
    const triangles = (doc: Document, name: string) =>
      readFileSync(run(doc, name).path as string).readUInt32LE(80);
    expect(triangles(withHelpers, "helpers.stl")).toBe(triangles(alone, "alone.stl"));
    expect(run(withHelpers, "helpers.glb").format).toBe("glb");
    expect(run(alone, "alone.step").format).toBe("step");
    expect(run(parts({ tray: sheet(60), "-lid": sheet(80) }), "tray.step").parts).toBe(1);
  });
});

describe("sheet metal", () => {
  /** The first part's sheet can't be made, the second one's can. */
  const badFirst = () => registerSession(parts({ tray: sheet(60, -1), lid: sheet(80) }));

  it("sheet_metal_unfold doesn't give the next part's flat pattern", () => {
    expect(() => sheetMetalUnfold({ document_id: badFirst() }, engine)).toThrow();
    const good = registerSession(parts({ tray: sheet(60), lid: sheet(80) }));
    const [x0, , x1] = body(sheetMetalUnfold({ document_id: good }, engine)).flat_pattern.bbox;
    expect(Math.abs(x1 - x0)).toBeCloseTo(60, 6);
  });

  it("sheet_metal_nest doesn't nest the next part instead", () => {
    const nest = (id: string) => body(sheetMetalNest({ parts: [{ document_id: id }] }, engine));
    expect(() => nest(badFirst())).toThrow(/^parts\[0\]: document_id/);
    expect(nest(registerSession(parts({ tray: sheet(60) }))).parts[0].width_mm).toBeCloseTo(60, 6);
  });

  it("flat_pattern_from_solid doesn't come up short", () => {
    const id = registerSession(parts({ plate: cube(100, 50, 5), clip: FAILS }));
    const flat = (args: Record<string, unknown>) =>
      body(flatPatternFromSolid({ document_id: id, ...args }, engine));
    expect(() => flat({})).toThrow(/'clip' failed to build/);
    // Asking for one good part by name still works.
    expect(flat({ part_id: "plate" }).patterns).toHaveLength(1);
  });
});

describe("quote_manufacturing", () => {
  const quote = (ir: Document, process: string) =>
    quoteManufacturing({ ir, process, quantity: 5 }, engine, new InMemoryFabricateStore(), null);

  it("doesn't price what is left when a part failed", async () => {
    const res = await quote(parts({ plate: cube(40, 30, 5), clip: FAILS }), "cnc");
    expect(res.isError).toBe(true);
    expect(body(res).error).toMatch(/^No quote\..*'clip' failed to build/);
    const whole = await quote(parts({ plate: cube(40, 30, 5), outline: SKETCH }), "cnc");
    expect(whole.isError, whole.content[0].text).toBeFalsy();
  });
});
