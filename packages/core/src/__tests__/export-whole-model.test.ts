/** An export that fails gives an error, never another part's file. */
import { describe, it, expect } from "vitest";
import type { EvaluatedScene } from "@vcad/engine";
import type { Document } from "@vcad/ir";
import { exportStepBuffer } from "../utils/export-step.js";
import { exportStlBuffer } from "../utils/export-stl.js";
import { exportGltfBuffer } from "../utils/export-gltf.js";

const part = (toStepBuffer: () => Uint8Array, triangles = 1) => ({
  mesh: { positions: new Float32Array(triangles * 9), indices: new Uint32Array(triangles * 3) },
  material: "default",
  solid: { canExportStep: () => true, toStepBuffer },
});
const broken = part(() => {
  throw new Error("half-edge has no parent edge");
});
const good = part(() => new Uint8Array([1, 2, 3]));
const doc = {
  nodes: {
    "1": { id: 1, name: "plate", op: { type: "Cube" } },
    "2": { id: 2, name: "clip", op: { type: "Cube" } },
  },
  roots: [{ root: 1, material: "default" }, { root: 2, material: "default" }],
} as unknown as Document;
const scene = (...parts: ReturnType<typeof part>[]): EvaluatedScene => ({ parts, clashes: [] });

describe("exportStepBuffer", () => {
  it("writes the one part", () => {
    expect([...exportStepBuffer(scene(good), doc)]).toEqual([1, 2, 3]);
  });
  it("doesn't hand over the next part when the first can't be written", () => {
    expect(() => exportStepBuffer(scene(broken, good), doc)).toThrow(/^Nothing was exported\./);
    expect(() => exportStepBuffer(scene(broken), doc)).toThrow(/half-edge has no parent edge/);
  });
  it("doesn't pass off the first part as the whole model", () => {
    expect(() => exportStepBuffer(scene(good, good), doc)).toThrow(/this model has 2/);
  });
});

describe("mesh exports", () => {
  const failed: EvaluatedScene = {
    ...scene(good, part(() => new Uint8Array(), 0)),
    failures: [{ scope: "root[1]", node_id: 2, error: "bad radius" }],
  };
  it.each([
    ["STL", exportStlBuffer],
    ["GLB", exportGltfBuffer],
  ])("%s refuses a model with a failed part", (_, write) => {
    expect(() => write(failed, doc)).toThrow(/^Nothing was exported\..*'clip' failed to build: bad radius/);
  });
});
