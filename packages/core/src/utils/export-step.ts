import type { EvaluatedScene } from "@vcad/engine";
import { refuseMissingParts } from "@vcad/engine";
import type { Document } from "@vcad/ir";

/**
 * Export an evaluated scene as a STEP file ArrayBuffer.
 *
 * The kernel handle on a scene part writes that one part, so the scene must
 * hold exactly one. If it can't be written, that is an error: another part's
 * file must never come out in its place.
 *
 * @throws if the scene doesn't hold exactly one part, or it can't be written
 */
export function exportStepBuffer(scene: EvaluatedScene, doc: Document): Uint8Array {
  refuseMissingParts(scene, doc);
  const bodies = scene.parts.length + (scene.instances?.length ?? 0);
  if (bodies > 1) {
    throw new Error(
      `Nothing was exported. A STEP file from here holds one part, and this model has ${bodies}. ` +
        "Hide the others and export each part on its own.",
    );
  }
  const solid = scene.parts[0]?.solid;
  if (!solid?.canExportStep?.()) {
    throw new Error(
      "Nothing was exported. The model has no B-rep data for STEP. Export it as STL instead.",
    );
  }
  try {
    return solid.toStepBuffer();
  } catch (e) {
    throw new Error(
      `Nothing was exported. STEP export failed: ${e instanceof Error ? e.message : String(e)}. ` +
        "Try STL instead.",
    );
  }
}

/**
 * Export an evaluated scene as a STEP file Blob (browser only).
 */
export function exportStepBlob(scene: EvaluatedScene, doc: Document): Blob {
  const buffer = exportStepBuffer(scene, doc);
  // Create a copy - buffer.buffer returns entire WASM linear memory, not just the STEP data
  return new Blob([new Uint8Array(buffer)], { type: "application/step" });
}
