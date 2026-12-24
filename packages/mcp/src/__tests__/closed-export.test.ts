/** export_cad writes no STL or STEP with a part whose surface isn't closed. */
import { describe, it, expect, beforeAll } from "vitest";
import { existsSync, mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Engine } from "@vcad/engine";
import type { Document } from "@vcad/ir";
import { refuseOpenStep } from "../export/closed.js";
import { exportCad } from "../tools/export.js";

let engine: Engine;
let dir: string;
beforeAll(async () => {
  engine = await Engine.init();
  dir = mkdtempSync(join(tmpdir(), "vcad-closed-export-"));
  process.env.VCAD_MCP_EXPORT_DIR = dir;
});

/** A tetrahedron, or three of its four faces. */
function lid(indices: number[]): Document {
  return {
    version: "0.1",
    nodes: {
      "1": {
        id: 1,
        name: "Lid",
        op: { type: "ImportedMesh", positions: [0, 0, 0, 3, 0, 0, 0, 4, 0, 0, 0, 1], indices },
      },
    },
    materials: {},
    part_materials: {},
    roots: [{ root: 1, material: "default" }],
  } as unknown as Document;
}
const OPEN = [0, 1, 3, 1, 2, 3, 2, 0, 3];

describe("export_cad and open surfaces", () => {
  it("refuses an open part, naming it and the place", () => {
    expect(() => exportCad({ document: lid(OPEN), filename: "open.stl" }, engine)).toThrow(
      "'Lid' has 3 open edges, the longest (5 mm) at (0, 4, 0)",
    );
    expect(existsSync(join(dir, "open.stl"))).toBe(false);
  });

  it("writes it with allow_open, and a closed part without", () => {
    exportCad({ document: lid(OPEN), filename: "allowed.stl", allow_open: true }, engine);
    expect(existsSync(join(dir, "allowed.stl"))).toBe(true);
    exportCad({ document: lid([0, 2, 1, ...OPEN]), filename: "closed.stl" }, engine);
    expect(existsSync(join(dir, "closed.stl"))).toBe(true);
  });

  it("finds a STEP shell that lacks a face", () => {
    const doc = engine.evalVcadSource('[root [cube 10.0 20.0 5.0] "steel"]')!;
    exportCad({ document: doc, filename: "block.step" }, engine);
    const step = readFileSync(join(dir, "block.step"), "utf8");
    const lacking = step.replace(/(CLOSED_SHELL\([^(]*\()#\d+, ?/, "$1");
    expect(lacking).not.toBe(step);
    expect(() => refuseOpenStep(new TextEncoder().encode(lacking))).toThrow("has 4 open edges");
  });
});
