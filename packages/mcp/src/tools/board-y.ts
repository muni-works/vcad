/**
 * Which way a stored board's y points, and turning it for an export.
 *
 * Boards made with this server have y up (away from the reader, seen from the
 * front), like Gerber files. KiCad's y points down, and a board imported from
 * KiCad or built from a loon program is stored that way. A `.kicad_pcb` needs y
 * down and fabrication files need y up, so an export turns a copy of the board
 * where needed. The stored board never changes direction.
 *
 * A board whose direction isn't certain is not exported: a wrong guess is a
 * mirrored board.
 */

import type { Footprint, Pad, Pcb, Vec2 } from "@vcad/ir";
import { flipBoardY, footprintFaults, type BoardY } from "@vcad/engine";

/**
 * Written on a board when it is created or imported, never added to an older
 * one. The kernel's board type doesn't know the field, so a program that
 * rewrites the board through the kernel drops it.
 */
export interface BoardRecord {
  origin: "vcad" | "kicadPcb" | "altium" | "eagle";
  /** For `origin: "vcad"`: which part of vcad laid it out. */
  laidOutIn?: "mcp" | "loon";
  y: BoardY;
}

const ORIGINS: readonly string[] = ["vcad", "kicadPcb", "altium", "eagle"];

export function markBoard(pcb: Pcb, record: BoardRecord): void {
  (pcb as Pcb & { record?: BoardRecord }).record = record;
}

/** The programs a user can name for a board that doesn't tell, and their y. */
const MADE_IN: Readonly<Record<string, BoardY>> = {
  vcad_mcp: "up",
  vcad_web: "up",
  vcad_mac: "down",
  loon: "down",
  kicad: "down",
  altium: "up",
  eagle: "up",
};

/** Arguments every tool that makes or judges export files takes. */
export const boardOriginProperties = {
  board_made_in: {
    type: "string" as const,
    enum: Object.keys(MADE_IN),
    description:
      "Only for a board vcad can't place by itself (the refusal says so): the program it was " +
      "made in. Ask the user, don't guess: a wrong answer gives a mirrored board. Used for this " +
      "call only, not stored.",
  },
  confirm_typed_pads: {
    type: "boolean" as const,
    description:
      "Only after a refusal that names parts with typed-in pads: confirms that those pads were " +
      "typed with y up, seen from the front (as render_pcb shows them). Pads copied from KiCad " +
      "have y down and must not be confirmed.",
  },
};

export interface ExportBoard {
  /** A copy turned as asked for, or the board itself if it lies right already. */
  pcb: Pcb;
  /** Which way the stored board's y points. */
  stored: BoardY;
  notes: string[];
}

export type ExportBoardResult = { ok: true; value: ExportBoard } | { ok: false; message: string };

type Direction = { ok: true; y: BoardY; recorded: boolean } | { ok: false; message: string };

const refuse = (message: string): { ok: false; message: string } => ({ ok: false, message });

const names = (parts: Footprint[]): string => {
  const refs = parts.map((p) => p.ref);
  return refs.length > 8 ? `${refs.slice(0, 8).join(", ")} and ${refs.length - 8} more` : refs.join(", ");
};

/** Which way `pcb` is stored, from its record, its parts, or the user's word. */
export function boardDirection(pcb: Pcb, madeIn?: unknown): Direction {
  if (madeIn !== undefined && (typeof madeIn !== "string" || !Object.hasOwn(MADE_IN, madeIn))) {
    return refuse(`board_made_in must be one of ${Object.keys(MADE_IN).join(", ")}`);
  }
  const told = madeIn === undefined ? undefined : MADE_IN[madeIn as string];

  const fromMcp = pcb.footprints.filter((f) => f.properties?.padSource !== undefined);
  const others = pcb.footprints.filter((f) => f.properties?.padSource === undefined);
  if (fromMcp.length > 0 && others.length > 0) {
    return refuse(
      `this board has parts placed by this server (${names(fromMcp)}) and parts from another ` +
        `program (${names(others)}). Their y may point in different directions, so some would come ` +
        "out mirrored. Place all parts with place_components, or export the board from the program " +
        "the other parts come from",
    );
  }

  const record = (pcb as Pcb & { record?: Partial<BoardRecord> }).record;
  let known: BoardY | undefined;
  let recorded = false;
  if (record !== undefined && record !== null) {
    // A value from a newer vcad means "not known", never the default.
    if ((record.y === "up" || record.y === "down") && ORIGINS.includes(String(record.origin))) {
      known = record.y;
      recorded = true;
    }
    if (known === "down" && fromMcp.length > 0) {
      return refuse(
        `the board is recorded as y down, but ${names(fromMcp)} were placed by this server with y ` +
          "up. Place the parts again with place_components",
      );
    }
  } else if (fromMcp.length > 0) {
    known = "up";
  } else if (others.length > 0 && others.every((f) => f.properties?.footprint_id !== undefined)) {
    known = "down"; // built from a loon program
  }
  if (recorded && record?.laidOutIn === "mcp" && others.length > 0) {
    return refuse(
      `this board was made with this server, but ${names(others)} came from another program, whose y ` +
        "may point the other way. Place the parts again with place_components",
    );
  }

  if (known !== undefined) {
    if (told !== undefined && told !== known) {
      return refuse(
        `board_made_in "${String(madeIn)}" doesn't fit this board: its own data says it is stored ` +
          `with y ${known}. Leave board_made_in out`,
      );
    }
    return { ok: true, y: known, recorded };
  }
  if (told !== undefined) return { ok: true, y: told, recorded: false };
  return refuse(
    "the board was saved without a record of the program it was made in, and vcad programs differ in " +
      "which way y points. A wrong guess would give a mirrored board. Ask the user where it was " +
      `made and pass board_made_in (${Object.keys(MADE_IN).join(", ")}), or import the original file again`,
  );
}

const near = (a: number, b: number): boolean => Math.abs(a - b) < 0.005;

/** Angles that give the same pad: every outline repeats after 180°, circles always. */
function sameTurn(a: Pad, degrees: number): boolean {
  if (a.shape.type === "Circle") return true;
  if (a.shape.type === "Custom") return false;
  const off = (((a.rotation ?? 0) - degrees) % 180 + 180) % 180;
  return near(off, 0) || near(off, 180);
}

/** True when turning y over leaves every pad where a pad of that number was. */
export function isOwnMirrorImage(pads: Pad[]): boolean {
  return pads.every((p) =>
    pads.some(
      (q) =>
        q.number === p.number &&
        near(q.position.x, p.position.x) &&
        near(q.position.y, -p.position.y) &&
        JSON.stringify(q.shape) === JSON.stringify(p.shape) &&
        sameTurn(q, -(p.rotation ?? 0)),
    ),
  );
}

const isFront = (layer: string): boolean => /^F(Cu|SilkS|Mask|Paste|Fab|CrtYd)$/.test(layer);
const isBack = (layer: string): boolean => /^B(Cu|SilkS|Mask|Paste|Fab|CrtYd)$/.test(layer);

/** The side a part's copper and drawings are on; null when they don't tell. */
function drawnFront(fp: Footprint): boolean | null {
  const side = (layers: string[]): boolean | null => {
    const front = layers.some(isFront);
    return front === layers.some(isBack) ? null : front;
  };
  const pads = fp.pads.filter((p) => p.padType === "SMD").flatMap((p) => p.layers);
  return side(pads) ?? side((fp.graphics ?? []).map((g) => g.layer));
}

/** Parts whose side and pads disagree: older versions of set_placement only set the side. */
function onTheWrongSide(pcb: Pcb, recorded: boolean): Footprint[] {
  return pcb.footprints.filter((fp) => {
    if (fp.properties?.padSource === undefined) return false;
    const front = fp.front ?? true;
    const drawn = drawnFront(fp);
    if (drawn !== null) return drawn !== front;
    // Nothing shows whether the part was mirrored. A recorded board is newer
    // than the repair.
    return !front && !recorded && !isOwnMirrorImage(fp.pads);
  });
}

/** How to get past a footprint that stops an export, complete without other docs. */
function ownPadsHelp(refs: string): string {
  const ref = refs.split(",")[0];
  const pad = (number: string, x: number) =>
    `{"number":"${number}","shape":{"type":"Rect","width":1,"height":1.3},"position":{"x":${x},"y":0}}`;
  return (
    `To give ${ref} its own pads, add them to it in the components of create_schematic, or of ` +
    "update_schematic's root (which replaces the whole sheet, so send all of its parts and nets): " +
    `{"ref":"${ref}", …, "pads":[${pad("1", -1)},${pad("2", 1)}]}, with one entry for each pin and the ` +
    "datasheet's sizes in mm, y up, seen from the front; a through-hole pad also needs " +
    '"padType":"THT" and "drill":{"diameter":0.8}. Then run place_components, which places all parts ' +
    "again: the old positions and tracks are gone, so set the positions and route the board again"
  );
}

function outlineMiddleTwice(vertices: Vec2[]): number {
  if (vertices.length === 0) return 0;
  const ys = vertices.map((v) => v.y);
  return ys.reduce((a, b) => Math.min(a, b)) + ys.reduce((a, b) => Math.max(a, b));
}

/**
 * The board as an export needs it, or why it can't be exported. `target` is
 * "down" for KiCad and "up" for fabrication files. Everything that makes or
 * promises such a file goes through here.
 */
export async function boardForExport(
  pcb: Pcb,
  target: BoardY,
  args: Record<string, unknown> = {},
): Promise<ExportBoardResult> {
  const direction = boardDirection(pcb, args.board_made_in);
  if (!direction.ok) return direction;
  const notes: string[] = [];

  const wrongSide = onTheWrongSide(pcb, direction.recorded);
  if (wrongSide.length > 0) {
    return refuse(
      `${names(wrongSide)}: the part is on one side of the board and its pads are on the other, or ` +
        "were never mirrored (older vcad versions did that). Call set_placement with its `side` " +
        "again, which moves the pads too; if it is still refused, run place_components again. Then " +
        "route those connections again",
    );
  }

  // Which way typed-in pads point was never stated before boards had a record.
  const typed = direction.recorded
    ? []
    : pcb.footprints.filter((f) => f.properties?.padSource === "inline" && !isOwnMirrorImage(f.pads));
  if (typed.length > 0) {
    if (args.confirm_typed_pads !== true) {
      return refuse(
        `the pads of ${names(typed)} were typed in, and this older board doesn't say which way ` +
          "their y points. If they were typed with y up, seen from the front (as render_pcb shows " +
          "them), pass confirm_typed_pads:true. If they were copied from KiCad, they are mirrored on " +
          "this board: change the sign of each pad's y and rotation, then place the parts again",
      );
    }
    notes.push(`Taken as typed with y up, on the caller's word: the pads of ${names(typed)}.`);
  }

  const faults = await footprintFaults(pcb, direction.y);
  if (!faults.ok) return refuse(faults.message);
  const blocking = faults.value.filter((f) => f.blocks);
  const ownPads = pcb.footprints.filter((f) => f.properties?.padSource === "inline");
  if (blocking.length > 0) {
    // Whoever typed the pads in needs no example of how to.
    const own = new Set(ownPads.map((f) => f.ref));
    const builtIn = blocking.find((f) => f.ref.split(",").some((r) => !own.has(r.trim())));
    return refuse(
      blocking.map((f) => f.message).join(" ") + (builtIn ? ` ${ownPadsHelp(builtIn.ref)}` : ""),
    );
  }
  notes.push(...faults.value.map((f) => f.message));
  if (ownPads.length > 0) {
    notes.push(
      `${names(ownPads)}: own pads. Only the gaps between them were checked, not whether the part fits.`,
    );
  }

  if (direction.y === target) return { ok: true, value: { pcb, stored: direction.y, notes } };
  // KiCad's sheet begins at y = 0, so the board stays where it is on it. Its
  // own fabrication files use -y.
  const about = target === "down" ? outlineMiddleTwice(pcb.outline.vertices) : 0;
  const turned = await flipBoardY(pcb, about);
  if (!turned.ok) return refuse(turned.message);
  if (target === "down") {
    notes.push(
      `KiCad's y points down, so in the file y = ${Math.round(about * 1000) / 1000} - y of this board. ` +
        "It is the same board, not mirrored. Imported again, it has the file's y values.",
    );
  } else {
    notes.push("This board is stored with y down; in the fabrication files y has the opposite sign, as KiCad writes them.");
  }
  return { ok: true, value: { pcb: turned.value, stored: direction.y, notes } };
}

/**
 * The board as a picture should show it: y up. A picture is never refused; if
 * the direction isn't known the board is drawn as stored and the note says so.
 */
export async function boardForPicture(pcb: Pcb): Promise<{ pcb: Pcb; note?: string }> {
  const direction = boardDirection(pcb);
  if (!direction.ok) {
    return { pcb, note: `Drawn as stored; it may be mirrored: ${direction.message}.` };
  }
  if (direction.y === "up") return { pcb };
  const about = outlineMiddleTwice(pcb.outline.vertices);
  const turned = await flipBoardY(pcb, about);
  if (!turned.ok) return { pcb, note: `Shown mirrored: ${turned.message}.` };
  return {
    pcb: turned.value,
    note: "This board's y points down, as in KiCad: larger y is lower in the picture.",
  };
}
