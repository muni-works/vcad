/**
 * `allow_contact` lets a pair touch. It must not let another pair, or another
 * pose, that is too close but doesn't touch pass along with it.
 */
import { describe, it, expect, beforeAll } from "vitest";
import { Engine } from "@vcad/engine";
import type { DesignReceipt, Document } from "@vcad/ir";
import { verifySequenceClearance } from "../tools/animate.js";
import { checkClearance, clearanceReceiptClaims, verifyClearanceClaims } from "../tools/clearance.js";
import { registerSession } from "../tools/session.js";

let engine: Engine;
beforeAll(async () => {
  engine = await Engine.init();
});

const v = (x: number, y = 0, z = 0) => ({ x, y, z });

/** 10 mm cubes: "base" at 0, "flush" touching it, "near" `gap` mm away. */
function loose(gap: number): Document {
  const cube = (id: number, name: string, offset: ReturnType<typeof v>) => ({
    [id * 2 - 1]: { id: id * 2 - 1, name: null, op: { type: "Cube", size: v(10, 10, 10) } },
    [id * 2]: { id: id * 2, name, op: { type: "Translate", child: id * 2 - 1, offset } },
  });
  return {
    version: "0.1",
    nodes: { ...cube(1, "base", v(0)), ...cube(2, "flush", v(10)), ...cube(3, "near", v(0, 10 + gap)) },
    materials: {},
    part_materials: {},
    roots: [2, 4, 6].map((root) => ({ root, material: "default" })),
  } as unknown as Document;
}

/** A cube that slides away from "base", which it touches at 0. */
function slider(): Document {
  return {
    ...loose(50),
    roots: [],
    partDefs: { base: { id: "base", root: 2 }, flush: { id: "flush", root: 4 } },
    instances: [
      { id: "base-1", partDefId: "base" },
      { id: "flush-1", partDefId: "flush" },
    ],
    joints: [{
      id: "slide", name: "slide", parentInstanceId: null, childInstanceId: "flush-1",
      parentAnchor: v(0), childAnchor: v(0), kind: { type: "Slider", axis: v(1) }, state: 0,
    }],
  } as unknown as Document;
}

/** The check's own answer, and the receipt's for the same check once saved. */
async function check(doc: Document, args: Record<string, unknown>) {
  const document_id = registerSession(doc);
  const r = await checkClearance({ document_id, min_mm: 1, allow_contact: true, label: "gap", ...args }, engine);
  const got = JSON.parse(r.content[0]!.text) as { pass: boolean; measured_mm: number };
  const claims = clearanceReceiptClaims(doc, engine);
  const { status } = verifyClearanceClaims(doc, engine, { claims } as unknown as DesignReceipt);
  return { pass: got.pass, mm: got.measured_mm, claim: claims[0]!.verdict, status };
}

const group = { group_a: ["base"], group_b: ["flush", "near"] };
const slide = (to: number) => ({
  group_a: ["base-1"], group_b: ["flush-1"], sweep: [{ joint: "slide", from: 0, to, steps: 2 }],
});

describe("allow_contact", () => {
  it("doesn't hide a pair that is too close behind one that touches", async () => {
    expect(await check(loose(0.5), group)).toEqual({ pass: false, mm: 0.5, claim: "fail", status: "Violated" });
  });

  it("doesn't hide a pose that is too close behind one that touches", async () => {
    // Poses at 0 (touching), 0.25 and 0.5 mm.
    expect(await check(slider(), slide(0.5))).toEqual({ pass: false, mm: 0.25, claim: "fail", status: "Violated" });
  });

  it("still passes when every pair and pose touches or is far enough away", async () => {
    const ok = { pass: true, mm: 0, claim: "pass", status: "Holds" };
    expect(await check(loose(3), group)).toEqual(ok);
    expect(await check(slider(), slide(3))).toEqual(ok);
  });

  it("an animation's report judges every pair the same way", () => {
    const holds = (doc: Document, group_b: string[], min_mm: number, allow_contact?: boolean) => {
      doc.clearance_specs = [{ label: "gap", group_a: ["base"], group_b, min_mm, allow_contact }];
      return verifySequenceClearance(doc, [{ t: 0, parameters: {}, joints: {} }] as never, engine)!.all_hold;
    };
    expect(holds(loose(0.5), ["flush", "near"], 1, true)).toBe(false);
    expect(holds(loose(3), ["flush", "near"], 1, true)).toBe(true);
    // Boxes that cross face to face measure 0 mm deep, but they do cross.
    expect(holds(loose(-5), ["near"], 0)).toBe(false);
  });
});
