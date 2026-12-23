/**
 * Which of a model's parts an export would leave out.
 *
 * Evaluation isolates failures: a part that fails becomes an empty mesh, so
 * the others still show on screen. A file written from such a scene lacks the
 * part and nothing in it says so. Every exporter asks here first.
 */
import type { Document, NodeId } from "@vcad/ir";
import type { EvaluatedScene } from "./mesh.js";

/** Ops that never have geometry of their own. */
const NOT_A_BODY = new Set(["Sketch2D", "SketchOnFace", "Text2D", "Empty"]);

/**
 * Is nothing the right result for this node? Yes for a construction aid: a
 * sketch or text nothing was made from, or an operation on nothing but those.
 * So does a circuit board whose outline isn't drawn yet.
 * A cube minus a bigger cube is no such case: its drawing starts from a body.
 */
function emptyOnPurpose(doc: Document, id: NodeId, seen = new Set<NodeId>()): boolean {
  const op = doc.nodes[String(id)]?.op;
  if (!op || seen.has(id)) return false;
  if (NOT_A_BODY.has(op.type)) return true;
  if (op.type === "PcbBoard") return op.board.outline.vertices.length < 3;
  seen.add(id);
  const { child, left, right } = op as { child?: NodeId; left?: NodeId; right?: NodeId };
  const inputs = [child, left, right].filter((c) => c !== undefined);
  return inputs.length > 0 && inputs.every((c) => emptyOnPurpose(doc, c, seen));
}

/** The nodes from a scene root down through its Translate/Rotate/Scale wrappers. */
function chain(doc: Document, root: NodeId) {
  const nodes = [];
  const seen = new Set<NodeId>();
  for (let id: NodeId | undefined = root; id !== undefined && !seen.has(id); ) {
    seen.add(id);
    const node: Document["nodes"][string] | undefined = doc.nodes[String(id)];
    if (!node) break;
    nodes.push(node);
    const op: Document["nodes"][string]["op"] = node.op;
    id = op.type === "Translate" || op.type === "Rotate" || op.type === "Scale" ? op.child : undefined;
  }
  return nodes;
}

/** A mesh is read from disk when it's imported; its file name alone has no shape. */
function whyEmpty(doc: Document, root: NodeId): string {
  // `mesh_import` isn't in the generated op types.
  const op = chain(doc, root).at(-1)?.op as { type: string; path?: string } | undefined;
  return op?.type === "mesh_import"
    ? `is only a link to the mesh file '${op.path}'; import that file again to load it`
    : "came out empty";
}

/**
 * One line per part that is in `doc` but not in `scene`, its evaluation: it
 * failed to build, came out empty, or is an assembly instance with nothing
 * behind it. Hidden parts aren't in the scene and don't count, and one that is
 * empty on purpose isn't taken for a missing one.
 */
export function missingParts(scene: EvaluatedScene, doc: Document): string[] {
  const missing: string[] = [];
  const visible = doc.roots.filter((r) => r.visible !== false);
  const rootName = (root: NodeId) => {
    const name = chain(doc, root).find((n) => n.name)?.name;
    return name ? `'${name}'` : `part ${visible.findIndex((r) => r.root === root) + 1}`;
  };
  const failedRoots = new Set<NodeId>();
  const failedDefs = new Map<string, string>();

  for (const f of scene.failures ?? []) {
    const def = /^partDef\["(.*)"\]$/.exec(f.scope);
    if (def) {
      failedDefs.set(def[1]!, f.error);
      continue;
    }
    // By node, not by the number in `root[N]`: the kernel counts hidden roots
    // in it and the engine's sheet-metal pass doesn't.
    const isRoot = f.scope.startsWith("root[");
    if (isRoot) failedRoots.add(f.node_id);
    missing.push(`${isRoot ? rootName(f.node_id) : f.scope} failed to build: ${f.error}`);
  }

  scene.parts.forEach((part, i) => {
    const root = visible[i]?.root;
    if (part.mesh.indices.length > 0 || root === undefined) return;
    if (failedRoots.has(root) || emptyOnPurpose(doc, root)) return;
    missing.push(`${rootName(root)} ${whyEmpty(doc, root)}`);
  });

  for (const inst of scene.instances ?? []) {
    if (inst.mesh.indices.length > 0) continue;
    const why = failedDefs.get(inst.partDefId);
    const root = doc.partDefs?.[inst.partDefId]?.root;
    const empty = root === undefined ? "came out empty" : whyEmpty(doc, root);
    missing.push(
      `'${inst.name ?? inst.instanceId}' ${why ? `failed to build: ${why}` : empty}`,
    );
  }
  const shown = new Set(scene.instances?.map((i) => i.instanceId));
  for (const inst of doc.instances ?? []) {
    if (shown.has(inst.id)) continue;
    missing.push(`'${inst.name ?? inst.id}' refers to a part that doesn't exist`);
  }
  return missing;
}

/** Throw if a file written from `scene` would leave out a part of the model. */
export function refuseMissingParts(scene: EvaluatedScene, doc: Document): void {
  const missing = missingParts(scene, doc);
  if (missing.length === 0) return;
  throw new Error(
    `Nothing was exported. The file would be missing ${missing.length} part${missing.length === 1 ? "" : "s"}: ` +
      `${missing.join("; ")}. Fix, hide or delete ${missing.length === 1 ? "it" : "them"}, then export again.`,
  );
}
