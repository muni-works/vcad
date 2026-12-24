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
  /** The parts' material in the document. The K-factor comes from the `material` argument. */
  material: string;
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

type P2 = [number, number];

/** How far apart anything may lie in two parts of one pattern (mm). */
const SAME_MM = 0.02;
/** How far the size of a hole or countersink may differ (mm): 8.00 is a press fit, 8.03 a slip fit. */
const SAME_SIZE_MM = 0.005;

const near = (a: number, b: number, tol = SAME_MM) => Math.abs(a - b) <= tol;
const apart = (a: P2, b: P2) => Math.hypot(a[0] - b[0], a[1] - b[1]);

/** Every item of `a` has a partner of its own in `b`. */
function paired<T>(a: T[], b: T[], same: (x: T, y: T) => boolean): boolean {
  if (a.length !== b.length) return false;
  const left = [...b];
  return a.every((x) => {
    const i = left.findIndex((y) => same(x, y));
    if (i < 0) return false;
    left.splice(i, 1);
    return true;
  });
}

const middle = (ring: P2[]) =>
  [0, 1].map((k) => ring.reduce((sum, p) => sum + p[k]!, 0) / ring.length) as P2;

/** Middle and radius of a round hole. Where its corners sit says nothing. */
function round(ring: P2[]): { mid: P2; radius: number } | undefined {
  if (ring.length < 12) return undefined;
  const mid = middle(ring);
  const radius = apart(ring[0]!, mid);
  return ring.every((p) => near(apart(p, mid), radius)) ? { mid, radius } : undefined;
}

function sameHole(a: P2[], b: P2[]): boolean {
  const [ra, rb] = [round(a), round(b)];
  if (ra && rb) {
    return apart(ra.mid, rb.mid) <= SAME_MM && near(2 * ra.radius, 2 * rb.radius, SAME_SIZE_MM);
  }
  // The same ring around its middle, whichever corner it starts at.
  const [ma, mb] = [middle(a), middle(b)];
  if (a.length !== b.length || apart(ma, mb) > SAME_MM) return false;
  const shift: P2 = [mb[0] - ma[0], mb[1] - ma[1]];
  const onto = a.map(([x, y]): P2 => [x + shift[0], y + shift[1]]);
  return b.some((_, k) => onto.every((p, i) => apart(p, b[(i + k) % b.length]!) <= SAME_SIZE_MM / 2));
}

/**
 * Turns and shifts of the drawing that lay outline `a` on outline `b`. Never a
 * mirror image: calling a left-hand and a right-hand bracket "one pattern × 2"
 * would send the shop half the parts it needs, backwards.
 */
function* placings(a: P2[], b: P2[]): Generator<{ turned: boolean; move: (p: P2) => P2 }> {
  const n = a.length;
  if (n < 3 || b.length !== n) return;
  const [ma, mb] = [middle(a), middle(b)];
  const length = (ring: P2[], i: number) => apart(ring[i % n]!, ring[(i + 1) % n]!);
  for (let k = 0; k < n; k++) {
    if (!a.every((_, i) => near(length(a, i), length(b, i + k)))) continue;
    // The turn that fits all corners best.
    let [along, across] = [0, 0];
    a.forEach((p, i) => {
      const q = b[(i + k) % n]!;
      const [px, py, qx, qy] = [p[0] - ma[0], p[1] - ma[1], q[0] - mb[0], q[1] - mb[1]];
      along += px * qx + py * qy;
      across += px * qy - py * qx;
    });
    const size = Math.hypot(along, across);
    const [c, s] = [along / size, across / size];
    const move = ([x, y]: P2): P2 => [
      mb[0] + c * (x - ma[0]) - s * (y - ma[1]),
      mb[1] + s * (x - ma[0]) + c * (y - ma[1]),
    ];
    if (a.every((p, i) => apart(move(p), b[(i + k) % n]!) <= SAME_MM)) {
      yield { turned: c < 0 || !near(s, 0, 1e-6), move };
    }
  }
}

/**
 * Are two flattened parts the same part, so that one drawing × 2 makes both?
 * One turn and shift has to bring the outline, every hole, every bend and every
 * countersink of one onto the other. When in doubt they are two patterns: the
 * shop then makes the right parts from two drawings.
 */
function samePattern(a: SheetMetalFromSolid, b: SheetMetalFromSolid): boolean {
  const [fa, fb] = [a.flatPattern, b.flatPattern];
  const [ra, rb] = [fa, fb].map((f) => (f.silhouette_2d ?? []) as P2[][]);
  if (!near(a.thickness, b.thickness, 1e-3) || !ra[0] || !rb[0]) return false;
  const [edgeA, edgeB] = [fa.edge_holes ?? [], fb.edge_holes ?? []];
  for (const { turned, move } of placings(ra[0], rb[0])) {
    const holes = paired(ra.slice(1).map((r) => r.map(move)), rb.slice(1), sameHole);
    const bends =
      holes &&
      paired(fa.creases ?? [], fb.creases ?? [], (x, y) => {
        const [p, q] = x.line.map(move) as [P2, P2];
        const [u, v] = y.line;
        const lies = (s: P2, t: P2) => apart(p, s) <= SAME_MM && apart(q, t) <= SAME_MM;
        return (
          (lies(u, v) || lies(v, u)) &&
          x.direction === y.direction &&
          x.seen_from === y.seen_from &&
          near(x.angle, y.angle, 1e-3) &&
          near(x.radius, y.radius) &&
          near(x.k_factor, y.k_factor, 1e-6)
        );
      });
    const sinks =
      bends &&
      paired(
        fa.countersinks ?? [],
        fb.countersinks ?? [],
        (x, y) =>
          apart(move(x.at), y.at) <= SAME_MM &&
          x.side === y.side &&
          near(x.large_diameter_mm, y.large_diameter_mm, SAME_SIZE_MM) &&
          near(x.angle_deg, y.angle_deg, 0.2) &&
          near(x.sunk_mm, y.sunk_mm, SAME_SIZE_MM),
      );
    if (!sinks) continue;
    if (edgeA.length === 0 && edgeB.length === 0) return true;
    // Edge holes are listed where they are in the part, so both parts have to
    // lie the same way.
    const still = !turned && apart(move([0, 0]), [0, 0]) <= SAME_MM;
    const at = (p: number[], q: number[]) => p.every((x, i) => near(x, q[i]!));
    const drawn = at(fa.drawn_from?.normal ?? [], fb.drawn_from?.normal ?? []);
    const edges = paired(
      edgeA,
      edgeB,
      (x, y) =>
        paired(x.openings, y.openings, at) &&
        near(x.diameter_mm ?? 0, y.diameter_mm ?? 0, SAME_SIZE_MM) &&
        near(x.depth_mm ?? 0, y.depth_mm ?? 0),
    );
    if (still && drawn && edges) return true;
  }
  return false;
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
  /** Its material in the document. */
  material: string;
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
    out.push({ rootId, id: partIdForNode(doc, rootId), name: node?.name ?? undefined, material: scene.parts[i].material, mesh, shape: String(rootId) });
  }
  for (const inst of scene.instances ?? []) {
    const def = doc.partDefs?.[inst.partDefId];
    if (!def || inst.mesh.positions.length === 0) continue;
    const scale = inst.transform?.scale;
    out.push({
      rootId: def.root,
      id: inst.instanceId,
      name: inst.name ?? def.name ?? doc.nodes[String(def.root)]?.name ?? undefined,
      material: inst.material,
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

  const groups: Array<{ first: SheetMetalFromSolid; group: FlatPatternGroup }> = [];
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
    const existing = groups.find(
      ({ first, group }) => group.material === part.material && (first === r || samePattern(first, r)),
    )?.group;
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
    const group: FlatPatternGroup = {
      pattern_id: `pattern-${groups.length + 1}`,
      quantity: 1,
      parts: [{ part_id: part.id, root_id: part.rootId, ...(part.name ? { name: part.name } : {}) }],
      material: part.material,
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
    };
    groups.push({ first: r, group });
  }

  const patterns = groups.map(({ group }) => group);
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
