/**
 * Is a diode or LED on the board the right way round?
 *
 * A schematic pin reaches the pad with its own number. On vcad's diode and LED
 * footprints pad 1 is the cathode, as in KiCad, so a symbol whose pin 1 is the
 * anode is soldered in backwards. Only the pins' names can show that. What the nets
 * are called is no evidence: a Zener has its cathode on the higher one on purpose.
 */

import type { Pad, Pcb, SchematicComponent, SchematicPin } from "@vcad/ir";

type Pole = "anode" | "cathode";

export interface DiodeCheck {
  /** Certainly the wrong way round: nothing may be placed or exported. */
  reversed: string[];
  notes: string[];
}

/** How to repair what is in `reversed`. */
export const DIODE_FIX =
  "In the schematic, give the cathode pin number 1 and the anode pin number 2. Each pin keeps its net, so in " +
  "`nets` the two numbers change places too. Then run place_components again";

const baseName = (footprint: string): string => footprint.slice(footprint.lastIndexOf(":") + 1);

const isDiode = (footprint: string): boolean =>
  /^(D_|LED_|SOD-|DO-214|SM[ABC]$)/.test(baseName(footprint));

function poleOf(name: string | undefined, footprint: string): Pole | undefined {
  const n = (name ?? "").trim().toLowerCase();
  if (n === "a" || n === "anode") return "anode";
  if (["k", "c", "cathode", "kathode"].includes(n)) return "cathode";
  // On a Zener or TVS "+" can be the cathode, and the footprint doesn't say which it is.
  if (!baseName(footprint).startsWith("LED_")) return undefined;
  if (n === "+") return "anode";
  return n === "-" || n === "−" ? "cathode" : undefined;
}

/** Index of the anode in the two pins, when their names say it. */
function anodeIndex(pins: SchematicPin[], footprint: string): 0 | 1 | undefined {
  const [a, b] = pins.map((p) => poleOf(p.name, footprint));
  if (a === b) return undefined;
  return a === "anode" || b === "cathode" ? 0 : 1;
}

type Part = Pick<SchematicComponent, "ref" | "value" | "pins">;

/**
 * Check one part. `padNet` is given for a board that exists: there the copper
 * decides where a pin went, because the schematic may have changed since.
 */
function checkPart(
  part: Part,
  footprint: string,
  pads: Array<Pick<Pad, "number">>,
  netOf: (pin: SchematicPin) => string | undefined,
  padNet?: (pad: string) => string | undefined,
): { reversed: boolean; text: string } | undefined {
  const numbers = new Set(pads.map((p) => p.number).filter((n) => n !== ""));
  const known = numbers.size === 2 && numbers.has("1") && numbers.has("2");
  if (!isDiode(footprint) || !known || part.pins.length !== 2) return undefined;
  if (/bidirectional/i.test(`${part.value} ${footprint}`)) return undefined;
  const nets = part.pins.map(netOf);
  // Unconnected, or both ends on one net: either way round is the same circuit.
  if (nets[0] === nets[1]) return undefined;

  const onNet = (i: number): string => (nets[i] === undefined ? "not connected" : `net "${nets[i]}"`);
  let pad = part.pins.map((p) => p.number);
  if (padNet && nets[0] !== undefined && nets[1] !== undefined) {
    const [one, two] = [padNet("1"), padNet("2")];
    if (one === nets[0] && two === nets[1]) pad = ["1", "2"];
    if (one === nets[1] && two === nets[0]) pad = ["2", "1"];
  }

  const anode = anodeIndex(part.pins, footprint);
  if (anode === undefined) {
    const i = pad.indexOf("1");
    if (i < 0) return undefined;
    const text = `${part.ref} (${footprint}): pad 1 is the cathode; your pin ${part.pins[i].number} (${onNet(i)}) goes there`;
    return { reversed: false, text };
  }
  const cathode = 1 - anode;
  if (pad[anode] !== "1" && pad[cathode] !== "2") return undefined;
  const pin = (i: number): string => `pin ${part.pins[i].number} "${part.pins[i].name}" (${onNet(i)})`;
  return {
    reversed: true,
    text:
      `${part.ref} (${footprint}) is the wrong way round: its anode, ${pin(anode)}, goes to pad ${pad[anode]}, and ` +
      `its cathode, ${pin(cathode)}, to pad ${pad[cathode]}. Pad 1 is the cathode`,
  };
}

/** Before placing. `pads` has each part's own or built-in pads, if there are any. */
export function diodesToPlace(
  components: SchematicComponent[],
  pads: (index: number) => Pad[] | undefined,
  netOf: (component: SchematicComponent, pin: SchematicPin) => string | undefined,
): DiodeCheck {
  const out: DiodeCheck = { reversed: [], notes: [] };
  for (const [i, c] of components.entries()) {
    // The footprint's name says nothing about pads that were typed in.
    if (c.pads && c.pads.length > 0) continue;
    const found = checkPart(c, c.footprintId, pads(i) ?? c.pins, (p) => netOf(c, p));
    if (found) (found.reversed ? out.reversed : out.notes).push(found.text);
  }
  return out;
}

/** The same for a board that is already placed, against its schematic. */
export function diodesOnBoard(
  components: SchematicComponent[],
  pcb: Pcb,
  netOf: (component: SchematicComponent, pin: SchematicPin) => string | undefined,
): DiodeCheck {
  const out: DiodeCheck = { reversed: [], notes: [] };
  const netName = new Map(pcb.nets?.map((n) => [n.id, n.name]));
  for (const fp of pcb.footprints) {
    const c = components.find((o) => o.ref === fp.ref);
    const source = fp.properties?.padSource;
    if (!c || source === "inline") continue;
    const padNet = (number: string): string | undefined => {
      const net = fp.pads.find((p) => p.number === number && p.net != null)?.net;
      return net == null ? undefined : (netName.get(net) ?? net);
    };
    const found = checkPart(c, fp.footprintName, fp.pads, (p) => netOf(c, p), padNet);
    if (!found) continue;
    if (source !== undefined) {
      (found.reversed ? out.reversed : out.notes).push(found.text);
    } else if (found.reversed && /^(Diode|LED)_/.test(fp.footprintName)) {
      // From a board file: its pads and nets are what the user drew.
      out.notes.push(`${found.text}. This part was read from a file; check it before you order`);
    }
  }
  return out;
}
