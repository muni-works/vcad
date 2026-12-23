/**
 * A part that is placed in an assembly and listed as a scene root as well is
 * one part. It used to be exported, priced and weighed twice.
 */
import { describe, it, expect, beforeAll } from "vitest";
import { mkdtempSync, readFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Engine } from "@vcad/engine";
import type { Document } from "@vcad/ir";
import { measureDocument } from "../fabricate/geometry.js";
import { exportCad } from "../tools/export.js";
import { computeInspection } from "../tools/inspect.js";
import { computeIntegrity } from "../tools/integrity.js";

let engine: Engine;
beforeAll(async () => {
  engine = await Engine.init();
  process.env.VCAD_MCP_EXPORT_DIR = mkdtempSync(join(tmpdir(), "vcad-parts-once-"));
});

const at = (x: number) => ({
  translation: { x, y: 0, z: 0 },
  rotation: { x: 0, y: 0, z: 0 },
  scale: { x: 1, y: 1, z: 1 },
});

/** Node 1: a 10 mm cube, a part definition. Node 2: a copy of it, moved to x = 200. Node 3: a loose 5 mm cube. */
function doc(roots: number[], places: number[]): Document {
  const cube = (id: number, s: number) => ({ id, name: `cube ${id}`, op: { type: "Cube", size: { x: s, y: s, z: s } } });
  return {
    version: "0.1",
    nodes: {
      "1": cube(1, 10),
      "2": { id: 2, name: "copy", op: { type: "Translate", child: 1, offset: { x: 200, y: 0, z: 0 } } },
      "3": cube(3, 5),
    },
    materials: { steel: { name: "steel", color: [0.5, 0.5, 0.5], metallic: 1, roughness: 0.4, density: 8000 } },
    part_materials: {},
    roots: roots.map((root) => ({ root, material: "steel" })),
    partDefs: { block: { id: "block", root: 1 } },
    instances: places.map((x, i) => ({ id: `i${i}`, partDefId: "block", transform: at(x) })),
  } as unknown as Document;
}

/** Bodies in the file, as [volume, smallest x], sorted by x. */
function bodies(document: Document, ext: "stl" | "glb"): Array<[number, number]> {
  const out = JSON.parse(exportCad({ document, filename: `once.${ext}` }, engine).content[0]!.text);
  const bytes = readFileSync(out.path);
  if (ext === "stl") {
    // Each cube is 12 triangles, written one after the other.
    const cubes = bytes.readUInt32LE(80) / 12;
    return Array.from({ length: cubes }, (_, c): [number, number] => {
      const xs = Array.from({ length: 36 }, (_, v) =>
        bytes.readFloatLE(84 + (c * 12 + Math.floor(v / 3)) * 50 + 12 + (v % 3) * 12));
      const lo = Math.min(...xs);
      return [Math.round((Math.max(...xs) - lo) ** 3), Math.round(lo)];
    }).sort((a, b) => a[1] - b[1]);
  }
  const gltf = JSON.parse(bytes.toString("utf8", 20, 20 + bytes.readUInt32LE(12)));
  return (gltf.nodes as Array<{ mesh?: number; translation?: number[] }>)
    .filter((n) => n.mesh !== undefined)
    .map((n): [number, number] => {
      const { min, max } = gltf.accessors[gltf.meshes[n.mesh!].primitives[0].attributes.POSITION];
      return [Math.round((max[0] - min[0]) ** 3), Math.round(min[0] + (n.translation?.[0] ?? 0))];
    })
    .sort((a, b) => a[1] - b[1]);
}

describe.each(["stl", "glb"] as const)("%s", (ext) => {
  it("holds a placed part once, where the assembly puts it", () => {
    expect(bodies(doc([1], [50]), ext)).toEqual([[1000, 50]]);
  });

  it("keeps every placement, loose parts, and a copy that lies elsewhere", () => {
    expect(bodies(doc([1, 2, 3], [50, 80]), ext)).toEqual([[125, 0], [1000, 50], [1000, 80], [1000, 200]]);
  });

  it("keeps a part definition's root that nothing places", () => {
    expect(bodies(doc([1, 3], []), ext)).toHaveLength(2);
  });
});

describe("numbers", () => {
  it("the quote, inspect_cad and the integrity report count a placed part once", () => {
    const document = doc([1, 3], [50]);
    expect(measureDocument(document, engine)).toMatchObject({ parts: 2, volume_mm3: expect.closeTo(1125, 3) });
    const inspected = computeInspection(document, engine);
    expect(inspected.volume_mm3).toBeCloseTo(1125, 3);
    expect(inspected.parts).toBe(2);
    // The placed part names no material, its root does.
    expect(inspected.mass_g).toBeCloseTo(9, 6);
    expect(computeIntegrity(document, engine)?.volume_mm3).toBeCloseTo(1125, 3);
  });
});
