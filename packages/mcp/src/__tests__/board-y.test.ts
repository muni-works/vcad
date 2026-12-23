import { describe, expect, it, beforeAll, beforeEach, afterAll } from "vitest";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { join, relative } from "node:path";
import { Engine, exportKicadPcb, parseKicadPcb } from "@vcad/engine";
import { getPcbNodeIds, getNodePcb } from "@vcad/core";
import type { Footprint, Pcb } from "@vcad/ir";
import {
  createSchematic,
  describePcb,
  listFootprints,
  exportGerber,
  exportKicad,
  placeComponents,
  runDrc,
  setPlacement,
  updateSchematic,
  validateForFab,
} from "../tools/ecad.js";
import { importKicad, importWarnings } from "../tools/import-pcb.js";
import { boardDirection, boardForExport, boardForPicture, isOwnMirrorImage } from "../tools/board-y.js";
import { documents, getSession, registerSession } from "../tools/session.js";

beforeAll(async () => {
  await Engine.init();
});

// export_kicad writes below the working directory only.
const made: string[] = [];
const folder = (): string => {
  made.push(mkdtempSync(join(process.cwd(), "tmp-board-y-")));
  return relative(process.cwd(), made[made.length - 1]!);
};
afterAll(() => made.forEach((d) => rmSync(d, { recursive: true, force: true })));

type Result = { isError?: boolean; content: Array<{ text?: string }> };
const text = (r: unknown): string => (r as Result).content.map((c) => c.text ?? "").join("\n");
const json = (r: unknown): Record<string, any> => {
  expect((r as Result).isError, text(r)).toBeFalsy();
  return JSON.parse((r as Result).content[0].text!);
};
const board = (id: string): Pcb => {
  const doc = getSession(id);
  return getNodePcb(doc, getPcbNodeIds(doc)[0]!)!;
};
/** As saved before boards had a record. */
const older = (pcb: Pcb): void => void delete (pcb as { record?: unknown }).record;

const SOIC = "Package_SO:SOIC-8_3.9x4.9mm_P1.27mm";
const R0805 = "Resistor_SMD:R_0805";
const pins = (n: number) => Array.from({ length: n }, (_, i) => ({ number: `${i + 1}`, name: `P${i + 1}` }));
const SOT23 = [
  { number: "1", shape: { type: "Rect", width: 1.3, height: 0.6 }, position: { x: -1, y: 0.95 } },
  { number: "2", shape: { type: "Rect", width: 1.3, height: 0.6 }, position: { x: -1, y: -0.95 } },
  { number: "3", shape: { type: "Rect", width: 1.3, height: 0.6 }, position: { x: 1, y: 0 } },
];

async function make(
  parts: Array<{ ref: string; footprint: string; pins: number; pads?: unknown[]; at: [number, number, number]; side?: string }>,
): Promise<string> {
  const id = json(
    await createSchematic({
      components: parts.map((p) => ({
        ref: p.ref,
        value: "x",
        footprint: p.footprint,
        pins: pins(p.pins),
        ...(p.pads ? { pads: p.pads } : {}),
      })),
      // Every pin on its own net, so a swapped pad shows.
      nets: Object.fromEntries(
        parts.flatMap((p) => pins(p.pins).map((n) => [`${p.ref}_${n.number}`, [`${p.ref}.${n.number}`]])),
      ),
    }),
  ).document_id as string;
  json(await placeComponents({ document_id: id, board_width: 60, board_height: 40 }));
  json(
    await setPlacement({
      document_id: id,
      placements: parts.map((p) => ({
        ref: p.ref,
        x: p.at[0],
        y: p.at[1],
        rotation: p.at[2],
        ...(p.side ? { side: p.side } : {}),
      })),
    }),
  );
  return id;
}

const soicBoard = () =>
  make([
    { ref: "U1", footprint: SOIC, pins: 8, at: [15, 10, 0] },
    { ref: "U2", footprint: SOIC, pins: 8, at: [40, 25, 30], side: "bottom" },
  ]);

/** Every pad on the board: where it is, its net and its copper. */
function padsOf(pcb: Pcb): Map<string, { x: number; y: number; net?: string; copper: string }> {
  const out = new Map();
  for (const fp of pcb.footprints) {
    const a = ((fp.rotation ?? 0) * Math.PI) / 180;
    for (const p of fp.pads) {
      const { x, y } = p.position;
      out.set(`${fp.ref}.${p.number}`, {
        x: fp.position.x + x * Math.cos(a) - y * Math.sin(a),
        y: fp.position.y + x * Math.sin(a) + y * Math.cos(a),
        net: p.net,
        copper: p.layers.filter((l) => l.endsWith("Cu")).join(),
      });
    }
  }
  return out;
}

function expectSame(got: Pcb, want: Pcb, y: (v: number) => number): void {
  const [a, b] = [padsOf(got), padsOf(want)];
  expect([...a.keys()].sort()).toEqual([...b.keys()].sort());
  for (const [name, pad] of b) {
    const other = a.get(name)!;
    expect(other.x, name).toBeCloseTo(pad.x, 3);
    expect(other.y, name).toBeCloseTo(y(pad.y), 3);
    expect([other.net, other.copper], name).toEqual([pad.net, pad.copper]);
  }
}

const kicad = async (id: string, more = {}): Promise<Result> =>
  (await exportKicad({
    document_id: id,
    filename: "b.kicad_pcb",
    output_dir: folder(),
    ...more,
  })) as Result;
const written = async (r: Result): Promise<Pcb> => {
  const source = readFileSync(json(r).path as string, "utf8");
  return (await parseKicadPcb(source))!;
};
/** Positions from the position file: ref → [x, y, rotation, side]. */
const gerber = async (id: string, more = {}): Promise<Result> =>
  (await exportGerber({
    document_id: id,
    require_clean_drc: false,
    output_dir: folder(),
    ...more,
  })) as Result;
const positions = (r: Result): Record<string, [number, number, number, string]> => {
  const csv = readFileSync(join(json(r).output_dir as string, "pick_place.csv"), "utf8");
  return Object.fromEntries(
    csv.trim().split("\n").slice(1).map((l) => {
      const c = l.split(",");
      return [c[0], [Number(c[3]), Number(c[4]), Number(c[5]), c[6]] as [number, number, number, string]];
    }),
  );
};

beforeEach(() => documents.clear());

describe("a board made here", () => {
  it("is turned for KiCad and written as stored for fabrication", async () => {
    const id = await soicBoard();
    const stored = structuredClone(board(id));
    // The board is 40 high from y = 0, so it stays on the same part of the sheet.
    expectSame(await written(await kicad(id)), stored, (y) => 40 - y);
    expect(positions(await gerber(id))).toMatchObject({ U1: [15, 10, 0, "Top"], U2: [40, 25, 30, "Bottom"] });
    expect(board(id)).toEqual(stored);
  });

  it.each([
    ["two-row header", "Connector_PinHeader_2.54mm:PinHeader_2x05_P2.54mm_Vertical", 10],
    ["4-pad crystal", "Crystal:Crystal_SMD_3225-4Pin_3.2x2.5mm", 4],
  ])("numbers a %s in KiCad as the real part, seen from the front", async (_, footprint, count) => {
    const id = await make([{ ref: "X1", footprint, pins: count, at: [20, 15, 0] }]);
    const file = await written(await kicad(id));
    expectSame(file, board(id), (y) => 40 - y);
    const at = (n: number) => padsOf(file).get(`X1.${n}`)!;
    expect(new Set([...padsOf(file).values()].map((p) => p.net)).size).toBe(count);
    if (count === 10) {
      // KiCad: odd pins left, even pins right, counting down the sheet (larger y).
      for (let n = 1; n <= 10; n += 2) {
        expect(at(n).x).toBeLessThan(at(n + 1).x);
        expect(at(n).y).toBeCloseTo(at(n + 1).y, 3);
        if (n > 1) expect(at(n).y - at(n - 2).y).toBeCloseTo(2.54, 3);
      }
    } else {
      // KiCad: 1 bottom left, 2 bottom right, 3 top right, 4 top left.
      expect(at(1).x).toBeLessThan(at(2).x);
      expect(at(4).x).toBeLessThan(at(3).x);
      expect(at(1).y).toBeGreaterThan(at(4).y);
      expect(at(2).y).toBeGreaterThan(at(3).y);
    }
  });

  it("survives export, import and export again", async () => {
    const id = await soicBoard();
    const first = readFileSync(json(await kicad(id)).path as string, "utf8");
    const again = json(await importKicad({ content_base64: Buffer.from(first).toString("base64") })).document_id;
    expectSame(await written(await kicad(again)), (await parseKicadPcb(first))!, (y) => y);
    // Fabrication files of both show the same board, shifted by its height.
    const [a, b] = [positions(await gerber(id)), positions(await gerber(again))];
    for (const ref of ["U1", "U2"]) {
      expect(b[ref][0]).toBeCloseTo(a[ref][0], 3);
      expect(b[ref][1]).toBeCloseTo(a[ref][1] - 40, 3);
      expect((((b[ref][2] - a[ref][2]) % 360) + 360) % 360).toBeCloseTo(0, 3);
      expect(b[ref][3]).toBe(a[ref][3]);
    }
  });

  it("keeps its record through save and load, and the kernel ignores it", async () => {
    const id = await soicBoard();
    const again = registerSession(JSON.parse(JSON.stringify(getSession(id))));
    expect((board(again) as { record?: unknown }).record).toEqual({ origin: "vcad", laidOutIn: "mcp", y: "up" });
    const bare = structuredClone(board(id));
    older(bare);
    expect(await exportKicadPcb(board(id))).toBe(await exportKicadPcb(bare));
  });

  it("tells its direction from its parts when it is older, resistors included", async () => {
    const id = await make([{ ref: "R1", footprint: R0805, pins: 2, at: [10, 10, 0] }]);
    older(board(id));
    expect(boardDirection(board(id))).toMatchObject({ ok: true, y: "up", recorded: false });
    expect((await kicad(id)).isError).toBeFalsy();
  });
});

describe("a board from KiCad", () => {
  async function imported(): Promise<{ id: string; source: string }> {
    const source = readFileSync(json(await kicad(await soicBoard())).path as string, "utf8");
    const id = json(await importKicad({ content_base64: Buffer.from(source).toString("base64") })).document_id;
    return { id, source };
  }

  it("goes back to KiCad unturned and to fabrication turned", async () => {
    const { id } = await imported();
    const stored = structuredClone(board(id));
    expectSame(await written(await kicad(id)), stored, (y) => y);
    const at = positions(await gerber(id));
    for (const fp of stored.footprints) expect(at[fp.ref][1]).toBeCloseTo(-fp.position.y, 3);
  });

  it("is refused without a record until the user names the program", async () => {
    const { id } = await imported();
    older(board(id));
    for (const run of [kicad, gerber]) {
      const refused = await run(id);
      expect(refused.isError).toBe(true);
      expect(text(refused)).toContain("board_made_in");
      expect((await run(id, { board_made_in: "kicad" })).isError).toBeFalsy();
    }
    expect((board(id) as { record?: unknown }).record).toBeUndefined(); // the answer isn't stored
    expect(text(await kicad(id, { board_made_in: "Fusion" }))).toContain("must be one of");
  });

  it("is refused when parts placed here are added, whatever the user says", async () => {
    const { id } = await imported();
    const other = await make([{ ref: "U9", footprint: SOIC, pins: 8, at: [30, 10, 90] }]);
    board(id).footprints.push(structuredClone(board(other).footprints[0]));
    for (const strip of [false, true]) {
      if (strip) older(board(id));
      for (const more of [{}, { board_made_in: "kicad" }, { board_made_in: "vcad_mcp" }]) {
        const refused = await kicad(id, more);
        expect(refused.isError).toBe(true);
        expect(text(refused)).toContain("U9");
      }
    }
  });
});

describe("a KiCad board with holes and pads vcad can't take over exactly", () => {
  const source = (pads: string) => `(kicad_pcb (version 20240108) (generator "test")
  (general (thickness 1.6))
  (layers (0 "F.Cu" signal) (31 "B.Cu" signal) (44 "Edge.Cuts" user))
  (net 0 "") (net 1 "A")
  (gr_line (start 0 0) (end 30 0) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 30 0) (end 30 20) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 30 20) (end 0 20) (layer "Edge.Cuts") (width 0.05))
  (gr_line (start 0 20) (end 0 0) (layer "Edge.Cuts") (width 0.05))
  (footprint "Mine:part" (layer "F.Cu") (at 15 10 30)
    (property "Reference" "J1" (at 0 0 0) (layer "F.SilkS"))
    ${pads}))`;
  const load = async (pads: string) =>
    json(await importKicad({ content_base64: Buffer.from(source(pads)).toString("base64"), name: "t" }));

  it("says in the import what isn't right", async () => {
    const pad = (drill: string) =>
      `(pad "1" thru_hole oval (at 0 0 30) (size 2 3) (drill ${drill}) (layers "*.Cu" "*.Mask") (net 1 "A"))`;
    // Every import without edge clearance says so; that one is about something else.
    const others = (w?: string[]) => (w ?? []).filter((m) => !m.includes("board's edge"));
    expect(others((await load(pad("1"))).summary.warnings)).toEqual([]);
    const offset = await load(pad("1 (offset 0 0.5)"));
    expect(offset.summary.warnings.join(" ")).toContain("copper is in the wrong place");
    const polygon = (width: number) =>
      '(pad "3" smd custom (at 0 0) (size 0.5 0.5) (layers "F.Cu" "F.Mask") (net 1 "A") (options (clearance outline) ' +
      `(anchor circle)) (primitives (gr_poly (pts (xy -2 -2) (xy 2 -2) (xy 2 2) (xy -2 2)) (width ${width}) (fill yes))))`;
    expect(others((await load(polygon(0))).summary.warnings)).toEqual([]);
    const wide = (await load(polygon(0.2))).summary.warnings.join(" ");
    expect(wide).toMatch(/J1 .*pad "3".*copper is wrong.*original KiCad file/s);
  });

  it("cuts a long list of warnings, but never those about wrong copper", () => {
    const wrong = Array.from({ length: 25 }, (_, i) => `J${i}: copper is wrong. Don't make fabrication files from it`);
    const small = Array.from({ length: 23 }, (_, i) => `small thing ${i}`);
    const { warnings } = importWarnings([...small, ...wrong]);
    expect(warnings).toEqual([...wrong, ...small.slice(0, 20), "and 3 more"]);
  });

  it("stops every export when a hole got lost", async () => {
    const id = (await load(
      '(pad "7" thru_hole oval (at 0 0 30) (size 1.6 2.6) (drill oval 0.7 1.7) (layers "*.Cu" "*.Mask") (net 1 "A"))',
    )).document_id as string;
    // As an older version imported it: the slot was dropped.
    delete (board(id).footprints[0].pads[0] as { drill?: unknown }).drill;
    for (const refused of [await kicad(id), await gerber(id)]) {
      expect(refused.isError).toBe(true);
      expect(text(refused)).toContain("J1 pad 7");
    }
  });
});

describe("what can't be exported", () => {
  const unknown = (parts: Array<Partial<Footprint>>, record?: unknown): Pcb =>
    ({ footprints: parts, outline: { vertices: [] }, ...(record ? { record } : {}) }) as unknown as Pcb;

  it("never guesses", () => {
    expect(boardDirection(unknown([])).ok).toBe(false);
    expect(boardDirection(unknown([{ ref: "R1", properties: {} }])).ok).toBe(false);
    // Values from a newer vcad are "not known", not the default.
    const mcp = [{ ref: "R1", properties: { padSource: "generated" } }];
    expect(boardDirection(unknown(mcp, { origin: "vcad", y: "sideways" })).ok).toBe(false);
    expect(boardDirection(unknown(mcp, { origin: "newer", y: "up" })).ok).toBe(false);
    expect(boardDirection(unknown(mcp, { origin: "vcad", y: "up" })).ok).toBe(true);
    // Another program added a part.
    const added = unknown([{ ref: "X1", properties: {} }], { origin: "vcad", laidOutIn: "mcp", y: "up" });
    expect(boardDirection(added).ok).toBe(false);
    // The user's word doesn't override the board's own data.
    expect(boardDirection(unknown(mcp), "kicad").ok).toBe(false);
    const loon = unknown([{ ref: "U1", properties: { footprint_id: "a:b" } }]);
    expect(boardDirection(loon)).toMatchObject({ ok: true, y: "down" });
  });

  it("asks about typed-in pads on an older board, and says so in the result", async () => {
    const id = await make([{ ref: "Q1", footprint: "Mine:SOT", pins: 3, pads: SOT23, at: [10, 10, 0] }]);
    expect((await kicad(id)).isError).toBeFalsy();
    older(board(id));
    const refused = await kicad(id);
    expect(refused.isError).toBe(true);
    expect(text(refused)).toMatch(/Q1.*confirm_typed_pads/s);
    const confirmed = json(await kicad(id, { confirm_typed_pads: true }));
    expect(confirmed.board_notes.join(" ")).toContain("Q1");
    expect((await kicad(id)).isError).toBe(true); // once per export
  });

  it("refuses a part whose side and pads disagree, and set_placement repairs it", async () => {
    const id = await soicBoard();
    older(board(id));
    board(id).footprints.find((f) => f.ref === "U1")!.front = false;
    const refused = await gerber(id);
    expect(refused.isError).toBe(true);
    expect(text(refused)).toMatch(/U1.*set_placement/s);
    json(await setPlacement({ document_id: id, placements: [{ ref: "U1", side: "bottom" }] }));
    expect((await gerber(id)).isError).toBeFalsy();
  });

  it("is not promised by validate_for_fab or describe_pcb", async () => {
    const id = await soicBoard();
    board(id).footprints[0].properties = {};
    expect(json(await validateForFab({ document_id: id })).verdict).not.toBe("ready");
    expect(text(await validateForFab({ document_id: id }))).toContain("another program");
    expect(json(await describePcb({ document_id: id })).exportability.gerber_exportable).toBe(false);
  });
});

describe("a part whose built-in pads stop the export", () => {
  const nets = (n: number, ref: string) => Object.fromEntries(pins(n).map((p) => [`${ref}_${p.number}`, [`${ref}.${p.number}`]]));

  it.each([
    ["a family without a drawing", "USB-C", 24, /drawing/],
    ["a short name", "QFN-16", 16, /full KiCad name/],
  ])("is named with the reason and the way out: %s", async (_, footprint, n, why) => {
    const id = await make([{ ref: "X1", footprint, pins: n, at: [30, 20, 0] }]);
    const refused = await kicad(id);
    expect(refused.isError).toBe(true);
    expect(text(refused)).toContain(`X1 (${footprint})`);
    expect(text(refused)).toMatch(why);
    expect(text(refused)).toContain('{"ref":"X1", …, "pads":[{"number":"1","shape":');
    expect(text(refused)).toMatch(/place_components.*route the board again/s);
  });

  it("is exported with its own pads", async () => {
    const part = { ref: "J1", value: "x", footprint: "ScrewTerminal_1x02", pins: pins(2) };
    const id = json(await createSchematic({ components: [part], nets: nets(2, "J1") })).document_id as string;
    const place = { document_id: id, board_width: 30, board_height: 20 };
    json(await placeComponents(place));
    expect(text(await kicad(id))).toContain("J1");
    // Unsymmetrical, so a mirrored part shows.
    const pads = [
      { number: "1", padType: "THT", shape: { type: "Rect", width: 2.4, height: 2.4 }, position: { x: -2.54, y: 1 }, drill: { diameter: 1.3 } },
      { number: "2", padType: "THT", shape: { type: "Circle", diameter: 2.4 }, position: { x: 2.54, y: -0.5 }, drill: { diameter: 1.3 } },
    ];
    json(await updateSchematic({ document_id: id, root: { components: [{ ...part, pads }], nets: nets(2, "J1") } }));
    json(await placeComponents(place));
    const exported = await kicad(id);
    expectSame(await written(exported), board(id), (v) => 20 - v);
    expect(json(exported).board_notes.join(" ")).toMatch(/J1: own pads.*not whether the part fits/);
  });

  it("gets no example of own pads when its own pads are too close", async () => {
    const pad = (number: string, x: number) => ({ number, shape: { type: "Rect", width: 1, height: 1 }, position: { x, y: 0 } });
    const id = await make([{ ref: "J1", footprint: "Mine:CLOSE", pins: 2, pads: [pad("1", 0), pad("2", 1.05)], at: [30, 20, 0] }]);
    const refused = await kicad(id);
    expect(refused.isError).toBe(true);
    expect(text(refused)).toContain("J1");
    expect(text(refused)).not.toContain('"pads":[');
  });

  it("on an older board is right after placing the parts again", async () => {
    const TSSOP = "Package_SO:TSSOP-16_4.4x5mm_P0.65mm";
    const id = await make([{ ref: "U1", footprint: TSSOP, pins: 16, at: [30, 20, 0] }]);
    older(board(id));
    // As older versions stored it: the rows run the wrong way.
    for (const p of board(id).footprints[0].pads) p.position.y = -p.position.y;
    const refused = await kicad(id);
    expect(refused.isError).toBe(true);
    expect(text(refused)).toMatch(/U1.*mirrored.*place_components.*route the board again/s);
    json(await placeComponents({ document_id: id, board_width: 60, board_height: 40 }));
    expectSame(await written(await kicad(id)), board(id), (v) => 40 - v);
  });
});

describe("list_footprints", () => {
  // USB4105's pins have names and share pads: tested below with its real nets.
  const all = json(listFootprints({})).families as Array<Record<string, any>>;
  const families = all.filter((f) => f.family !== "USB4105");

  it.each(families.map((f) => [f.family, f] as const))("says whether %s can be exported", async (_, f) => {
    const id = await make([{ ref: "X1", footprint: f.example, pins: f.example_pins, at: [30, 20, 0] }]);
    const result = await kicad(id);
    expect(result.isError ?? false, text(result)).toBe(f.needs_own_pads === true);
  });
});

describe("a pin called EP", () => {
  const middle = (extra: string[]) =>
    createSchematic({
      components: [
        {
          ref: "U1",
          value: "x",
          footprint: "QFN-16-1EP_3x3mm_P0.5mm_EP1.7x1.7mm",
          pins: [...pins(16), ...extra.map((number) => ({ number, name: "GND" }))],
        },
      ],
      nets: { GND: ["U1.EP"], A: ["U1.1"] },
    });

  it("gets the middle pad under its number, and the result says so", async () => {
    const id = json(await middle(["EP"])).document_id;
    const placed = json(await placeComponents({ document_id: id, board_width: 30, board_height: 20 }));
    expect(placed.warnings.join(" ")).toContain("U1: pin EP connected to pad 17");
    expect(padsOf(board(id)).get("U1.17")!.net).toBe("GND");
  });

  it("is refused next to a pin with that number", async () => {
    const id = json(await middle(["EP", "17"])).document_id;
    const refused = await placeComponents({ document_id: id, board_width: 30, board_height: 20 });
    expect((refused as Result).isError).toBe(true);
    expect(text(refused)).toMatch(/U1.*"EP".*"17"/s);
  });
});

describe("pictures", () => {
  it("shows a KiCad board the right way round and draws an unknown one with a note", async () => {
    const id = await soicBoard();
    expect(await boardForPicture(board(id))).toEqual({ pcb: board(id) });
    const down = structuredClone(board(id));
    older(down);
    for (const fp of down.footprints) fp.properties = {};
    expect((await boardForPicture(down)).note).toContain("may be mirrored");
    Object.assign(down, { record: { origin: "kicadPcb", y: "down" } });
    expectSame((await boardForPicture(down)).pcb, down, (y) => 40 - y);
  });
});

describe("isOwnMirrorImage", () => {
  const pad = (number: string, x: number, y: number, rotation = 0) =>
    ({ number, padType: "SMD", shape: { type: "Rect", width: 1, height: 2 }, position: { x, y }, rotation, layers: [] }) as Footprint["pads"][number];
  it("sees which parts turning y over changes", () => {
    expect(isOwnMirrorImage([pad("1", -1, 0), pad("2", 1, 0)])).toBe(true);
    expect(isOwnMirrorImage([pad("1", 0, -1), pad("2", 0, 1)])).toBe(false); // pin 1 would move
    expect(isOwnMirrorImage([pad("1", 0, 0, 30)])).toBe(false);
    expect(isOwnMirrorImage([pad("1", 0, 0, 90)])).toBe(true);
  });
});

describe("boardForExport", () => {
  it("turns copper, holes, areas and rules with the parts", async () => {
    const id = await soicBoard();
    const pcb = structuredClone(board(id));
    pcb.traces = [{ start: { x: 1, y: 2 }, end: { x: 3, y: 4 }, width: 0.2, layer: "FCu", net: "U1_1" }];
    pcb.outline.cutouts = [[{ x: 5, y: 5 }, { x: 6, y: 5 }, { x: 6, y: 7 }]];
    const turned = await boardForExport(pcb, "down");
    if (!turned.ok) throw new Error(turned.message);
    expect(turned.value.pcb.traces[0]).toMatchObject({ start: { x: 1, y: 38 }, end: { x: 3, y: 36 } });
    expect(turned.value.pcb.outline.cutouts![0]).toContainEqual({ x: 6, y: 33 });
  });
});

describe("a pin without a pad", () => {
  const mosfet = (nets: Record<string, string[]>) =>
    createSchematic({
      components: [
        { ref: "Q1", value: "x", footprint: "Package_TO_SOT_SMD:SOT-23", pins: pins(8) },
        { ref: "R1", value: "x", footprint: R0805, pins: pins(2) },
      ],
      nets,
    });
  const place = (id: string) => placeComponents({ document_id: id, board_width: 30, board_height: 20 });

  it("stops the placement when it is connected, and names part, pins and nets", async () => {
    const id = json(await mosfet({ GATE: ["Q1.1", "R1.1"], VIN: ["Q1.5", "Q1.6", "R1.2"] })).document_id;
    const refused = await place(id);
    expect((refused as Result).isError).toBe(true);
    expect(text(refused)).toContain('Q1 (Package_TO_SOT_SMD:SOT-23): pin 5 on net "VIN", pin 6 on net "VIN"');
    expect(text(refused)).toContain("pads 1, 2, 3");
    expect(text(refused)).not.toContain("R1 (");
    expect(getPcbNodeIds(getSession(id))).toEqual([]);
  });

  it("is only a note when it is not connected", async () => {
    const id = json(await mosfet({ GATE: ["Q1.1", "R1.1"] })).document_id;
    const placed = json(await place(id));
    expect(placed.warnings.join(" ")).toContain("Q1: no pad on Package_TO_SOT_SMD:SOT-23 for pin 4, 5, 6, 7, 8");
  });
});

describe("a USB-C receptacle with its own name", () => {
  const USB = "USB_C_Receptacle_GCT_USB4105-xx-A_16P_TopMnt_Horizontal";
  const contacts = ["A1", "A4", "A5", "A6", "A7", "A8", "A9", "A12", "B1", "B4", "B5", "B6", "B7", "B8", "B9", "B12", "SH"];
  const usb = async (ground: string[]) => {
    const id = json(
      await createSchematic({
        components: [{ ref: "J1", value: "x", footprint: USB, pins: contacts.map((number) => ({ number, name: number })) }],
        nets: {
          GND: [...ground, "SH"].map((p) => `J1.${p}`),
          VBUS: ["A4", "A9", "B4", "B9"].map((p) => `J1.${p}`),
          DP: ["J1.A6", "J1.B6"],
        },
      }),
    ).document_id as string;
    json(await placeComponents({ document_id: id, board_width: 40, board_height: 30 }));
    return id;
  };
  const faults = async (id: string) => {
    const { clearance, manufacturing } = json(await runDrc({ document_id: id })).categories;
    return [clearance, manufacturing];
  };

  it("has every contact and all four shell pads on their nets", async () => {
    const id = await usb(["A1", "A12", "B1", "B12"]);
    const pads = board(id).footprints[0].pads;
    const shell = pads.filter((p) => p.number === "SH");
    expect(shell.map((p) => [p.net, p.drill?.oval])).toEqual(Array(4).fill(["GND", true]));
    expect(pads.find((p) => p.number === "B9")!.net).toBe("VBUS");
    // The guide pegs' holes go through the whole board, and get no solder paste.
    expect(pads.filter((p) => p.padType === "NPTH").map((p) => p.layers)).toEqual(
      Array(2).fill(["FCu", "BCu", "FMask", "BMask"]),
    );
    expect(await faults(id)).toEqual([0, 0]);
    expectSame(await written(await kicad(id)), board(id), (v) => 30 - v);
  });

  it("can be exported, as list_footprints says", async () => {
    const listed = (json(listFootprints({})).families as Array<Record<string, any>>).find((f) => f.family === "USB4105")!;
    expect(listed.needs_own_pads).toBeUndefined();
    const result = await kicad(await usb(["A1", "A12", "B1", "B12"]));
    expect(result.isError ?? false, text(result)).toBe(false);
  });

  it("is reported by the design check with two nets on the two contacts that share a pad", async () => {
    const id = await usb(["A1", "A12", "B1", "B12"]);
    board(id).footprints[0].pads.find((p) => p.number === "B12")!.net = "VBUS";
    expect((await faults(id))[0]).toBeGreaterThan(0);
  });
});
