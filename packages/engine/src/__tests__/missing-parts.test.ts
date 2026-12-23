/** A file written from a scene must not silently lack a part that failed. */
import { describe, it, expect } from "vitest";
import type { Document } from "@vcad/ir";
import { missingParts, refuseMissingParts } from "../missing-parts.js";
import type { EvaluatedScene, TriangleMesh } from "../mesh.js";

const mesh = (triangles: number): TriangleMesh => ({
  positions: new Float32Array(triangles * 9),
  indices: new Uint32Array(triangles * 3),
});
const scene = (triangles: number[], more: Partial<EvaluatedScene> = {}): EvaluatedScene => ({
  parts: triangles.map((n) => ({ mesh: mesh(n), material: "default" })),
  clashes: [],
  ...more,
});
const vec = { x: 0, y: 0, z: 0 };
const doc = (more: Record<string, unknown> = {}): Document =>
  ({
    version: "0.1",
    nodes: {
      "1": { id: 1, name: "hidden", op: { type: "Cube", size: vec } },
      "2": { id: 2, name: "plate", op: { type: "Cube", size: vec } },
      "3": { id: 3, name: null, op: { type: "Translate", child: 2, offset: vec } },
      "4": { id: 4, name: "outline", op: { type: "Sketch2D", segments: [] } },
    },
    materials: {},
    part_materials: {},
    roots: [
      { root: 1, material: "default", visible: false },
      { root: 3, material: "default" },
      { root: 4, material: "default" },
    ],
    ...more,
  }) as unknown as Document;

describe("missingParts", () => {
  it("finds nothing in a whole scene, and doesn't count a loose sketch", () => {
    expect(missingParts(scene([12, 0]), doc())).toEqual([]);
    expect(() => refuseMissingParts(scene([12, 0]), doc())).not.toThrow();
  });

  it("lets what is empty on purpose through: helpers and operations on helpers only", () => {
    const op = (o: Record<string, unknown>) => ({ id: 5, name: "aid", op: o });
    const roots = [{ root: 5, material: "default" }];
    const missing = (o: Record<string, unknown>) => {
      const d = doc({ roots });
      d.nodes["5"] = op(o) as unknown as Document["nodes"][string];
      return missingParts(scene([0]), d);
    };
    expect(missing({ type: "Text2D" })).toEqual([]);
    expect(missing({ type: "Empty" })).toEqual([]);
    expect(missing({ type: "Rotate", child: 4 })).toEqual([]);
    expect(missing({ type: "Union", left: 4, right: 4 })).toEqual([]);
    // Something solid went in: nothing coming out is a lost part.
    expect(missing({ type: "Difference", left: 2, right: 1 })).toEqual(["'aid' came out empty"]);
    expect(missing({ type: "Extrude", sketch: 4 })).toEqual(["'aid' came out empty"]);
  });

  it("names a failed part once, also behind a hidden one and under its placement", () => {
    const s = scene([0, 0], { failures: [{ scope: "root[1]", node_id: 3, error: "bad radius" }] });
    expect(missingParts(s, doc())).toEqual(["'plate' failed to build: bad radius"]);
    expect(() => refuseMissingParts(s, doc())).toThrow(
      /^Nothing was exported\. The file would be missing 1 part: 'plate' failed to build: bad radius\./,
    );
  });

  it("reports a failed part even when a stand-in mesh is shown for it", () => {
    const s = scene([12, 0], { failures: [{ scope: "root[1]", node_id: 3, error: "bad radius" }] });
    expect(missingParts(s, doc())).toHaveLength(1);
  });

  it("reports a part that came out empty", () => {
    expect(missingParts(scene([0, 0]), doc())).toEqual(["'plate' came out empty"]);
    const unnamed = doc();
    unnamed.nodes["2"]!.name = null;
    expect(missingParts(scene([0, 0]), unnamed)).toEqual(["part 1 came out empty"]);
  });

  it("says when a part is only a link to a mesh file", () => {
    const d = doc();
    d.nodes["2"]!.op = { type: "mesh_import", path: "meshes/foot.stl" } as never;
    expect(missingParts(scene([0, 0]), d)[0]).toContain("link to the mesh file 'meshes/foot.stl'");
  });

  it("reports instances of a failed part, and only used ones", () => {
    const failures = [{ scope: 'partDef["arm"]', node_id: 9, error: "bad radius" }];
    const inst = (triangles: number) => ({
      instanceId: "arm-1", partDefId: "arm", name: "left arm", mesh: mesh(triangles), material: "default",
    });
    const d = doc({ roots: [] });
    expect(missingParts(scene([], { failures, instances: [inst(0)] }), d)).toEqual([
      "'left arm' failed to build: bad radius",
    ]);
    expect(missingParts(scene([], { failures, instances: [] }), d)).toEqual([]);
  });

  it("reports an instance whose part doesn't exist", () => {
    const d = doc({ roots: [], partDefs: {}, instances: [{ id: "arm-1", partDefId: "arm" }] });
    expect(missingParts(scene([]), d)).toEqual(["'arm-1' refers to a part that doesn't exist"]);
  });
});
