/**
 * The kernel crashes while making fabrication files. The kernel is shared by
 * every open document, so it is replaced; the documents must survive that and
 * give the same results as before.
 */
import { describe, it, expect, beforeAll, beforeEach, afterAll } from "vitest";
import { Engine } from "@vcad/engine";
import type { Document } from "@vcad/ir";
import {
  addZone,
  createSchematic,
  describePcb,
  exportGerber,
  placeComponents,
  runDrc,
  validateForFab,
} from "../tools/ecad.js";
import { inspectCad } from "../tools/inspect.js";
import { openDocument } from "../tools/session.js";

/** (module (func (export "f") unreachable)): a real trap, as a panic gives. */
const TRAP = new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 1, 0, 0, 0, 1, 4, 1, 0x60, 0, 0, 3, 2, 1, 0, 7, 5, 1, 1, 0x66, 0, 0, 10, 5,
  1, 3, 0, 0, 0x0b,
]);

/** What the next kernel call or reload does. */
const next = { crash: false, reloadFails: false };
let started = 0;

// Give each kernel instance an ecadExportFab that can crash. The crash also
// wrecks the instance's memory, so results after it can only be right if a
// fresh instance gives them.
const RealInstance = WebAssembly.Instance;
beforeAll(async () => {
  const trap = new RealInstance(new WebAssembly.Module(TRAP)).exports.f as () => void;
  WebAssembly.Instance = function (module: WebAssembly.Module, imports?: WebAssembly.Imports) {
    if (next.reloadFails) throw new RangeError("no memory for the kernel");
    const real = new RealInstance(module, imports).exports;
    if (typeof real.ecadExportFab !== "function") return { exports: real };
    started++;
    const exportFab = real.ecadExportFab as (...a: unknown[]) => unknown;
    return {
      exports: {
        ...real,
        ecadExportFab: (...a: unknown[]) => {
          if (!next.crash) return exportFab(...a);
          next.crash = false;
          new Uint8Array((real.memory as WebAssembly.Memory).buffer).fill(0xaa);
          return trap();
        },
      },
    };
  } as unknown as typeof WebAssembly.Instance;
  engine = await Engine.init();
});
afterAll(() => {
  WebAssembly.Instance = RealInstance;
});
beforeEach(() => {
  next.crash = false;
  next.reloadFails = false;
});

let engine: Engine;
type Out = { content: Array<{ type: string; text?: string }>; isError?: boolean };
const text = (r: Out) => r.content.find((c) => c.type === "text")!.text!;
const out = (r: Out) => JSON.parse(text(r));

async function board(): Promise<string> {
  const pins = [
    { number: "1", name: "~", type: "Passive", x: -5, y: 0 },
    { number: "2", name: "~", type: "Passive", x: 5, y: 0 },
  ];
  const { document_id } = out(
    await createSchematic({
      components: [{ ref: "R1", value: "1k", footprint: "Resistor_SMD:R_0805", x: 0, y: 0, pins }],
      nets: { GND: ["R1.1"] },
    }),
  );
  out(await placeComponents({ document_id, board_width: 30, board_height: 30 }));
  out((await addZone({ document_id, net: "GND", fill_board: true })) as Out);
  return document_id;
}

function part(): string {
  const initial = {
    version: "0.1",
    nodes: {
      "1": { id: 1, name: "ball", op: { type: "Sphere", radius: 7, segments: 24 } },
    },
    materials: {},
    part_materials: {},
    roots: [{ root: 1, material: "default" }],
  } as unknown as Document;
  return out(openDocument({ initial })).document_id;
}

const exportBoard = (id: string) =>
  exportGerber({ document_id: id, require_clean_drc: false }) as Promise<Out>;
async function results(pcb: string, solid: string) {
  return {
    files: text(await exportBoard(pcb)),
    drc: text((await runDrc({ document_id: pcb })) as Out),
    ready: text((await validateForFab({ document_id: pcb })) as Out),
    described: text((await describePcb({ document_id: pcb })) as Out),
    solid: text(inspectCad({ document_id: solid }, engine)),
  };
}

describe("a kernel crash during the fab export", () => {
  it("leaves every open document usable, with the same results", async () => {
    const pcb = await board();
    const solid = part();
    const before = await results(pcb, solid);
    expect(JSON.parse(before.files).success).toBe(true);
    const kernels = started;

    next.crash = true;
    const res = await exportBoard(pcb);
    expect(res.isError).toBe(true);
    expect(text(res)).toContain("fault in vcad, not in the board");
    expect(text(res)).not.toMatch(/refuse|restarted/i);
    expect(started).toBe(kernels + 1);

    expect(await results(pcb, solid)).toEqual(before);
  });

  it("says that vcad has to be restarted when the reload fails", async () => {
    const pcb = await board();
    next.crash = true;
    next.reloadFails = true;
    const res = await exportBoard(pcb);
    expect(res.isError).toBe(true);
    expect(text(res)).toContain("fault in vcad, not in the board");
    expect(text(res)).toContain("could not be reloaded either (no memory for the kernel)");
    expect(text(res)).toContain("has to be restarted");
  });
});
