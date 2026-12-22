/**
 * The kernel can read a board and still refuse to make fabrication files from
 * it. Its message says why and what to do, so it has to reach the caller. It
 * used to be replaced by "kernel WASM not loaded".
 */
import { describe, it, expect, beforeAll, beforeEach, vi } from "vitest";
import { Engine } from "@vcad/engine";
import {
  createSchematic,
  describePcb,
  exportGerber,
  placeComponents,
  validateForFab,
} from "../tools/ecad.js";

type Probe = { ok: false; reason: "unavailable" | "error"; message: string };
const kernel = vi.hoisted(() => ({ says: null as Probe | null }));
vi.mock("@vcad/engine", async (original) => {
  const actual = await original<typeof import("@vcad/engine")>();
  return {
    ...actual,
    tryExportFabFiles: (...args: Parameters<typeof actual.tryExportFabFiles>) =>
      kernel.says ?? actual.tryExportFabFiles(...args),
  };
});

const REFUSAL = "copper pours of the nets 'GND' and '+5V' overlap at (12.0, 8.0)";

beforeAll(async () => {
  await Engine.init();
});
beforeEach(() => {
  kernel.says = null;
});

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
      nets: {},
    }),
  );
  out(await placeComponents({ document_id, board_width: 30, board_height: 30 }));
  return document_id;
}

describe("a board the kernel refuses to export", () => {
  it("export_gerber says what the kernel said", async () => {
    const id = await board();
    kernel.says = { ok: false, reason: "error", message: REFUSAL };
    const res = (await exportGerber({ document_id: id, require_clean_drc: false })) as Out;
    expect(res.isError).toBe(true);
    expect(text(res)).toContain(REFUSAL);
    expect(text(res)).not.toMatch(/WASM/);
  });

  it("export_gerber still names a kernel that isn't loaded", async () => {
    const id = await board();
    kernel.says = { ok: false, reason: "unavailable", message: "ECAD kernel WASM not loaded" };
    const res = (await exportGerber({ document_id: id, require_clean_drc: false })) as Out;
    expect(res.isError).toBe(true);
    expect(text(res)).toContain("WASM not loaded");
  });

  it("validate_for_fab gives the refusal as the blocker, not as a malformed field", async () => {
    const id = await board();
    kernel.says = { ok: false, reason: "error", message: REFUSAL };
    const v = out((await validateForFab({ document_id: id })) as Out);
    expect(v.ready).toBe(false);
    expect(v.gerber_exportable.reason).toBe(REFUSAL);
    expect(v.blockers).toContain(`Gerber export: ${REFUSAL}`);
    expect(v.suggested_fixes.join(" ")).not.toMatch(/malformed/);
  });

  it("describe_pcb names the reason, and has none for a good board", async () => {
    const id = await board();
    const good = out((await describePcb({ document_id: id })) as Out).exportability;
    expect(good.gerber_exportable).toBe(true);
    expect(good.gerber_error).toBeUndefined();
    kernel.says = { ok: false, reason: "error", message: REFUSAL };
    const refused = out((await describePcb({ document_id: id })) as Out).exportability;
    expect(refused.gerber_exportable).toBe(false);
    expect(refused.gerber_error).toBe(REFUSAL);
  });
});

describe("a kernel that crashes during the export", () => {
  // The wording comes from tryExportFabFiles (engine's fab-export-trap.test.ts).
  const CRASH =
    "vcad's kernel crashed while making the fabrication files (unreachable). " +
    "This is a fault in vcad, not in the board. Please report it.";

  it("is reported by all three tools as a fault in vcad, not as a refusal", async () => {
    const id = await board();
    kernel.says = { ok: false, reason: "error", message: CRASH };

    const res = (await exportGerber({ document_id: id, require_clean_drc: false })) as Out;
    expect(res.isError).toBe(true);
    expect(text(res)).toContain(CRASH);
    expect(text(res)).not.toMatch(/refuse/i);

    const v = out((await validateForFab({ document_id: id })) as Out);
    expect(v.ready).toBe(false);
    expect(v.blockers).toContain(`Gerber export: ${CRASH}`);
    expect(v.suggested_fixes.join(" ")).not.toMatch(/malformed|refuse/i);

    const d = out((await describePcb({ document_id: id })) as Out).exportability;
    expect(d.gerber_error).toBe(CRASH);
  });
});
