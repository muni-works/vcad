import { describe, it, expect, beforeAll, beforeEach } from "vitest";
import { Engine } from "@vcad/engine";
import { getNodePcb, getPcbNodeIds } from "@vcad/core";
import { createSchematic, drcPcb, placeComponents, routeDiffPair } from "../tools/ecad.js";
import { documents } from "../tools/session.js";

beforeAll(async () => {
  await Engine.init();
});
beforeEach(() => {
  documents.clear();
});

// eslint-disable-next-line @typescript-eslint/no-explicit-any
function out(result: { content: Array<{ type: string; text: string }> }): any {
  return JSON.parse(result.content[0]!.text);
}

const pin = (number: string, name: string) => ({ number, name, type: "Passive" });

/** Two 0805 resistors 20 mm apart carrying a P/N pair pad-to-pad. */
async function pairBoard(): Promise<string> {
  const id = out(
    await createSchematic({
      components: [
        { ref: "R1", value: "0", footprint: "Resistor_SMD:R_0805_2012Metric", x: 10, y: 15, pins: [pin("1", "1"), pin("2", "2")] },
        { ref: "R2", value: "0", footprint: "Resistor_SMD:R_0805_2012Metric", x: 30, y: 15, pins: [pin("1", "1"), pin("2", "2")] },
      ],
      nets: { DP_P: ["R1.1", "R2.1"], DP_N: ["R1.2", "R2.2"] },
    }),
  ).document_id as string;
  out(await placeComponents({ document_id: id, board_width: 40, board_height: 30 }));
  return id;
}

function pcbOf(id: string) {
  const doc = documents.get(id)!;
  const ids = getPcbNodeIds(doc);
  return getNodePcb(doc, ids[0]!)!;
}

describe("route_diff_pair is obstacle-aware", () => {
  it("never lays the pair through foreign copper on its straight path", async () => {
    const id = await pairBoard();
    const pcb = pcbOf(id);
    const pads = pcb.footprints.flatMap((fp) =>
      fp.pads.map((p) => ({ net: p.net, x: fp.position.x + p.position.x, y: fp.position.y + p.position.y })),
    );
    const xs = pads.map((p) => p.x);
    const ys = pads.map((p) => p.y);
    const midX = (Math.min(...xs) + Math.max(...xs)) / 2;
    // A foreign-net wall across the straight corridor on FCu (stopping short
    // of the board edges so the board stays legal on its own).
    pcb.traces.push({
      start: { x: midX, y: Math.min(...ys) - 6 },
      end: { x: midX, y: Math.max(...ys) + 6 },
      width: 0.3,
      layer: "FCu",
      net: "BLOCK",
      source: "manual",
    });
    const before = await drcPcb(pcb, "summary");
    expect(before.success).toBe(true);
    const shortsBefore = before.success ? (before.byRule.Short ?? 0) : 0;

    const r = out(await routeDiffPair({ document_id: id, net_p: "DP_P", net_n: "DP_N" }));
    const after = await drcPcb(pcbOf(id), "summary");
    expect(after.success).toBe(true);
    if (!after.success) return;
    // The old straight router shorted both legs into the wall.
    expect(after.byRule.Short ?? 0).toBe(shortsBefore);
    expect(after.byRule.Clearance ?? 0).toBe(0);
    if (r.success) {
      expect(r.mode).toBe("routed");
      expect(after.byRule.UnconnectedNet ?? 0).toBe(0);
    } else {
      // Refusing is acceptable; shipping a short is not. Nothing committed.
      expect(pcbOf(id).traces.filter((t) => t.net.startsWith("DP_"))).toHaveLength(0);
    }
  });

  it("keeps the coupled straight pair on a clear channel", async () => {
    const id = await pairBoard();
    const r = out(await routeDiffPair({ document_id: id, net_p: "DP_P", net_n: "DP_N" }));
    expect(r.success).toBe(true);
    expect(["coupled", "routed"]).toContain(r.mode);
    const after = await drcPcb(pcbOf(id), "summary");
    expect(after.success && (after.byRule.Short ?? 0)).toBe(0);
  });
});
