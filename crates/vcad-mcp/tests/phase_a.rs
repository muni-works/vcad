//! Phase A: one tool implementation behind both stores.
//!
//! - Tool parity: every native / host tool in `docs/launch/mcp-tool-inventory.md`
//!   is listed and callable through the app store and through headless, with
//!   the same listing; every proxied tool is one the node server has.
//! - AppStore edit round trip over a fake app bridge: engine edits, loon,
//!   parameters, receipts, undo, host dispatch, MRTR pass-through, resources.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use serde_json::{json, Value};
use vcad_ir::Document;
use vcad_mcp::store::mint_document_id;
use vcad_mcp::{
    AppBridge, AppStore, CommitMeta, Connection, DocumentId, DocumentSummary, HeadlessStore,
    Server, ServerConfig, StoreError, StoreEvent, StoreListener,
};

/// Tests that set `VCAD_HOME` (process-global) hold this while they run.
static VCAD_HOME_LOCK: Mutex<()> = Mutex::new(());

fn scoped_vcad_home() -> (std::sync::MutexGuard<'static, ()>, tempfile::TempDir) {
    let guard = VCAD_HOME_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let home = tempfile::tempdir().unwrap();
    std::env::set_var("VCAD_HOME", home.path());
    (guard, home)
}

// ── Fake vcad.app ────────────────────────────────────────────────────

/// A window: its document and its undo history `(previous, label)`.
type Window = (Document, Vec<(Document, String)>);

#[derive(Default)]
struct FakeApp {
    docs: Mutex<BTreeMap<DocumentId, Window>>,
    front: Mutex<Option<DocumentId>>,
    applied: Mutex<Vec<String>>,
    host_calls: Mutex<Vec<(String, Value, Value)>>,
    listeners: Mutex<Vec<StoreListener>>,
    confirm: Mutex<String>,
}

impl FakeApp {
    fn emit(&self, e: StoreEvent) {
        for l in self.listeners.lock().unwrap().iter() {
            l(&e);
        }
    }
}

impl AppBridge for FakeApp {
    fn front_document(&self) -> Option<(DocumentId, Document)> {
        let id = self.front.lock().unwrap().clone()?;
        let d = self.docs.lock().unwrap().get(&id)?.0.clone();
        Some((id, d))
    }
    fn open(&self, doc: Document, _name: Option<&str>) -> Result<DocumentId, StoreError> {
        let id = mint_document_id();
        self.docs.lock().unwrap().insert(id.clone(), (doc, vec![]));
        *self.front.lock().unwrap() = Some(id.clone());
        Ok(id)
    }
    fn read(&self, id: &DocumentId) -> Result<Document, StoreError> {
        self.docs
            .lock()
            .unwrap()
            .get(id)
            .map(|d| d.0.clone())
            .ok_or_else(|| StoreError::NotFound(id.clone()))
    }
    fn apply(&self, id: &DocumentId, doc: Document, meta: &CommitMeta) -> Result<(), StoreError> {
        {
            let mut docs = self.docs.lock().unwrap();
            let e = docs
                .get_mut(id)
                .ok_or_else(|| StoreError::NotFound(id.clone()))?;
            let prev = std::mem::replace(&mut e.0, doc);
            e.1.push((prev, meta.label.clone()));
        }
        self.applied.lock().unwrap().push(meta.label.clone());
        self.emit(StoreEvent::Changed(id.clone()));
        Ok(())
    }
    fn release(&self, id: &DocumentId) -> Result<(), StoreError> {
        self.docs.lock().unwrap().remove(id);
        Ok(())
    }
    fn documents(&self) -> Vec<DocumentSummary> {
        self.docs
            .lock()
            .unwrap()
            .keys()
            .map(|id| DocumentSummary {
                id: id.clone(),
                name: None,
            })
            .collect()
    }
    fn watch(&self, listener: StoreListener) {
        self.listeners.lock().unwrap().push(listener);
    }
    fn undo(&self, id: &DocumentId) -> Result<String, StoreError> {
        let mut docs = self.docs.lock().unwrap();
        let e = docs
            .get_mut(id)
            .ok_or_else(|| StoreError::NotFound(id.clone()))?;
        let (prev, label) =
            e.1.pop()
                .ok_or_else(|| StoreError::Unavailable("Nothing to undo".into()))?;
        e.0 = prev;
        Ok(label)
    }
    fn live_resources(&self) -> Vec<Value> {
        vec![
            json!({"uri": "vcad://doc/selection", "name": "Selection", "mimeType": "application/json"}),
        ]
    }
    fn read_live_resource(&self, uri: &str) -> Option<Result<Value, StoreError>> {
        (uri == "vcad://doc/selection").then(|| {
            Ok(json!({"contents": [{"uri": uri, "mimeType": "application/json", "text": "{\"edges\":[]}"}]}))
        })
    }
    fn host_call(
        &self,
        name: &str,
        args: &Value,
        input_responses: &Value,
    ) -> Option<Result<Value, StoreError>> {
        self.host_calls
            .lock()
            .unwrap()
            .push((name.into(), args.clone(), input_responses.clone()));
        if name == vcad_mcp::tools::host::CONFIRM_DESTRUCTIVE {
            return Some(Ok(json!({"action": self.confirm.lock().unwrap().clone()})));
        }
        Some(Ok(
            json!({"content": [{"type": "text", "text": format!("host:{name}")}]}),
        ))
    }
}

// ── Harness ──────────────────────────────────────────────────────────

struct H {
    conn: Arc<Connection>,
    next: Mutex<u64>,
}

impl H {
    fn new(server: Server) -> Self {
        let conn = Connection::new(server, Arc::new(|_| {}));
        let h = H {
            conn,
            next: Mutex::new(1),
        };
        h.send("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "1"}}));
        h.conn.handle(
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            None,
        );
        h
    }
    fn send(&self, method: &str, params: Value) -> Value {
        let id = {
            let mut n = self.next.lock().unwrap();
            *n += 1;
            *n
        };
        self.conn
            .handle(
                json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}),
                None,
            )
            .body
            .expect("body")
    }
    fn call(&self, name: &str, args: Value) -> Value {
        self.send("tools/call", json!({"name": name, "arguments": args}))
    }
    fn ok(&self, name: &str, args: Value) -> Value {
        let r = self.call(name, args.clone());
        assert!(r.get("error").is_none(), "{name} {args}: {r}");
        assert_ne!(r["result"]["isError"], json!(true), "{name} {args}: {r}");
        r["result"].clone()
    }
    fn tool_names(&self) -> BTreeSet<String> {
        self.send("tools/list", json!({}))["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| t["name"].as_str().unwrap().to_string())
            .collect()
    }
}

fn no_proxy() -> ServerConfig {
    ServerConfig {
        proxy: None,
        ..ServerConfig::default()
    }
}

fn headless() -> (H, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    (
        H::new(Server::new(
            Arc::new(HeadlessStore::new(dir.path())),
            no_proxy(),
        )),
        dir,
    )
}

fn app() -> (H, Arc<FakeApp>) {
    let fake = Arc::new(FakeApp::default());
    *fake.confirm.lock().unwrap() = "accept".into();
    fake.open(Document::default(), Some("Untitled")).unwrap();
    let store = AppStore::with_bridge(fake.clone());
    (H::new(Server::new(Arc::new(store), no_proxy())), fake)
}

/// `(tool, after)` rows of the inventory table.
fn inventory() -> Vec<(String, String)> {
    let md = include_str!("../../../docs/launch/mcp-tool-inventory.md");
    md.lines()
        .filter(|l| l.starts_with("| `"))
        .map(|l| {
            let cols: Vec<&str> = l.split('|').map(str::trim).collect();
            (cols[1].trim_matches('`').to_string(), cols[5].to_string())
        })
        .collect()
}

fn node_fixture() -> BTreeSet<String> {
    let raw = include_str!("../../../packages/mcp/src/__tests__/tool-surface.fixture.json");
    let v: Vec<Value> = serde_json::from_str(raw).unwrap();
    v.iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect()
}

// ── Parity ───────────────────────────────────────────────────────────

#[test]
fn tool_parity_app_and_headless() {
    let rows = inventory();
    assert!(rows.len() > 200, "inventory parsed {} rows", rows.len());
    let native: BTreeSet<String> = rows
        .iter()
        .filter(|(_, a)| !a.starts_with("node proxy"))
        .map(|(n, _)| n.clone())
        .collect();
    let proxied: BTreeSet<String> = rows
        .iter()
        .filter(|(_, a)| a.starts_with("node proxy"))
        .map(|(n, _)| n.clone())
        .collect();
    // Everything proxied is a node tool: the proxy can serve it unchanged.
    let node = node_fixture();
    let missing: Vec<_> = proxied.difference(&node).collect();
    assert!(missing.is_empty(), "proxied but not in node: {missing:?}");

    let (hl, _dir) = headless();
    let (ap, _fake) = app();
    let hl_tools = hl.tool_names();
    let ap_tools = ap.tool_names();
    assert_eq!(
        hl_tools, ap_tools,
        "app and headless must list the same native tools"
    );
    let unlisted: Vec<_> = native.difference(&hl_tools).collect();
    assert!(
        unlisted.is_empty(),
        "inventory says native/host but not listed: {unlisted:?}"
    );
    let undocumented: Vec<_> = hl_tools.difference(&native).collect();
    assert!(
        undocumented.is_empty(),
        "listed but missing from the inventory: {undocumented:?}"
    );

    // Callable: every tool answers through both stores — a result (possibly a
    // tool-level isError for missing args) or, headless with no node, a clear
    // delegation error. Never "Unknown tool".
    for name in &native {
        for (mode, h) in [("headless", &hl), ("app", &ap)] {
            let r = h.call(name, json!({}));
            let msg = r["error"]["message"].as_str().unwrap_or("");
            assert!(!msg.contains("Unknown tool"), "{mode} {name}: {r}");
            assert!(
                r.get("result").is_some() || msg.contains("no node upstream"),
                "{mode} {name}: {r}"
            );
        }
    }
}

#[test]
fn host_tools_dispatch_to_the_app_and_explain_headless() {
    let (ap, fake) = app();
    let r = ap.ok("set_camera", json!({"azimuth": 30}));
    assert_eq!(r["content"][0]["text"], "host:set_camera");
    // MRTR answers reach the host (the viewport pick uses them over its UI).
    let r = ap.send(
        "tools/call",
        json!({"name": "pick_in_viewport", "arguments": {"message": "which edge?", "kind": "edge"},
               "inputResponses": {"input_1": {"action": "accept", "content": {"selection": []}}}}),
    );
    assert!(r.get("result").is_some(), "{r}");
    let calls = fake.host_calls.lock().unwrap();
    let (_, args, inputs) = calls
        .iter()
        .find(|(n, _, _)| n == "pick_in_viewport")
        .unwrap();
    assert_eq!(args["kind"], "edge");
    assert_eq!(inputs["input_1"]["action"], "accept");
    drop(calls);

    let (hl, _d) = headless();
    let r = hl.call("set_camera", json!({}));
    assert_eq!(r["result"]["isError"], json!(true));
    assert!(r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("vcad.app"));
}

// ── AppStore round trip ──────────────────────────────────────────────

#[test]
fn app_store_edit_round_trip() {
    let (ap, fake) = app();
    let front = fake.front.lock().unwrap().clone().unwrap();

    // Engine edits land in the open window, one named step each.
    let r = ap.ok(
        "create",
        json!({"type": "cube", "name": "Block", "params": {"size": {"x": 20, "y": 10, "z": 4}}}),
    );
    assert_eq!(r["structuredContent"]["document_id"], front.0);
    let block = r["structuredContent"]["created_part_id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = ap.ok(
        "create",
        json!({"type": "cylinder", "params": {"radius": 2, "height": 20}}),
    );
    let pin = r["structuredContent"]["created_part_id"]
        .as_str()
        .unwrap()
        .to_string();
    ap.ok(
        "difference",
        json!({"left": block, "right": pin, "name": "Hole"}),
    );
    assert_eq!(
        *fake.applied.lock().unwrap(),
        vec!["Create Block", "Create Cylinder", "Difference Hole"]
    );
    let doc = fake.read(&front).unwrap();
    assert!(!doc.roots.is_empty());

    // Reads see the live document (no document_id = the front window).
    let text = ap.ok("describe_scene", json!({}))["content"][0]["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!text.is_empty());
    let got = ap.ok("get_document", json!({}));
    let got: Value = serde_json::from_str(got["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(got["roots"], serde_json::to_value(&doc).unwrap()["roots"]);
    let r = ap.send("resources/read", json!({"uri": "vcad://doc/current"}));
    assert!(r["result"]["contents"][0]["text"]
        .as_str()
        .unwrap()
        .contains("nodes"));
    let r = ap.send("resources/read", json!({"uri": "vcad://doc/selection"}));
    assert_eq!(r["result"]["contents"][0]["text"], "{\"edges\":[]}");

    // Loon replaces the open window's document (not a new window), with the
    // agent's undo name; parameters then set as one step.
    ap.ok("create_cad_loon", json!({"source": "[defparam t 5.0 :min 2 :max 12] [pub let plate [cube 40.0 20.0 t]]", "name": "Plate"}));
    assert_eq!(fake.documents().len(), 1);
    assert_eq!(fake.applied.lock().unwrap().last().unwrap(), "Plate");
    let params = ap.ok("list_parameters", json!({}));
    assert_eq!(params["structuredContent"]["parameters"][0]["name"], "t");
    let r = ap.ok("set_parameters", json!({"values": {"t": 99}}));
    assert_eq!(
        r["structuredContent"]["applied"]["t"], 12.0,
        "clamped to :max"
    );
    assert_eq!(fake.applied.lock().unwrap().last().unwrap(), "Set t");

    // Receipts persist on the live document.
    let r = ap.ok("verify_receipts", json!({}));
    assert_eq!(r["structuredContent"]["status"], Value::Null);

    // Undo is the app's ⌘Z.
    let r = ap.ok("undo", json!({}));
    assert_eq!(r["structuredContent"]["undone"], "Set t");
    let p = fake.read(&front).unwrap().parameters["t"].value.clone();
    assert_eq!(serde_json::to_value(p).unwrap(), json!(5.0));
}

#[test]
fn delete_on_a_receipted_document_asks_the_user() {
    let (ap, fake) = app();
    ap.ok("create_cad_loon", json!({"source": "[pub let a [cube 10.0 10.0 10.0]] [pub let b [translate 30.0 0.0 0.0 [cube 10.0 10.0 10.0]]]"}));
    ap.ok(
        "assert_clearance",
        json!({"label": "gap", "group_a": ["a"], "group_b": ["b"], "min_mm": 5}),
    );
    let before = fake
        .read(&fake.front.lock().unwrap().clone().unwrap())
        .unwrap();
    assert_eq!(before.clearance_specs.len(), 1);
    *fake.confirm.lock().unwrap() = "decline".into();
    let r = ap.call("delete", json!({"part_id": "a"}));
    assert_eq!(r["result"]["isError"], json!(true), "{r}");
    assert!(r["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("declined"));
    let after = fake
        .read(&fake.front.lock().unwrap().clone().unwrap())
        .unwrap();
    assert_eq!(
        serde_json::to_value(&before).unwrap(),
        serde_json::to_value(&after).unwrap()
    );
}

#[test]
fn instance_meta_stamps_every_result() {
    let fake = Arc::new(FakeApp::default());
    fake.open(Document::default(), None).unwrap();
    let mut cfg = no_proxy();
    cfg.instance_meta = Some(Arc::new(|| json!({"pid": 42, "document": "bracket.vcad"})));
    let h = H::new(Server::new(Arc::new(AppStore::with_bridge(fake)), cfg));
    let r = h.ok("server_info", json!({}));
    assert_eq!(r["_meta"]["io.vcad/instance"]["pid"], 42);
    let last = r["content"].as_array().unwrap().last().unwrap()["text"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(last, "[vcad.app pid 42 · bracket.vcad]");
}

#[test]
fn headless_engine_edits_and_undo() {
    let (hl, _d) = headless();
    let r = hl.ok("create", json!({"type": "sphere", "params": {"radius": 3}}));
    let id = r["structuredContent"]["document_id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = hl.ok("inspect_cad", json!({"document_id": id}));
    assert!(r["structuredContent"]["volume"].as_f64().unwrap() > 100.0);
    hl.ok(
        "create",
        json!({"document_id": id, "type": "cube", "params": {"size": {"x": 1, "y": 1, "z": 1}}}),
    );
    assert_eq!(
        hl.ok("undo", json!({"document_id": id}))["structuredContent"]["undone"],
        "Create Cube"
    );
}

#[test]
fn proxied_tools_edit_the_live_app_document() {
    // VCAD_HOME scopes the app's node mirror dir to this test.
    let (_lock, _home) = scoped_vcad_home();
    let fake = Arc::new(FakeApp::default());
    fake.open(Document::default(), None).unwrap();
    let front = fake.front.lock().unwrap().clone().unwrap();
    let cfg = ServerConfig {
        proxy: Some(vcad_mcp::proxy::ProxyConfig {
            program: env!("CARGO_BIN_EXE_vcad-mcp").into(),
            args: vec![],
            env: vec![("VCAD_MCP_TEST_UPSTREAM".into(), "1".into())],
        }),
        ..ServerConfig::default()
    };
    let h = H::new(Server::new(
        Arc::new(AppStore::with_bridge(fake.clone())),
        cfg,
    ));
    assert!(h.tool_names().contains("upstream_touch"));
    // No document_id: the core names the front window and mirrors it to node.
    let r = h.ok("upstream_touch", json!({}));
    assert_eq!(r["_meta"]["io.vcad/servedBy"], "node-proxy");
    assert_eq!(
        fake.applied.lock().unwrap().last().unwrap(),
        "upstream_touch"
    );
    assert!(fake
        .read(&front)
        .unwrap()
        .parameters
        .contains_key("touched"));
    // Tools that take no document are forwarded untouched.
    let r = h.ok("upstream_echo", json!({"x": 1}));
    assert!(r["structuredContent"]["echo"].get("document_id").is_none());
}

/// The real app pins window ids as `app_window#<epoch>`, which aren't valid
/// session filenames: the core must mirror them under an alias node can load
/// (it once silently skipped the mirror, and node answered "Unknown
/// document_id").
#[test]
fn proxied_tools_reach_app_window_ids() {
    let (_lock, _home) = scoped_vcad_home();
    let fake = Arc::new(FakeApp::default());
    let front = DocumentId::from("app_window#0");
    fake.docs
        .lock()
        .unwrap()
        .insert(front.clone(), (Document::default(), vec![]));
    *fake.front.lock().unwrap() = Some(front.clone());
    let cfg = ServerConfig {
        proxy: Some(vcad_mcp::proxy::ProxyConfig {
            program: env!("CARGO_BIN_EXE_vcad-mcp").into(),
            args: vec![],
            env: vec![("VCAD_MCP_TEST_UPSTREAM".into(), "1".into())],
        }),
        ..ServerConfig::default()
    };
    let h = H::new(Server::new(
        Arc::new(AppStore::with_bridge(fake.clone())),
        cfg,
    ));
    // Named explicitly, the way an agent following the app's prompt does.
    let r = h.ok("upstream_touch", json!({"document_id": "app_window#0"}));
    assert_eq!(r["_meta"]["io.vcad/servedBy"], "node-proxy");
    assert!(fake
        .read(&front)
        .unwrap()
        .parameters
        .contains_key("touched"));
    // Node only saw the alias; the agent never does.
    assert_eq!(r["structuredContent"]["touched"], "app_window#0");
    let text = serde_json::to_string(&r).unwrap();
    assert!(!text.contains("appdoc_"), "{text}");
    // And by default (front window).
    let r = h.ok("upstream_touch", json!({}));
    assert_eq!(r["_meta"]["io.vcad/servedBy"], "node-proxy");
}

/// The same, against the real node server (`packages/mcp`): `.glb` and
/// `.step` exports of an `app_window#N` document are proxied to node, which
/// must find the mirrored session. Needs a built server — set
/// `VCAD_MCP_NODE_ENTRY=/path/to/packages/mcp/dist/index.js`; skipped
/// otherwise (CI's Rust job doesn't build the TS workspace).
#[test]
fn real_node_exports_app_window_documents() {
    let Some(entry) = std::env::var_os("VCAD_MCP_NODE_ENTRY") else {
        eprintln!("skipped: set VCAD_MCP_NODE_ENTRY to packages/mcp/dist/index.js");
        return;
    };
    let (_lock, _home) = scoped_vcad_home();
    let fake = Arc::new(FakeApp::default());
    let front = DocumentId::from("app_window#0");
    let doc = vcad_loon::eval_vcad("[cube 20 20 10]", None).unwrap();
    fake.docs
        .lock()
        .unwrap()
        .insert(front.clone(), (doc, vec![]));
    *fake.front.lock().unwrap() = Some(front.clone());
    let cfg = ServerConfig {
        proxy: Some(vcad_mcp::proxy::ProxyConfig {
            program: "node".into(),
            args: vec![entry.to_string_lossy().into_owned()],
            env: vec![],
        }),
        ..ServerConfig::default()
    };
    let h = H::new(Server::new(
        Arc::new(AppStore::with_bridge(fake.clone())),
        cfg,
    ));
    let out = tempfile::tempdir().unwrap();
    for name in ["cube.glb", "cube.step"] {
        let path = out.path().join(name);
        let r = h.ok(
            "export_cad",
            json!({"document_id": "app_window#0", "filename": path.to_str().unwrap()}),
        );
        assert_eq!(r["_meta"]["io.vcad/servedBy"], "node-proxy", "{r}");
        assert_ne!(r["isError"], true, "{r}");
        // Node writes to its staging dir; the caller only sees its own path.
        let text = serde_json::to_string(&r).unwrap();
        assert!(
            !text.contains("export-staging") && !text.contains("appdoc_"),
            "{text}"
        );
        assert!(text.contains(path.to_str().unwrap()), "{text}");
        let len = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        assert!(len > 100, "{name}: {len} bytes; {r}");
    }
    // Exporting is read-only: no undo step lands in the window.
    assert!(
        fake.applied.lock().unwrap().is_empty(),
        "{:?}",
        fake.applied.lock().unwrap()
    );
}

/// vcad.app's export path: `export_cad` on the front window writes STL and
/// 3MF natively (no node), with the same triangles; an unknown extension and
/// a dead node exporter both say what went wrong.
#[test]
fn app_window_exports_3mf_natively_and_failures_explain_themselves() {
    use std::io::Read as _;
    let fake = Arc::new(FakeApp::default());
    let doc = vcad_loon::eval_vcad("[difference [cube 20 20 10] [cylinder 4 30]]", None).unwrap();
    let front = fake.open(doc, Some("Plate")).unwrap();
    // A node exporter that dies the way a lone npx does under a GUI PATH.
    let cfg = ServerConfig {
        proxy: Some(vcad_mcp::proxy::ProxyConfig {
            program: "/bin/sh".into(),
            args: vec![
                "-c".into(),
                "echo 'env: node: No such file or directory' >&2; exit 127".into(),
            ],
            env: vec![],
        }),
        ..ServerConfig::default()
    };
    let h = H::new(Server::new(
        Arc::new(AppStore::with_bridge(fake.clone())),
        cfg,
    ));
    let out = tempfile::tempdir().unwrap();
    let path = |n: &str| out.path().join(n).to_str().unwrap().to_string();

    let stl = h.ok(
        "export_cad",
        json!({"document_id": front.0, "filename": path("plate.stl")}),
    );
    assert_eq!(stl["_meta"]["io.vcad/servedBy"], "native");
    let stl_bytes = std::fs::read(path("plate.stl")).unwrap();
    let stl_tris = u32::from_le_bytes(stl_bytes[80..84].try_into().unwrap()) as usize;
    assert!(stl_tris > 12);

    let tmf = h.ok(
        "export_cad",
        json!({"document_id": front.0, "filename": path("plate.3mf")}),
    );
    assert_eq!(tmf["_meta"]["io.vcad/servedBy"], "native");
    assert_eq!(tmf["structuredContent"]["format"], "3mf");
    let mut zip = zip::ZipArchive::new(std::fs::File::open(path("plate.3mf")).unwrap()).unwrap();
    let mut model = String::new();
    zip.by_name("3D/3dmodel.model")
        .unwrap()
        .read_to_string(&mut model)
        .unwrap();
    assert!(model.contains("unit=\"millimeter\""));
    assert_eq!(model.matches("<triangle ").count(), stl_tris);

    let bad = h.call(
        "export_cad",
        json!({"document_id": front.0, "filename": path("plate.obj")}),
    );
    assert_eq!(bad["result"]["isError"], true, "{bad}");
    let msg = bad["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        msg.contains(".obj") && msg.contains(".3mf") && msg.contains(".step"),
        "{msg}"
    );

    let glb = h.call(
        "export_cad",
        json!({"document_id": front.0, "filename": path("plate.glb")}),
    );
    let msg = glb["error"]["message"].as_str().unwrap_or_default();
    assert!(
        msg.contains(".glb export is served by the node exporter"),
        "{glb}"
    );
    assert!(
        msg.contains("env: node: No such file or directory"),
        "{glb}"
    );
    assert!(msg.contains("127"), "{glb}");
}

/// An unevenly scaled ball stops the native exports, even next to a good
/// part, and `inspect_cad` says why its volume is missing.
#[test]
fn native_exports_refuse_an_unevenly_scaled_ball() {
    let fake = Arc::new(FakeApp::default());
    let src = "[root [cube 5 5 5] \"steel\"]\n[root [scale 1 1 2 [sphere 10]] \"steel\"]";
    let doc = vcad_loon::eval_vcad(src, None).unwrap();
    let front = fake.open(doc, Some("Ball")).unwrap();
    let h = H::new(Server::new(
        Arc::new(AppStore::with_bridge(fake.clone())),
        ServerConfig::default(),
    ));
    let out = tempfile::tempdir().unwrap();
    for name in ["ball.stl", "ball.3mf"] {
        let path = out.path().join(name);
        let r = h.call(
            "export_cad",
            json!({"document_id": front.0, "filename": path.to_str().unwrap()}),
        );
        assert!(r.to_string().contains("can't be scaled like this"), "{r}");
        assert!(!path.exists(), "{name}");
    }
    let r = h.ok("inspect_cad", json!({"document_id": front.0}));
    let failures = r["structuredContent"]["failures"].to_string();
    assert!(failures.contains("can't be scaled like this"), "{r}");
}

#[test]
fn native_exports_refuse_an_open_part_unless_allowed() {
    let fake = Arc::new(FakeApp::default());
    let doc = serde_json::from_value(json!({
        "version": "0.1", "materials": {}, "part_materials": {},
        "nodes": {"1": {"id": 1, "name": "Lid", "op": {"type": "ImportedMesh",
            "positions": [0,0,0, 3,0,0, 0,4,0, 0,0,1], "indices": [0,1,3, 1,2,3, 2,0,3]}}},
        "roots": [{"root": 1, "material": "default"}],
    }))
    .unwrap();
    let front = fake.open(doc, Some("Lid")).unwrap();
    let h = H::new(Server::new(
        Arc::new(AppStore::with_bridge(fake.clone())),
        ServerConfig::default(),
    ));
    let out = tempfile::tempdir().unwrap();
    for name in ["lid.stl", "lid.3mf"] {
        let path = out.path().join(name);
        let mut args = json!({"document_id": front.0, "filename": path.to_str().unwrap()});
        let r = h.call("export_cad", args.clone()).to_string();
        assert!(
            r.contains("'Lid' has 3 open edges, the longest (5 mm) at (0, 4, 0)"),
            "{r}"
        );
        assert!(!path.exists(), "{name}");
        args["allow_open"] = json!(true);
        h.ok("export_cad", args);
        assert!(path.exists(), "{name}");
    }
}

// ── Solver tools reach the app's panel ───────────────────────────────

#[test]
fn solver_results_reach_the_app_in_full_and_the_agent_compacted() {
    let (ap, fake) = app();
    let spec = json!({"classic_fusor": {"chamber_radius_mm": 76, "cathode_radius_mm": 19, "rings": 4,
                                        "wire_radius_mm": 1, "cathode_v": -30000}});
    let r = ap.ok(
        "simulate_charged_particles",
        json!({"spec": spec, "options": {"nr": 31, "nz": 61, "particles": 6, "max_passes": 4}}),
    );
    // The agent sees FoMs and claims, not the drawing data.
    let sc = &r["structuredContent"];
    assert!(sc["claim_set"]["claims"].is_array(), "{r}");
    assert!(
        sc["section"].get("tracks").is_none(),
        "agent result must be compacted"
    );
    // The app got the full result once, section included (computed by default).
    let calls = fake.host_calls.lock().unwrap();
    let shown: Vec<_> = calls
        .iter()
        .filter(|(n, _, _)| n == vcad_mcp::tools::solver::SHOW_RESULT)
        .collect();
    assert_eq!(shown.len(), 1, "one panel hand-over per call");
    let (_, args, _) = shown[0];
    assert_eq!(args["tool"], "simulate_charged_particles");
    assert!(!args["result"]["section"]["tracks"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(args["result"]["section"]["potential"]["values"].is_array());
}

// ── Bad arguments never take the server down ─────────────────────────

fn text_of(r: &Value) -> String {
    r["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_default()
        .to_string()
}

/// The snowthrower-adapter report: `check_interference` and `export_cad` with
/// an inline `document`, valid or garbage, in both modes. Each call answers
/// (a result or a JSON-RPC error), and the server keeps serving afterwards.
#[test]
fn inline_document_args_answer_and_the_server_lives() {
    let doc = vcad_loon::eval_vcad("[difference [cube 20 20 10] [cylinder 4 30]]", None).unwrap();
    let inline = serde_json::to_value(&doc).unwrap();
    let out = tempfile::tempdir().unwrap();
    let path = |n: &str| out.path().join(n).to_str().unwrap().to_string();
    let garbage = [
        json!({"nodes": 5}),
        json!({"version": "0.1", "nodes": {}, "roots": [{"root": 99}]}),
        json!({"version": "0.1", "nodes": {"1": {"id": 1, "op": {"type": "Cube"}}}, "roots": [{"root": 1}]}),
        json!("not a document"),
        json!([1, 2, 3]),
        json!(42),
        Value::Null,
    ];
    let (hl, _d) = headless();
    let (ap, fake) = app();
    for (mode, h) in [("headless", &hl), ("app", &ap)] {
        // A host tool runs on the open window: an inline document is refused
        // out loud instead of silently checking a different document.
        let r = h.call("check_interference", json!({ "document": inline }));
        assert_eq!(r["result"]["isError"], true, "{mode}: {r}");
        assert!(
            text_of(&r).contains("does not take an inline `document`"),
            "{mode}: {r}"
        );

        // Native exports of an inline document write the file.
        for ext in ["stl", "3mf", "vcad"] {
            let f = path(&format!("{mode}-inline.{ext}"));
            h.ok("export_cad", json!({ "document": inline, "filename": f }));
            assert!(std::fs::metadata(&f).unwrap().len() > 0, "{mode} {ext}");
        }

        for d in &garbage {
            for tool in ["check_interference", "export_cad"] {
                let r = h.call(
                    tool,
                    json!({ "document": d, "filename": path("garbage.stl") }),
                );
                assert!(
                    r.get("result").is_some() || r.get("error").is_some(),
                    "{mode} {tool} {d}: {r}"
                );
            }
        }

        // Still serving.
        assert!(h.send("ping", json!({})).get("result").is_some(), "{mode}");
        assert!(h.tool_names().contains("export_cad"), "{mode}");
        h.ok(
            "export_cad",
            json!({ "document": inline, "filename": path("after.stl") }),
        );
    }
    // The app never ran check_interference on its front window in place of an
    // inline document (`document: null` counts as absent and does reach it).
    assert!(!fake
        .host_calls
        .lock()
        .unwrap()
        .iter()
        .any(|(n, a, _)| n == "check_interference" && !a["document"].is_null()));
    // Without an inline document it still reaches the app.
    ap.ok("check_interference", json!({}));
}

/// A tool that panics answers with a tool error naming the panic; the
/// connection and the server keep working (inside vcad.app an escaped panic
/// would cross the C ABI and abort the app).
#[test]
fn a_panicking_tool_is_a_tool_error() {
    let dir = tempfile::tempdir().unwrap();
    let server = Server::new(Arc::new(HeadlessStore::new(dir.path())), no_proxy());
    for (name, long_running) in [("boom", false), ("boom_long", true)] {
        server.register(vcad_mcp::ToolDef {
            name: name.into(),
            description: "panics".into(),
            input_schema: json!({"type": "object", "properties": {}}),
            output_schema: None,
            long_running,
            handler: Arc::new(|_, _| panic!("kaboom")),
        });
    }
    let h = H::new(server);
    for name in ["boom", "boom_long"] {
        let r = h.call(name, json!({}));
        assert_eq!(r["result"]["isError"], true, "{name}: {r}");
        let msg = text_of(&r);
        assert!(
            msg.contains("kaboom") && msg.contains("still running"),
            "{msg}"
        );
    }
    // The long-running one's job is closed out, not left running.
    let jobs = h.send("vcad/jobs/list", json!({}));
    assert!(!jobs.to_string().contains("\"running\""), "{jobs}");
    assert!(h.send("ping", json!({})).get("result").is_some());
    h.ok(
        "create_cad_loon",
        json!({"source": "[pub let a [cube 10.0 10.0 10.0]]"}),
    );
}

/// A 40 x 20 x 5 plate, two holes in its sketch with this radius expression.
fn sketch_plate(hole_d: f64, r: &str) -> String {
    format!(
        "[defparam hole_d {hole_d:?}] [root [extrude 0.0 0.0 5.0 \
         [sketch 0.0 0.0 0.0 1.0 0.0 0.0 0.0 1.0 0.0 #[[polygon \
         #[0.0 0.0 40.0 0.0 40.0 20.0 0.0 20.0] \
         #[#[10.0 10.0 {r}] #[30.0 10.0 {r}]]]]]] \"steel\"]"
    )
}

#[test]
fn set_parameters_resizes_holes_drawn_in_a_sketch() {
    let (hl, _d) = headless();
    let volume = |args: Value| {
        hl.ok("inspect_cad", args)["structuredContent"]["volume"]
            .as_f64()
            .unwrap()
    };
    let r = "[/ hole_d 2.0]";
    let made = hl.ok("create_cad_loon", json!({"source": sketch_plate(3.2, r)}));
    let id = made["structuredContent"]["document_id"].clone();
    let before = volume(json!({"document_id": id}));
    let set = hl.ok(
        "set_parameters",
        json!({"document_id": id, "parameters": {"hole_d": 4.0}}),
    );
    assert_eq!(set["structuredContent"]["applied"]["hole_d"], 4.0);
    let after = volume(json!({"document_id": id}));

    let made = hl.ok("create_cad_loon", json!({"source": sketch_plate(4.0, r)}));
    let want = volume(json!({"document_id": made["structuredContent"]["document_id"]}));
    assert!((after - want).abs() < 1e-6, "{after} vs {want}");
    assert!(before - after > 40.0, "{before} -> {after}");
}

#[test]
fn a_parameter_that_drives_nothing_is_reported_and_refused() {
    let (ap, fake) = app();
    let made = ap.ok(
        "create_cad_loon",
        json!({"source": sketch_plate(1.5, "[* hole_d hole_d]")}),
    );
    let notes = made["content"].to_string();
    assert!(notes.contains("'hole_d' drives no geometry"), "{notes}");

    let steps = fake.applied.lock().unwrap().len();
    let set = ap.call("set_parameters", json!({"parameters": {"hole_d": 2.0}}));
    let set = &set["result"];
    assert_eq!(set["isError"], true, "{set}");
    assert!(set["content"].to_string().contains("Nothing changed"));
    assert_eq!(fake.applied.lock().unwrap().len(), steps, "no undo step");
}

#[test]
fn set_parameters_takes_inputs_of_derived_parameters() {
    let (hl, _d) = headless();
    let made = hl.ok(
        "create_cad_loon",
        json!({"source": "[defparam bore 10.0] [defparam spare 1.0] \
                          [defparam wall \"bore * 0.2\"] [root [cube wall 1.0 1.0] \"steel\"]"}),
    );
    let id = made["structuredContent"]["document_id"].clone();
    let set = hl.ok(
        "set_parameters",
        json!({"document_id": id, "parameters": {"bore": 20.0, "spare": 2.0}}),
    );
    let out = &set["structuredContent"];
    assert_eq!(out["applied"], json!({"bore": 20.0}));
    assert!(out["refused"][0].as_str().unwrap().starts_with("spare"));
}
