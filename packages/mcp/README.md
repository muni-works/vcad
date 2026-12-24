# @vcad/mcp

MCP (Model Context Protocol) server for vcad CAD operations. Enables AI assistants like Claude Code, Cursor, and others to create, export, and inspect 3D geometry.

## Installation

Two supported channels, nothing else:

- **vcad.app** (Mac) — first launch registers vcad with Claude Code, Claude
  Desktop, Codex and Cursor in one consent dialog; undo in Settings ▸ Agents.
- **npm** — `{ "command": "npx", "args": ["-y", "@vcad/mcp"] }`, e.g.
  `claude mcp add vcad -- npx -y @vcad/mcp`.

The agent skill lives in [`plugins/vcad`](../../plugins/vcad) (a Claude Code
plugin) and ships inside both the app and the npm tarball (`skill/SKILL.md`).

`server_info.update` compares the running build with the newest `@vcad/mcp`
on npm; a stale server says so in `server_info` and on its first tool result
(opt out with `VCAD_MCP_NO_UPDATE_CHECK=1`).

## Protocol revisions

The server is **dual-era**: it speaks the stateless `2026-07-28` revision and
every `initialize`-handshake revision back to `2024-11-05`, on the same
endpoint and the same stdio process. Clients need no configuration change.

Modern (`2026-07-28`) requests are recognized by the per-request metadata they
carry (`_meta['io.modelcontextprotocol/protocolVersion']`) or by using a
modern-only method (`server/discover`, `subscriptions/listen`, `tasks/*`);
everything else stays on the SDK's legacy path. The modern surface:

- `server/discover`, `tools/list`, `tools/call`, `resources/*`, `prompts/*`,
  `completion/complete`, with `resultType` on every result, `serverInfo` in
  result `_meta`, and `ttlMs` / `cacheScope` cache hints on list results.
- `MCP-Protocol-Version` / `Mcp-Method` / `Mcp-Name` header–body validation
  (`HeaderMismatch` −32020, base64 sentinel decoding included).
- **MRTR** — a URL-mode elicitation raised mid-call (e.g. `authorize_spend`
  spend approval) terminates the request with an `input_required` result;
  retry the same call with `inputResponses: { input_1: {...} }` to complete.
- **Tasks extension** (`io.modelcontextprotocol/tasks`) — clients that declare
  it get a `resultType: "task"` handle from known long-running tools
  (`route_nets`, `topology_optimize`, `simulate_*`, `export_video`, …) and
  poll `tasks/get` / feed elicitations via `tasks/update` / cancel with
  `tasks/cancel`. Tasks live in process memory with a 30-minute TTL — the
  same durability as the instance serving them.
- **`subscriptions/listen`** — a long-lived SSE stream (HTTP) or channel
  subscription (stdio) honoring `toolsListChanged` (fires when
  `set_tool_packs` re-shapes the surface) and Tasks `taskIds`. Prompt and
  resource lists are static, so those types are omitted from the
  acknowledgment rather than faked.
- Request-scoped `notifications/progress` / `notifications/message` stream on
  the request's SSE response (a `tools/call` reply upgrades from JSON to SSE
  the moment the first notification arrives); `notifications/message` is
  gated on the request's `_meta['io.modelcontextprotocol/logLevel']`, as the
  revision requires.

vcad needed no architectural change to go stateless: cross-call state has
always ridden on a server-minted `document_id` passed as an ordinary tool
argument — the exact pattern the revision prescribes — and the HTTP transport
was already session-free. See `src/protocol-2026.ts`.

## Tool packs

The surface is a small always-on core — the make → see → measure → verify →
ship loop (session lifecycle, Loon/CRUD authoring, parts library,
`inspect_cad`, `render_view`, `export_cad`, `import_step`,
`open_in_app`, `get_changelog`) — plus opt-out domain packs:

| Pack | Tools |
|------|-------|
| `dfm` | `dfm_check`, `dfm_explain`, `dfm_suggest_fix`, `dfm_apply_fix` |
| `sheet_metal` | `sheet_metal_create/unfold/check/materials/bend_table/cost/suggest_fix/sequence/nest` |
| `physics` | `create_robot_env`, `gym_*`, `batch_*` |
| `ecad` | `create_schematic`, `place_components`, `route_nets`, `run_drc`, `run_erc`, `export_gerber`, `calc_impedance` |
| `eval` | `verify_part`, `list_eval_tasks` (mecheval self-grading oracle) |

Set `VCAD_MCP_PACKS` to a comma-separated list of packs to enable
(e.g. `VCAD_MCP_PACKS=sheet_metal,dfm`), or `none` for core only.
Unset, every pack is enabled. A smaller surface costs fewer schema
tokens per request and measurably improves tool-selection accuracy for
focused workflows.

### Switching packs at runtime

`VCAD_MCP_PACKS` is only the boot-time default — an agent can also flip
packs mid-session with two always-on meta-tools:

- **`list_tool_packs`** — the packs, whether each is currently enabled,
  and its tool count.
- **`set_tool_packs`** — enable/disable packs by name. Pass `enable`
  and/or `disable` arrays, or `set` to replace the enabled set outright
  (an array of names, or `"all"` / `"none"`).

On a **persistent transport (stdio)** the change is live: the next
`tools/list` reflects it and the server emits
`notifications/tools/list_changed` so the client refetches. On the
**stateless HTTP transport** (fresh server per request) there's no push
channel — instead, a signed-in user's choice is persisted (keyed by user
in the `mcp_tool_packs` table) and applied on the next request; anonymous
HTTP callers fall back to `VCAD_MCP_PACKS`. Calling a tool whose pack is
disabled returns an actionable error pointing at `set_tool_packs`.

## Agent feedback loop

- **Server instructions** — the kernel's type catalog, material preset
  keys, Z-up orientation rules, and transform semantics are published as
  MCP server `instructions` (extracted from the kernel registry at boot,
  so they never drift). Hosts surface them to the agent automatically.
- **Mutation diffs** — `create`/`update`/`delete`/`set_material` results
  carry a compact `changed: {added, removed, modified}` part diff, so
  agents see what a mutation actually did without a follow-up `read`.
- **Inline viewer** — geometry tools render in an embedded vcad viewport
  (MCP Apps hosts); `sheet_metal_unfold` draws its flat pattern as a 2D
  drawing with cut and bend-line layers.
- **Pointing** — click a part in the viewer to select it (brand-pink
  highlight + a chip with name, id, and bbox). Selection is pushed
  silently via `ui/update-model-context`, so typing "make this 5 mm
  taller" in the chat resolves to the selected part; the chip's **Ask**
  button sends a part-grounded `ui/message` into the conversation. Both
  are capability-gated via `getHostCapabilities()` and degrade to a
  local inspector on hosts without them. GLB nodes carry
  `"<part_id>:<name>"` names (`buildPartLabels`) to make the mapping.

## Tools

Most tools operate on an **editing session**: `open_document` returns a
`document_id` that mutation and inspection tools take as input. The typical
loop is open → author (`create_cad_loon`, `create`, `place_part`) → look and
measure (`render_view`, `inspect_cad`) → fix → `get_document` →
`export_cad` / `open_in_app`.

### Session lifecycle

- `open_document` — open an editing session; pass an `initial` IR document
  to edit existing geometry or omit it for an empty one. Returns the
  `document_id` used by every session-aware tool.
- `get_document` — dump the session's full IR Document JSON, e.g. to feed
  `export_cad` or `open_in_app`.
- `close_document` — close a session and free its memory (idempotent).

### Document editing (kernel CRUD)

`create`, `read`, `update`, `delete`, `set_material` — the kernel's
registry-driven editing tools, exposed with the exact schemas the in-app
chat uses (they come from the kernel WASM at boot, so they never drift).
Each takes a `document_id`. `create` adds a feature by `type` + `params`;
`read` lists parts or returns one part's feature tree; `update` patches
node parameters; `delete` removes a part; `set_material` assigns a preset
material. Use these for surgical edits, `create_cad_loon` for whole parts.

### Loon authoring

- `create_cad_loon` — create a document in one shot from Loon source, a
  Lisp-like parametric CAD DSL. This is the *full* modeling vocabulary —
  primitives, booleans, transforms, fillet/chamfer/shell, linear/circular
  patterns, sketches with extrude/revolve/sweep/loft, and assemblies with
  joints — even where no dedicated MCP tool exists. Returns the document
  (compact VCode or JSON IR) plus a `document_id` for follow-up edits.

### Parts library

- `search_parts` — search the stdlib parts library (fasteners, bearings, …)
  by name, category, synonym, or catalog number (McMaster / ISO / DIN).
- `place_part` — insert a result into a session document by its `path`,
  with optional `params` overrides. Placed parts stay parametric.

### Geometry I/O

- `export_cad` — write an IR document (`ir` + `filename`) to `.stl`
  (3D printing), `.glb` (visualization), or — for sheet-metal documents —
  `.step`/`.stp` of the folded body with true cylindrical bend faces.
- `import_step` — import a `.step`/`.stp` file (AP203/AP214, as exported by
  Fusion 360, SolidWorks, Onshape, …) into an IR document with
  ImportedMesh nodes.
- `open_in_app` — open a document in the native vcad app via a `vcad://`
  deep link (local sessions travel by id; otherwise embedded inline).

### Inspect & verify

- `inspect_cad` — aggregate geometry properties for a session document:
  volume, surface area, bounding box, center of mass, triangle count, and
  mass when material density is known.
- `inspect_part` — one part's world-space bounding box, size, center,
  volume, center of mass, material, and the named anchors `place` accepts.
- `describe_scene` — the same bbox/center/size snapshot for every part (or a
  chosen subset) in a single call, so you needn't chain `inspect_part`.
- `measure` — pass two part ids for the minimum distance between them
  (0/negative = contact/overlap) plus each part's bbox; pass one id for that
  part's bbox, volume, and center of mass. Distances are tessellation-bound.
- `render_view` — render the session document to an isometric PNG
  (drafting-style line art, Z-up) so the agent can *see* the geometry,
  not just numbers.
- `verify_part` / `list_eval_tasks` — grade a session document against a
  mecheval benchmark task with the official deterministic graders, and
  browse the available task ids. The benchmark harness excludes these
  during scored runs.

### DFM (Design for Manufacturing)

- `dfm_check` — run process-specific manufacturability checks
  (`cnc_3axis`, `fdm`, `sla`, `injection`, `sheet_metal`, `casting_sand`,
  `casting_investment`) against a session document; thresholds come from
  TOML rule packs at `crates/vcad-kernel-dfm/rules/<process>.toml`.
- `dfm_explain` / `dfm_suggest_fix` / `dfm_apply_fix` — long-form rationale
  for an issue, a suggested patch, and (for `set_param` patches) applying
  it to the document. Re-run `dfm_check` to confirm the issue cleared.

### Sheet metal

- `sheet_metal_create` — build a part from a base flange plus a chain of
  edge flanges (hems and jogs are refused for now), holes and shaped ends on any panel (`cuts`); supports `shop_profile` catalogs (e.g.
  `"sendcutsend"`) and bend relief. Returns a `document_id` plus flat-bbox
  and DFM summary.
- `sheet_metal_unfold` — flat pattern (outlines, holes, creases) plus a
  fab-ready single-silhouette DXF with bend centerlines.
- `sheet_metal_check` / `sheet_metal_suggest_fix` — manufacturability
  violations against a shop profile, and the concrete parameter changes
  that resolve them (the create → check → fix → re-check loop).
- `sheet_metal_materials` / `sheet_metal_bend_table` — the built-in
  material registry and the K-factor bend table (or a fab catalog via
  `shop_profile`).
- `sheet_metal_cost` — line-itemed cost estimate (material, cut, pierces,
  bends, setup, markup).
- `sheet_metal_sequence` — a feasible press-brake bend order with
  springback-compensated angles.
- `sheet_metal_nest` — pack multiple parts onto stock sheets and report
  placements and utilization.

### Physics simulation

- `create_robot_env` — build a phyz physics environment from a vcad
  assembly; returns an environment id.
- `gym_step` / `gym_reset` / `gym_observe` / `gym_close` — gym-style RL
  interface: step with `torque`, `position`, or `velocity` actions, read
  joint positions/velocities and end-effector poses, reset, clean up.
- `batch_create_envs` / `batch_step` / `batch_reset` — the same loop across
  N parallel environments for RL training.

### ECAD

- `create_schematic` — schematic from component and wire definitions.
- `place_components` — board outline, stackup, and footprint placement
  from schematic data.
- `route_nets` — copper traces connecting pads on the same net.
- `run_drc` / `run_erc` — design and electrical rule checks.
- `export_gerber` — Gerber RS-274X fabrication files, drill file,
  pick-and-place CSV, and BOM.
- `calc_impedance` — IPC-2141 trace impedance (microstrip, stripline,
  differential pairs).

### Other

- `get_changelog` — query the vcad changelog by version, category,
  feature, or MCP tool.
- `get_preview_glb` — app-only (`visibility: ["app"]`): fetches the GLB
  payload for the inline 3D viewer. Hidden from agents on spec-compliant
  hosts; use `export_cad` for geometry exports.

## Local only

vcad does not operate a hosted MCP server. The server runs on your machine,
with your own agent: `npx -y @vcad/mcp` (stdio), or `vcad-mcp-http` for a
local Streamable-HTTP endpoint (binds `127.0.0.1:8080` by default; `HOST` /
`PORT` override). Sessions persist to `~/.vcad/mcp-sessions`. The former
hosted endpoint, OAuth sign-in, live share links, cloud session
and artifact stores, and ordering/spend tools were removed in vcad 1.0.

## ChatGPT (OpenAI Apps SDK)

Geometry tools carry `_meta["openai/outputTemplate"]` pointing at a second
registration of the 3D viewer (`text/html+skybridge`), and the viewer bundle
detects ChatGPT's `window.openai` bridge at runtime
([viewer-app/openai-shim.ts](viewer-app/openai-shim.ts)) — same HTML, both
hosts. `get_preview_glb` and `get_document` are marked
`openai/widgetAccessible` so the widget can fetch geometry and build
"Open in vcad" (`vcad://`) deep links; the Ask button maps to
`sendFollowUpMessage`. Connecting it needs a client that can reach your local
server.

## Codex CLI / IDE

```bash
codex mcp add vcad -- npx -y @vcad/mcp
```

This lands in `~/.codex/config.toml` and are shared by the Codex
IDE extension.

## Example Usage

In Claude Code or another MCP-compatible assistant:

> "Create a 50x30x5mm plate with four 3mm mounting holes at the corners, spaced 5mm from each edge. Export to mounting_plate.stl"

The assistant will:
1. Use `create_cad_loon` to build the geometry (or `open_document` +
   `create` for incremental edits)
2. Use `render_view` and `inspect_cad` to verify shape and dimensions
3. Use `get_document` + `export_cad` to write the STL file

## Development

```bash
# Build
npm run build -w @vcad/mcp

# Test
npm test -w @vcad/mcp

# Run your checkout (self-rebuilding launcher; never point a config at dist/)
node packages/mcp/scripts/serve.mjs
```
