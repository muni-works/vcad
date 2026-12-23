/**
 * A part that is placed in an assembly and listed as a scene root as well has
 * a loose copy where it was modelled. A clearance check that named the part
 * measured that copy, so it passed while the placed parts collided.
 */
import { describe, it, expect, beforeAll } from "vitest";
import { Engine } from "@vcad/engine";
import type { ClearanceSpec, DesignReceipt, Document } from "@vcad/ir";
import { injectHud, verifySequenceClearance } from "../tools/animate.js";
import { checkClearance, clearanceReceiptClaims, verifyClearanceClaims } from "../tools/clearance.js";
import { registerSession } from "../tools/session.js";

let engine: Engine;
beforeAll(async () => {
  engine = await Engine.init();
});

const v = (x: number, y = 0, z = 0) => ({ x, y, z });
const at = (x: number) => ({ translation: v(x), rotation: v(0), scale: v(1, 1, 1) });
const cube = (id: number, name: string | null) => ({ id, name, op: { type: "Cube", size: v(10, 10, 10) } });

/** Two 10 mm cubes, modelled 90 mm apart. The placed plate starts at 0, the posts at `posts`. */
function doc(posts: number[], specs: Array<Partial<ClearanceSpec>> = []): Document {
  return {
    version: "0.1",
    nodes: {
      "1": cube(1, "plate"),
      "2": cube(2, null),
      "3": { id: 3, name: "post", op: { type: "Translate", child: 2, offset: v(100) } },
    },
    materials: {},
    part_materials: {},
    roots: [{ root: 1, material: "default" }, { root: 3, material: "default" }],
    partDefs: { plate: { id: "plate", root: 1 }, post: { id: "post", root: 3 } },
    instances: [
      { id: "plate-1", partDefId: "plate", transform: at(0) },
      ...posts.map((x, i) => ({ id: `post-${i + 1}`, partDefId: "post", transform: at(x - 100) })),
    ],
    clearance_specs: specs.map((s) => ({ label: "gap", min_mm: 5, ...s })),
  } as unknown as Document;
}

async function run(document: Document, args: Record<string, unknown>) {
  const r = await checkClearance({ document_id: registerSession(document), ...args }, engine);
  const text = r.content[0]!.text;
  return "isError" in r ? { error: text } : (JSON.parse(text) as Record<string, unknown>);
}

const HINT = "is placed in the assembly as plate-1. Name the placement: plate-1.";
const NAMES = [["plate", "post"], ["1", "3"], ["0:1", "0:3"]] as const;
const OVERLAP = 5;
const TWO_MM = 12;

describe.each([["overlapping", OVERLAP, 0], ["2 mm apart", TWO_MM, 2]] as const)("placed parts %s", (_, x, mm) => {
  it.each(NAMES)("aren't measured as '%s' and '%s'", async (a, b) => {
    const document = doc([x]);
    for (const extra of [{}, { label: "gap" }, { max_mm: 6 }]) {
      const { error } = await run(document, { group_a: [a], group_b: [b], min_mm: 5, ...extra });
      expect(error).toContain(HINT);
      expect(error).toContain("post-1");
    }
    expect(document.clearance_specs).toEqual([]);
  });

  it("are measured by instance id", async () => {
    const args = { group_a: ["plate-1"], group_b: ["post-1"], min_mm: 5, label: "gap" };
    expect(await run(doc([x]), args)).toMatchObject({ pass: false, measured_mm: mm, spec_saved: true });
  });

  it.each(NAMES)("a saved check on '%s' and '%s' is not proven", (a, b) => {
    for (const extra of [{}, { max_mm: 6 }]) {
      const claims = clearanceReceiptClaims(doc([x], [{ group_a: [a], group_b: [b], ...extra }]), engine);
      expect(claims[0]!.verdict).toBe("unverifiable");
      expect(claims[0]!.details).toMatch(/^not proven: /);
      expect(claims[0]!.details).toContain(HINT);
    }
  });

  it("a receipt that says 'pass' for the loose copies no longer holds", () => {
    const base = { label: "gap", group_a: ["0:1"], group_b: ["0:3"], required_mm: 5, measured_mm: 90, holds: true };
    for (const details of [base, { ...base, analytic_fit: true, max_mm: 95 }]) {
      const claims = [{ id: "mech.clearance.gap", details: JSON.stringify(details) }];
      const { status, checks } = verifyClearanceClaims(doc([x]), engine, { claims } as unknown as DesignReceipt);
      expect(status).toBe("Violated");
      expect(checks[0]!.reason).toMatch(/^not proven: /);
      expect(checks[0]!.reason).toContain(HINT);
    }
  });
});

it("names every placement", async () => {
  const { error } = await run(doc([5, 50]), { group_a: ["plate-1"], group_b: ["post"], min_mm: 5 });
  expect(error).toBe("Error: 'post' is placed in the assembly as post-1, post-2. Name the placements you mean: post-1, post-2.");
});

describe("the check without names", () => {
  it("finds a collision once, between the placed parts", async () => {
    const got = await run(doc([OVERLAP]), {});
    expect(got).toMatchObject({ pass: false, interference_count: 1, parts_checked: 2 });
    expect(got.findings).toMatchObject([{ a: { id: "plate-1" }, b: { id: "post-1" } }]);
  });

  it("doesn't report a part against its own loose copy", async () => {
    expect(await run(doc([50]), {})).toMatchObject({ pass: true, interference_count: 0, parts_checked: 2 });
  });

  it("says which placement to name in ignore_pairs", async () => {
    const got = await run(doc([OVERLAP]), { ignore_pairs: [["plate", "post"]] });
    expect(got.pass).toBe(false);
    expect(got.note).toContain(HINT);
  });
});

it("still measures loose parts that nothing places", async () => {
  const document = doc([]);
  document.instances = [];
  expect(await run(document, { group_a: ["plate"], group_b: ["post"], min_mm: 5 })).toMatchObject({
    pass: true,
    measured_mm: 90,
  });
});

it("an animation's report doesn't leave out a check it can't measure", () => {
  const document = doc([50], [
    { label: "named right", group_a: ["plate-1"], group_b: ["post-1"] },
    { label: "named loose", group_a: ["plate"], group_b: ["post"] },
  ]);
  const report = verifySequenceClearance(document, [{ t: 0, parameters: {}, joints: {} }] as never, engine)!;
  expect(report.specs).toMatchObject([{ label: "named right", holds: true }]);
  expect(report.not_proven).toMatchObject([{ label: "named loose" }]);
  expect(report.all_hold).toBe(false);
  const svg = injectHud('<svg viewBox="0 0 100 100"></svg>', "t", { label: "named loose", holds: false });
  expect(svg).toContain("named loose not proven ✗");
});
