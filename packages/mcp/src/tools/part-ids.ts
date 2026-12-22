/**
 * Stable part ids for the MCP surface. The core implementation lives in
 * `@vcad/core` (core's document mutations mint ids too, and core cannot
 * import from mcp); this module is the one place MCP tools import it from,
 * plus the MCP-only helpers below.
 */
import type { Document } from "@vcad/ir";
import { partIdForRoot, rootForPartId } from "@vcad/core";

export {
  partIdForRoot,
  partIdForNode,
  ensurePartIds,
  partIdMap,
  movePartId,
  forgetPartId,
  rootForPartId,
  rootIndexForPartId,
  isStablePartId,
  partIdDeprecation,
} from "@vcad/core";
export type { ResolvedPart, PartIdMatch } from "@vcad/core";

/**
 * Pick a measured/evaluated part candidate (`id` = stable part id or an
 * instance id) for a caller-supplied id: exact id first, then through the
 * stable-id layer (legacy digit ids), then by exact name, then by alias (an
 * assembly instance answers to its part def's id and name).
 */
export function findPartCandidate<T extends { id: string; name?: string; aliases?: string[] }>(
  doc: Document,
  candidates: T[],
  wanted: string,
): T | undefined {
  const exact = candidates.find((c) => c.id === wanted);
  if (exact) return exact;
  const stable = rootForPartId(doc, wanted)?.partId;
  return (
    (stable !== undefined ? candidates.find((c) => c.id === stable) : undefined) ??
    candidates.find((c) => c.name === wanted) ??
    candidates.find((c) => c.aliases?.includes(wanted))
  );
}

/**
 * Migrate a persisted legacy digit part id (root NodeId or position) to its
 * stable id. Stable ids, names and anything unresolvable pass through as-is.
 */
export function migrateLegacyPartId(doc: Document, id: string): string {
  if (!/^\d+$/.test(id)) return id;
  const r = rootForPartId(doc, id);
  return r && r.matchedBy !== "stable" && r.matchedBy !== "name" ? r.partId : id;
}

/**
 * Why `ids` can't be measured, or undefined if they can. A part that is
 * placed in an assembly and is a scene root as well has a second, loose copy
 * where it was modelled. An id that names the copy says nothing about where
 * the part lies.
 */
export function namesLooseCopy(doc: Document, ids: string[]): string | undefined {
  const visible = { ...doc, roots: doc.roots.filter((r) => r.visible !== false) };
  const hints = new Set<string>();
  for (const id of ids) {
    if (doc.instances?.some((i) => i.id === id)) continue;
    // A document without a stored id table still answers to its derived ids.
    const root = (visible.roots.find((r) => partIdForRoot(doc, r) === id) ?? rootForPartId(visible, id)?.entry)?.root;
    if (root === undefined) continue;
    const placed = (doc.instances ?? [])
      .filter((i) => doc.partDefs?.[i.partDefId]?.root === root)
      .map((i) => i.id);
    if (placed.length === 0) continue;
    const name = doc.nodes[String(root)]?.name;
    const list = placed.join(", ");
    hints.add(
      `'${name ?? id}'${name && name !== id ? ` (${id})` : ""} is placed in the assembly as ${list}. ` +
        (placed.length === 1 ? `Name the placement: ${list}.` : `Name the placements you mean: ${list}.`),
    );
  }
  return hints.size > 0 ? [...hints].join(" ") : undefined;
}
