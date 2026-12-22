/**
 * A ball scaled by different amounts per direction used to be exported as a
 * ball of the wrong size. The kernel now refuses the part, and the reason has
 * to reach the agent for every file format.
 */
import { existsSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, beforeAll, describe, expect, it } from "vitest";
import { Engine } from "@vcad/engine";
import type { Document } from "@vcad/ir";
import { exportCad } from "../tools/export.js";

let engine: Engine;
const dir = mkdtempSync(join(tmpdir(), "vcad-uneven-"));
beforeAll(async () => {
  engine = await Engine.init();
  process.env.VCAD_MCP_EXPORT_DIR = dir;
});
afterAll(() => rmSync(dir, { recursive: true, force: true }));

const ball = (z: number) =>
  ({
    version: "0.1",
    nodes: {
      "1": { id: 1, name: "Ball", op: { type: "Sphere", radius: 10, segments: 32 } },
      "2": { id: 2, name: null, op: { type: "Scale", child: 1, factor: { x: 1, y: 1, z } } },
    },
    materials: {},
    part_materials: {},
    roots: [{ root: 2, material: "default" }],
  }) as unknown as Document;

describe("export_cad with an unevenly scaled ball", () => {
  for (const ext of ["stl", "glb", "step"]) {
    it(`refuses ${ext} and says why`, () => {
      const filename = `ball.${ext}`;
      expect(() => exportCad({ ir: ball(2), filename }, engine)).toThrow(
        /'Ball' can't be scaled like this.*same amount in every direction/s,
      );
      expect(existsSync(join(dir, filename))).toBe(false);
      expect(() => exportCad({ ir: ball(1), filename }, engine)).not.toThrow();
      expect(existsSync(join(dir, filename))).toBe(true);
    });
  }
});
