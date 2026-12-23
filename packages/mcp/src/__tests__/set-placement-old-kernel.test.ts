import { describe, expect, it, vi } from "vitest";

// A kernel build from before ecadPlacePart: the engine reports "unavailable".
vi.mock("@vcad/engine", async (original) => ({
  ...(await original<typeof import("@vcad/engine")>()),
  placePart: async () => ({ ok: false, reason: "unavailable", message: "kernel too old" }),
}));

import { createSchematic, placeComponents, setPlacement } from "../tools/ecad.js";
import type { Document, Pcb } from "@vcad/ir";
import { getSession } from "../tools/session.js";

type Result = { isError?: boolean; content: Array<{ text: string }> };

describe("set_placement with a kernel that can't change sides", () => {
  it("refuses the bottom and changes nothing, but still moves parts on top", async () => {
    const made = (await createSchematic({
      components: [
        { ref: "R1", value: "1k", footprint: "Resistor_SMD:R_0805", pins: [{ number: "1", name: "A" }, { number: "2", name: "B" }] },
      ],
    })) as Result;
    const id = JSON.parse(made.content[0].text).document_id as string;
    await placeComponents({ document_id: id, board_width: 30, board_height: 20 });
    const fp = () => {
      const nodes = Object.values((getSession(id) as Document).nodes);
      const op = nodes.find((n) => (n.op as { type: string }).type === "PcbBoard")!.op;
      return (op as unknown as { board: Pcb }).board.footprints[0];
    };
    const before = structuredClone(fp());

    const refused = (await setPlacement({
      document_id: id,
      placements: [{ ref: "R1", x: 5, y: 5, side: "bottom" }],
    })) as Result;
    expect(refused.isError).toBe(true);
    expect(refused.content[0].text).toContain("Nothing was changed");
    expect(fp()).toEqual(before);

    const moved = (await setPlacement({
      document_id: id,
      placements: [{ ref: "R1", x: 5, y: 5, side: "top" }],
    })) as Result;
    expect(moved.isError).toBeFalsy();
    expect(fp().position).toEqual({ x: 5, y: 5 });
  });
});
