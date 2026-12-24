/**
 * Refuse an STL or STEP that would hold a part whose surface isn't closed.
 * The check itself is the kernel's (`vcad_eval::closed`), as in the CLI.
 */

import type { EvaluatedScene } from "@vcad/engine";
import type { Document } from "@vcad/ir";
import { exportKernel } from "./glb.js";
import { sceneExportUnits, worldMesh } from "./scene-units.js";

export function refuseOpenScene(scene: EvaluatedScene, doc: Document): void {
  const names = doc.roots
    .filter((r) => r.visible !== false)
    .map((r, i) => doc.nodes[String(r.root)]?.name ?? `part_${i + 1}`);
  const kernel = exportKernel();
  refuse(
    sceneExportUnits(scene, names).flatMap((unit) => {
      const mesh = worldMesh(unit);
      return kernel.openMeshPart(unit.name, mesh.positions, mesh.indices) ?? [];
    }),
  );
}

export function refuseOpenStep(step: Uint8Array): void {
  refuse(exportKernel().openStepParts(step));
}

function refuse(open: string[]): void {
  if (open.length === 0) return;
  throw new Error(
    `Nothing was exported, the surface isn't closed: ${open.join("; ")}. ` +
      "Repair the part, or pass `allow_open: true` to write the file anyway.",
  );
}
