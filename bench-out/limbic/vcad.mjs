// In-process vcad MCP client: `const call = await vcad(); await call("run_drc", {...})`.
// VCAD must point at a vcad checkout with built packages.
import { join } from "node:path";
import { createRequire } from "node:module";

export async function vcad() {
  const VCAD = process.env.VCAD;
  if (!VCAD) throw new Error("set VCAD=/path/to/vcad checkout (with built packages)");
  const req = createRequire(join(VCAD, "packages/mcp/package.json"));
  const { Engine } = await import(join(VCAD, "packages/engine/dist/index.js"));
  const { createServer } = await import(join(VCAD, "packages/mcp/dist/server.js"));
  const { Client } = await import(req.resolve("@modelcontextprotocol/sdk/client/index.js"));
  const { InMemoryTransport } = await import(req.resolve("@modelcontextprotocol/sdk/inMemory.js"));
  const engine = await Engine.init();
  // vcad's dispatch attaches an inline GLB preview after every PCB mutation,
  // which evaluates the whole board solid; on this 396-part 6-layer board that
  // OOMs the kernel WASM (mesh_csg / heal_t_junctions) and poisons it for the
  // DRC that follows. ECAD tools don't need the 3D scene: stub it.
  if (process.env.LIMBIC_EVAL !== "1") engine.evaluate = () => ({ parts: [], instances: [] });
  const server = await createServer(engine, { user: null });
  const [ct, st] = InMemoryTransport.createLinkedPair();
  const client = new Client({ name: "limbic", version: "0" }, { capabilities: {} });
  await Promise.all([client.connect(ct), server.connect(st)]);
  const call = async (name, args = {}) => {
    const r = await client.callTool({ name, arguments: args }, undefined, { timeout: 3_600_000 });
    const text = (r.content ?? []).filter((c) => c.type === "text").map((c) => c.text).join("\n");
    let json; try { json = JSON.parse(text); } catch { json = null; }
    if (r.isError) throw new Error(`${name}: ${text.slice(0, 3000)}`);
    return { json, text, raw: r };
  };
  call.client = client;
  call.session = await import(join(VCAD, "packages/mcp/dist/tools/session.js"));
  return call;
}
