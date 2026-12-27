#!/usr/bin/env node
// Does the packed @vcad/mcp carry a current kernel? The package takes the
// checked-in WASM, which lags the source until the refresh PR is merged, and
// mcp-npm-smoke.mjs passes with a kernel of any age. So this installs the .tgz
// in an empty folder and checks two things.
//
// The source: the package names the commit its kernel was built from
// (vcadBuild.kernelSource). The kernel's source must not have changed between
// that commit and this checkout's HEAD.
//
// The behaviour, in three calls to the installed server:
//
//   1. a part: the volume of a block with a hole
//   2. a board: a copper pour leaves a gap around another net's track
//   3. two pours that overlap: no files, and the reason reaches the caller
//
// 2 and 3 fail with a kernel from before 2026-12-22. When the server starts to
// rely on something newer in the kernel, add a call for it here.
//
// Usage: node scripts/mcp-npm-kernel-check.mjs <package.tgz>

import { execFileSync, spawn, spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const OLD_KERNEL =
  "this package contains an old kernel, merge the kernel refresh first";
const NORMAL =
  "This is normal between a kernel merge and its refresh: once the refresh PR (bot/wasm-refresh) is merged, the next publish starts by itself.";
// Everything the kernel build reads. Same list as in wasm-refresh.yml and ci.yml.
const INPUTS =
  "crates lib third_party Cargo.toml Cargo.lock packages/kernel-wasm/scripts";

if (!process.argv[2]) {
  console.error("usage: mcp-npm-kernel-check.mjs <package.tgz>");
  process.exit(2);
}
const tgz = resolve(process.argv[2]);

// An empty folder as working directory and home: nothing from the checkout or
// from earlier sessions can answer in the package's place.
const work = mkdtempSync(join(tmpdir(), "vcad-mcp-check-"));
execFileSync(
  "npm",
  [
    "install",
    "--prefix",
    work,
    "--ignore-scripts",
    "--no-audit",
    "--no-fund",
    tgz,
  ],
  { cwd: work, stdio: "inherit" },
);
const modules = join(work, "node_modules");
const server = spawn(process.execPath, [join(modules, ".bin", "vcad-mcp")], {
  cwd: work,
  stdio: ["pipe", "pipe", "inherit"],
  env: { PATH: process.env.PATH, HOME: work, VCAD_MCP_DISK_SESSIONS: "0" },
});

function finish(code, message) {
  clearTimeout(timeout);
  server.removeAllListeners("exit");
  server.once("exit", () => {
    rmSync(work, { recursive: true, force: true });
    process.exit(code);
  });
  (code ? console.error : console.log)(message);
  if (server.exitCode !== null || !server.kill()) server.emit("exit");
}
const fail = (message) => finish(1, `KERNEL CHECK FAIL: ${message}`);
const timeout = setTimeout(() => fail("no answer within 3 minutes"), 180_000);
server.on("exit", (code) => fail(`server exited early (code ${code})`));

const pending = new Map();
let buf = "";
server.stdout.on("data", (d) => {
  buf += d;
  const lines = buf.split("\n");
  buf = lines.pop();
  for (const line of lines) {
    try {
      const msg = JSON.parse(line);
      pending.get(msg.id)?.(msg);
    } catch {
      // not a protocol line
    }
  }
});
const send = (msg) =>
  server.stdin.write(JSON.stringify({ jsonrpc: "2.0", ...msg }) + "\n");
const request = (method, params) =>
  new Promise((done) => {
    const id = pending.size + 1;
    pending.set(id, done);
    send({ id, method, params });
  });

/** Call a tool; `text` is its text output, or the error's message. */
async function call(name, args) {
  const { error, result } = await request("tools/call", {
    name,
    arguments: args,
  });
  if (error) return { ok: false, text: error.message };
  const text = (result.content ?? []).map((c) => c.text ?? "").join("\n");
  return { ok: !result.isError, text };
}
function documentId({ text }) {
  const id = text.match(/doc_[\w-]+/)?.[0];
  if (!id) throw new Error(`no document_id in: ${text.slice(0, 500)}`);
  return id;
}

// --------------------------------------------------------------- the source

/** What is wrong with the commit the package's kernel was built from, or null. */
function sourceProblem() {
  const manifest = join(modules, "@vcad", "mcp", "package.json");
  const { vcadBuild } = JSON.parse(readFileSync(manifest, "utf8"));
  const source = vcadBuild?.kernelSource;
  if (!/^[0-9a-f]{40}$/.test(source ?? "")) {
    return `it doesn't say which commit its kernel was built from (kernelSource: ${source})`;
  }
  const cwd = join(dirname(fileURLToPath(import.meta.url)), "..");
  const git = (...args) => spawnSync("git", args, { cwd, encoding: "utf8" });
  // CI checks out a single commit, so the other one has to be fetched.
  if (git("cat-file", "-e", `${source}^{commit}`).status !== 0) {
    const fetched = git("fetch", "--depth", "1", "origin", source);
    if (fetched.status !== 0) {
      return `its kernel's source commit ${source} is unknown: ${fetched.stderr.trim()}`;
    }
  }
  const range = [source, "HEAD", "--", ...INPUTS.split(" ")];
  const diff = git("diff", "--name-only", ...range);
  if (diff.status !== 0) return `git diff failed: ${diff.stderr.trim()}`;
  const files = diff.stdout.split("\n").filter(Boolean);
  if (files.length) {
    return `its kernel was built from ${source.slice(0, 9)}, and ${files.length} source file(s) have changed since, such as ${files[0]}`;
  }
  console.log(`source: unchanged since ${source.slice(0, 9)}`);
  return null;
}

// ---------------------------------------------------------------- the board

const pad = (ref, net, x, y) => `
  (footprint "made_up:P" (layer "F.Cu") (at ${x} ${y})
    (property "Reference" "${ref}" (at 0 -1 0) (layer "F.Fab")) (attr smd)
    (pad "1" smd rect (at 0 0) (size 1 1) (layers "F.Cu" "F.Mask") (net ${net})))`;
const pour = (net, name, x0, x1) => `
  (zone (net ${net}) (net_name "${name}") (layer "F.Cu") (hatch edge 0.5)
    (connect_pads yes (clearance 0.2)) (min_thickness 0.2) (fill yes)
    (polygon (pts (xy ${x0} 1) (xy ${x1} 1) (xy ${x1} 19) (xy ${x0} 19))))`;
const edge = (a, b) => `
  (gr_line (start ${a}) (end ${b}) (stroke (width 0.1) (type solid)) (layer "Edge.Cuts"))`;

/** A made-up 30 x 20 mm board: one straight SIG track, and the given pours. */
const board = (...pours) => `(kicad_pcb (version 20241229) (generator "made_up")
  (general (thickness 1.6)) (paper "A4")
  (layers (0 "F.Cu" signal) (2 "B.Cu" signal) (1 "F.Mask" user)
    (3 "B.Mask" user) (25 "Edge.Cuts" user) (35 "F.Fab" user))
  (net 0 "") (net 1 "GND") (net 2 "SIG") (net 3 "+5V")
  ${pad("G1", 1, 5, 5)}${pad("S1", 2, 9, 13)}${pad("S2", 2, 21, 13)}${pad("V1", 3, 26, 17)}
  (segment (start 9 13) (end 21 13) (width 0.25) (layer "F.Cu") (net 2))
  ${edge("0 0", "30 0")}${edge("30 0", "30 20")}${edge("30 20", "0 20")}${edge("0 20", "0 0")}
  ${pours.join("")}
)`;

async function exportBoard(name, ...pours) {
  const file = Buffer.from(board(...pours)).toString("base64");
  const document_id = documentId(
    await call("import_kicad", { name, content_base64: file }),
  );
  const gerber = { document_id, require_clean_drc: false };
  return { document_id, ...(await call("export_gerber", gerber)) };
}

/** The first track of a document, wherever its board sits in it. */
function findTrack(node) {
  if (!node || typeof node !== "object") return null;
  if (node.traces?.length) return node.traces[0];
  for (const child of Object.values(node)) {
    const track = findTrack(child);
    if (track) return track;
  }
  return null;
}

/**
 * Whether a Gerber layer has copper at (x, y). Every contour of a region is
 * filled on its own, and clear polarity removes what was drawn before it. Knows
 * round pens only; the points asked for are far from any pad.
 */
function copperAt(gerber, x, y) {
  const inside = (ring) =>
    ring.reduce((odd, [ax, ay], i) => {
      const [bx, by] = ring[(i + 1) % ring.length];
      const crosses =
        ay > y !== by > y && x < ax + ((y - ay) / (by - ay)) * (bx - ax);
      return crosses ? !odd : odd;
    }, false);
  const near = ([ax, ay], [bx, by], r) => {
    const [dx, dy] = [bx - ax, by - ay];
    const t = ((x - ax) * dx + (y - ay) * dy) / (dx * dx + dy * dy || 1);
    const s = Math.min(1, Math.max(0, t));
    return Math.hypot(x - ax - s * dx, y - ay - s * dy) <= r;
  };
  const pens = {};
  let [copper, dark, pen, at, region] = [false, true, 0, [0, 0], null];
  for (const line of gerber.split(/\r?\n/)) {
    const round = line.match(/^%ADD(\d+)C,([\d.]+)/);
    const select = line.match(/^D(\d\d+)\*/);
    const move = line.match(/^X(-?\d+)Y(-?\d+)D0([123])\*/);
    if (round) pens[round[1]] = round[2] / 2;
    else if (select) pen = pens[select[1]] ?? 0;
    else if (line.startsWith("%LP")) dark = line[3] === "D";
    else if (line === "G36*") region = [];
    else if (line === "G37*") {
      if (region.some(inside)) copper = dark;
      region = null;
    } else if (move) {
      const to = [move[1] / 1e6, move[2] / 1e6];
      if (region && move[3] === "2") region.push([to]);
      else if (region) region.at(-1).push(to);
      else if (move[3] === "1" && near(at, to, pen)) copper = dark;
      at = to;
    }
  }
  return copper;
}

// ---------------------------------------------------------------- the calls

async function main() {
  const problems = [sourceProblem()].filter(Boolean);

  await request("initialize", {
    protocolVersion: "2025-06-18",
    capabilities: {},
    clientInfo: { name: "mcp-npm-kernel-check", version: "0" },
  });
  send({ method: "notifications/initialized" });

  const source = `[root [difference
    [translate 10 10 -1 [cylinder 4 12]] [cube 20 20 10]] "steel"]`;
  const document_id = documentId(await call("create_cad_loon", { source }));
  const part = await call("inspect_cad", { document_id });
  const volume = Number(part.text.match(/"volume_mm3":\s*([\d.]+)/)?.[1]);
  const expected = 20 * 20 * 10 - Math.PI * 4 ** 2 * 10;
  if (!(Math.abs(volume - expected) < 0.005 * expected)) {
    return fail(`part volume is ${volume}, not ${expected.toFixed(1)} mm³`);
  }
  console.log(`part: ${volume} mm³, by hand ${expected.toFixed(1)}`);

  const poured = await exportBoard("gap", pour(1, "GND", 1, 29));
  if (!poured.ok) return fail(`board not exported: ${poured.text}`);
  const doc = await call("get_document", { document_id: poured.document_id });
  const { start, end } = findTrack(JSON.parse(doc.text));
  const { files } = JSON.parse(poured.text);
  const front = files.find((f) => /F_Cu/.test(f.name)).content;
  // The imported board counts y down, like KiCad; the Gerber counts it up.
  const [x, y] = [(start.x + end.x) / 2, -(start.y + end.y) / 2];
  const copper = (off) => copperAt(front, x, y + off);
  // The track is 0.25 mm wide and the pour stays 0.2 mm away: bare from 0.125
  // to 0.325 mm on both sides.
  if (![0, -2, 2].every(copper)) {
    return fail("the track or the pour is missing from the front copper");
  }
  if ([-0.3, -0.2, 0.2, 0.3].some(copper)) {
    problems.push("the gap between a track and a copper pour is filled");
  } else console.log("board: the gap between track and pour is bare");

  const short = await exportBoard(
    "overlap",
    pour(1, "GND", 1, 18),
    pour(3, "+5V", 14, 29),
  );
  if (short.ok) {
    problems.push("a board with overlapping pours is exported");
  } else if (!["GND", "+5V", "overlap"].every((w) => short.text.includes(w))) {
    problems.push(`the reason for a refused export is lost: ${short.text}`);
  } else
    console.log(`overlapping pours: refused, ${short.text.split("\n")[0]}`);

  if (problems.length) {
    return fail(
      [OLD_KERNEL, ...problems.map((p) => `- ${p}`), NORMAL].join("\n"),
    );
  }
  finish(0, "KERNEL CHECK OK");
}
main().catch((e) => fail(e.stack ?? e));
