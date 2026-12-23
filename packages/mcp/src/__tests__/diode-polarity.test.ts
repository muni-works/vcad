import { beforeAll, beforeEach, describe, expect, it } from "vitest";
import { Engine } from "@vcad/engine";
import { getNodePcb, getPcbNodeIds } from "@vcad/core";
import type { Pcb } from "@vcad/ir";
import { createSchematic, exportGerber, exportKicad, placeComponents } from "../tools/ecad.js";
import { diodesOnBoard } from "../tools/diode-polarity.js";
import { documents, getSession } from "../tools/session.js";

beforeAll(async () => {
  await Engine.init();
});
beforeEach(() => documents.clear());

type Result = { isError?: boolean; content: Array<{ text?: string }> };
const text = (r: unknown): string => (r as Result).content.map((c) => c.text ?? "").join("\n");
const json = (r: unknown): Record<string, any> => {
  expect((r as Result).isError, text(r)).toBeFalsy();
  return JSON.parse((r as Result).content[0].text!);
};

const LED = "LED_SMD:LED_0805_2012Metric";
const DIODE = "Diode_SMD:D_SOD-123";

/** D1 with pin 1 on SUPPLY and pin 2 on RETURN, and a resistor between them. */
const schematic = async (footprint: string, one: string, two: string, value = "x"): Promise<string> => {
  const pins = (a: string, b: string) => [
    { number: "1", name: a },
    { number: "2", name: b },
  ];
  const made = await createSchematic({
    components: [
      { ref: "D1", value, footprint, pins: pins(one, two) },
      { ref: "R1", value: "1k", footprint: "Resistor_SMD:R_0805_2012Metric", pins: pins("P1", "P2") },
    ],
    nets: { SUPPLY: ["D1.1", "R1.1"], RETURN: ["D1.2", "R1.2"] },
  });
  return json(made).document_id;
};
const place = (id: string) => placeComponents({ document_id: id, board_width: 30, board_height: 20 });
const board = (id: string): Pcb => {
  const doc = getSession(id);
  return getNodePcb(doc, getPcbNodeIds(doc)[0]!)!;
};
const rename = (id: string, one: string, two: string): void => {
  const d1 = getSession(id).schematic!.components.find((c) => c.ref === "D1")!;
  d1.pins[0].name = one;
  d1.pins[1].name = two;
};

describe("placing a diode or LED", () => {
  it.each([
    [LED, "A", "K"],
    [LED, "anode", "cathode"],
    [LED, "+", "-"],
    [LED, "A", "~"],
    [DIODE, "A", "C"],
    [DIODE, "P1", "K"],
  ])("stops for %s with pin 1 %s and pin 2 %s", async (footprint, one, two) => {
    const id = await schematic(footprint, one, two);
    const refused = await place(id);
    expect((refused as Result).isError).toBe(true);
    expect(text(refused)).toContain(`D1 (${footprint}) is the wrong way round`);
    expect(text(refused)).toContain(`pin 1 "${one}" (net "SUPPLY"), goes to pad 1`);
    expect(text(refused)).toContain(`pin 2 "${two}" (net "RETURN"), to pad 2`);
    expect(text(refused)).toContain("give the cathode pin number 1");
    expect(getPcbNodeIds(getSession(id))).toEqual([]);
  });

  it.each([
    [LED, "K", "A"],
    [LED, "-", "+"],
    [DIODE, "cathode", "anode"],
  ])("says nothing for %s with pin 1 %s and pin 2 %s", async (footprint, one, two) => {
    const placed = json(await place(await schematic(footprint, one, two)));
    expect((placed.warnings ?? []).join(" ")).not.toContain("D1");
  });

  it.each([
    [LED, "~", "~"],
    [DIODE, "1", "2"],
    [DIODE, "K", "K"],
    // "+" on a Zener or TVS can be its cathode.
    [DIODE, "+", "-"],
  ])("notes where pin 1 goes for %s with pins %s and %s", async (footprint, one, two) => {
    const placed = json(await place(await schematic(footprint, one, two)));
    expect(placed.warnings.join(" ")).toContain(
      `D1 (${footprint}): pad 1 is the cathode; your pin 1 (net "SUPPLY") goes there`,
    );
  });

  it("leaves other parts and bidirectional ones alone", async () => {
    for (const [footprint, value] of [
      ["Resistor_SMD:R_0805_2012Metric", "x"],
      [DIODE, "TVS bidirectional"],
    ]) {
      const placed = json(await place(await schematic(footprint, "A", "K", value)));
      expect((placed.warnings ?? []).join(" ")).not.toContain("D1");
    }
  });
});

describe("exporting a board that is already placed", () => {
  const placed = async (one: string, two: string): Promise<string> => {
    const id = await schematic(LED, "~", "~");
    json(await place(id));
    rename(id, one, two);
    return id;
  };

  it("stops when the anode is on the cathode pad", async () => {
    const id = await placed("A", "K");
    const kicad = await exportKicad({ document_id: id, filename: "board.kicad_pcb" });
    // The board isn't routed; without this the design check would block the export first.
    const gerber = await exportGerber({ document_id: id, require_clean_drc: false });
    for (const refused of [gerber, kicad]) {
      expect((refused as Result).isError).toBe(true);
      expect(text(refused)).toContain(`D1 (${LED}) is the wrong way round`);
      expect(text(refused)).toContain("route both nets again");
    }
  });

  it("goes by the copper when the schematic was corrected and the part not placed again", async () => {
    const id = await placed("A", "K");
    const doc = getSession(id);
    const d1 = doc.schematic!.components.find((c) => c.ref === "D1")!;
    d1.pins[0].number = "2";
    d1.pins[1].number = "1";
    doc.schematic!.nets = { SUPPLY: ["D1.2", "R1.1"], RETURN: ["D1.1", "R1.2"] };
    const refused = await exportKicad({ document_id: id, filename: "board.kicad_pcb" });
    expect(text(refused)).toContain("is the wrong way round");
    json(await place(id));
    json(await exportKicad({ document_id: id, filename: "board.kicad_pcb" }));
  });

  it("only notes it without names, or on a part that was read from a file", async () => {
    const unnamed = await placed("~", "~");
    expect(text(await exportKicad({ document_id: unnamed, filename: "board.kicad_pcb" }))).toContain(
      "pad 1 is the cathode; your pin 1",
    );
    const id = await placed("A", "K");
    const pcb = board(id);
    for (const fp of pcb.footprints) delete fp.properties!.padSource;
    const net = (_: unknown, pin: { number: string }) => (pin.number === "1" ? "SUPPLY" : "RETURN");
    const found = diodesOnBoard(getSession(id).schematic!.components, pcb, net);
    expect(found.reversed).toEqual([]);
    expect(found.notes.join(" ")).toContain("read from a file");
  });
});
