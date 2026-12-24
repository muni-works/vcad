import { describe, it, expect, beforeAll, beforeEach, vi } from "vitest";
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

  /**
   * A U-channel (inside radius = thickness, 3.175 mm stock), profile in XZ,
   * extruded 48 along Y. Synthetic: `base` outside width, legs `left` and
   * `right` tall.
   */
  function uChannel(name: string, base: number, left: number, right: number): string {
    const t = 3.175;
    const ro = 2 * t;
    const xo = base / 2;
    const xi = xo - t;
    const c = xo - ro;
    return `[let ${name} [extrude 48.0 0.0 0.0 [sketch -24.0 0.0 0.0 0.0 1.0 0.0 0.0 0.0 1.0 #[[line ${-xo} ${left} ${-xo} ${ro}] [arc ${-xo} ${ro} ${-c} 0.0 ${-c} ${ro} true] [line ${-c} 0.0 ${c} 0.0] [arc ${c} 0.0 ${xo} ${ro} ${c} ${ro} true] [line ${xo} ${ro} ${xo} ${right}] [line ${xo} ${right} ${xi} ${right}] [line ${xi} ${right} ${xi} ${ro}] [arc ${xi} ${ro} ${c} ${t} ${c} ${ro} false] [line ${c} ${t} ${-c} ${t}] [arc ${-c} ${t} ${-xi} ${ro} ${-c} ${ro} false] [line ${-xi} ${ro} ${-xi} ${left}] [line ${-xi} ${left} ${-xo} ${left}]]]]]`;
  }

  async function loonSession(client: Client, source: string): Promise<string> {
    const r = (await client.callTool({
      name: "create_cad_loon",
      arguments: { source },
    })) as ToolCallResult;
    expect(r.isError).toBeFalsy();
    const id = /"document_id":\s*"([^"]+)"/.exec(r.content.map((b) => b.text).join("\n"))?.[1];
    expect(id).toBeTruthy();
    return id!;
  }

  // Legs longer than the base put one bend two steps from the largest panel.
  // This used to come back as a wrong, overlapping L-shaped DXF.
  it("unfolds a U whose legs are longer than its base to the hand-worked size", async () => {
    const { client, server } = await connect(engine);
    const tall = await loonSession(
      client,
      `${uChannel("tall", 90, 110, 110)}\n[root tall "al5052"]`,
    );
    const r = (await client.callTool({
      name: "flat_pattern_from_solid",
      arguments: { document_id: tall, material: "al-soft", manual_k: 0.44 },
    })) as ToolCallResult;
    expect(r.isError).toBeFalsy();
    const p = (bodyOf(r).patterns as Array<Record<string, unknown>>)[0]!;
    // Straights 103.65 + 77.3 + 103.65, two allowances π/2·(3.175 + 0.44·3.175).
    const flat = p.flat as Record<string, number>;
    expect(Math.max(flat.width_mm, flat.height_mm)).toBeCloseTo(298.963, 1);
    expect(Math.min(flat.width_mm, flat.height_mm)).toBeCloseTo(48, 1);
    // Both legs fold to the same side, and the result names the face.
    const bends = p.bend_table as Array<Record<string, unknown>>;
    expect(bends).toHaveLength(2);
    expect(bends[0]!.direction).toBe(bends[1]!.direction);
    expect((p.drawn_from as { normal: number[] }).normal).toHaveLength(3);
    await client.close();
    await server.close();
  });

  // Made after cutting, so not in the cut lines: listed beside them, and a
  // reason to count a part on its own.
  it("lists countersinks and edge holes and keeps such parts apart", async () => {
    const { client, server } = await connect(engine);
    const id = await loonSession(
      client,
      `[let hole [translate 30.0 20.0 -1.0 [cylinder 2.0 9.0]]]
       [let sink [translate 30.0 20.0 4.0 [cone 2.0 5.0 3.0]]]
       [let edge [translate 70.0 -1.0 3.0 [rotate -90.0 0.0 0.0 [cylinder 1.5 13.0]]]]
       [let blank [cube 100.0 60.0 6.0]]
       [root-named [difference hole blank] "al5052" "plain"]
       [root-named [difference hole [difference sink blank]] "al5052" "sunk"]
       [root-named [difference edge [difference hole blank]] "al5052" "drilled"]`,
    );
    const r = (await client.callTool({
      name: "flat_pattern_from_solid",
      arguments: { document_id: id, material: "al-soft" },
    })) as ToolCallResult;
    expect(r.isError).toBeFalsy();
    const patterns = bodyOf(r).patterns as Array<Record<string, unknown>>;
    expect(patterns).toHaveLength(3);
    const of = (name: string) =>
      patterns.find((p) => (p.parts as Array<{ name: string }>)[0]!.name === name)!;
    expect(of("plain").countersinks).toBeUndefined();
    expect(of("plain").edge_holes).toBeUndefined();

    const [sink] = of("sunk").countersinks as Array<Record<string, number>>;
    expect(sink).toMatchObject({ side: "front", face_normal: [0, 0, 1], sunk_mm: 0 });
    expect(sink!.large_diameter_mm).toBeCloseTo(8, 1);
    expect(sink!.hole_diameter_mm).toBeCloseTo(4, 1);
    expect(sink!.angle_deg).toBeCloseTo(90, 0);

    const [hole] = of("drilled").edge_holes as Array<Record<string, unknown>>;
    const openings = hole!.openings as number[][];
    expect(openings).toHaveLength(1);
    [70, 0, 3].forEach((x, i) => expect(openings[0]![i]).toBeCloseTo(x, 1));
    expect(hole!.diameter_mm).toBeCloseTo(3, 1);
    expect(hole!.depth_mm).toBeCloseTo(12, 1);
    await client.close();
    await server.close();
  });

  describe("counts parts as one pattern only if they are the same part", () => {
    const hole = (x: number, y: number, r = "4.0") => `[translate ${x} ${y} -1.0 [cylinder ${r} 8.0]]`;
    const plate = (...cuts: string[]) =>
      cuts.reduce((part, cut) => `[difference ${cut} ${part}]`, "[cube 100.0 60.0 5.0]");
    /** An angle with outside legs `a` and `b`: the same flat length for the same sum. */
    const lBracket = (a: number, b: number) =>
      `[extrude 48.0 0.0 0.0 [sketch 0.0 0.0 0.0 0.0 1.0 0.0 0.0 0.0 1.0 #[[line ${a}.0 0.0 ${a}.0 3.0] [line ${a}.0 3.0 6.0 3.0] [arc 6.0 3.0 3.0 6.0 6.0 6.0 false] [line 3.0 6.0 3.0 ${b}.0] [line 3.0 ${b}.0 0.0 ${b}.0] [line 0.0 ${b}.0 0.0 6.0] [arc 0.0 6.0 6.0 0.0 6.0 6.0 true] [line 6.0 0.0 ${a}.0 0.0]]]]`;
    const slot = (w: number, h: number) => `[translate ${50 - w / 2} ${30 - h / 2} -1.0 [cube ${w.toFixed(3)} ${h.toFixed(3)} 8.0]]`;
    const sink = (z: string) => `[translate 20 20 ${z} [cone 2.0 5.0 3.0]]`;
    const cases: Array<[string, string, string, number[]]> = [
      ["the hole in another place", plate(hole(20, 20)), plate(hole(35, 25)), [1, 1]],
      ["one of two holes in another place", plate(hole(20, 20), hole(70, 40)), plate(hole(20, 20), hole(70, 30)), [1, 1]],
      ["the mirrored plate", plate(hole(20, 20)), plate(hole(80, 20)), [1, 1]],
      ["a slot turned on the spot", plate(slot(30, 10)), plate(slot(10, 30)), [1, 1]],
      ["a hole 0.03 mm wider", plate(hole(20, 20)), plate(hole(20, 20, "4.015")), [1, 1]],
      ["a slot 0.03 mm wider", plate(slot(30, 10)), plate(slot(30, 10.03)), [1, 1]],
      ["a countersink 0.015 mm wider", plate(hole(20, 20, "2.0"), sink("3.0")), plate(hole(20, 20, "2.0"), sink("2.9925")), [1, 1]],
      ["a hole 0.01 mm to the side", plate(hole(20, 20)), plate(hole(20.01, 20)), [2]],
      ["the bend in another place", lBracket(70, 30), lBracket(60, 40), [1, 1]],
      ["the same plate", plate(hole(20, 20)), plate(hole(20, 20)), [2]],
      ["the same plate drawn half a turn round", plate(hole(20, 20)), plate(hole(80, 40)), [2]],
      ["the same plate standing askew", plate(hole(20, 20)), `[rotate 0.0 0.0 33.0 ${plate(hole(20, 20))}]`, [2]],
      ["the same holes cut in another order", plate(hole(20, 20), hole(70, 40)), plate(hole(70, 40), hole(20, 20)), [2]],
    ];
    it.each(cases)("%s", async (_, a, b, want) => {
      const { client, server } = await connect(engine);
      const id = await loonSession(
        client,
        `[root-named ${a} "al5052" "a"]\n[root-named [translate 0.0 300.0 0.0 ${b}] "al5052" "b"]`,
      );
      const r = (await client.callTool({
        name: "flat_pattern_from_solid",
        arguments: { document_id: id, material: "al-soft", manual_k: 0.44 },
      })) as ToolCallResult;
      expect(r.isError).toBeFalsy();
      const patterns = bodyOf(r).patterns as Array<Record<string, unknown>>;
      expect(patterns.map((p) => p.quantity)).toEqual(want);
      await client.close();
      await server.close();
    });

    it("the same plate in another material", async () => {
      const { client, server } = await connect(engine);
      const id = await loonSession(
        client,
        ["al5052", "steel", "al5052"]
          .map((m, i) => `[root-named [translate 0.0 ${i * 300}.0 0.0 ${plate(hole(20, 20))}] "${m}" "p${i}"]`)
          .join("\n"),
      );
      const r = (await client.callTool({
        name: "flat_pattern_from_solid",
        arguments: { document_id: id },
      })) as ToolCallResult;
      const patterns = bodyOf(r).patterns as Array<Record<string, unknown>>;
      expect(patterns.map((p) => [p.material, p.quantity])).toEqual([["al5052", 2], ["steel", 1]]);
      await client.close();
      await server.close();
    });
  });

  // The kernel's fold-back refusal, injected: no real part is known to
  // trigger it, and the tool must still not count or write such a part.
  it("reports a refused flat — no DXF, not counted", async () => {
    const { client, server } = await connect(engine);
    const real = engine.flattenSolidToSheetMetal.bind(engine);
    let calls = 0;
    const spy = vi.spyOn(engine, "flattenSolidToSheetMetal").mockImplementation((m, o) => {
      calls += 1;
      if (calls === 1) return real(m, o);
      throw new Error(
        "flat pattern does not fold back into the solid: bend 1; no flat pattern was written for this part",
      );
    });
    const both = await loonSession(
      client,
      `${uChannel("wide", 150, 40, 40)}\n${uChannel("tall", 90, 110, 30)}\n[root wide "al5052"]\n[root [translate 0 200 0 tall] "al5052"]`,
    );
    const batch = (await client.callTool({
      name: "flat_pattern_from_solid",
      arguments: { document_id: both, material: "al-soft", manual_k: 0.44 },
    })) as ToolCallResult;
    spy.mockRestore();
    expect(batch.isError).toBeFalsy();
    const body = bodyOf(batch);
    const patterns = body.patterns as Array<Record<string, unknown>>;
    expect(patterns).toHaveLength(1);
    expect(patterns[0]!.quantity).toBe(1);
    expect(typeof patterns[0]!.dxf).toBe("string");
    const refused = body.refused as Array<Record<string, unknown>>;
    expect(refused).toHaveLength(1);
    expect(String(refused[0]!.reason)).toContain("no flat pattern was written");
    expect(refused[0]).not.toHaveProperty("dxf");
    expect(body.not_sheet_metal).toBeUndefined();
    expect(body.nest_input as unknown[]).toHaveLength(1);
    expect(String(body.summary)).toContain("covering 1 part(s)");
    expect(String(body.summary)).toContain("REFUSED");
    expect(String(body.summary).startsWith("INCOMPLETE SET")).toBe(true);
    expect(Object.keys(body)[0]).toBe("INCOMPLETE");
    expect(body.complete).toBe(false);
    const bt = patterns[0]!.bend_table as Array<Record<string, unknown>>;
    expect(bt.every((b) => b.k_factor === 0.44 && b.k_factor_source === "given (manual_k)")).toBe(true);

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
