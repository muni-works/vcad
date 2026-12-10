// Re-run the limbic route stage on the placed board (placement as is), using
// the exact rules + zones the rose layout script applied (copied from its
// routed output), then DRC. Usage: node route.mjs <tag> [effort]
import { readFileSync, writeFileSync } from "node:fs";
import { vcad } from "./vcad.mjs";
const L = "/Users/cam/Developer/rose/.claude/worktrees/limbic-spec/mini/limbic/out";
const tag = process.argv[2] ?? "run";
const effort = Number(process.argv[3] ?? 1);
const boardOf = (doc) => Object.values(doc.nodes).find((n) => n.op?.type === "PcbBoard").op.board;
const placed = JSON.parse(readFileSync(`${L}/limbic-placed.vcad`, "utf8"));
const routed = JSON.parse(readFileSync(`${L}/limbic-routed.vcad`, "utf8"));
const pb = boardOf(placed), rb = boardOf(routed);
pb.rules = rb.rules;
pb.zones = rb.zones;
pb.traces = [];
pb.vias = [];
const call = await vcad();
const id = (await call("open_document", { initial: placed })).json.document_id;
const t0 = Date.now();
const r = await call("route_nets", { document_id: id, effort, receipt: true });
const secs = (Date.now() - t0) / 1000;
const drc = (await call("run_drc", { document_id: id, sample_size: 200 })).json;
const d = call.session.documents.get(id);
writeFileSync(`${tag}-routed.vcad`, JSON.stringify(d.document ?? d));
writeFileSync(`${tag}-route.json`, JSON.stringify({ secs, route: r.json ?? r.text }, null, 1));
writeFileSync(`${tag}-drc.json`, JSON.stringify(drc, null, 1));
const j = r.json ?? {};
console.log(JSON.stringify({ secs, routability: j.routability, unrouted: j.unrouted_nets?.length, unrouted_nets: j.unrouted_nets, regressions: j.connectivity_regressions, byRule: drc?.byRule }));
process.exit(0);
