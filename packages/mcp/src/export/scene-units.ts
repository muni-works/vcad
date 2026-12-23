/**
 * Shared "what is there to export?" view of an evaluated scene.
 *
 * A document authored as an ASSEMBLY has `roots: []` — all geometry lives in
 * `partDefs` + `instances`, placed by the joint tree — so anything that walks
 * `scene.parts` alone sees an empty document. This module folds both shapes
 * into one list of export units, mirroring the traversal `render_view` /
 * `get_preview_glb` / `inspect_cad` already use (a part-local mesh plus the
 * FK-solved world transform).
 */

import { transformMesh } from "@vcad/engine";
import type { EvaluatedScene, TriangleMesh } from "@vcad/engine";
import type { Document, Instance } from "@vcad/ir";

/** World placement of an instance's part-local mesh (Euler XYZ degrees). */
export interface UnitTransform {
  translation: { x: number; y: number; z: number };
  rotation: { x: number; y: number; z: number };
  scale: { x: number; y: number; z: number };
}

/** One exportable piece of geometry: a scene root part, or an assembly
 *  instance (part-local `mesh` + world `transform`). */
export interface ExportUnit {
  /** glTF node name — `"<part_id>:<name>"` for roots,
   *  `"<instanceId>:<name>"` for assembly instances. */
  name: string;
  /** Part-LOCAL geometry. Apply `transform` (or {@link worldMesh}) for world space. */
  mesh: TriangleMesh;
  /** World placement; absent for root parts (geometry is already world-space). */
  transform?: UnitTransform;
  /** Geometry-dedup key (partDefId) so repeated instances share one glTF mesh. */
  meshKey?: string;
}

/**
 * The document with each part once. A placed part whose definition is a scene
 * root as well would come twice: where the assembly puts it, and again where
 * it was modelled. The placed one stays, as in the Mac app. A copy that lies
 * elsewhere on purpose is a node of its own, so it isn't touched.
 *
 * A placed part without a material of its own takes the root's, or its mass
 * would go with the root.
 */
export function withPartsOnce(doc: Document): Document {
  const defOf = (i: Instance) => doc.partDefs?.[i.partDefId];
  const placed = new Set(doc.instances?.map((i) => defOf(i)?.root));
  const twice = new Map(doc.roots.filter((r) => placed.has(r.root)).map((r) => [r.root, r.material]));
  if (twice.size === 0) return doc;
  return {
    ...doc,
    roots: doc.roots.filter((r) => !placed.has(r.root)),
    instances: doc.instances?.map((i) => {
      const def = defOf(i);
      const material = i.material ?? def?.defaultMaterial ?? (def && twice.get(def.root));
      return material ? { ...i, material } : i;
    }),
  };
}

/**
 * Flatten an evaluated scene into export units: root parts first (index-aligned
 * with `partLabels`), then assembly instances.
 */
export function sceneExportUnits(
  scene: EvaluatedScene,
  partLabels?: string[],
): ExportUnit[] {
  const units: ExportUnit[] = scene.parts.map((part, i) => ({
    name: partLabels?.[i] ?? `part_${i}`,
    mesh: part.mesh,
  }));

  for (const inst of scene.instances ?? []) {
    units.push({
      name: `${inst.instanceId}:${inst.name ?? ""}`,
      mesh: inst.mesh,
      transform: inst.transform,
      meshKey: inst.partDefId,
    });
  }

  return units;
}

/** The unit's geometry in world space (transform baked into the vertices). */
export function worldMesh(unit: ExportUnit): TriangleMesh {
  if (!unit.transform) return unit.mesh;
  return transformMesh(unit.mesh, {
    translate: unit.transform.translation,
    rotate: unit.transform.rotation,
    scale: unit.transform.scale,
  });
}
