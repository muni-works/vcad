/**
 * A panic in the kernel reaches JS as a bare "unreachable" trap. That says
 * nothing about the board, so it must not read like the kernel's verdict on it.
 */
import { describe, it, expect, vi } from "vitest";
import type { Pcb } from "@vcad/ir";

const kernel = vi.hoisted(() => ({ fails: new Error() as Error }));
vi.mock("@vcad/kernel-wasm", () => ({
  isEcadAvailable: () => true,
  ecadExportFab: () => {
    throw kernel.fails;
  },
}));
const reset = vi.hoisted(() => vi.fn());
const reload = vi.hoisted(() => vi.fn(async () => ({ isEcadAvailable: () => true })));
vi.mock("../wasm-singleton.js", () => ({ resetKernelWasm: reset, getKernelWasm: reload }));

import { tryExportFabFiles } from "../ecad.js";

describe("tryExportFabFiles", () => {
  it("calls a trap a fault in vcad and replaces the crashed kernel", async () => {
    kernel.fails = new WebAssembly.RuntimeError("unreachable");
    const r = await tryExportFabFiles({} as Pcb);
    expect(r).toMatchObject({ ok: false, reason: "error" });
    expect(!r.ok && r.message).toContain("kernel crashed");
    expect(!r.ok && r.message).toContain("fault in vcad, not in the board");
    expect(!r.ok && r.message).not.toContain("reloaded");
    expect(reset).toHaveBeenCalledOnce();
  });

  it("says so when the kernel can't be reloaded", async () => {
    kernel.fails = new WebAssembly.RuntimeError("unreachable");
    reload.mockRejectedValueOnce(new Error("out of memory"));
    const r = await tryExportFabFiles({} as Pcb);
    expect(!r.ok && r.message).toContain("fault in vcad, not in the board");
    expect(!r.ok && r.message).toContain("could not be reloaded either (out of memory)");
    expect(!r.ok && r.message).toContain("has to be restarted");
  });

  it("passes a refusal on unchanged and keeps the kernel", async () => {
    reset.mockClear();
    kernel.fails = new Error("the board has curved tracks");
    const r = await tryExportFabFiles({} as Pcb);
    expect(r).toEqual({ ok: false, reason: "error", message: "the board has curved tracks" });
    expect(reset).not.toHaveBeenCalled();
  });
});
