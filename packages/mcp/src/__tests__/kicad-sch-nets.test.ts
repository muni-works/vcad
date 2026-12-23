/**
 * export_kicad reads the schematic it wrote back the way KiCad does. Where the
 * short label wires of two pins met, KiCad used to join their nets: +3V3 to GND
 * on an ordinary two-chip circuit, with no warning from vcad.
 */
import { describe, it, expect, beforeAll, beforeEach, afterEach } from "vitest";
import { mkdtempSync, readdirSync, rmSync } from "node:fs";
import { join, relative } from "node:path";
import { Engine, exportKicadSch } from "@vcad/engine";
import type { SchematicSheet } from "@vcad/ir";
import { createSchematic, exportKicad, placeComponents } from "../tools/ecad.js";
import { compareSchNets, readKicadSchNets } from "../tools/kicad-sch-nets.js";
import { documents } from "../tools/session.js";

let dir: string;
beforeAll(async () => {
  await Engine.init();
});
beforeEach(() => {
  documents.clear();
  dir = mkdtempSync(join(process.cwd(), "tmp-sch-")); // export_kicad writes below the working directory only
});
afterEach(() => rmSync(dir, { recursive: true, force: true }));

type Out = { content: Array<{ type: string; text?: string }>; isError?: boolean };
const text = (r: unknown) => (r as Out).content.find((c) => c.type === "text")!.text!;
const out = (r: unknown) => JSON.parse(text(r));

/** The pins KiCad puts on one net, as sorted "A.1 B.2" lists. */
function netsIn(sch: string): string[] {
  const groups = new Map<string, string[]>();
  for (const [pin, g] of readKicadSchNets(sch)) groups.set(g, [...(groups.get(g) ?? []), pin]);
  return [...groups.values()].map((p) => p.sort().join(" ")).sort();
}

// ---------------------------------------------------------------------------
// The reader. Every expected value is what KiCad 10.0.9's netlist export says.
// ---------------------------------------------------------------------------

const lib = (name: string, x: number, y: number) =>
  `(symbol "t:${name}" (symbol "${name}_1_1" (pin passive line (at ${x} ${y} 0) (length 0) (name "~") (number "1"))))`;
const sym = (name: string, ref: string, x: number, y: number, rot = 0, mirror = "") =>
  `(symbol (lib_id "t:${name}") (at ${x} ${y} ${rot}) ${mirror && `(mirror ${mirror})`} (property "Reference" "${ref}"))`;
const wire = (a: number, b: number, c: number, d: number) => `(wire (pts (xy ${a} ${b}) (xy ${c} ${d})))`;
const label = (kind: string, name: string, x: number, y: number) => `(${kind} "${name}" (at ${x} ${y} 0))`;
const file = (...items: string[]) =>
  `(kicad_sch (lib_symbols ${lib("ONE", 0, 0)} ${lib("OFF", 3, 1)}) ${items.join(" ")})`;

describe("reading a .kicad_sch as KiCad does", () => {
  const A = sym("ONE", "A", 10, 10);
  const long = [wire(10, 10, 20, 10), A];
  const JOINED = ["A.1 B.1"];
  const APART = ["A.1", "B.1"];
  it.each([
    ["pins on one spot", JOINED, [A, sym("ONE", "B", 10, 10)]],
    ["pins 0.04 µm apart", JOINED, [A, sym("ONE", "B", 10.00004, 10)]],
    ["pins 5 µm apart", APART, [A, sym("ONE", "B", 10.005, 10)]],
    ["a wire between them", JOINED, [...long, sym("ONE", "B", 20, 10)]],
    ["a wire ending in the middle of another", APART, [...long, wire(15, 10, 15, 15), sym("ONE", "B", 15, 15)]],
    [
      "the same with a junction",
      JOINED,
      [...long, wire(15, 10, 15, 15), sym("ONE", "B", 15, 15), "(junction (at 15 10))"],
    ],
    ["a pin in the middle of a wire", APART, [...long, sym("ONE", "B", 15, 10)]],
    ["overlapping wires", APART, [...long, wire(15, 10, 25, 10), sym("ONE", "B", 25, 10)]],
    ["crossing wires", APART, [...long, wire(15, 5, 15, 15), sym("ONE", "B", 15, 15)]],
    [
      "a label in the middle of a wire",
      JOINED,
      [...long, label("global_label", "X", 15, 10), label("global_label", "X", 30, 30), sym("ONE", "B", 30, 30)],
    ],
    ...[
      ["label", "label", "X", JOINED],
      ["label", "global_label", "X", JOINED],
      ["hierarchical_label", "global_label", "X", JOINED],
      ["hierarchical_label", "label", "X", JOINED],
      ["global_label", "global_label", "x", APART],
    ].map(
      ([k1, k2, name, want]) =>
        [
          `${k1} X and ${k2} ${name}`,
          want,
          [label(k1 as string, "X", 10, 10), A, label(k2 as string, name as string, 20, 20), sym("ONE", "B", 20, 20)],
        ] as [string, string[], string[]],
    ),
  ] as Array<[string, string[], string[]]>)("%s", (_, want, items) => {
    expect(netsIn(file(...items))).toEqual(want);
  });

  it.each([
    [0, "", 3, -1], [90, "", -1, -3], [180, "", -3, 1], [270, "", 1, 3],
    [0, "x", 3, 1], [90, "x", -1, 3], [180, "x", -3, -1], [270, "x", 1, -3],
    [0, "y", -3, -1], [90, "y", 1, -3], [180, "y", 3, 1], [270, "y", -1, 3],
  ])("a pin at (3, 1) turned by %i° and mirrored '%s' lands at (%i, %i)", (rot, mirror, x, y) => {
    const sch = file(sym("OFF", "A", 50, 40, rot, mirror), sym("ONE", "B", 50 + x, 40 + y));
    expect(netsIn(sch)).toEqual(["A.1 B.1"]);
  });

  it.each([45, -90, 360])("refuses a turn of %i°, which KiCad can't open", (rot) => {
    expect(() => netsIn(file(sym("ONE", "A", 10, 10, rot)))).toThrow(`rotated by ${rot}°`);
  });

  it("takes a bus name for a net of its own", () => {
    const at = (name: string, x: number) => label("global_label", name, x, 10);
    const B = sym("ONE", "B", 20, 10);
    expect(netsIn(file(A, B, at("D[0..7]", 10), at("D[0..7]", 20)))).toEqual(JOINED);
    expect(netsIn(file(A, B, at("D[0..7]", 10), at("D0", 20)))).toEqual(APART);
  });

  it("names joined, separated and missing pins", () => {
    const drawn = new Map([["A.1", "g"], ["B.1", "g"], ["C.1", "h"], ["D.1", "g"]]);
    const faults = compareSchNets(drawn, new Map([["VCC", ["A.1", "C.1"]], ["GND", ["B.1"]]]), ["D.1", "E.1"]);
    expect(faults).toEqual([
      "pin E.1 is missing from the drawing",
      "VCC (A.1) and GND (B.1) and unconnected pin D.1 are joined",
      "VCC is separated into A.1 | C.1",
    ]);
  });
});

// ---------------------------------------------------------------------------
// The export
// ---------------------------------------------------------------------------

type PinIn = { number: string; name: string; type: string; x?: number; y?: number };
const pin = (number: string, name = "~", x?: number, y?: number, type = "Passive"): PinIn => ({
  number, name, type, ...(x === undefined ? {} : { x, y }),
});
const sorted = (nets: Record<string, string[]>) => Object.values(nets).map((p) => [...p].sort().join(" ")).sort();

/** A dual transistor as KiCad's library draws it: both units on one spot. */
/** Made-up parts bring their own pads. */
const row = (n: number) =>
  Array.from({ length: n }, (_, i) => ({
    number: String(i + 1),
    shape: { type: "Rect", width: 1, height: 1 },
    position: { x: 2 * i, y: 0 },
  }));
const dual = {
  components: [
    {
      ref: "Q1", value: "dual", footprint: "Made_Up:Six", pads: row(6),
      pins: [
        pin("1", "S1", 2.54, -5.08), pin("2", "G1", -5.08, 0), pin("3", "D2", 2.54, 5.08),
        pin("4", "S2", 2.54, -5.08), pin("5", "G2", -5.08, 0), pin("6", "D1", 2.54, 5.08),
      ],
    },
  ],
  nets: { SRC_A: ["Q1.1"], GATE_A: ["Q1.2"], DRAIN_B: ["Q1.3"], SRC_B: ["Q1.4"], GATE_B: ["Q1.5"], DRAIN_A: ["Q1.6"] },
};
/** A three-unit gate: the supply unit's pins fall on signal pins. */
const gate = {
  components: [
    {
      ref: "U1", value: "timer", footprint: "Made_Up:Eight", pads: row(8),
      pins: [
        pin("1", "A", -7.62, 2.54), pin("2", "B", -7.62, 0), pin("3", "CLR", 0, -7.62), pin("4", "GND", 0, -7.62),
        pin("5", "Q", 7.62, 0), pin("6", "C", 7.62, 2.54), pin("7", "RC", 7.62, 5.08), pin("8", "VCC", 0, 7.62),
      ],
    },
  ],
  nets: Object.fromEntries(["IN_A", "IN_B", "+3V3", "GND", "OUT", "CAP", "RC", "SUPPLY"].map((n, i) => [n, [`U1.${i + 1}`]])),
};
/** Only two of four pins have a position; the others both land on (0, 0). */
const partial = {
  components: [
    { ref: "U1", value: "reg", footprint: "Made_Up:Four", pads: row(4), pins: [pin("1", "IN", -7.62, 0), pin("2", "OUT", 7.62, 0), pin("3", "EN"), pin("4", "ADJ")] },
  ],
  nets: { VA: ["U1.1"], VB: ["U1.2"], ENABLE: ["U1.3"], ADJUST: ["U1.4"] },
};
/** Nine parts on the default grid: one chip's GND wire ends on the +3V3 wire of the chip below. */
const grid = (() => {
  const chip = (ref: string) => ({
    ref, value: "chip", footprint: "Made_Up:Twelve", pads: row(12),
    pins: [
      ...Array.from({ length: 10 }, (_, i) => pin(String(i + 1), `IO${i + 1}`)),
      pin("11", "VCC", undefined, undefined, "PowerInput"), pin("12", "GND", undefined, undefined, "PowerInput"),
    ],
  });
  const rs = [1, 2, 3, 4, 5, 6, 7];
  const nets: Record<string, string[]> = { "+3V3": ["U1.11", "U2.11"], GND: ["U1.12", "U2.12"] };
  for (const i of rs) {
    nets[`SIG${i}`] = [`U1.${i}`, `R${i}.1`];
    nets[`OUT${i}`] = [`U2.${i}`, `R${i}.2`];
  }
  const res = (i: number) => ({ ref: `R${i}`, value: "1k", footprint: "Resistor_SMD:R_0603_1608Metric", pins: [pin("1"), pin("2")] });
  return { components: [chip("U1"), ...rs.map(res), chip("U2")], nets };
})();
const OPEN_PINS = ["U1.10", "U1.8", "U1.9", "U2.10", "U2.8", "U2.9"];

const start = async (circuit: object) => out(await createSchematic(circuit as Record<string, unknown>)).document_id as string;

describe("export_kicad keeps the declared nets", () => {
  it.each([
    ["both units of a dual transistor on one spot", dual, "SRC_A (Q1.1) and SRC_B (Q1.4) are joined", []],
    ["a gate's supply unit on its signal pins", gate, "+3V3 (U1.3) and GND (U1.4) are joined", []],
    ["positions for only some pins", partial, "ENABLE (U1.3) and ADJUST (U1.4) are joined", []],
    ["two chips on the default grid", grid, "are joined", OPEN_PINS],
  ])("%s", async (_, circuit, said, open) => {
    const document_id = await start(circuit);
    const want = [...sorted(circuit.nets), ...open].sort();
    const r = out(await exportKicad({ document_id, filename: "s.kicad_sch" }));
    expect(netsIn(r.content)).toEqual(want);
    expect(r.schematic_note).toContain("THE PARTS WERE MOVED");
    expect(r.schematic_note).toContain(said);

    await placeComponents({ document_id, board_width: 60, board_height: 60 });
    const p = out(await exportKicad({ document_id, filename: "p.kicad_pro" }));
    const sch = p.files.find((f: { name: string }) => f.name === "p.kicad_sch").content;
    expect(netsIn(sch)).toEqual(want);
    expect(p.schematic_note).toContain(said);
  });

  it("leaves a schematic that is right exactly as it was", async () => {
    const document_id = await start({
      components: [
        { ref: "R1", value: "1k", footprint: "R_0603", x: 50.8, y: 50.8, pins: [pin("1", "~", -5.08, 0), pin("2", "~", 5.08, 0)] },
        { ref: "R2", value: "1k", footprint: "R_0603", x: 101.6, y: 50.8, pins: [pin("1", "~", -5.08, 0), pin("2", "~", 5.08, 0)] },
      ],
      nets: { A: ["R1.1"], B: ["R1.2", "R2.1"] },
    });
    const sheet = (documents.get(document_id) as unknown as { schematic: SchematicSheet }).schematic;
    const r = out(await exportKicad({ document_id, filename: "s.kicad_sch" }));
    expect(r.content).toBe(await exportKicadSch(sheet));
    expect(r.schematic_note).toBeUndefined();
  });

  it("turns parts back and puts pins on KiCad's grid when it lays them out again", async () => {
    const two = (ref: string, x: number, more: object) => ({
      ref, value: "1k", footprint: "R_0603", x, y: 50.8, pins: [pin("1", "~", -5, 0), pin("2", "~", 5, 0)], ...more,
    });
    for (const [more, said] of [
      [{}, "MID is separated into R1.2 | R2.1"], // the wires end at 5.08, the pins at 5
      [{ rotation: 45 }, "R1 is rotated by 45°"],
    ] as const) {
      const document_id = await start({ components: [two("R1", 50.8, more), two("R2", 101.6, {})], nets: { MID: ["R1.2", "R2.1"] } });
      const r = out(await exportKicad({ document_id, filename: "s.kicad_sch" }));
      expect(netsIn(r.content)).toEqual(["R1.1", "R1.2 R2.1", "R2.2"]);
      expect(r.schematic_note).toContain(said);
      expect(r.content).toMatch(/\(at -5\.08 0 0\)/); // the symbol keeps its shape
    }
  });

  it("writes turns of -90 and 360 degrees so that KiCad opens them", async () => {
    const r1 = { ref: "R1", value: "1k", footprint: "R_0603", y: 50.8, pins: [pin("1", "~", -5.08, 0), pin("2", "~", 5.08, 0)] };
    const sheet = (a: number, b: number) => ({
      components: [{ ...r1, x: 50.8, rotation: a }, { ...r1, ref: "R2", x: 101.6, rotation: b }],
      nets: { MID: ["R1.2", "R2.1"] },
    });
    const write = async (a: number, b: number) => out(await exportKicad({ document_id: await start(sheet(a, b)), filename: "s.kicad_sch" }));
    const r = await write(-90, 360);
    expect(netsIn(r.content)).toEqual(["R1.1", "R1.2 R2.1", "R2.2"]);
    expect(r.schematic_note).toBeUndefined();
    expect([...r.content.matchAll(/\(at (?:50\.8|101\.6) 50\.8 (\S+)\)/g)].map((m) => m[1])).toEqual(expect.arrayContaining(["270", "0"]));
  });

  it("keeps a sheet with labels whose pins have no positions", async () => {
    // The pins of each resistor share one spot in vcad, but not in the file.
    const two = (ref: string, x: number) => ({ ref, value: "1k", footprint: "R_0603", x, y: 50.8, pins: [pin("1"), pin("2")] });
    const sheet = (at: { x: number; y: number }) => ({
      components: [two("R1", 50.8), two("R2", 101.6)],
      labels: [{ name: "NOTE", ...at }],
      nets: { A: ["R1.1"], MID: ["R1.2", "R2.1"] },
    });
    const free = out(await exportKicad({ document_id: await start(sheet({ x: 152.4, y: 101.6 })), filename: "s.kicad_sch" }));
    expect(netsIn(free.content)).toEqual(["R1.1", "R1.2 R2.1", "R2.2"]);
    expect(free.schematic_note).toBeUndefined();
    // Two parts on one spot: the kernel moves them apart in the file as well.
    const both = { ...sheet({ x: 152.4, y: 101.6 }), components: [two("R1", 50.8), { ...two("R2", 50.8), rotation: 90 }] };
    const apart = out(await exportKicad({ document_id: await start(both), filename: "s.kicad_sch" }));
    expect(netsIn(apart.content)).toEqual(["R1.1", "R1.2 R2.1", "R2.2"]);
    // A label on that spot connects both pins in vcad, and neither in KiCad.
    const on = await exportKicad({ document_id: await start(sheet({ x: 101.6, y: 50.8 })), filename: "s.kicad_sch" });
    expect((on as Out).isError).toBe(true);
  });

  it("refuses a drawn sheet it can't lay out again, and writes nothing", async () => {
    // A label is drawn, so nothing may be moved, and KiCad joins the two pins at (0, 0).
    const document_id = await start({ ...partial, labels: [{ name: "NOTE", x: 152.4, y: 101.6 }] });
    await placeComponents({ document_id, board_width: 40, board_height: 40 });
    for (const filename of ["s.kicad_sch", "p.kicad_pro"]) {
      const r = await exportKicad({ document_id, filename, output_dir: relative(process.cwd(), dir) });
      expect((r as Out).isError).toBe(true);
      expect(text(r)).toContain("ENABLE (U1.3) and ADJUST (U1.4) are joined");
      expect(readdirSync(dir)).toEqual([]);
    }
  });
});
