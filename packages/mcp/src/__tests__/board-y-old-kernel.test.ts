import { describe, expect, it, vi } from "vitest";

// A kernel from before boards could be turned: the engine reports "unavailable".
const old = vi.hoisted(() => async () => ({
  ok: false,
  reason: "unavailable",
  message: "this vcad kernel is too old",
}));
vi.mock("@vcad/engine", async (original) => ({
  ...(await original<typeof import("@vcad/engine")>()),
  flipBoardY: old,
  footprintFaults: old,
}));

import { createSchematic, exportGerber, exportKicad, placeComponents, validateForFab } from "../tools/ecad.js";

type Result = { isError?: boolean; content: Array<{ text: string }> };

describe("exports with an old kernel", () => {
  it("are refused with the reason", async () => {
    const made = (await createSchematic({
      components: [
        { ref: "R1", value: "1k", footprint: "Resistor_SMD:R_0805", pins: [{ number: "1", name: "A" }, { number: "2", name: "B" }] },
      ],
    })) as Result;
    const document_id = JSON.parse(made.content[0].text).document_id as string;
    await placeComponents({ document_id, board_width: 30, board_height: 20 });
    for (const run of [exportKicad, exportGerber]) {
      const refused = (await run({ document_id, require_clean_drc: false })) as Result;
      expect(refused.isError).toBe(true);
      expect(refused.content[0].text).toContain("too old");
    }
    const verdict = JSON.parse(((await validateForFab({ document_id })) as Result).content[0].text);
    expect(JSON.stringify(verdict)).toContain("too old");
    expect(verdict.verdict).not.toBe("ready");
  });
});
