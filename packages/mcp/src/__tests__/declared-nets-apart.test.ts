/**
 * Nets that `nets` declares apart stay apart on the board. A label or wire
 * anywhere on the sheet used to join all pins without x and y of a part: their
 * pads got one net, and DRC, the fab check and the Gerber export found it clean.
 */
import { describe, it, expect, beforeAll, beforeEach } from "vitest";
import { Engine } from "@vcad/engine";
import type { Pcb } from "@vcad/ir";
import { createSchematic, exportKicad, inspectSchematic, placeComponents, runErc, updateSchematic } from "../tools/ecad.js";
import { readKicadSchNets } from "../tools/kicad-sch-nets.js";
import { documents } from "../tools/session.js";

beforeAll(async () => {
  await Engine.init();
});
beforeEach(() => documents.clear());

type Out = { content: Array<{ type: string; text?: string }>; isError?: boolean };
const text = (r: unknown) => (r as Out).content.find((c) => c.type === "text")!.text!;
const out = (r: unknown) => JSON.parse(text(r));

type Pin = [number: string, x?: number, y?: number];
const part = (ref: string, x: number, pins: Pin[] = [["1"], ["2"]], more: object = {}) => ({
  ref, value: "1k", footprint: "Resistor_SMD:R_0603_1608Metric", x, y: 50.8,
  pins: pins.map(([number, px, py]) => ({ number, name: "~", type: "Passive", ...(px === undefined ? {} : { x: px, y: py }) })),
  ...more,
});
const PLACED: Pin[] = [["1", -5.08, 0], ["2", 5.08, 0]];
const NOTE = { name: "NOTE", x: 25.4, y: 152.4 }; // touches nothing
const BOARD = { board_width: 60, board_height: 60 };

const create = async (args: object) => out(await createSchematic(args as Record<string, unknown>));
const place = (document_id: string) => placeComponents({ document_id, ...BOARD });
function boardOf(document_id: string): Pcb | undefined {
  const doc = documents.get(document_id)! as unknown as { nodes: Record<string, { op: Record<string, unknown> }> };
  return Object.values(doc.nodes).map((n) => (n.op.pcb ?? n.op.board) as Pcb | undefined).find((b) => b?.footprints);
}
/** Every pad's net on the board: {"R1.1": "SIG_A", …}. */
function pads(document_id: string): Record<string, string | undefined> {
  return Object.fromEntries(
    boardOf(document_id)!.footprints.flatMap((f) => f.pads.map((p) => [`${f.ref}.${p.number}`, p.net || undefined])),
  );
}
const placed = async (args: object) => {
  const { document_id } = await create(args);
  out(await place(document_id));
  return pads(document_id);
};

/** Each tool that reports nets has to give the same ones as the pads. */
async function netsEverywhere(document_id: string) {
  const byPin = (nets: Record<string, string[]>) =>
    Object.fromEntries(Object.entries(nets).flatMap(([n, pins]) => pins.map((p) => [p, n])).sort());
  const inspected = byPin(out(await inspectSchematic({ document_id })).nets);
  const sch = readKicadSchNets(out(await exportKicad({ document_id, filename: "s.kicad_sch" })).content);
  return { inspected, drawn: Object.fromEntries([...sch].map(([p, g]) => [p, g.replace(/^net /, "")]).sort()) };
}

const three = (pins?: Pin[]) => ({
  components: [part("R1", 50.8, pins), part("R2", 101.6, pins), part("R3", 152.4, pins)],
  nets: { SIG_A: ["R1.1", "R3.1"], MID: ["R1.2", "R2.1"], SIG_B: ["R2.2", "R3.2"] },
});
const THREE = { "R1.1": "SIG_A", "R1.2": "MID", "R2.1": "MID", "R2.2": "SIG_B", "R3.1": "SIG_A", "R3.2": "SIG_B" };

describe("a shared spot alone doesn't connect pins without x and y", () => {
  it.each([
    ["a label that touches nothing", { labels: [NOTE] }],
    ["a wire that touches nothing", { wires: [{ x1: 25.4, y1: 152.4, x2: 30.48, y2: 152.4 }] }],
    ["a wire that only hangs on a part", { wires: [{ x1: 50.8, y1: 50.8, x2: 50.8, y2: 76.2 }] }],
  ])("three resistors and %s", async (_, drawn) => {
    const created = await create({ ...three(), ...drawn });
    expect(JSON.stringify(created.warnings ?? [])).not.toContain("connected together");
    out(await place(created.document_id));
    expect(pads(created.document_id)).toEqual(THREE);
    expect(out(await runErc({ document_id: created.document_id })).errors).toBe(0);
    expect(await netsEverywhere(created.document_id)).toEqual({ inspected: THREE, drawn: THREE });
  });

  it("one resistor", async () => {
    const got = await placed({ components: [part("R1", 50.8)], labels: [NOTE], nets: { A: ["R1.1"], B: ["R1.2"] } });
    expect(got).toEqual({ "R1.1": "A", "R1.2": "B" });
  });

  it("two parts on one spot, and a pin of another part on it", async () => {
    const got = await placed({
      components: [part("R1", 50.8), part("R2", 50.8, undefined, { rotation: 90 }), part("R3", 55.88, PLACED)],
      labels: [NOTE],
      nets: { A: ["R1.1", "R2.2"], B: ["R1.2"], C: ["R2.1"], D: ["R3.1"], E: ["R3.2"] },
    });
    expect(got).toEqual({ "R1.1": "A", "R1.2": "B", "R2.1": "C", "R2.2": "A", "R3.1": "D", "R3.2": "E" });
  });

  it("the pins left without a position when others have one", async () => {
    const got = await placed({
      components: [part("U1", 50.8, [["1", -7.62, 0], ["2", 7.62, 0], ["3"], ["4"]], { footprint: "SOIC-8" })],
      labels: [NOTE],
      nets: { IN: ["U1.1"], OUT: ["U1.2"], EN: ["U1.3"], ADJ: ["U1.4"] },
    });
    expect(got).toMatchObject({ "U1.1": "IN", "U1.2": "OUT", "U1.3": "EN", "U1.4": "ADJ" });
  });

  it("inside a child sheet", async () => {
    const child = { name: "div", ports: ["TOP"], components: [part("R1", 50.8)], labels: [{ ...NOTE, scope: "Local" }], nets: { TOP: ["R1.1"], LOW: ["R1.2"] } };
    const got = await placed({
      components: [part("R9", 50.8)],
      nets: { VIN: ["R9.1"], X: ["R9.2"] },
      sheets: [child],
      instances: [{ name: "D1", sheet: "div", connections: { TOP: "VIN" } }],
    });
    expect(got).toEqual({ "R9.1": "VIN", "R9.2": "X", "R1.1": "VIN", "R1.2": "D1/LOW" });
  });
});

describe("what is drawn still connects", () => {
  it("a wire between two pins, and a label naming their net", async () => {
    // R1.2 at (55.88, 50.8) — R2.1 at (96.52, 50.8)
    const wire = { x1: 55.88, y1: 50.8, x2: 96.52, y2: 50.8 };
    const components = [part("R1", 50.8, PLACED), part("R2", 101.6, PLACED)];
    const { document_id } = await create({ components, wires: [wire], labels: [{ name: "MID", x: 55.88, y: 50.8 }], nets: { A: ["R1.1"], B: ["R2.2"] } });
    out(await place(document_id));
    const want = { "R1.1": "A", "R1.2": "MID", "R2.1": "MID", "R2.2": "B" };
    expect(pads(document_id)).toEqual(want);
    expect(await netsEverywhere(document_id)).toEqual({ inspected: want, drawn: want });
  });

  it("a declared net that a wire extends, beside parts without pin positions", async () => {
    const got = await placed({
      components: [part("R1", 50.8, PLACED), part("R2", 101.6, PLACED), part("R3", 152.4)],
      wires: [{ x1: 55.88, y1: 50.8, x2: 96.52, y2: 50.8 }],
      nets: { MID: ["R1.2", "R3.1"], B: ["R3.2"] },
    });
    expect(got).toEqual({ "R1.1": undefined, "R1.2": "MID", "R2.1": "MID", "R2.2": undefined, "R3.1": "MID", "R3.2": "B" });
  });

  it("a one-pin part, and two labels of one name", async () => {
    const got = await placed({
      components: [part("TP1", 50.8, [["1"]]), part("R1", 101.6, PLACED)],
      labels: [{ name: "PROBE", x: 50.8, y: 50.8 }, { name: "PROBE", x: 96.52, y: 50.8 }],
      nets: { B: ["R1.2"] },
    });
    expect(got).toMatchObject({ "TP1.1": "PROBE", "R1.1": "PROBE", "R1.2": "B" });
  });
});

describe("place_components refuses to short declared nets", () => {
  const two = [part("R1", 50.8, PLACED), part("R2", 101.6, PLACED)];
  it.each<[string, object, string[]]>([
    ["a pin listed in both", { components: two, nets: { A: ["R1.1", "R1.2"], B: ["R1.2", "R2.1"] } },
      ['pin R1.2 is listed in "A" and "B"']],
    ["a wire", { components: two, wires: [{ x1: 55.88, y1: 50.8, x2: 96.52, y2: 50.8 }], nets: { A: ["R1.2"], B: ["R2.1"] } },
      ['"A" (R1.2 at (55.88, 50.8)) meets "B" (R2.1 at (96.52, 50.8))']],
    ["a label with the other net's name", { components: two, labels: [{ name: "B", x: 55.88, y: 50.8 }], nets: { A: ["R1.2"], B: ["R2.1"] } },
      ['"A" (R1.2 at (55.88, 50.8)) meets "B" (by its label)']],
    ["a label on a part whose pins have no x and y", { components: [part("R1", 50.8)], labels: [{ name: "N", x: 50.8, y: 50.8 }], nets: { A: ["R1.1"], B: ["R1.2"] } },
      ['"A" (R1.1 at (50.8, 50.8)) meets "B" (R1.2 at (50.8, 50.8))']],
    ["a wire in a child sheet",
      { components: [part("R9", 50.8)], nets: { X: ["R9.1"] },
        sheets: [{ name: "sub", components: two, wires: [{ x1: 55.88, y1: 50.8, x2: 96.52, y2: 50.8 }], nets: { A: ["R1.2"], B: ["R2.1"] } }],
        instances: [{ name: "S1", sheet: "sub", connections: {} }, { name: "S2", sheet: "sub", connections: {} }] },
      ["In sheet 'sub': ", '"A" (R1.2 at (55.88, 50.8)) meets "B" (R2.1 at (96.52, 50.8))']],
  ])("%s", async (_, args, says) => {
    // create_schematic only warns: the sheet may be unfinished.
    const created = await create(args);
    const warned = created.warnings.filter((w: string) => w.includes("place_components will refuse"));
    expect(warned).toHaveLength(1);
    const before = JSON.stringify(documents.get(created.document_id));

    const r = await place(created.document_id);
    expect((r as Out).isError).toBe(true);
    for (const said of ["place_components REFUSED", '"A" and "B" are connected together', "Nothing was placed or changed", "use one name for them", ...says]) {
      expect(text(r)).toContain(said);
      if (says.includes(said)) expect(warned[0]).toContain(said);
    }
    expect(boardOf(created.document_id)).toBeUndefined();
    expect(JSON.stringify(documents.get(created.document_id))).toBe(before);

    // The checks and the export say the same.
    const erc = out(await runErc({ document_id: created.document_id }));
    expect(erc.details.filter((d: { message: string }) => d.message.includes('"A" and "B" are connected together'))).toHaveLength(1);
    const sch = await exportKicad({ document_id: created.document_id, filename: "s.kicad_sch" });
    expect((sch as Out).isError).toBe(true);
    expect(text(sch)).toContain('"A" and "B" are connected together');
  });

  const sharing = (ref: string, at: string, pins = "1 and 2") => `Pins ${pins} of ${ref} are connected together at ${at}`;
  const WIRE = { wires: [{ x1: 50.8, y1: 50.8, x2: 101.6, y2: 50.8 }] };
  const VCC = { labels: [{ name: "VCC", x: 50.8, y: 50.8 }] };
  /** Pins 1–2 and 3–4 are two units of a symbol, drawn on one spot. */
  const dual = part("Q1", 50.8, [["1", -5.08, 0], ["2", -5.08, 0], ["3", 5.08, 0], ["4", 5.08, 0]], { footprint: "SOT-363" });
  it.each<[string, object, string[]]>([
    ["a wire between two parts, no nets declared", { components: [part("R1", 50.8), part("R2", 101.6)], ...WIRE },
      [sharing("R1", "(50.8, 50.8)"), sharing("R2", "(101.6, 50.8)")]],
    ["a label, no nets declared", { components: [part("R1", 50.8)], ...VCC }, [sharing("R1", "(50.8, 50.8)")]],
    ["a label, one pin declared", { components: [part("R1", 50.8)], ...VCC, nets: { OUT: ["R1.2"] } }, [sharing("R1", "(50.8, 50.8)")]],
    ["units drawn on one spot, in no declared net", { components: [dual], labels: [NOTE], nets: { A: ["Q1.1", "Q1.2"] } },
      [sharing("Q1", "(55.88, 50.8)", "3 and 4")]],
  ])("pins of one part on one spot: %s", async (_, args, says) => {
    const { document_id, warnings } = await create(args);
    const r = await place(document_id);
    const sch = await exportKicad({ document_id, filename: "s.kicad_sch" });
    const erc = out(await runErc({ document_id }));
    expect([(r as Out).isError, (sch as Out).isError]).toEqual([true, true]);
    expect(text(r)).toContain("Give pins that share a spot their own x and y, or connect them in `nets`");
    expect(boardOf(document_id)).toBeUndefined();
    for (const said of says) {
      expect(text(r)).toContain(said);
      expect(text(sch)).toContain(said);
      expect(erc.details.filter((d: { severity: string; message: string }) => d.severity === "Error" && d.message.startsWith(said))).toHaveLength(1);
      expect(warnings.filter((w: string) => w.startsWith(said) && w.includes("place_components will refuse"))).toHaveLength(1);
    }
  });

  it.each<[string, object, object]>([
    ["all in one declared net", { components: [part("R1", 50.8)], ...VCC, nets: { VCC: ["R1.1", "R1.2"] } }, { "R1.1": "VCC", "R1.2": "VCC" }],
    ["pins of one name", { components: [{ ...part("J1", 50.8), pins: ["1", "2"].map((number) => ({ number, name: "GND", type: "Passive" })) }], labels: [{ name: "GND", x: 50.8, y: 50.8 }] },
      { "J1.1": "GND", "J1.2": "GND" }],
    ["one name, and a pin declared in its net",
      { components: [{ ...part("J1", 50.8), footprint: "SOIC-8", pins: [["1", "GND"], ["2", "GND"], ["3", "EP"]].map(([number, name]) => ({ number, name, type: "Passive" })) }],
        labels: [{ name: "GND", x: 50.8, y: 50.8 }], nets: { GND: ["J1.1", "J1.3"] } },
      { "J1.1": "GND", "J1.2": "GND", "J1.3": "GND" }],
    ["parts with one pin", { components: [part("TP1", 50.8, [["1"]]), part("TP2", 101.6, [["1"]])], ...WIRE, nets: { P: ["TP1.1"] } }, { "TP1.1": "P", "TP2.1": "P" }],
  ])("but not when it is meant: %s", async (_, args, want) => {
    expect(await placed(args)).toMatchObject(want);
  });

  it("places it once both have one name", async () => {
    const args = { components: two, wires: [{ x1: 55.88, y1: 50.8, x2: 96.52, y2: 50.8 }] };
    const { document_id } = await create({ ...args, nets: { A: ["R1.2"], B: ["R2.1"] } });
    expect(((await place(document_id)) as Out).isError).toBe(true);
    out(await updateSchematic({ document_id, root: { ...args, nets: { A: ["R1.2", "R2.1"] } } }));
    out(await place(document_id));
    expect(pads(document_id)).toMatchObject({ "R1.2": "A", "R2.1": "A" });
  });
});

describe("run_erc judges the declared nets, with or without pin positions", () => {
  type Typed = [number: string, name: string, type: string];
  const chip = (ref: string, x: number, pins: Typed[], at: boolean) => ({
    ref, value: "chip", footprint: "SOIC-8", x, y: 50.8,
    pins: pins.map(([number, name, type], i) => ({ number, name, type, ...(at ? { x: i ? 7.62 : -7.62, y: 0 } : {}) })),
  });
  const erc = async (args: object) => {
    const { document_id } = await create(args);
    const r = out(await runErc({ document_id }));
    expect(r.verified).toBe(true);
    return (r.details as Array<{ severity: string; message: string }>).map((d) => `${d.severity}: ${d.message}`);
  };
  const REGULATOR: Typed[] = [["1", "VIN", "PowerInput"], ["2", "VOUT", "PowerOutput"]];
  const OUTPUTS: Typed[] = [["1", "Q1", "Output"], ["2", "Q2", "Output"]];
  const NO_SOURCE = ["Warning: Power input pin on net 'RAIL' has no power source"];
  const J1 = part("J1", 152.4, PLACED);

  for (const [how, at] of [["with", true], ["without", false]] as const) {
    it(`${how} x and y: a power input nothing drives is found`, async () => {
      const args = { components: [chip("U1", 50.8, REGULATOR, at), J1], nets: { RAIL: ["U1.1", "J1.1"], OUT: ["U1.2", "J1.2"] } };
      expect(await erc(args)).toEqual(NO_SOURCE);
      expect(await erc({ ...args, labels: [NOTE] })).toEqual(NO_SOURCE);
    });

    it(`${how} x and y: two outputs on nets of their own are fine, on one net they are not`, async () => {
      const components = [chip("U2", 50.8, OUTPUTS, at), J1];
      expect(await erc({ components, nets: { X: ["U2.1", "J1.1"], Y: ["U2.2", "J1.2"] } })).toEqual([]);
      expect(await erc({ components, nets: { X: ["U2.1", "U2.2", "J1.1"], Y: ["J1.2"] } })).toEqual([
        "Error: Pin conflict on net 'X': multiple outputs (U2, U2)",
      ]);
    });
  }

  it("inside a child sheet", async () => {
    const child = { name: "reg", ports: ["OUT"], components: [chip("U1", 50.8, REGULATOR, false)], nets: { RAIL: ["U1.1"], OUT: ["U1.2"] } };
    const args = { components: [J1], nets: { V: ["J1.1"], W: ["J1.2"] }, sheets: [child], instances: [{ name: "A", sheet: "reg", connections: { OUT: "V" } }] };
    expect(await erc(args)).toContain("Warning: Power input pin on net 'A/RAIL' has no power source");
  });

  it("a connection that is only drawn counts", async () => {
    // U1.2 at (58.42, 50.8) — U2.1 at (93.98, 50.8)
    const wires = [{ x1: 58.42, y1: 50.8, x2: 93.98, y2: 50.8 }];
    const source: Typed[] = [["1", "IN", "Passive"], ["2", "VOUT", "PowerOutput"]];
    const load: Typed[] = [["1", "VIN", "PowerInput"], ["2", "IO", "Passive"]];
    const nets = { A: ["U1.1"], B: ["U2.2"] };
    const drive = (a: Typed[], b: Typed[]) => ({ components: [chip("U1", 50.8, a, true), chip("U2", 101.6, b, true)], wires, nets });
    // The wire brings the power, and joins two outputs.
    expect(await erc(drive(source, load))).toEqual([]);
    const [clash, ...rest] = await erc(drive([source[0], OUTPUTS[1]], [OUTPUTS[0], load[1]]));
    expect(clash).toMatch(/^Error: Pin conflict on net '.*': multiple outputs \(U1, U2\)$/);
    expect(rest).toEqual([]);
  });

  it("a pin listed twice in one part is still one pin", async () => {
    const pins: Typed[] = [["1", "VIN", "PowerInput"], ["2", "VOUT", "PowerOutput"], ["1", "VIN", "PowerInput"]];
    const got = await erc({ components: [chip("U1", 50.8, pins, false), J1], nets: { V: ["U1.1", "U1.2", "J1.1"], W: ["J1.2"] } });
    expect(got.filter((m) => m.includes("no power source"))).toEqual([]);
  });
});
