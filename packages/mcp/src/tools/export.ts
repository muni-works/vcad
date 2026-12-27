/**
 * export_cad tool — export IR document to file.
 */

import { refuseMissingParts, type Engine } from "@vcad/engine";
import type { Document, Transform3D } from "@vcad/ir";
import { writeFileSync } from "node:fs";
import { toStlBytes } from "../export/stl.js";
import { refuseOpenScene, refuseOpenStep } from "../export/closed.js";
import { toGlbBytes } from "../export/glb.js";
import { sceneExportUnits, withPartsOnce } from "../export/scene-units.js";
import { resolveWithinRoot } from "./safe-path.js";
import { isRemoteDeployment, maxInlineExportBytes } from "./remote.js";
import { storeArtifact } from "./artifact-store.js";
import { applyJointState, jointStateSchemaProp } from "./pose.js";
import { resolveDocInput } from "./session.js";
import { behavior, type ToolDef } from "./tool-def.js";

/**
 * Deliver export bytes: write to disk on local servers, return base64
 * inline on remote deployments. On serverless hosts (Vercel) the
 * function filesystem is read-only — a writeFileSync there throws EROFS
 * and the bytes would be invisible to the caller anyway — so the bytes
 * ride back in the tool result instead. A binary over the inline cap is
 * offloaded to the artifact store and only a { artifact_url, manifest }
 * handle is returned, so it never overflows the model's context.
 */
function deliver(
  filename: string,
  bytes: Uint8Array,
  extra: Record<string, unknown>,
): { content: Array<{ type: "text"; text: string }> } {
  let payload: Record<string, unknown>;
  if (isRemoteDeployment()) {
    const cap = maxInlineExportBytes();
    if (bytes.length > cap) {
      const handle = storeArtifact([{ name: filename, content: bytes }]);
      payload = {
        filename,
        bytes: bytes.length,
        artifact_id: handle.artifact_id,
        artifact_url: handle.artifact_url,
        manifest: handle.manifest,
        expires_at: handle.expires_at,
        note_delivery:
          `Export is ${bytes.length} bytes — over the ${cap}-byte inline limit; ` +
          "written to the artifact store. Download it at artifact_url, or pass " +
          "artifact_id to quote_manufacturing so the bytes never " +
          "transit model context.",
        ...extra,
      };
      return { content: [{ type: "text", text: JSON.stringify(payload) }] };
    }
    payload = {
      filename,
      bytes: bytes.length,
      data_base64: Buffer.from(bytes).toString("base64"),
      note_delivery:
        "Hosted server: file contents returned inline as base64 (this server has no access to your disk).",
      ...extra,
    };
  } else {
    // Resolve against the export dir (VCAD_MCP_EXPORT_DIR or cwd) and
    // reject any path that escapes it.
    const path = resolveWithinRoot(
      filename,
      process.env.VCAD_MCP_EXPORT_DIR ?? process.cwd(),
    );
    writeFileSync(path, bytes);
    payload = { path, bytes: bytes.length, ...extra };
  }
  return {
    content: [{ type: "text", text: JSON.stringify(payload) }],
  };
}

export const exportCadSchema = {
  type: "object" as const,
  properties: {
    document_id: {
      type: "string" as const,
      description: "Session id from open_document (preferred).",
    },
    document: {
      type: "object" as const,
      description:
        "Inline Document IR to export instead of a session. Use this stateless " +
        "path when no `document_id` is resident (e.g. a cold serverless instance).",
    },
    ir: {
      type: "object" as const,
      description: "Inline IR document (legacy alias for `document`).",
    },
    filename: {
      type: "string" as const,
      description:
        "Output filename with extension (.stl, .glb, or .step/.stp), " +
        "relative to the server working directory (or VCAD_MCP_EXPORT_DIR if set). " +
        "STEP is a BRep AP214 export (the format CNC vendors quote from): round faces stay true " +
        "cylinders, cones, spheres and tori wherever vcad can make the cuts and joins exactly; otherwise " +
        "the part is written as many small flat faces, and the result's face counts show it. Sheet-metal documents export the " +
        "FOLDED body with cylindrical bend faces auto-detected by 3D fab pipelines (e.g. " +
        "SendCutSend). Parts built from imported meshes have no BRep and are refused by name — " +
        "export those as STL.",
    },
    joint_state: jointStateSchemaProp,
    allow_open: {
      type: "boolean" as const,
      description:
        "Write an STL or STEP even if the surface of a part isn't closed. Without it that is an " +
        "error naming the part, the number of open edges and the place of the longest one. A file " +
        "with an open part is no use for making it.",
    },
  },
  required: ["filename"],
};

/**
 * How many placed parts a file made of the scene roots alone would lack or
 * put elsewhere. A part modelled in place is a root too and isn't moved, so
 * that file has it right.
 */
function notInStep(ir: Document, engine: Engine): number {
  if (!ir.instances?.length) return 0;
  const roots = new Set(ir.roots.filter((r) => r.visible !== false).map((r) => r.root));
  const right = (engine.evaluate(ir).instances ?? []).filter((i) => {
    const def = ir.partDefs?.[i.partDefId];
    return def !== undefined && roots.has(def.root) && staysPut(i.transform);
  });
  return ir.instances.length - right.length;
}

const FACE_KINDS: Record<string, string> = {
  PLANE: "flat",
  CYLINDRICAL_SURFACE: "cylindrical",
  CONICAL_SURFACE: "conical",
  SPHERICAL_SURFACE: "spherical",
  TOROIDAL_SURFACE: "toroidal",
};

/** The faces of a STEP file by kind, such as "7 faces: 6 flat, 1 cylindrical". */
function countStepFaces(step: Uint8Array): string {
  const text = Buffer.from(step.buffer, step.byteOffset, step.byteLength).toString("latin1");
  const kinds = new Map<string, string>();
  for (const [, id, type] of text.matchAll(/^#(\d+)\s*=\s*(PLANE|\w+_SURFACE)\(/gm)) {
    kinds.set(id, FACE_KINDS[type] ?? "free-form");
  }
  const counts = new Map<string, number>();
  let total = 0;
  for (const [, surface] of text.matchAll(/^#\d+\s*=\s*ADVANCED_FACE\(.*#(\d+),\s*\.[TF]\.\)/gm)) {
    const kind = kinds.get(surface) ?? "free-form";
    counts.set(kind, (counts.get(kind) ?? 0) + 1);
    total += 1;
  }
  const listed = [...Object.values(FACE_KINDS), "free-form"].filter((kind) => counts.has(kind));
  return `${total} faces: ${listed.map((kind) => `${counts.get(kind)} ${kind}`).join(", ")}`;
}

function staysPut(t?: Transform3D): boolean {
  if (!t) return true;
  const near = (v: { x: number; y: number; z: number }, to: number) =>
    [v.x, v.y, v.z].every((c) => Math.abs(c - to) < 1e-6);
  return near(t.translation, 0) && near(t.rotation, 0) && near(t.scale, 1);
}

export function exportCad(
  input: unknown,
  engine: Engine,
): { content: Array<{ type: "text"; text: string }> } {
  const args = (input ?? {}) as Record<string, unknown>;
  const { doc: stored } = resolveDocInput(args, ["document", "ir"]);
  // Export the posed assembly, not just the zero pose.
  const { doc: ir, pose } = applyJointState(stored, args.joint_state);
  const filename = String(args.filename ?? "");
  const allowOpen = args.allow_open === true;

  // STEP: BRep-preserving export. Sheet-metal documents export the FOLDED
  // body (true cylindrical bend faces — the zero-data-entry upload path for
  // 3D fab pipelines); everything else evaluates the scene roots through
  // the kernel, where booleans, transforms, fillets, and sweeps all keep
  // analytic BRep faces, and serializes one AP214 body per root.
  const stepExt = filename.toLowerCase().split(".").pop();
  if (stepExt === "step" || stepExt === "stp") {
    // Neither STEP writer places assembly instances, they write the roots.
    const lost = notInStep(ir, engine);
    if (lost > 0) {
      throw new Error(
        `Nothing was exported. STEP export doesn't place the parts of an assembly yet: ${lost} of ` +
          `${ir.instances!.length} would be missing or in the wrong place. Export the assembly as .stl or .glb, ` +
          "or each part on its own.",
      );
    }
    const foldedStep = engine.foldedSheetMetalStep(ir);
    if (foldedStep !== null) {
      // The folded writer takes the first sheet-metal part and nothing else.
      const count = ir.roots.filter((r) => r.visible !== false).length;
      if (count > 1) {
        throw new Error(
          `Nothing was exported. A folded sheet-metal STEP file holds one part, and this document has ${count}. ` +
            "Export each part from its own document, or all of them as .stl or .glb.",
        );
      }
      const bytes = new TextEncoder().encode(foldedStep);
      if (!allowOpen) refuseOpenStep(bytes);
      return deliver(filename, bytes, {
        format: stepExt,
        parts: 1,
        note: "Folded sheet-metal body (AP214) with cylindrical bend faces — bends/angles/directions auto-detect in 3D fab pipelines.",
      });
    }
    // General path: BRep evaluation of scene roots. Throws with the
    // offending root names when a part is mesh-only (e.g. imported mesh).
    const bytes = engine.documentStep(ir);
    if (!allowOpen) refuseOpenStep(bytes);
    return deliver(filename, bytes, {
      format: stepExt,
      note:
        `STEP AP214 with ${countStepFaces(bytes)}. Where vcad can't make a cut or join exactly, it writes the ` +
        "part as many small flat faces instead of true round ones. Compare with the faces the part should have.",
    });
  }

  // Evaluate the document to get meshes. Both document shapes export: scene
  // roots (`doc.roots`) AND assembly instances (`partDefs` + `instances`,
  // placed by the joint tree) — an assembly-authored document has no roots at
  // all, which is normal, not an error.
  const once = withPartsOnce(ir);
  const scene = engine.evaluate(once);
  refuseMissingParts(scene, once);
  const units = sceneExportUnits(scene);

  if (units.length === 0) {
    throw new Error(
      "Nothing to export: the document defines no geometry — it has no scene " +
        "roots (doc.roots) and no assembly instances. Add a part with " +
        "`create_cad_loon` / `create`, then re-export.",
    );
  }

  const triangles = units.reduce((n, u) => n + u.mesh.indices.length / 3, 0);
  if (triangles === 0) {
    throw new Error(
      `Nothing to export: ${units.length} part(s) evaluated but produced zero ` +
        "triangles (empty geometry — e.g. a boolean that removed everything). " +
        "Check the shape with `render_view`, then fix it with `update`.",
    );
  }

  // Determine format from extension
  const ext = filename.toLowerCase().split(".").pop();
  let bytes: Uint8Array;

  switch (ext) {
    case "stl":
      if (!allowOpen) refuseOpenScene(scene, once);
      bytes = toStlBytes(scene, filename);
      break;
    case "glb":
      bytes = toGlbBytes(scene, filename);
      break;
    default:
      throw new Error(`Unsupported format: .${ext}. Use .stl, .glb, or .step`);
  }

  return deliver(filename, bytes, {
    format: ext,
    parts: units.length,
    ...(pose ? { pose } : {}),
    ...(scene.instances && scene.instances.length > 0
      ? { instances: scene.instances.length }
      : {}),
  });
}

export const toolDefs: ToolDef[] = [
  {
    name: "export_cad",
    pack: null,
    description:
      "Export a CAD document to a file. Supports STL (3D printing), GLB (visualization), and STEP AP214 (CNC quoting: BRep with true round faces wherever the cuts and joins can be made exactly, else many small flat ones, and the result says how many faces of each kind; sheet-metal documents export the FOLDED body with cylindrical bend faces that 3D fab pipelines like SendCutSend auto-detect). Mesh-only parts (imported meshes) can't go to STEP and are refused by name — use STL for those. Format is determined by file extension. Pass `joint_state` to export a jointed assembly at a real pose (joint id or name → degrees, or mm for sliders) instead of its zero pose.",
    inputSchema: exportCadSchema,
    handler: (a, c) => exportCad(a, c.engine),
    behavior: behavior({}),
  },
];
