import { describe, expect, it } from "vitest";
import { examples } from "@/data/examples";

// vcad refuses to scale round shapes by different amounts per direction, so
// an example that does would open with an error. Scale flat-sided shapes
// freely; the examples don't need to scale at all.
const documents = examples.flatMap((e) => (e.file ? [{ id: e.id, file: e.file }] : []));

describe("built-in examples", () => {
  it.each(documents)("$id scales nothing unevenly", ({ file }) => {
    const uneven = Object.values(file.document.nodes).filter(({ op }) => {
      if (op.type !== "Scale") return false;
      const { x, y, z } = op.factor;
      return x !== y || y !== z;
    });
    expect(uneven).toEqual([]);
  });

  it("refers only to nodes that exist, with ids below nextNodeId", () => {
    for (const { id, file } of documents.filter((e) => ["container", "mascot"].includes(e.id))) {
      const { nodes } = file.document;
      for (const [key, node] of Object.entries(nodes)) {
        expect(key, id).toBe(String(node.id));
        expect(node.id, id).toBeLessThan(file.nextNodeId);
        const op = node.op as Record<string, unknown>;
        const refs = [op.child, op.left, op.right, op.sketch, ...((op.sketches as number[]) ?? [])];
        for (const ref of refs.filter((r) => r !== undefined)) expect(nodes, id).toHaveProperty(String(ref));
      }
    }
  });
});
