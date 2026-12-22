import { describe, it, expect, beforeAll, beforeEach } from "vitest";
import { Engine } from "@vcad/engine";
import type { Document } from "@vcad/ir";
import { Client } from "@modelcontextprotocol/sdk/client/index.js";
import { InMemoryTransport } from "@modelcontextprotocol/sdk/inMemory.js";
import { createServer } from "../server.js";
import { documents, registerSession } from "../tools/session.js";

/**
 * `flat_pattern_from_solid` closes the last gap between a verified assembly
 * and a cut order: parts modelled as ordinary solids must produce a DXF plus
 * a bend table without being re-authored through the sheet-metal ops.
 *
 * Driven through the real server dispatch (not the handler) because the DXF
 * is the deliverable, and a result-slimming pass that swallowed it would look
 * fine to a handler-level test — exactly how `sheet_metal_unfold` lost its
 * DXF to the preview handle in the 2026-07-25 field report.
 */

interface ToolCallResult {
  content: Array<{ type: string; text: string }>;
  structuredContent?: Record<string, unknown>;
  isError?: boolean;
}

async function connect(engine: Engine) {
  const server = await createServer(engine, { user: null });
  const [clientT, serverT] = InMemoryTransport.createLinkedPair();
  const client = new Client({ name: "test", version: "0.0.0" }, { capabilities: {} });
  await Promise.all([client.connect(clientT), server.connect(serverT)]);
  return { client, server };
}

function bodyOf(result: ToolCallResult): Record<string, unknown> {
  const merged: Record<string, unknown> = {};
  for (const block of result.content) {
    if (block.type !== "text") continue;
    try {
      const parsed = JSON.parse(block.text) as unknown;
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        Object.assign(merged, parsed);
      }
    } catch {
      // prose block
    }
  }
  return merged;
}

/** Two identical 5 mm plates, one different plate, and a sphere that is not
 *  sheet metal at all. */
function plateDocument(): Document {
  return {
    version: "0.1",
    nodes: {
      "1": { id: 1, name: "femur-L", op: { type: "Cube", size: { x: 100, y: 50, z: 5 } } },
      "2": { id: 2, name: "femur-R", op: { type: "Cube", size: { x: 100, y: 50, z: 5 } } },
      "3": { id: 3, name: "crank", op: { type: "Cube", size: { x: 60, y: 40, z: 5 } } },
      "4": { id: 4, name: "ball", op: { type: "Sphere", radius: 12, segments: 32 } },
    },
    materials: {},
    part_materials: {},
    roots: [
      { root: 1, visible: true },
      { root: 2, visible: true },
      { root: 3, visible: true },
      { root: 4, visible: true },
    ],
    partDefs: {},
    instances: [],
    joints: [],
  } as unknown as Document;
}

describe("flat_pattern_from_solid", () => {
  let engine: Engine;
  beforeAll(async () => {
    engine = await Engine.init();
  });
  beforeEach(() => {
    documents.clear();
  });

  it("batches a document into unique patterns × quantity, with DXF and verification", async () => {
    const docId = registerSession(plateDocument());
    const { client, server } = await connect(engine);

    const result = (await client.callTool({
      name: "flat_pattern_from_solid",
      arguments: { document_id: docId },
    })) as ToolCallResult;
    expect(result.isError).toBeFalsy();

    const body = bodyOf(result);
    const patterns = body.patterns as Array<Record<string, unknown>>;
    expect(patterns).toHaveLength(2);

    const byQty = [...patterns].sort(
      (a, b) => (b.quantity as number) - (a.quantity as number),
    );
    // The two identical plates collapse into one pattern with quantity 2.
    expect(byQty[0]!.quantity).toBe(2);
    expect(byQty[1]!.quantity).toBe(1);

    for (const p of patterns) {
      expect(p.thickness_mm).toBeCloseTo(5, 6);
      // The DXF is the deliverable and must survive dispatch intact.
      const dxf = p.dxf as string;
      expect(typeof dxf).toBe("string");
      expect(dxf).toContain("CUT");
      expect(dxf).toContain("LWPOLYLINE");
      // Round-trip: profile × thickness reproduces the solid.
      const v = p.verification as Record<string, number>;
      expect(v.error_frac).toBeLessThan(1e-6);
      expect(v.recovered_volume_mm3).toBeCloseTo(v.solid_volume_mm3, 6);
      // Flat plates have no bends.
      expect(p.bend_table).toHaveLength(0);
    }

    const big = byQty[0]!.flat as Record<string, number>;
    expect(Math.max(big.width_mm, big.height_mm)).toBeCloseTo(100, 6);
    expect(Math.min(big.width_mm, big.height_mm)).toBeCloseTo(50, 6);

    // The sphere is reported as not-sheet-metal rather than silently skipped.
    const failed = body.not_sheet_metal as Array<Record<string, unknown>>;
    expect(failed).toHaveLength(1);
    expect(failed[0]!.name).toBe("ball");
    expect(String(failed[0]!.reason).length).toBeGreaterThan(0);

    // `nest_input` is ready to hand straight to sheet_metal_nest.
    const nested = (await client.callTool({
      name: "sheet_metal_nest",
      arguments: { parts: body.nest_input, params: {} },
    })) as ToolCallResult;
    expect(nested.isError).toBeFalsy();

    await client.close();
    await server.close();
  });

  it("flattens a single named part and fails loudly on a non-sheet part", async () => {
    const docId = registerSession(plateDocument());
    const { client, server } = await connect(engine);

    const one = (await client.callTool({
      name: "flat_pattern_from_solid",
      arguments: { document_id: docId, part_id: "3" },
    })) as ToolCallResult;
    const patterns = bodyOf(one).patterns as Array<Record<string, unknown>>;
    expect(patterns).toHaveLength(1);
    expect((patterns[0]!.parts as Array<Record<string, unknown>>)[0]!.name).toBe("crank");

    const sphere = (await client.callTool({
      name: "flat_pattern_from_solid",
      arguments: { document_id: docId, part_id: "4" },
    })) as ToolCallResult;
    expect(sphere.isError).toBe(true);

    await client.close();
    await server.close();
  });

  describe("a plate placed in an assembly", () => {
    /** A plate with one corner cut off (no mirror symmetry), a loose crank, and the plate's placements. */
    function assembly(roots: number[], places: Array<{ x: number; mirror?: boolean; scale?: number }>): Document {
      const doc = plateDocument();
      const at = (x: number, y: number, z: number) => ({ x, y, z });
      Object.assign(doc.nodes, {
        "5": { id: 5, name: "corner", op: { type: "Cube", size: at(20, 10, 5) } },
        "6": { id: 6, name: "plate", op: { type: "Difference", left: 1, right: 5 } },
      });
      doc.roots = roots.map((root) => ({ root, visible: true })) as Document["roots"];
      doc.partDefs = { plate: { id: "plate", root: 6 } } as unknown as Document["partDefs"];
      doc.instances = places.map(({ x, mirror, scale = 1 }, i) => ({
        id: `plate-${i + 1}`,
        partDefId: "plate",
        transform: { translation: at(x, 0, 0), rotation: at(0, 90, 0), scale: at(mirror ? -scale : scale, scale, scale) },
      })) as unknown as Document["instances"];
      return doc;
    }

    async function flatten(doc: Document, part_id?: string) {
      const { client, server } = await connect(engine);
      const result = (await client.callTool({
        name: "flat_pattern_from_solid",
        arguments: { document_id: registerSession(doc), ...(part_id ? { part_id } : {}) },
      })) as ToolCallResult;
      await client.close();
      await server.close();
      const patterns = (bodyOf(result).patterns ?? []) as Array<{
        quantity: number;
        parts: Array<{ part_id: string }>;
        flat: { area_mm2: number };
      }>;
      return {
        error: result.isError ? result.content[0]!.text : undefined,
        got: patterns.map((p) => [p.quantity, Math.round(p.flat.area_mm2), p.parts.map((x) => x.part_id).join()]),
      };
    }

    const three = [{ x: 0 }, { x: 200 }, { x: 400 }];
    const all = [3, 4800, "plate-1,plate-2,plate-3"];

    it("counts once per placement, whether or not it is a scene root too", async () => {
      expect((await flatten(assembly([], three))).got).toEqual([all]);
      expect((await flatten(assembly([6], three))).got).toEqual([all]);
    });

    it("counts loose parts beside it", async () => {
      const { got } = await flatten(assembly([6, 3], three));
      expect(got).toHaveLength(2);
      expect(got).toContainEqual(all);
      expect(got.map((g) => g[0]).sort()).toEqual([1, 3]);
    });

    it("counts a part that nothing places once", async () => {
      expect((await flatten(assembly([6], []))).got.map((g) => g[0])).toEqual([1]);
    });

    it("keeps a mirrored and a scaled placement apart", async () => {
      const { got } = await flatten(assembly([6], [{ x: 0 }, { x: 200, mirror: true }, { x: 400, scale: 2 }, { x: 600 }]));
      expect(got).toEqual([
        [2, 4800, "plate-1,plate-4"],
        [1, 4800, "plate-2"],
        [1, 19200, "plate-3"],
      ]);
    });

    it("takes the part for all its placements and an instance id for one", async () => {
      for (const id of ["6", "plate"]) {
        expect((await flatten(assembly([6], three), id)).got).toEqual([all]);
        expect((await flatten(assembly([], three), id)).got).toEqual([all]);
      }
      expect((await flatten(assembly([6], three), "0:6")).got).toEqual([all]);
      expect((await flatten(assembly([6], three), "plate-2")).got).toEqual([[1, 4800, "plate-2"]]);
      expect((await flatten(assembly([6], three), "nope")).error).toContain("plate-1");
    });
  });
});
