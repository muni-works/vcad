/**
 * Reads the nets back out of a `.kicad_sch` the kernel wrote, the way KiCad
 * will read them, and compares them with the nets the schematic is meant to
 * have. The writer puts a short labelled wire on every connected pin; where the
 * ends of two such wires meet, KiCad joins their nets without a word.
 *
 * The rules below are KiCad 10.0.9's, each checked with `kicad-cli sch export
 * netlist`: things are connected where pins, wire ends, labels and junctions
 * share a point; a label or junction also connects anywhere along a wire; a
 * pin or wire end in the middle of another wire does not, nor do crossing or
 * overlapping wires. Labels with the same text are one net, whatever their kind.
 */

type Node = string | Node[];

/** Parse one s-expression. Quoted strings lose their quotes. */
function parseSexpr(text: string): Node[] {
  const stack: Node[][] = [[]];
  const token = /"((?:[^"\\]|\\.)*)"|([()])|([^\s()"]+)/g;
  for (let m = token.exec(text); m; m = token.exec(text)) {
    if (m[2] === "(") stack.push([]);
    else if (m[2] === ")") {
      const done = stack.pop()!;
      const parent = stack[stack.length - 1];
      if (!parent) throw new Error("unbalanced parentheses");
      parent.push(done);
    } else {
      const quoted = m[1]?.replace(/\\(.)/g, (_, c: string) => (c === "n" ? "\n" : c));
      stack[stack.length - 1]!.push(quoted ?? m[3]!);
    }
  }
  const root = stack[0]![0];
  if (stack.length !== 1 || !Array.isArray(root)) throw new Error("unbalanced parentheses");
  return root;
}

const children = (node: Node[], tag: string): Node[][] =>
  node.filter((n): n is Node[] => Array.isArray(n) && n[0] === tag);
const child = (node: Node[], tag: string): Node[] => children(node, tag)[0] ?? [];

/** KiCad's schematic unit is 100 nm; it rounds every coordinate to that. */
const units = (v: Node | undefined): number => {
  const n = Number(v);
  if (typeof v !== "string" || !Number.isFinite(n)) throw new Error(`not a coordinate: ${String(v)}`);
  return Math.round(n * 1e4);
};
type Point = [number, number];
const pointOf = (node: Node[]): Point => [units(node[1]), units(node[2])];

/** Where a symbol's pin lands on the sheet: y flips (symbols are y-up), then
 *  the quarter turns, then the mirror. */
function pinOnSheet([x, y]: Point, at: Node[], mirror: Node | undefined): Point {
  let [a, b] = [x, -y];
  for (let turns = ((Number(at[3] ?? 0) / 90) % 4 + 4) % 4; turns > 0; turns--) [a, b] = [b, -a];
  if (mirror === "y") a = -a;
  if (mirror === "x") b = -b;
  const [ox, oy] = pointOf(at);
  return [ox + a, oy + b];
}

const onWire = ([px, py]: Point, [[ax, ay], [bx, by]]: [Point, Point]): boolean =>
  (bx - ax) * (py - ay) === (by - ay) * (px - ax) &&
  px >= Math.min(ax, bx) && px <= Math.max(ax, bx) &&
  py >= Math.min(ay, by) && py <= Math.max(ay, by);

/** Pin (`R1.2`) → the group KiCad connects it to. Throws on a file KiCad
 *  can't open, or one this reader doesn't understand. */
export function readKicadSchNets(text: string): Map<string, string> {
  const root = parseSexpr(text);
  if (root[0] !== "kicad_sch") throw new Error("not a KiCad schematic");

  const libPins = new Map<string, Array<{ number: string; at: Point }>>();
  for (const symbol of children(child(root, "lib_symbols"), "symbol")) {
    libPins.set(
      String(symbol[1]),
      children(symbol, "symbol").flatMap((unit) =>
        children(unit, "pin").map((pin) => ({
          number: String(child(pin, "number")[1]),
          at: pointOf(child(pin, "at")),
        })),
      ),
    );
  }

  const parent = new Map<string, string>();
  const find = (k: string): string => {
    let r = k;
    while ((parent.get(r) ?? r) !== r) r = parent.get(r)!;
    parent.set(k, r);
    return r;
  };
  const join = (a: string, b: string) => parent.set(find(a), find(b));
  const spot = ([x, y]: Point) => `at ${x} ${y}`;

  const wires = children(root, "wire").map((w): [Point, Point] => {
    const [a, b] = children(child(w, "pts"), "xy");
    return [pointOf(a ?? []), pointOf(b ?? [])];
  });
  for (const [a, b] of wires) join(spot(a), spot(b));

  const labels = ["label", "global_label", "hierarchical_label"].flatMap((t) => children(root, t));
  for (const l of labels) {
    join(spot(pointOf(child(l, "at"))), `net ${String(l[1])}`);
  }
  for (const item of [...labels, ...children(root, "junction")]) {
    const p = pointOf(child(item, "at"));
    for (const w of wires) if (onWire(p, w)) join(spot(p), spot(w[0]));
  }

  const pins: Array<[string, string]> = [];
  for (const symbol of children(root, "symbol")) {
    const ref = String(children(symbol, "property").find((p) => p[1] === "Reference")?.[2]);
    const at = child(symbol, "at");
    if (![0, 90, 180, 270].includes(Number(at[3] ?? 0))) {
      throw new Error(`${ref} is rotated by ${String(at[3])}°, and KiCad only opens 0, 90, 180 and 270`);
    }
    const lib = libPins.get(String(child(symbol, "lib_id")[1]));
    if (!lib) throw new Error(`${ref} has no symbol in the file`);
    for (const pin of lib) {
      const key = `${ref}.${pin.number}`;
      join(`pin ${key}`, spot(pinOnSheet(pin.at, at, child(symbol, "mirror")[1])));
      pins.push([key, `pin ${key}`]);
    }
  }
  return new Map(pins.map(([key, node]) => [key, find(node)]));
}

/** Differences in plain words, empty when KiCad gets exactly the intended
 *  nets. `intended` maps each net to its pins, `pins` lists every pin. */
export function compareSchNets(
  drawn: Map<string, string>,
  intended: Map<string, string[]>,
  pins: string[],
): string[] {
  intended = new Map([...intended].map(([net, refs]) => [net, [...refs].sort()]));
  const netOf = new Map([...intended].flatMap(([net, refs]) => refs.map((r) => [r, net] as const)));
  const out: string[] = [];

  const groups = new Map<string, string[]>();
  for (const pin of [...new Set([...pins, ...netOf.keys()])].sort()) {
    const group = drawn.get(pin);
    if (group === undefined) {
      out.push(`pin ${pin} is missing from the drawing`);
      continue;
    }
    groups.set(group, [...(groups.get(group) ?? []), pin]);
  }
  for (const members of groups.values()) {
    const byNet = new Map<string, string[]>();
    for (const pin of members) {
      const net = netOf.get(pin);
      const label = net === undefined ? `unconnected pin ${pin}` : net;
      byNet.set(label, [...(byNet.get(label) ?? []), pin]);
    }
    if (byNet.size > 1) {
      const named = [...byNet].map(([net, on]) => (net.startsWith("unconnected pin ") ? net : `${net} (${on.join(", ")})`));
      out.push(`${named.join(" and ")} are joined`);
    }
  }
  for (const [net, refs] of intended) {
    const parts = new Map<string, string[]>();
    for (const r of refs) {
      const group = drawn.get(r);
      if (group !== undefined) parts.set(group, [...(parts.get(group) ?? []), r]);
    }
    if (parts.size > 1) {
      out.push(`${net} is separated into ${[...parts.values()].map((p) => p.join(", ")).join(" | ")}`);
    }
  }
  return out;
}
