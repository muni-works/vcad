import type { Node, NodeId, SketchSegment2D } from "@vcad/ir";

/** Sine of k * 180° / 96 for k = 0 to 48, a quarter turn. */
// prettier-ignore
const QUARTER_SINE = [
  0, 0.03271908282177614, 0.06540312923014306, 0.0980171403295606, 0.13052619222005157,
  0.16289547339458874, 0.19509032201612825, 0.2270762630343732, 0.25881904510252074, 0.29028467725446233,
  0.3214394653031616, 0.3522500479212335, 0.3826834323650898, 0.4127070298043947, 0.44228869021900125,
  0.4713967368259976, 0.5, 0.528067850650368, 0.5555702330196022, 0.5824776968678022,
  0.6087614290087207, 0.6343932841636455, 0.6593458151000688, 0.6835923020228712, 0.7071067811865475,
  0.7298640726978357, 0.7518398074789774, 0.7730104533627369, 0.7933533402912352, 0.8128466845916152,
  0.8314696123025451, 0.8492021815265789, 0.8660254037844386, 0.881921264348355, 0.8968727415326884,
  0.9108638249211758, 0.9238795325112867, 0.9359059267573256, 0.9469301294951056, 0.9569403357322088,
  0.9659258262890683, 0.9738769792773336, 0.9807852804032304, 0.986643332084879, 0.9914448613738104,
  0.9951847266721969, 0.9978589232386035, 0.9994645874763657, 1,
];
const TURN = 192;

/** Sine of `step` / 192 of a full turn, for a whole `step` >= 0. */
function sine(step: number): number {
  const k = step % TURN;
  if (!Number.isInteger(k)) throw new Error(`no table entry for step ${step} of ${TURN}`);
  if (k > TURN / 2) return -sine(k - TURN / 2);
  return QUARTER_SINE[Math.min(k, TURN / 2 - k)]!;
}
const cosine = (step: number) => sine(step + TURN / 4);

/**
 * Closed outline of an ellipse as straight segments. The corners lie on the
 * ellipse; the sides are at most `max(rx, ry) * (1 - cos(PI / segments))`
 * inside it. `segments` has to divide 192.
 */
export function ellipseProfile(rx: number, ry: number, segments: number): SketchSegment2D[] {
  const at = (i: number) => {
    const step = ((i % segments) * TURN) / segments;
    return { x: cosine(step) * rx, y: sine(step) * ry };
  };
  return Array.from({ length: segments }, (_, i) => ({ type: "Line", start: at(i), end: at(i + 1) }));
}

/**
 * Nodes for an egg shape (half axes rx, ry, rz, centred on the origin): a loft
 * at `loftId` through `rings` ellipses, whose sketches get the ids from
 * `firstSketchId` on. `rings` has to divide 48.
 */
export function ellipsoidNodes(
  loftId: NodeId,
  firstSketchId: NodeId,
  [rx, ry, rz]: [number, number, number],
  segments: number,
  rings: number,
): { nodes: Record<string, Node>; sketchIds: NodeId[] } {
  const sketchIds = Array.from({ length: rings }, (_, i) => firstSketchId + i);
  const sketches = sketchIds.map((id, i): [string, Node] => {
    const step = ((i + 0.5) * TURN) / 2 / rings;
    return [
      String(id),
      {
        id,
        name: null,
        op: {
          type: "Sketch2D",
          origin: { x: 0, y: 0, z: -cosine(step) * rz },
          x_dir: { x: 1, y: 0, z: 0 },
          y_dir: { x: 0, y: 1, z: 0 },
          segments: ellipseProfile(sine(step) * rx, sine(step) * ry, segments),
        },
      },
    ];
  });
  const loft: Node = { id: loftId, name: null, op: { type: "Loft", sketches: sketchIds, closed: false } };
  return { nodes: Object.fromEntries([...sketches, [String(loftId), loft]]), sketchIds };
}
