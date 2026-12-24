/**
 * `flat_pattern_from_solid` — the route from "I modelled this part as a plate
 * solid" to "here is the DXF to cut it".
 *
 * The rest of the sheet-metal surface (`sheet_metal_create` → `_unfold`)
 * requires the part to have been *authored* through the sheet-metal ops. Real
 * designs don't work that way: a bracket gets modelled as an extruded sketch
 * or a boolean, verified in an assembly, and only then needs a flat pattern.
 * Redrawing it in a second representation is how a model and its fabrication
 * data drift apart.
 *
 * This tool consumes the geometry that already exists — the mechanical
 * counterpart of `board_from_solid`. It recognises constant-thickness walls
 * and the cylindrical bends between them (kernel: `vcad_kernel_sheet::flatten`),
 * emits the profile as a fab-ready DXF plus a bend table, and **verifies** the
 * result twice. The volume round-trip (re-extrude the recovered panels and
 * bends) proves the solid's walls and arcs were all *found*: a part that isn't
 * really constant-thickness sheet fails it. It does **not** prove the layout —
 * it sums measured panel areas, so a flat with a misplaced crease passes it.
 * The kernel's fold-back check proves the layout: the written flat is folded
 * back up and every outline vertex, hole vertex and bend tangent line must
 * land on the solid, with no overlap in the flat. A part that fails it is
 * *refused* — reported under `refused`, no DXF, not counted — rather than
 * emitted wrong.
 *
 * Batch is the default: called without `part_id` it flattens every solid in
 * the document and groups identical parts into one pattern × N, so eight
 * identical femur plates come back as one DXF and a quantity — which is
 * exactly the shape `sheet_metal_nest` and `sheet_metal_cost` want.
 */

import {
  refuseMissingParts,
  transformMesh,
  type Engine,
  type SheetMetalFromSolid,
  type TriangleMesh,
} from "@vcad/engine";
import type { Document } from "@vcad/ir";
import { withPartsOnce } from "../export/scene-units.js";
import { getSession } from "./session.js";
import { partIdForNode, rootForPartId } from "./part-ids.js";
import { behavior, type ToolDef } from "./tool-def.js";

interface FlatPatternGroup {
  pattern_id: string;
  quantity: number;
  parts: Array<{ part_id: string; root_id: number; name?: string }>;
  thickness_mm: number;
  flat: { bbox: number[]; area_mm2: number; width_mm: number; height_mm: number };
  panels: SheetMetalFromSolid["panels"];
  /** Face the DXF and the bend directions are seen from. A flat plate is drawn from its +Z side. */
  drawn_from: SheetMetalFromSolid["flatPattern"]["drawn_from"];
  countersinks?: SheetMetalFromSolid["flatPattern"]["countersinks"];
  edge_holes?: SheetMetalFromSolid["flatPattern"]["edge_holes"];
  bend_table: Array<{
    bend: number;
    angle_deg: number;
    radius_mm: number;
    length_mm: number;
    direction: "up" | "down";
    k_factor: number;
    /** given (`manual_k`), bend table row, or default (no row matched). */
    k_factor_source: string;
    allowance_mm: number;
    line: number[][];
  }>;
  verification: {
    solid_volume_mm3: number;
    recovered_volume_mm3: number;
    error_frac: number;
    /** The finished DXF folded back up and compared with the solid. */
    fold_check: SheetMetalFromSolid["flatPattern"]["fold_check"];
    status: "verified";
  };
  violations: SheetMetalFromSolid["violations"];
  warnings: string[];
  dxf?: string;
}

/** Plain-words provenance of a bend's K-factor. */
function kSource(label: string | undefined): string {
  if (!label) return "unknown";
  if (label === "manual") return "given (manual_k)";
  if (label.startsWith("builtin:")) return `bend table (${label.slice(8)})`;
  if (label.startsWith("shop:")) return `shop table (${label.slice(5)})`;
  if (label.includes("fallback")) return `default — ${label.replace(/^measured:/, "")}`;
  return label;
}

/** The kernel's two fold-back refusals: while unfolding
 *  (`FlattenError::FlatMismatch`) and from the finished DXF (`fold_check`). */
function isFoldBackRefusal(reason: string): boolean {
  return (
    reason.includes("does not fold back into the solid") ||
    reason.includes("folded back up is not the part")
  );
}

/** Rounded to a fixed number of decimals, with `-0` normalised away. */
function q(v: number, dp = 3): number {
  const f = 10 ** dp;
  const r = Math.round(v * f) / f;
  return r === 0 ? 0 : r;
}

/**
 * Translation/rotation-invariant, mirror-*sensitive* signature of a closed
 * ring: the cyclic sequence of `(edge length, turn angle)` reduced to its
 * lexicographically smallest rotation.
 *
 * Mirror sensitivity is the point — a left-hand and a right-hand bracket have
 * identical areas, bboxes and hole counts, and calling them "one pattern × 2"
 * would send the shop half the parts it needs, backwards.
 */
function ringSignature(ring: Array<[number, number]>): string {
  const n = ring.length;
  if (n < 3) return "";
  const terms: string[] = [];
  for (let i = 0; i < n; i++) {
    const a = ring[(i + n - 1) % n];
    const b = ring[i];
    const c = ring[(i + 1) % n];
    const e1 = [b[0] - a[0], b[1] - a[1]];
    const e2 = [c[0] - b[0], c[1] - b[1]];
    const len = Math.hypot(e2[0], e2[1]);
    const turn = Math.atan2(
      e1[0] * e2[1] - e1[1] * e2[0],
      e1[0] * e2[0] + e1[1] * e2[1],
    );
    terms.push(`${q(len, 2)}:${q(turn, 3)}`);
  }
  let best: string | null = null;
  for (let r = 0; r < n; r++) {
    const cand = terms.slice(r).concat(terms.slice(0, r)).join(",");
    if (best === null || cand < best) best = cand;
  }
  return best ?? "";
}

/** Signature of a whole flat pattern: profile + holes + bends + thickness. */
function patternSignature(r: SheetMetalFromSolid): string {
  const sil = r.flatPattern.silhouette_2d ?? [];
  const outer = ringSignature((sil[0] ?? []) as Array<[number, number]>);
  const holes = sil
    .slice(1)
    .map((h) => ringSignature(h as Array<[number, number]>))
    .sort()
    .join("|");
  const bends = r.bends
    .map((b) => `${q(b.angle_deg, 2)}/${q(b.radius, 3)}/${q(b.length, 2)}/${b.direction}`)
    .sort()
    .join("|");
  // What is made after cutting counts too. Compared where it lies: two equal
  // parts drawn differently become two patterns, never the other way round.
  const { countersinks, edge_holes: edgeHoles, bbox } = r.flatPattern;
  const at = (p: number[], from: number[] = [0, 0, 0]) =>
    p.map((x, i) => q(x - from[i], 2)).join(",");
  const sinks = (countersinks ?? [])
    .map(
      (c) =>
        `${at(c.at, bbox)}/${c.side}/${q(c.large_diameter_mm, 2)}/${q(c.angle_deg, 1)}/${q(c.sunk_mm, 2)}`,
    )
    .sort()
    .join("|");
  const edge = (edgeHoles ?? [])
    .map(
      (h) =>
        `${h.openings.map((p) => at(p)).join("+")}/${q(h.diameter_mm ?? 0, 2)}/${q(h.depth_mm ?? 0, 2)}`,
    )
    .sort()
    .join("|");
  const after = sinks || edge ? `|S:${sinks}|E:${edge}` : "";
  return `t${q(r.thickness)}|${outer}|H:${holes}|B:${bends}${after}`;
}

/**
 * The mesh at a placement's scale. Where a part lies doesn't change its flat
 * pattern; its scale does, and a mirrored placement is the other hand.
 */
function scaledMesh(mesh: TriangleMesh, scale?: { x: number; y: number; z: number }): TriangleMesh {
  if (!scale || (scale.x === 1 && scale.y === 1 && scale.z === 1)) return mesh;
  const zero = { x: 0, y: 0, z: 0 };
  return transformMesh(mesh, { translate: zero, rotate: zero, scale });
}

/** One piece to cut: a loose part, or one placement of a part. */
interface SolidPart {
  id: string;
  rootId: number;
  name?: string;
  mesh: TriangleMesh;
  /** The same for pieces with the same mesh, so each shape is flattened once. */
  shape: string;
}

/**
 * Every solid piece of a document with its evaluated mesh. A placed part
 * counts once per placement, not once more for the root it was modelled as.
 */
function solidParts(full: Document, engine: Engine, wholeDocument: boolean): SolidPart[] {
  const doc = withPartsOnce(full);
  const scene = engine.evaluate(doc);
  // The batch counts patterns × quantity: a part that failed would be short.
  if (wholeDocument) refuseMissingParts(scene, doc);
  const visibleRoots = doc.roots.filter((e) => e.visible !== false);
  const out: SolidPart[] = [];
  for (let i = 0; i < scene.parts.length && i < visibleRoots.length; i++) {
    const rootId = visibleRoots[i].root;
    const node = doc.nodes[String(rootId)];
    const mesh = scene.parts[i].mesh;
    if (!mesh || mesh.positions.length === 0) continue;
    out.push({ rootId, id: partIdForNode(doc, rootId), name: node?.name ?? undefined, mesh, shape: String(rootId) });
  }
  for (const inst of scene.instances ?? []) {
    const def = doc.partDefs?.[inst.partDefId];
    if (!def || inst.mesh.positions.length === 0) continue;
    const scale = inst.transform?.scale;
    out.push({
      rootId: def.root,
      id: inst.instanceId,
      name: inst.name ?? def.name ?? doc.nodes[String(def.root)]?.name ?? undefined,
      mesh: scaledMesh(inst.mesh, scale),
      shape: `${def.root}@${scale ? [scale.x, scale.y, scale.z].join() : "1,1,1"}`,
    });
  }
  return out;
}

/** The pieces `part_id` names: one placement, one loose part, or every placement of a part. */
function pickParts(doc: Document, all: SolidPart[], partId: string): SolidPart[] {
  const exact = all.find((p) => p.id === partId);
  if (exact) return [exact];
  const def = Object.values(doc.partDefs ?? {}).find((d) => d.id === partId || d.name === partId);
  // A document without a stored id table still answers to its derived ids.
  const root =
    doc.roots.find((r) => partIdForNode(doc, r.root) === partId)?.root ??
    rootForPartId(doc, partId)?.entry.root ??
    def?.root;
  const ofRoot = all.filter((p) => p.rootId === root || String(p.rootId) === partId);
  return ofRoot.length > 0 ? ofRoot : all.filter((p) => p.name === partId);
}

export const flatPatternFromSolidSchema = {
  type: "object" as const,
  properties: {
    document_id: {
      type: "string" as const,
      description: "CAD session id (open_document / create_cad_loon) holding the solid(s).",
    },
    part_id: {
      type: "string" as const,
      description:
        "Root id of a single part to flatten (from `read`), or the instance id of one placement. A part that is placed in an assembly counts once per placement. Omit to flatten every solid part in the document and group identical parts into one pattern × quantity.",
    },
    material: {
      type: "string" as const,
      description:
        'Material key for K-factor lookup (e.g. "al-soft", "steel-mild"). Default "al-soft". See sheet_metal_materials.',
    },
    manual_k: {
      type: "number" as const,
      description: "Override the K-factor for every recovered bend (skips the bend table).",
    },
    shop_profile: {
      type: "string" as const,
      description:
        'Fab-service catalog id (e.g. "sendcutsend") to run manufacturability against. Default: generic shop.',
    },
    volume_tolerance: {
      type: "number" as const,
      description:
        "Max relative volume error the round-trip check accepts (default 0.02). Re-extruding the emitted profile by the detected thickness must reproduce the solid's volume; a mismatch fails the part.",
    },
    include_dxf: {
      type: "boolean" as const,
      description: "Include the DXF string per pattern. Default true.",
    },
  },
  required: ["document_id"],
};

export function flatPatternFromSolid(
  input: unknown,
  engine: Engine,
): { content: Array<{ type: "text"; text: string }> } {
  const a = (input ?? {}) as Record<string, unknown>;
  const doc = getSession(String(a.document_id ?? ""));
  const includeDxf = a.include_dxf !== false;
  const options = {
    material: typeof a.material === "string" ? a.material : undefined,
    manualK: typeof a.manual_k === "number" ? a.manual_k : undefined,
    shopProfile: typeof a.shop_profile === "string" ? a.shop_profile : undefined,
    volumeTolFrac:
      typeof a.volume_tolerance === "number" ? a.volume_tolerance : undefined,
  };

  const partId = a.part_id !== undefined ? String(a.part_id) : undefined;
  const all = solidParts(doc, engine, !partId);
  if (all.length === 0) {
    throw new Error("Document has no solid parts to flatten");
  }
  const targets = partId ? pickParts(doc, all, partId) : all;
  if (targets.length === 0) {
    throw new Error(
      `No part with id "${partId}". Available: ${all
        .map((c) => `${c.id}${c.name ? ` (${c.name})` : ""}`)
        .join(", ")}`,
    );
  }

  const groups = new Map<string, FlatPatternGroup>();
  const failed: Array<{ part_id: string; root_id: number; name?: string; reason: string }> = [];
  // Sheet metal, but the flat the kernel produced does not fold back into the
  // solid. Distinct from `failed` (not sheet metal): the part *should* have a
  // flat pattern, and this tool could not produce a correct one.
  const refused: Array<{ part_id: string; root_id: number; name?: string; reason: string }> = [];

  const flattened = new Map<string, SheetMetalFromSolid | Error>();
  const flatten = (part: SolidPart) => {
    let r = flattened.get(part.shape);
    if (!r) {
      try {
        r = engine.flattenSolidToSheetMetal(part.mesh, options);
      } catch (e) {
        r = e instanceof Error ? e : new Error(String(e));
      }
      flattened.set(part.shape, r);
    }
    return r;
  };

  for (const part of targets) {
    const r = flatten(part);
    if (r instanceof Error) {
      (isFoldBackRefusal(r.message) ? refused : failed).push({
        part_id: part.id,
        root_id: part.rootId,
        ...(part.name ? { name: part.name } : {}),
        reason: r.message,
      });
      continue;
    }
    const sig = patternSignature(r);
    const existing = groups.get(sig);
    if (existing) {
      existing.quantity += 1;
      existing.parts.push({
        part_id: part.id,
        root_id: part.rootId,
        ...(part.name ? { name: part.name } : {}),
      });
      continue;
    }
    const [minX, minY, maxX, maxY] = r.flatPattern.bbox;
    const creases = r.flatPattern.creases ?? [];
    groups.set(sig, {
      pattern_id: `pattern-${groups.size + 1}`,
      quantity: 1,
      parts: [{ part_id: part.id, root_id: part.rootId, ...(part.name ? { name: part.name } : {}) }],
      thickness_mm: r.thickness,
      flat: {
        bbox: r.flatPattern.bbox,
        area_mm2: r.flatPattern.area_mm2,
        width_mm: Math.abs(maxX - minX),
        height_mm: Math.abs(maxY - minY),
      },
      panels: r.panels,
      drawn_from: r.flatPattern.drawn_from,
      ...(r.flatPattern.countersinks ? { countersinks: r.flatPattern.countersinks } : {}),
      ...(r.flatPattern.edge_holes ? { edge_holes: r.flatPattern.edge_holes } : {}),
      bend_table: r.bends.map((b, i) => ({
        bend: b.bend,
        angle_deg: b.angle_deg,
        radius_mm: b.radius,
        length_mm: b.length,
        direction: b.direction,
        seen_from: creases[i]?.seen_from,
        k_factor: b.k_factor,
        k_factor_source: kSource(b.k_factor_source),
        allowance_mm:
          (b.angle_deg * Math.PI) / 180 * (b.radius + b.k_factor * r.thickness),
        line: creases[i] ? (creases[i].line as unknown as number[][]) : [],
      })),
      verification: {
        solid_volume_mm3: r.solidVolumeMm3,
        recovered_volume_mm3: r.recoveredVolumeMm3,
        error_frac: r.volumeErrorFrac,
        fold_check: r.flatPattern.fold_check,
        status: "verified",
      },
      violations: r.violations,
      warnings: r.warnings,
      ...(includeDxf ? { dxf: r.dxf } : {}),
    });
  }

  const patterns = [...groups.values()];
  const label = (f: { name?: string; root_id: number }) => f.name ?? String(f.root_id);
  if (patterns.length === 0 && refused.length > 0) {
    throw new Error(
      `No flat pattern written. ${refused
        .map((f) => `${label(f)}: ${f.reason}`)
        .join("; ")}${
        failed.length > 0
          ? `; not sheet metal: ${failed.map((f) => `${label(f)}: ${f.reason}`).join("; ")}`
          : ""
      }`,
    );
  }
  if (patterns.length === 0) {
    throw new Error(
      `No part in this document is constant-thickness sheet. ${failed
        .map((f) => `${f.name ?? f.root_id}: ${f.reason}`)
        .join("; ")}`,
    );
  }
  const totalParts = patterns.reduce((s, p) => s + p.quantity, 0);
  const bends = patterns.reduce((s, p) => s + p.bend_table.length * p.quantity, 0);

  return {
    content: [
      {
        type: "text" as const,
        text: JSON.stringify(
          {
            ...(refused.length > 0
              ? {
                  INCOMPLETE: `${refused.length} of ${targets.length} part(s) REFUSED — their flat pattern did not fold back into the solid and no DXF was written for them. This result is NOT a complete cut set; do not order from it as-is. See \`refused\`.`,
                }
              : {}),
            success: true,
            complete: refused.length === 0,
            patterns,
            ...(refused.length > 0 ? { refused } : {}),
            ...(failed.length > 0 ? { not_sheet_metal: failed } : {}),
            nest_input: patterns.map((p) => ({
              name: p.pattern_id,
              width_mm: p.flat.width_mm,
              height_mm: p.flat.height_mm,
              quantity: p.quantity,
            })),
            summary: `${
              refused.length > 0 ? `INCOMPLETE SET: ${refused.length} part(s) refused, no DXF. ` : ""
            }${patterns.length} unique pattern(s) covering ${totalParts} part(s), ${bends} bend(s) total${
              refused.length > 0
                ? `; ${refused.length} part(s) REFUSED — their flat did not fold back into the solid, no DXF written, see \`refused\``
                : ""
            }${
              failed.length > 0 ? `; ${failed.length} part(s) are not sheet metal` : ""
            }. Every pattern returned is volume-verified and fold-back-verified against its solid. The fold-back uses the same bend allowance the flat was laid out with, so it cannot catch a wrong K-factor — check each bend's k_factor_source.`,
            note: "Each DXF is a fab-ready merged silhouette in millimetres: one closed exterior polyline + hole loops on CUT, DASHED bend centerlines on BEND_UP (flange folds toward you as drawn) / BEND_DOWN (away). `drawn_from` names the face of the part you are looking at. `countersinks` and `edge_holes`, when present, are made after cutting; the DXF has the countersinks' large diameters on COUNTERSINK_FRONT / COUNTERSINK_BACK. DXF carries no bend angles — use `bend_table` (angle, inside radius, direction, allowance, crease line) when entering them in the fab's UI. Hand `nest_input` to sheet_metal_nest, then sheet_metal_cost, for a quote.",
          },
          null,
          2,
        ),
      },
    ],
  };
}

export const toolDefs: ToolDef[] = [
  {
    name: "flat_pattern_from_solid",
    pack: "sheet_metal",
    description:
      "Emit the flat pattern (DXF + bend table) for a part that was modelled as an ordinary solid — extruded sketch, boolean, imported STEP — with no sheet-metal authoring required. The mechanical counterpart of board_from_solid: it detects the constant-thickness walls and the cylindrical bends between them, returns the cut profile (outer boundary + every interior hole) with the detected thickness, and a bend table (line positions, angles, direction, allowance) for bent parts. Called without part_id it batches the whole document and groups identical parts into one pattern × quantity (mirror images stay separate). Fails closed twice: re-extruding the recovered panels and bends must reproduce the solid's volume (proves every wall was found, so a part that isn't constant-thickness sheet is reported as such), and the written flat must fold back onto the solid — every outline vertex, hole vertex and bend line within tolerance, no overlap in the flat (proves the layout). A part that fails the fold-back is listed under `refused` with the panel or bend and how far off it is; no DXF is written for it and it is not counted.",
    inputSchema: flatPatternFromSolidSchema,
    handler: (a, c) => flatPatternFromSolid(a, c.engine),
    behavior: behavior({ geometry: true }),
  },
];
